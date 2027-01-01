//! Zero-polling Windows foreground observer using `SetWinEventHook` and
//! kernel threadpool waits (`RegisterWaitForSingleObject`) for `ProcessExited`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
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
    process_id: u32,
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

struct LoopState {
    callback: Callback,
    thread_id: Arc<AtomicU32>,
    tracked: HashMap<u32, TrackedProcessWait>,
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

    LOOP_STATE.with(|slot| {
        *slot.borrow_mut() = Some(LoopState {
            callback,
            thread_id: Arc::clone(&shared_thread_id),
            tracked: HashMap::new(),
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
    while !stopped.load(Ordering::Acquire) {
        // SAFETY: reads messages queued for this thread; blocks with zero timers/polling.
        let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        if msg.message == WM_APP_PROCESS_EXIT {
            handle_process_exit(msg.wParam as u32);
            continue;
        }
        #[cfg(test)]
        if msg.message == WM_APP_WATCH_PROCESS {
            track_process_exit(msg.wParam as u32);
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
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
            .map(|state| state.tracked.into_values().collect::<Vec<_>>())
            .unwrap_or_default()
    });
    for wait in pending_waits {
        wait.unregister_and_free();
    }
}

fn track_process_exit(process_id: u32) {
    if process_id == 0 {
        return;
    }
    let thread_id = LOOP_STATE.with(|slot| {
        let borrow = slot.borrow();
        let state = borrow.as_ref()?;
        if state.tracked.contains_key(&process_id) {
            return None;
        }
        if state.thread_id.load(Ordering::Acquire) == 0 {
            return None;
        }
        Some(Arc::clone(&state.thread_id))
    });
    let Some(thread_id) = thread_id else {
        return;
    };

    // SAFETY: least-privilege wait + image-name query rights only.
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

    let context = Box::into_raw(Box::new(ProcessWaitContext {
        thread_id,
        process_id,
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

    let entry = TrackedProcessWait {
        _process: process,
        wait_handle,
        context,
    };
    let rejected = LOOP_STATE.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.tracked.insert(process_id, entry)
        } else {
            Some(entry)
        }
    });
    if let Some(old_entry) = rejected {
        old_entry.unregister_and_free();
    }
}

fn handle_process_exit(process_id: u32) {
    let (entry, callback) = LOOP_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return (None, None);
        };
        let entry = state.tracked.remove(&process_id);
        let callback = entry.as_ref().map(|_| Arc::clone(&state.callback));
        (entry, callback)
    });
    if let Some(entry) = entry {
        // Wait for the one-shot callback to return before releasing context/handle.
        entry.unregister_and_free();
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
    let thread_id = ctx.thread_id.load(Ordering::Acquire);
    if thread_id != 0 {
        // SAFETY: ignoring failure handles queue-full or shutdown races cleanly.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_APP_PROCESS_EXIT, ctx.process_id as usize, 0);
        }
    }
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
}
