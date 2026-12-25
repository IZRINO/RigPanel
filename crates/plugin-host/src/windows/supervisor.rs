//! Pluggable Windows worker supervisor supporting `RGP0`, `RGP2`, and on-demand
//! persistent `RGP3` workers with strict single-plugin-per-process Job isolation,
//! per-`PhysicalDeviceKey` write serialization, idle reclamation, and pre-dispatch
//! `WorkerFence` persistence (0 extra `FlushFileBuffers` in steady state).

use super::{pipe::OverlappedPipe, single_worker_job, worker_fence::WorkerFence};
use crate::{
    DeviceWorkerKey, ExternalTarget, HostError, MAX_REPLY_BYTES,
    rgp3::{
        RGP3_ERR_INVALID_REQUEST, RGP3_ERR_OPERATION_FAILED, RGP3_ERR_RESPONSE_TOO_LARGE,
        Rgp3MsgType, WORKER_PIPE_ARG,
    },
};
use rigpanel_plugin_api::{PhysicalDeviceKey, WorkerPoolKey};
use std::{
    collections::BTreeMap,
    os::windows::{
        io::{AsRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::{
        JobObjects::TerminateJobObject,
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(150);
const EXIT_CONFIRM_TIMEOUT_MS: u32 = 1_000;

struct DeviceGate {
    busy: Mutex<bool>,
    ready: Condvar,
}

impl DeviceGate {
    fn new() -> Self {
        Self {
            busy: Mutex::new(false),
            ready: Condvar::new(),
        }
    }

    fn lock_until(&self, deadline: Instant) -> Result<DeviceGateGuard<'_>, HostError> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while *busy {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HostError::TimedOut);
            }
            let (guard, wait) = self
                .ready
                .wait_timeout(busy, remaining)
                .unwrap_or_else(|e| e.into_inner());
            busy = guard;
            if wait.timed_out() && *busy {
                return Err(HostError::TimedOut);
            }
        }
        *busy = true;
        Ok(DeviceGateGuard(self))
    }

    fn try_lock(&self) -> Option<DeviceGateGuard<'_>> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if *busy {
            return None;
        }
        *busy = true;
        Some(DeviceGateGuard(self))
    }
}

struct DeviceGateGuard<'a>(&'a DeviceGate);

impl Drop for DeviceGateGuard<'_> {
    fn drop(&mut self) {
        let mut busy = self.0.busy.lock().unwrap_or_else(|e| e.into_inner());
        *busy = false;
        self.0.ready.notify_one();
    }
}

struct PersistentWorker {
    pool_key: WorkerPoolKey,
    locks_directory: PathBuf,
    job: OwnedHandle,
    child: Child,
    fence: WorkerFence,
    pipe: OverlappedPipe,
    next_seq: u32,
    last_used: Instant,
}

impl PersistentWorker {
    fn spawn(
        pool_key: WorkerPoolKey,
        locks_directory: PathBuf,
        executable: &Path,
        deadline: Instant,
    ) -> Result<Self, HostError> {
        let device_key =
            DeviceWorkerKey::new(pool_key.device.vid, pool_key.device.pid, &locks_directory);
        let fence = WorkerFence::acquire(device_key)?;
        let job = single_worker_job(Some(device_key))?;
        let pipe = OverlappedPipe::create_server()?;

        let mut child = Command::new(executable)
            .arg(WORKER_PIPE_ARG)
            .arg(pipe.name())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let mut recorded = false;
        let setup = (|| {
            // SAFETY: both owning handles live through assignment.
            if unsafe {
                windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                    job.as_raw_handle(),
                    child.as_raw_handle(),
                )
            } == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            // Write and FlushFileBuffers ONCE before first frame dispatch.
            // Steady-state RGP3 transactions reuse this live worker with 0 extra flushes.
            fence.remember(&child)?;
            recorded = true;
            pipe.connect_with_child(child.as_raw_handle(), child.id(), deadline)?;
            // Handshake verifies worker Job limits before sending any plugin request.
            pipe.send_request(
                Rgp3MsgType::Hello,
                1,
                &[],
                Some(child.as_raw_handle()),
                deadline,
            )?;
            let (hdr, payload) = pipe.recv_reply(1, Some(child.as_raw_handle()), deadline)?;
            if hdr.msg_type != Rgp3MsgType::Hello || !payload.is_empty() {
                return Err(HostError::InvalidResponse);
            }
            Ok(())
        })();

        if let Err(err) = setup {
            terminate_and_wait(&job, &mut child);
            let wait = unsafe { WaitForSingleObject(child.as_raw_handle(), 0) };
            if wait != WAIT_OBJECT_0 {
                return Err(HostError::CleanupPending);
            }
            if recorded {
                fence.clear_after_exit();
            }
            return Err(err);
        }

        Ok(Self {
            pool_key,
            locks_directory,
            job,
            child,
            fence,
            pipe,
            next_seq: 2,
            last_used: Instant::now(),
        })
    }

    fn exchange(
        &mut self,
        msg_type: Rgp3MsgType,
        payload: &[u8],
        deadline: Instant,
    ) -> Result<String, HostError> {
        let seq_id = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(2);
        let child_handle = Some(self.child.as_raw_handle());
        self.pipe
            .send_request(msg_type, seq_id, payload, child_handle, deadline)?;
        let (hdr, reply) = self.pipe.recv_reply(seq_id, child_handle, deadline)?;
        self.last_used = Instant::now();
        match hdr.msg_type {
            t if t == msg_type => {
                if reply.len() > MAX_REPLY_BYTES {
                    return Err(HostError::ResponseTooLarge);
                }
                String::from_utf8(reply).map_err(|_| HostError::InvalidResponse)
            }
            Rgp3MsgType::Error => match hdr.flags {
                RGP3_ERR_OPERATION_FAILED => Err(HostError::OperationFailed),
                RGP3_ERR_RESPONSE_TOO_LARGE => Err(HostError::ResponseTooLarge),
                RGP3_ERR_INVALID_REQUEST => Err(HostError::InvalidResponse),
                _ => Err(HostError::InvalidResponse),
            },
            _ => Err(HostError::InvalidResponse),
        }
    }

    fn shutdown(mut self, graceful: bool) -> Result<(), HostError> {
        if graceful {
            let deadline = Instant::now() + GRACEFUL_SHUTDOWN_TIMEOUT;
            let seq = self.next_seq;
            let _ = self.pipe.send_request(
                Rgp3MsgType::Shutdown,
                seq,
                &[],
                Some(self.child.as_raw_handle()),
                deadline,
            );
            let wait_ms = GRACEFUL_SHUTDOWN_TIMEOUT.as_millis() as u32;
            // SAFETY: child handle is valid for the lifetime of `self.child`.
            let exited = unsafe { WaitForSingleObject(self.child.as_raw_handle(), wait_ms) };
            if exited == WAIT_OBJECT_0 {
                self.fence.clear_after_exit();
                return Ok(());
            }
        }
        // SAFETY: host exclusively owns this Job Object and child.
        terminate_and_wait(&self.job, &mut self.child);
        let wait = unsafe { WaitForSingleObject(self.child.as_raw_handle(), 0) };
        if wait == WAIT_OBJECT_0 {
            self.fence.clear_after_exit();
            Ok(())
        } else {
            // Keep fence intact until an external caller confirms exit.
            Err(HostError::CleanupPending)
        }
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }
}

fn terminate_and_wait(job: &OwnedHandle, child: &mut Child) {
    // SAFETY: host exclusively owns `job` and assigned only `child`.
    unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
    let _ = child.kill();
    // SAFETY: process handle remains valid until `child` drops.
    unsafe { WaitForSingleObject(child.as_raw_handle(), EXIT_CONFIRM_TIMEOUT_MS) };
}

struct PoolInner {
    idle_timeout: Duration,
    executable: Option<PathBuf>,
    gates: Mutex<BTreeMap<PhysicalDeviceKey, Arc<DeviceGate>>>,
    workers: Mutex<BTreeMap<PhysicalDeviceKey, PersistentWorker>>,
    reaper_running: Mutex<bool>,
    // Independent leaf wakeup signal so Drop wakes a sleeping reaper immediately
    // without holding a strong Arc<PoolInner> reference in the reaper thread.
    reaper_wake: Arc<(Mutex<bool>, Condvar)>,
}

impl PoolInner {
    fn gate_for(&self, device: PhysicalDeviceKey) -> Arc<DeviceGate> {
        let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            gates
                .entry(device)
                .or_insert_with(|| Arc::new(DeviceGate::new())),
        )
    }

    fn spawn_reaper(inner: &Arc<PoolInner>) {
        let weak = Arc::downgrade(inner);
        let wake = Arc::clone(&inner.reaper_wake);
        let spawned = thread::Builder::new()
            .name("rigpanel-worker-reaper".into())
            .spawn(move || {
                loop {
                    let sleep_for = {
                        let Some(inner) = weak.upgrade() else {
                            break;
                        };
                        inner
                            .idle_timeout
                            .min(Duration::from_millis(250))
                            .max(Duration::from_millis(10))
                    };
                    {
                        let (lock, cv) = &*wake;
                        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                        let (guard, _) = cv
                            .wait_timeout(guard, sleep_for)
                            .unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                    }
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    let should_exit = inner.sweep_idle_and_check_empty();
                    drop(inner);
                    if should_exit {
                        break;
                    }
                }
            });
        if spawned.is_err() {
            let mut running = inner
                .reaper_running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *running = false;
        }
    }

    fn sweep_idle_and_check_empty(&self) -> bool {
        let keys: Vec<PhysicalDeviceKey> = {
            let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            if workers.is_empty() {
                // Lock order: always `workers` -> `reaper_running` so a concurrent
                // insert cannot observe `running == true` right before we exit.
                let mut running = self
                    .reaper_running
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *running = false;
                return true;
            }
            workers.keys().copied().collect()
        };
        for key in keys {
            let gate = {
                let gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
                gates.get(&key).cloned()
            };
            let Some(gate) = gate else { continue };
            let Some(_guard) = gate.try_lock() else {
                continue;
            };
            let evicted = {
                let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                let should_evict = workers
                    .get(&key)
                    .is_some_and(|worker| worker.last_used.elapsed() >= self.idle_timeout);
                if should_evict {
                    workers.remove(&key)
                } else {
                    None
                }
            };
            if let Some(worker) = evicted {
                let _ = worker.shutdown(true);
            }
        }
        let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        if workers.is_empty() {
            let mut running = self
                .reaper_running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *running = false;
            true
        } else {
            false
        }
    }

    fn shutdown_all(&self) {
        let keys: Vec<PhysicalDeviceKey> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for key in keys {
            let gate = self.gate_for(key);
            let _guard = gate.lock_until(Instant::now() + Duration::from_secs(2));
            let evicted = self
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(worker) = evicted {
                let _ = worker.shutdown(true);
            }
        }
    }
}

impl Drop for PoolInner {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.reaper_wake;
            let mut stop = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stop = true;
            cv.notify_all();
        }
        self.shutdown_all();
    }
}

/// Supervises short-lived `RGP0`/`RGP2` workers and an on-demand persistent
/// `RGP3` worker pool keyed strictly by `WorkerPoolKey` (single plugin per
/// process) and serialized by `PhysicalDeviceKey`.
pub struct WorkerSupervisor {
    inner: Arc<PoolInner>,
}

impl Default for WorkerSupervisor {
    fn default() -> Self {
        Self::new(DEFAULT_IDLE_TIMEOUT)
    }
}

impl WorkerSupervisor {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(PoolInner {
                idle_timeout,
                executable: None,
                gates: Mutex::new(BTreeMap::new()),
                workers: Mutex::new(BTreeMap::new()),
                reaper_running: Mutex::new(false),
                reaper_wake: Arc::new((Mutex::new(false), Condvar::new())),
            }),
        }
    }

    /// Explicit worker binary override for integration tests and benchmarks.
    /// Production callers leave this unset so sibling `rigpanel-worker.exe` is used.
    pub fn with_executable(mut self, executable: PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.executable = Some(executable);
        }
        self
    }

    fn gate_for(&self, device: PhysicalDeviceKey) -> Arc<DeviceGate> {
        self.inner.gate_for(device)
    }

    pub fn active_worker_count(&self) -> usize {
        self.inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Return all `PhysicalDeviceKey`s currently backed by a persistent worker.
    pub fn active_devices(&self) -> Vec<PhysicalDeviceKey> {
        self.inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    pub fn worker_pid(&self, pool_key: &WorkerPoolKey) -> Option<u32> {
        let workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers
            .get(&pool_key.device)
            .filter(|w| &w.pool_key == pool_key)
            .map(PersistentWorker::pid)
    }

    /// Execute one `ControlExternal` transaction on the persistent `RGP3` worker
    /// matching `pool_key`, spawning on demand and strictly serializing access by
    /// `pool_key.device` (`PhysicalDeviceKey`).
    pub fn control_external_rgp3(
        &self,
        pool_key: WorkerPoolKey,
        locks_directory: &Path,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        let target = ExternalTarget::new(&pool_key.plugin_id, &pool_key.content_sha256)?;
        let payload = target.encode(body)?;
        self.exchange_rgp3(
            pool_key,
            locks_directory,
            Rgp3MsgType::ControlExternal,
            &payload,
            timeout,
        )
    }

    /// Execute one `InspectExternal` transaction on the persistent `RGP3` worker.
    pub fn inspect_external_rgp3(
        &self,
        pool_key: WorkerPoolKey,
        locks_directory: &Path,
        timeout: Duration,
    ) -> Result<String, HostError> {
        let target = ExternalTarget::new(&pool_key.plugin_id, &pool_key.content_sha256)?;
        let payload = target.encode("")?;
        self.exchange_rgp3(
            pool_key,
            locks_directory,
            Rgp3MsgType::InspectExternal,
            &payload,
            timeout,
        )
    }

    fn exchange_rgp3(
        &self,
        pool_key: WorkerPoolKey,
        locks_directory: &Path,
        msg_type: Rgp3MsgType,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<String, HostError> {
        let deadline = Instant::now() + timeout;
        if timeout.is_zero() {
            return Err(HostError::BeforeDispatch(Box::new(HostError::TimedOut)));
        }
        let gate = self.gate_for(pool_key.device);
        let _guard = gate
            .lock_until(deadline)
            .map_err(|e| HostError::BeforeDispatch(Box::new(e)))?;

        // Pull any existing worker for this PhysicalDeviceKey out of the pool
        // while we hold the device gate. Never hold `workers` mutex during I/O.
        let existing = self
            .inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pool_key.device);

        let mut worker = match existing {
            Some(mut w) if w.pool_key == pool_key && w.locks_directory == locks_directory => {
                if w.is_alive() {
                    w
                } else {
                    w.shutdown(false)?;
                    let executable = self
                        .inner
                        .executable
                        .clone()
                        .ok_or(())
                        .or_else(|()| crate::resolve_worker_executable())
                        .map_err(|e| HostError::BeforeDispatch(Box::new(e)))?;
                    PersistentWorker::spawn(
                        pool_key.clone(),
                        locks_directory.to_path_buf(),
                        &executable,
                        deadline,
                    )
                    .map_err(|e| {
                        if matches!(e, HostError::CleanupPending) {
                            e
                        } else {
                            HostError::BeforeDispatch(Box::new(e))
                        }
                    })?
                }
            }
            Some(stale) => {
                // Single-plugin-per-process: confirm exit & clear fence before
                // spawning a worker for a different plugin or updated package digest.
                stale.shutdown(true)?;
                let executable = self
                    .inner
                    .executable
                    .clone()
                    .ok_or(())
                    .or_else(|()| crate::resolve_worker_executable())
                    .map_err(|e| HostError::BeforeDispatch(Box::new(e)))?;
                PersistentWorker::spawn(
                    pool_key.clone(),
                    locks_directory.to_path_buf(),
                    &executable,
                    deadline,
                )
                .map_err(|e| {
                    if matches!(e, HostError::CleanupPending) {
                        e
                    } else {
                        HostError::BeforeDispatch(Box::new(e))
                    }
                })?
            }
            None => {
                let executable = self
                    .inner
                    .executable
                    .clone()
                    .ok_or(())
                    .or_else(|()| crate::resolve_worker_executable())
                    .map_err(|e| HostError::BeforeDispatch(Box::new(e)))?;
                PersistentWorker::spawn(
                    pool_key.clone(),
                    locks_directory.to_path_buf(),
                    &executable,
                    deadline,
                )
                .map_err(|e| {
                    if matches!(e, HostError::CleanupPending) {
                        e
                    } else {
                        HostError::BeforeDispatch(Box::new(e))
                    }
                })?
            }
        };

        let result = worker.exchange(msg_type, payload, deadline);
        match result {
            Ok(reply) => {
                let should_spawn = {
                    let mut workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
                    workers.insert(pool_key.device, worker);
                    let mut running = self
                        .inner
                        .reaper_running
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if *running {
                        false
                    } else {
                        *running = true;
                        true
                    }
                };
                if should_spawn {
                    PoolInner::spawn_reaper(&self.inner);
                }
                Ok(reply)
            }
            Err(err) => {
                // On any timeout, protocol error, or crash: terminate the Job
                // immediately and remove the fence ONLY after exit is confirmed.
                let cleanup = worker.shutdown(false);
                if matches!(cleanup, Err(HostError::CleanupPending)) {
                    Err(HostError::CleanupPending)
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Reclaim all workers idle for at least `idle_timeout`.
    pub fn reclaim_idle(&self) {
        let keys: Vec<PhysicalDeviceKey> = self
            .inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for key in keys {
            let gate = self.gate_for(key);
            let Some(_guard) = gate.try_lock() else {
                continue;
            };
            let evicted = {
                let mut workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
                let should_evict = workers
                    .get(&key)
                    .is_some_and(|w| w.last_used.elapsed() >= self.inner.idle_timeout);
                if should_evict {
                    workers.remove(&key)
                } else {
                    None
                }
            };
            if let Some(worker) = evicted {
                let _ = worker.shutdown(true);
            }
        }
    }

    /// Immediately terminate any persistent worker belonging to `plugin_id`
    /// (called on unplug, grant revocation, or settings page close).
    pub fn evict_plugin(&self, plugin_id: &str) {
        let keys: Vec<PhysicalDeviceKey> = self
            .inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, w)| w.pool_key.plugin_id == plugin_id)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            let gate = self.gate_for(key);
            let _guard = gate.lock_until(Instant::now() + Duration::from_secs(2));
            let evicted = self
                .inner
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(worker) = evicted
                && worker.pool_key.plugin_id == plugin_id
            {
                let _ = worker.shutdown(false);
            }
        }
    }

    /// Immediately terminate any persistent worker bound to `device`
    /// (called on USB unplug event).
    pub fn evict_device(&self, device: PhysicalDeviceKey) {
        let gate = self.gate_for(device);
        let Ok(_guard) = gate.lock_until(Instant::now() + Duration::from_secs(2)) else {
            return;
        };
        let evicted = self
            .inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device);
        if let Some(worker) = evicted {
            let _ = worker.shutdown(false);
        }
    }

    /// Shut down all persistent workers (called on desktop exit).
    pub fn shutdown_all(&self) {
        self.inner.shutdown_all();
    }
}
