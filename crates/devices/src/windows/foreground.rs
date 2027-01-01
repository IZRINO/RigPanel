//! Zero-polling Windows foreground observer using `SetWinEventHook`.

use std::cell::RefCell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{GetLastError, HWND};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW, GetWindowThreadProcessId,
    MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

use crate::foreground::{ForegroundError, ForegroundEvent, process_image_name};

type Callback = Arc<dyn Fn(ForegroundEvent) + Send + Sync + 'static>;

thread_local! {
    static FOREGROUND_CALLBACK: RefCell<Option<Callback>> = const { RefCell::new(None) };
}

pub(crate) struct ForegroundObserver {
    thread_id: u32,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ForegroundObserver {
    pub(crate) fn start(
        on_change: impl Fn(ForegroundEvent) + Send + Sync + 'static,
    ) -> Result<Self, ForegroundError> {
        let callback: Callback = Arc::new(on_change);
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

    FOREGROUND_CALLBACK.with(|slot| {
        *slot.borrow_mut() = Some(callback);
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
        FOREGROUND_CALLBACK.with(|slot| {
            *slot.borrow_mut() = None;
        });
        let _ = ready.send(Err(ForegroundError::Windows {
            operation: "SetWinEventHook",
            code,
        }));
        return;
    }

    // SAFETY: always returns the calling thread's OS ID.
    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Ok(thread_id));

    // Blocking zero-polling message loop until PostThreadMessageW(WM_QUIT).
    while !stopped.load(Ordering::Acquire) {
        // SAFETY: reads messages queued for this thread; blocks with zero timers/polling.
        let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // SAFETY: balances successful SetWinEventHook on the same thread.
    unsafe {
        let _ = UnhookWinEvent(hook);
    }
    FOREGROUND_CALLBACK.with(|slot| {
        *slot.borrow_mut() = None;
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
    let image_path = query_process_image_path(process_id);
    let image_name = image_path.as_deref().and_then(process_image_name);
    let payload = ForegroundEvent {
        process_id,
        image_path,
        image_name,
    };

    FOREGROUND_CALLBACK.with(|slot| {
        if let Some(callback) = slot.borrow().clone() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(payload);
            }));
        }
    });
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
