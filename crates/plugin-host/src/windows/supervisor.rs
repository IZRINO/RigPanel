//! Pluggable Windows worker supervisor supporting `RGP0`, `RGP2`, and on-demand
//! persistent `RGP3` workers with strict single-plugin-per-process Job isolation,
//! per-`PhysicalDeviceKey` write serialization, idle reclamation, and pre-dispatch
//! `WorkerFence` persistence (0 extra `FlushFileBuffers` in steady state).

use super::{
    pipe::{ManualEvent, OverlappedPipe},
    single_worker_job,
    worker_fence::WorkerFence,
};
use crate::{
    DeviceWorkerKey, ExternalTarget, HostError, MAX_REPLY_BYTES,
    rgp3::{
        RGP3_ERR_INVALID_REQUEST, RGP3_ERR_OPERATION_FAILED, RGP3_ERR_RESPONSE_TOO_LARGE,
        ReportPushFrame, Rgp3Header, Rgp3MsgType, WORKER_PIPE_ARG,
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
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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

/// Non-blocking callback invoked on the pipe reader thread when an unsolicited
/// `Rgp3MsgType::ReportPush` frame arrives from a live persistent worker.
pub type ReportPushHandler = Arc<dyn Fn(ReportPushFrame) + Send + Sync>;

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

struct ReplyInbox {
    replies: BTreeMap<u32, Result<(Rgp3Header, Vec<u8>), HostError>>,
    closed: Option<HostError>,
}

struct WorkerReader {
    stop: Arc<ManualEvent>,
    alive: Arc<AtomicBool>,
    inbox: Arc<(Mutex<ReplyInbox>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl WorkerReader {
    fn start(
        pipe: Arc<OverlappedPipe>,
        child_raw: usize,
        push_handler: Option<ReportPushHandler>,
    ) -> Result<Self, HostError> {
        let stop = Arc::new(ManualEvent::new()?);
        let alive = Arc::new(AtomicBool::new(true));
        let inbox = Arc::new((
            Mutex::new(ReplyInbox {
                replies: BTreeMap::new(),
                closed: None,
            }),
            Condvar::new(),
        ));
        let stop_bg = Arc::clone(&stop);
        let alive_bg = Arc::clone(&alive);
        let inbox_bg = Arc::clone(&inbox);
        let thread = thread::Builder::new()
            .name("rigpanel-rgp3-reader".into())
            .spawn(move || {
                let child_handle = child_raw as windows_sys::Win32::Foundation::HANDLE;
                loop {
                    let frame = pipe.recv_frame_cancellable(
                        MAX_REPLY_BYTES,
                        HostError::ResponseTooLarge,
                        Some(child_handle),
                        Some(stop_bg.raw()),
                        None,
                    );
                    let (hdr, payload) = match frame {
                        Ok(pair) => pair,
                        Err(err) => {
                            let (lock, cv) = &*inbox_bg;
                            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                            state.closed = Some(err);
                            cv.notify_all();
                            break;
                        }
                    };
                    if hdr.msg_type == Rgp3MsgType::ReportPush {
                        if alive_bg.load(Ordering::Acquire)
                            && let Some(handler) = &push_handler
                            && let Ok(push) = serde_json::from_slice::<ReportPushFrame>(&payload)
                        {
                            handler(push);
                        }
                        continue;
                    }
                    let (lock, cv) = &*inbox_bg;
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    state.replies.insert(hdr.seq_id, Ok((hdr, payload)));
                    cv.notify_all();
                }
            })
            .map_err(HostError::Io)?;
        Ok(Self {
            stop,
            alive,
            inbox,
            thread: Some(thread),
        })
    }

    fn wait_reply(
        &self,
        seq_id: u32,
        deadline: Instant,
    ) -> Result<(Rgp3Header, Vec<u8>), HostError> {
        let (lock, cv) = &*self.inbox;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(reply) = state.replies.remove(&seq_id) {
                return reply;
            }
            if let Some(err) = &state.closed {
                return Err(clone_host_error(err));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HostError::TimedOut);
            }
            let (guard, wait) = cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
            if wait.timed_out() && !state.replies.contains_key(&seq_id) && state.closed.is_none() {
                return Err(HostError::TimedOut);
            }
        }
    }

    fn stop_and_join(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.stop.signal();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkerReader {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn clone_host_error(err: &HostError) -> HostError {
    match err {
        HostError::UnsupportedPlatform => HostError::UnsupportedPlatform,
        HostError::Io(e) => HostError::Io(std::io::Error::new(e.kind(), e.to_string())),
        HostError::Exited(code) => HostError::Exited(*code),
        HostError::TimedOut => HostError::TimedOut,
        HostError::Cancelled => HostError::Cancelled,
        HostError::InvalidResponse => HostError::InvalidResponse,
        HostError::RequestTooLarge => HostError::RequestTooLarge,
        HostError::ResponseTooLarge => HostError::ResponseTooLarge,
        HostError::OperationFailed => HostError::OperationFailed,
        HostError::CleanupPending => HostError::CleanupPending,
        HostError::BeforeDispatch(inner) => {
            HostError::BeforeDispatch(Box::new(clone_host_error(inner)))
        }
    }
}

struct PersistentWorker {
    pool_key: WorkerPoolKey,
    locks_directory: PathBuf,
    job: OwnedHandle,
    child: Child,
    fence: WorkerFence,
    pipe: Arc<OverlappedPipe>,
    reader: Option<WorkerReader>,
    next_seq: u32,
    last_used: Instant,
}

impl PersistentWorker {
    fn spawn(
        pool_key: WorkerPoolKey,
        locks_directory: PathBuf,
        executable: &Path,
        push_handler: Option<ReportPushHandler>,
        deadline: Instant,
    ) -> Result<Self, HostError> {
        let device_key =
            DeviceWorkerKey::new(pool_key.device.vid, pool_key.device.pid, &locks_directory);
        let fence = WorkerFence::acquire(device_key)?;
        let job = single_worker_job(Some(device_key))?;
        let pipe = Arc::new(OverlappedPipe::create_server()?);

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
            let reader = WorkerReader::start(
                Arc::clone(&pipe),
                child.as_raw_handle() as usize,
                push_handler,
            )?;
            // Handshake verifies worker Job limits before sending any plugin request.
            pipe.send_request(
                Rgp3MsgType::Hello,
                1,
                &[],
                Some(child.as_raw_handle()),
                deadline,
            )?;
            let (hdr, payload) = reader.wait_reply(1, deadline)?;
            if hdr.msg_type != Rgp3MsgType::Hello || !payload.is_empty() {
                return Err(HostError::InvalidResponse);
            }
            Ok(reader)
        })();

        let reader = match setup {
            Ok(reader) => reader,
            Err(err) => {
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
        };

        Ok(Self {
            pool_key,
            locks_directory,
            job,
            child,
            fence,
            pipe,
            reader: Some(reader),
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
        let reader = self.reader.as_ref().ok_or(HostError::Exited(None))?;
        let (hdr, reply) = reader.wait_reply(seq_id, deadline)?;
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
        // Immediately stop forwarding unsolicited ReportPush frames once eviction starts.
        if let Some(reader) = &self.reader {
            reader.alive.store(false, Ordering::Release);
        }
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
                if let Some(mut reader) = self.reader.take() {
                    reader.stop_and_join();
                }
                self.fence.clear_after_exit();
                return Ok(());
            }
        }
        // SAFETY: host exclusively owns this Job Object and child.
        terminate_and_wait(&self.job, &mut self.child);
        if let Some(mut reader) = self.reader.take() {
            reader.stop_and_join();
        }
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
    push_handler: Option<ReportPushHandler>,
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
                push_handler: None,
                gates: Mutex::new(BTreeMap::new()),
                workers: Mutex::new(BTreeMap::new()),
                reaper_running: Mutex::new(false),
                reaper_wake: Arc::new((Mutex::new(false), Condvar::new())),
            }),
        }
    }

    /// Register a non-blocking handler for unsolicited `ReportPush` frames.
    pub fn with_report_push_handler(mut self, handler: ReportPushHandler) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.push_handler = Some(handler);
        }
        self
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

    /// Execute one read-only `ProbeSubDevices` transaction on the persistent `RGP3` worker.
    pub fn probe_sub_devices_rgp3(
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
            Rgp3MsgType::ProbeSubDevices,
            &payload,
            timeout,
        )
    }

    /// Subscribe the persistent `RGP3` worker's Overlapped Interrupt-IN pump
    /// to one declared `event_push` collection alias.
    pub fn subscribe_reports_rgp3(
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
            Rgp3MsgType::SubscribeReports,
            &payload,
            timeout,
        )
    }

    /// Return the active `PhysicalDeviceKey` currently hosting a persistent worker
    /// for `(plugin_id, content_sha256)`, if any.
    pub fn active_worker_device_for(
        &self,
        plugin_id: &str,
        content_sha256: &str,
    ) -> Option<PhysicalDeviceKey> {
        let workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers
            .iter()
            .find(|(_, w)| {
                w.pool_key.plugin_id == plugin_id && w.pool_key.content_sha256 == content_sha256
            })
            .map(|(k, _)| *k)
    }

    /// Stop and join the persistent `RGP3` worker's Interrupt-IN pump for `alias`.
    /// Non-spawning fast path: returns `Ok` immediately if no live matching worker exists.
    pub fn unsubscribe_reports_rgp3(
        &self,
        pool_key: WorkerPoolKey,
        locks_directory: &Path,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        let deadline = Instant::now() + timeout;
        let has_live = {
            let workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
            workers
                .get(&pool_key.device)
                .is_some_and(|w| w.pool_key == pool_key && w.locks_directory == locks_directory)
        };
        if !has_live {
            return Ok(r#"{"unsubscribed":true}"#.to_owned());
        }
        let gate = self.gate_for(pool_key.device);
        let _guard = gate
            .lock_until(deadline)
            .map_err(|e| HostError::BeforeDispatch(Box::new(e)))?;
        let existing = self
            .inner
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pool_key.device);
        let Some(mut worker) = existing else {
            return Ok(r#"{"unsubscribed":true}"#.to_owned());
        };
        if worker.pool_key != pool_key || worker.locks_directory != locks_directory {
            self.inner
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pool_key.device, worker);
            return Ok(r#"{"unsubscribed":true}"#.to_owned());
        }
        if !worker.is_alive() {
            let _ = worker.shutdown(false);
            return Ok(r#"{"unsubscribed":true}"#.to_owned());
        }
        let target = ExternalTarget::new(&pool_key.plugin_id, &pool_key.content_sha256)?;
        let payload = target.encode(body)?;
        match worker.exchange(Rgp3MsgType::UnsubscribeReports, &payload, deadline) {
            Ok(reply) => {
                self.inner
                    .workers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pool_key.device, worker);
                Ok(reply)
            }
            Err(err) => {
                let cleanup = worker.shutdown(false);
                if matches!(cleanup, Err(HostError::CleanupPending)) {
                    Err(HostError::CleanupPending)
                } else {
                    Err(err)
                }
            }
        }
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
                        self.inner.push_handler.clone(),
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
                    self.inner.push_handler.clone(),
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
                    self.inner.push_handler.clone(),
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
