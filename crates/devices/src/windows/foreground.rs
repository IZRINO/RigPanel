//! Zero-polling Windows foreground observer using `SetWinEventHook` and
//! kernel threadpool waits (`RegisterWaitForSingleObject`) for `ProcessExited`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{FILETIME, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, GetProcessTimes, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, RegisterWaitForSingleObject, UnregisterWaitEx,
    WT_EXECUTEONLYONCE,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW, GetWindowThreadProcessId,
    MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_QUIT,
};

use crate::foreground::{
    ForegroundError, ForegroundEvent, ForegroundNotification, process_image_name,
};

const WM_APP_PROCESS_EXIT: u32 = WM_APP + 1;
#[cfg(test)]
const WM_APP_WATCH_PROCESS: u32 = WM_APP + 2;

type Callback = Arc<dyn Fn(ForegroundNotification) + Send + Sync + 'static>;

/// Heap context shared between the message-loop thread and a one-shot
/// kernel wait callback. Reclaimed strictly after `UnregisterWaitEx(wait, INVALID_HANDLE_VALUE)`
/// guarantees any in-flight callback has exited.
struct ProcessWaitContext {
    thread_id: Arc<AtomicU32>,
    pending_exits: Arc<Mutex<VecDeque<u64>>>,
    token: u64,
}

struct TrackedProcessWait {
    _process: OwnedHandle,
    wait_handle: HANDLE,
    context: *mut ProcessWaitContext,
}

impl TrackedProcessWait {
    fn unregister_and_free(self) {
        // SAFETY: called strictly from the message-loop thread, never from the
        // threadpool callback. Passing INVALID_HANDLE_VALUE waits for any
        // in-flight callback to finish before freeing `self.context` and closing `_process`.
        unsafe {
            let _ = UnregisterWaitEx(self.wait_handle, INVALID_HANDLE_VALUE);
            drop(Box::from_raw(self.context));
        }
    }
}

struct TrackedWaitEntry<W> {
    process_id: u32,
    creation_time: Option<u64>,
    wait: W,
}

/// Token-keyed registry so fast PID reuse can never overwrite or misattribute
/// an earlier process instance's kernel exit wait.
struct TrackedWaitTable<W> {
    next_token: u64,
    entries: HashMap<u64, TrackedWaitEntry<W>>,
}

impl<W> TrackedWaitTable<W> {
    fn new() -> Self {
        Self {
            next_token: 0,
            entries: HashMap::new(),
        }
    }

    fn already_tracking(&self, process_id: u32, creation_time: Option<u64>) -> bool {
        let Some(creation_time) = creation_time else {
            return false;
        };
        self.entries.values().any(|entry| {
            entry.process_id == process_id && entry.creation_time == Some(creation_time)
        })
    }

    fn alloc_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1).max(1);
        self.next_token
    }

    fn insert(
        &mut self,
        token: u64,
        process_id: u32,
        creation_time: Option<u64>,
        wait: W,
    ) -> Option<TrackedWaitEntry<W>> {
        self.entries.insert(
            token,
            TrackedWaitEntry {
                process_id,
                creation_time,
                wait,
            },
        )
    }

    fn remove(&mut self, token: u64) -> Option<TrackedWaitEntry<W>> {
        self.entries.remove(&token)
    }

    fn drain_all(&mut self) -> Vec<TrackedWaitEntry<W>> {
        self.entries.drain().map(|(_, entry)| entry).collect()
    }
}

struct LoopState {
    callback: Callback,
    thread_id: Arc<AtomicU32>,
    pending_exits: Arc<Mutex<VecDeque<u64>>>,
    tracked: TrackedWaitTable<TrackedProcessWait>,
}

thread_local! {
    static LOOP_STATE: RefCell<Option<LoopState>> = const { RefCell::new(None) };
}

pub(crate) struct ForegroundObserver {
    thread_id: u32,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ForegroundObserver {
    pub(crate) fn start(
        on_notification: impl Fn(ForegroundNotification) + Send + Sync + 'static,
    ) -> Result<Self, ForegroundError> {
        let callback: Callback = Arc::new(on_notification);
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, ForegroundError>>(1);
        let worker = thread::Builder::new()
            .name("rigpanel-foreground".into())
            .spawn(move || run_loop(callback, worker_stopped, ready_tx))
            .map_err(|_| ForegroundError::Windows {
                operation: "spawn foreground thread",
                code: 0,
            })?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                stopped,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(ForegroundError::Windows {
                    operation: "foreground observer startup",
                    code: 0,
                })
            }
        }
    }

    #[cfg(test)]
    fn watch_process_for_test(&self, process_id: u32) -> bool {
        // SAFETY: message queue was created before `ready` signaled.
        unsafe {
            PostThreadMessageW(self.thread_id, WM_APP_WATCH_PROCESS, process_id as usize, 0) != 0
        }
    }

    pub(crate) fn stop(&mut self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: `thread_id` had its message queue created before signaling ready.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ForegroundObserver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loop(
    callback: Callback,
    stopped: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Result<u32, ForegroundError>>,
) {
    // Force message queue creation before exposing `thread_id` so stop() cannot race.
    let mut msg = MSG::default();
    // SAFETY: peeks without removing to initialize this thread's Win32 message queue.
    unsafe {
        let _ = PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }

    // SAFETY: always returns the calling thread's OS ID.
    let thread_id = unsafe { GetCurrentThreadId() };
    let shared_thread_id = Arc::new(AtomicU32::new(thread_id));
    let pending_exits = Arc::new(Mutex::new(VecDeque::new()));

    LOOP_STATE.with(|slot| {
        *slot.borrow_mut() = Some(LoopState {
            callback,
            thread_id: Arc::clone(&shared_thread_id),
            pending_exits: Arc::clone(&pending_exits),
            tracked: TrackedWaitTable::new(),
        });
    });

    // SAFETY: out-of-context hook runs strictly on this thread's GetMessageW loop.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            ptr::null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if hook.is_null() {
        // SAFETY: immediately read after failed SetWinEventHook.
        let code = unsafe { GetLastError() };
        shared_thread_id.store(0, Ordering::Release);
        LOOP_STATE.with(|slot| {
            *slot.borrow_mut() = None;
        });
        let _ = ready.send(Err(ForegroundError::Windows {
            operation: "SetWinEventHook",
            code,
        }));
        return;
    }

    let _ = ready.send(Ok(thread_id));

    // Blocking zero-polling message loop until PostThreadMessageW(WM_QUIT).
    // Drain `pending_exits` before blocking and after every wakeup so a
    // queue-full `PostThreadMessageW` failure never loses a signaled token.
    while !stopped.load(Ordering::Acquire) {
        drain_pending_exits();
        // SAFETY: reads messages queued for this thread; blocks with zero timers/polling.
        let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        if msg.message == WM_APP_PROCESS_EXIT {
            drain_pending_exits();
            continue;
        }
        #[cfg(test)]
        if msg.message == WM_APP_WATCH_PROCESS {
            track_process_exit(msg.wParam as u32);
            drain_pending_exits();
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drain_pending_exits();
    }

    // Disallow future callbacks from posting to this thread ID, unhook window
    // events first, then synchronously unregister and free every pending wait.
    shared_thread_id.store(0, Ordering::Release);
    // SAFETY: balances successful SetWinEventHook on the same thread.
    unsafe {
        let _ = UnhookWinEvent(hook);
    }
    let pending_waits = LOOP_STATE.with(|slot| {
        slot.borrow_mut()
            .take()
            .map(|mut state| state.tracked.drain_all())
            .unwrap_or_default()
    });
    for entry in pending_waits {
        entry.wait.unregister_and_free();
    }
}

fn pack_filetime(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn query_process_creation_time(handle: HANDLE) -> Option<u64> {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: `handle` has PROCESS_QUERY_LIMITED_INFORMATION and all output
    // FILETIME pointers are valid and writable on this stack frame.
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    (ok != 0).then(|| pack_filetime(creation))
}

fn enqueue_process_exit<F>(
    thread_id: &AtomicU32,
    pending_exits: &Mutex<VecDeque<u64>>,
    token: u64,
    post_wake: F,
) -> bool
where
    F: FnOnce(u32) -> bool,
{
    let tid = thread_id.load(Ordering::Acquire);
    if tid == 0 {
        return false;
    }
    {
        let mut queue = pending_exits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(token);
    }
    // Keep `token` in `pending_exits` even if `post_wake` fails (e.g. queue full).
    post_wake(tid)
}

fn drain_pending_tokens(pending_exits: &Mutex<VecDeque<u64>>) -> Vec<u64> {
    let mut queue = pending_exits
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.drain(..).collect()
}

fn track_process_exit(process_id: u32) {
    if process_id == 0 {
        return;
    }
    let active = LOOP_STATE.with(|slot| {
        let borrow = slot.borrow();
        let state = borrow.as_ref()?;
        (state.thread_id.load(Ordering::Acquire) != 0).then_some(())
    });
    if active.is_none() {
        return;
    }

    // SAFETY: least-privilege wait + image-name/creation-time query rights only.
    let raw_handle = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            process_id,
        )
    };
    if raw_handle.is_null() {
        return;
    }
    // SAFETY: OpenProcess succeeded and transferred handle ownership.
    let process = unsafe { OwnedHandle::from_raw_handle(raw_handle) };
    let creation_time = query_process_creation_time(process.as_raw_handle());

    let registration = LOOP_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let state = borrow.as_mut()?;
        if state.thread_id.load(Ordering::Acquire) == 0 {
            return None;
        }
        if state.tracked.already_tracking(process_id, creation_time) {
            return None;
        }
        let token = state.tracked.alloc_token();
        Some((
            token,
            Arc::clone(&state.thread_id),
            Arc::clone(&state.pending_exits),
        ))
    });
    let Some((token, thread_id, pending_exits)) = registration else {
        return;
    };

    let context = Box::into_raw(Box::new(ProcessWaitContext {
        thread_id,
        pending_exits,
        token,
    }));
    let mut wait_handle: HANDLE = ptr::null_mut();
    // SAFETY: `process` remains alive inside `TrackedProcessWait` until after
    // `UnregisterWaitEx(wait_handle, INVALID_HANDLE_VALUE)` completes; `context`
    // is leaked only on success and reclaimed after `UnregisterWaitEx`.
    let registered = unsafe {
        RegisterWaitForSingleObject(
            &mut wait_handle,
            process.as_raw_handle(),
            Some(process_exit_wait_callback),
            context.cast(),
            INFINITE,
            WT_EXECUTEONLYONCE,
        )
    };
    if registered == 0 || wait_handle.is_null() {
        // SAFETY: registration failed, so no threadpool callback holds `context`.
        unsafe {
            drop(Box::from_raw(context));
        }
        return;
    }

    let wait = TrackedProcessWait {
        _process: process,
        wait_handle,
        context,
    };
    let rejected = LOOP_STATE.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.tracked.insert(token, process_id, creation_time, wait)
        } else {
            Some(TrackedWaitEntry {
                process_id,
                creation_time,
                wait,
            })
        }
    });
    if let Some(old_entry) = rejected {
        old_entry.wait.unregister_and_free();
    }
}

fn drain_pending_exits() {
    let pending_exits =
        LOOP_STATE.with(|slot| slot.borrow().as_ref().map(|s| Arc::clone(&s.pending_exits)));
    let Some(pending_exits) = pending_exits else {
        return;
    };
    // Drain without holding the Mutex or RefCell borrow across UnregisterWaitEx or callbacks.
    for token in drain_pending_tokens(&pending_exits) {
        handle_process_exit(token);
    }
}

fn handle_process_exit(token: u64) {
    let (entry, callback) = LOOP_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return (None, None);
        };
        let entry = state.tracked.remove(token);
        let callback = entry.as_ref().map(|_| Arc::clone(&state.callback));
        (entry, callback)
    });
    if let Some(entry) = entry {
        let process_id = entry.process_id;
        // Wait for the one-shot callback to return before releasing context/handle.
        entry.wait.unregister_and_free();
        if let Some(callback) = callback {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(ForegroundNotification::ProcessExited { process_id });
            }));
        }
    }
}

unsafe extern "system" fn process_exit_wait_callback(
    context: *mut c_void,
    _timer_or_wait_fired: bool,
) {
    if context.is_null() {
        return;
    }
    // SAFETY: `context` stays valid until `UnregisterWaitEx(wait_handle, INVALID_HANDLE_VALUE)`
    // returns on the message-loop thread after this callback exits.
    let ctx = unsafe { &*context.cast::<ProcessWaitContext>() };
    let _ = enqueue_process_exit(&ctx.thread_id, &ctx.pending_exits, ctx.token, |tid| {
        // SAFETY: wakeup-only message with zero pointer payload; failure leaves
        // `ctx.token` in `ctx.pending_exits` for the message loop to drain.
        unsafe { PostThreadMessageW(tid, WM_APP_PROCESS_EXIT, 0, 0) != 0 }
    });
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND
        || hwnd.is_null()
        || id_object != OBJID_WINDOW
        || id_child != CHILDID_SELF as i32
    {
        return;
    }
    let mut process_id = 0u32;
    // SAFETY: `hwnd` is non-null and `process_id` is writable.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, &mut process_id);
    }
    if process_id == 0 {
        return;
    }
    // Register kernel exit wait before emitting focus change so ProcessExited
    // cannot be missed and always arrives strictly after FocusChanged.
    track_process_exit(process_id);
    let image_path = query_process_image_path(process_id);
    let image_name = image_path.as_deref().and_then(process_image_name);
    let payload = ForegroundNotification::FocusChanged(ForegroundEvent {
        process_id,
        image_path,
        image_name,
    });

    let callback = LOOP_STATE.with(|slot| slot.borrow().as_ref().map(|s| Arc::clone(&s.callback)));
    if let Some(callback) = callback {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            callback(payload);
        }));
    }
}

fn query_process_image_path(process_id: u32) -> Option<PathBuf> {
    // SAFETY: requests least-privilege query access only (no memory or handle duplication rights).
    let raw_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if raw_handle.is_null() {
        return None;
    }
    // SAFETY: OpenProcess succeeded and transferred handle ownership.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw_handle) };
    let mut buf = vec![0u16; 512];
    for _ in 0..3 {
        let mut len = buf.len() as u32;
        // SAFETY: buffer capacity matches `len`.
        let ok = unsafe {
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len)
        };
        if ok != 0 {
            let slice = &buf[..len as usize];
            return String::from_utf16(slice).ok().map(PathBuf::from);
        }
        if buf.len() >= 32_768 {
            break;
        }
        buf.resize((buf.len() * 2).min(32_768), 0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn emits_process_exited_via_kernel_wait_for_short_lived_child() {
        let (tx, rx) = mpsc::sync_channel::<ForegroundNotification>(4);
        let mut observer = ForegroundObserver::start(move |note| {
            let _ = tx.try_send(note);
        })
        .expect("foreground observer should start");

        let mut child = Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived cmd.exe");
        let pid = child.id();
        assert!(observer.watch_process_for_test(pid));

        let status = child.wait().expect("wait for cmd.exe");
        assert!(status.success());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut saw_exit = false;
        while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(remaining) {
                Ok(ForegroundNotification::ProcessExited { process_id }) if process_id == pid => {
                    saw_exit = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        observer.stop();
        assert!(saw_exit, "expected kernel-wait ProcessExited for pid {pid}");
    }

    #[test]
    fn stop_unregisters_pending_process_wait_without_hanging() {
        let mut observer = ForegroundObserver::start(|_| {}).expect("observer should start");
        let mut child = Command::new("cmd.exe")
            .args(["/C", "findstr", "^"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn long-lived cmd.exe");
        let pid = child.id();
        assert!(observer.watch_process_for_test(pid));

        // Let the message loop dequeue WM_APP_WATCH_PROCESS and register the wait.
        thread::sleep(Duration::from_millis(50));
        let stop_started = std::time::Instant::now();
        observer.stop();
        assert!(
            stop_started.elapsed() < Duration::from_secs(2),
            "stop() hung waiting on an active process wait handle"
        );

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn tokens_are_unique_and_reused_pid_never_overwrites_existing_wait() {
        let mut table: TrackedWaitTable<&'static str> = TrackedWaitTable::new();
        assert!(!table.already_tracking(4242, Some(100)));

        let t1 = table.alloc_token();
        assert!(table.insert(t1, 4242, Some(100), "old-instance").is_none());
        assert!(table.already_tracking(4242, Some(100)));

        // Fast PID reuse: same PID with a newer creation time gets a distinct token.
        assert!(!table.already_tracking(4242, Some(200)));
        let t2 = table.alloc_token();
        assert_ne!(t1, t2);
        assert!(table.insert(t2, 4242, Some(200), "new-instance").is_none());

        // Unknown creation time must never collide with or overwrite an existing entry.
        assert!(!table.already_tracking(4242, None));
        let t3 = table.alloc_token();
        assert_ne!(t3, t1);
        assert_ne!(t3, t2);
        assert!(table.insert(t3, 4242, None, "unknown-time").is_none());

        // Removing the older token leaves the reused-PID entries intact.
        let removed_old = table.remove(t1).expect("old token should exist");
        assert_eq!(removed_old.process_id, 4242);
        assert_eq!(removed_old.wait, "old-instance");
        assert!(table.remove(t1).is_none());
        assert!(table.already_tracking(4242, Some(200)));

        let remaining = table.drain_all();
        assert_eq!(remaining.len(), 2);
    }

    #[test]
    fn pending_exit_queue_retains_tokens_on_post_failure_and_drains_cleanly() {
        let thread_id = AtomicU32::new(77);
        let pending_exits = Mutex::new(VecDeque::new());
        let mut table: TrackedWaitTable<u32> = TrackedWaitTable::new();

        let t1 = table.alloc_token();
        let t2 = table.alloc_token();
        assert!(table.insert(t1, 1001, Some(10), 1).is_none());
        assert!(table.insert(t2, 1001, Some(20), 2).is_none());

        // Simulate queue-full PostThreadMessageW failures: tokens stay queued.
        assert!(!enqueue_process_exit(
            &thread_id,
            &pending_exits,
            t1,
            |_| false
        ));
        assert!(!enqueue_process_exit(
            &thread_id,
            &pending_exits,
            t2,
            |_| false
        ));
        // Duplicate wakeup for t1 and a stale unknown token are harmless on drain.
        assert!(!enqueue_process_exit(
            &thread_id,
            &pending_exits,
            t1,
            |_| false
        ));
        assert!(enqueue_process_exit(
            &thread_id,
            &pending_exits,
            999,
            |_| true
        ));

        // Shutdown clears thread_id, so late callbacks stop enqueueing.
        thread_id.store(0, Ordering::Release);
        assert!(!enqueue_process_exit(
            &thread_id,
            &pending_exits,
            888,
            |_| true
        ));

        let drained = drain_pending_tokens(&pending_exits);
        assert_eq!(drained, vec![t1, t2, t1, 999]);
        assert!(drain_pending_tokens(&pending_exits).is_empty());

        let mut removed = Vec::new();
        for token in drained {
            if let Some(entry) = table.remove(token) {
                removed.push((token, entry.process_id, entry.wait));
            }
        }
        assert_eq!(removed, vec![(t1, 1001, 1), (t2, 1001, 2)]);
        assert!(table.drain_all().is_empty());
    }

    #[test]
    fn packs_filetime_and_queries_current_process_creation_time() {
        let packed = pack_filetime(FILETIME {
            dwLowDateTime: 0x89ab_cdef,
            dwHighDateTime: 0x0123_4567,
        });
        assert_eq!(packed, 0x0123_4567_89ab_cdef);

        // SAFETY: least-privilege query on our own process handle.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, std::process::id()) };
        assert!(!raw.is_null());
        // SAFETY: OpenProcess succeeded and transferred ownership.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let creation = query_process_creation_time(handle.as_raw_handle());
        assert!(
            creation.is_some_and(|t| t > 0),
            "expected non-zero GetProcessTimes creation time, got {creation:?}"
        );
    }
}
