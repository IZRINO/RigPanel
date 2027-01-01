//! Read-only Windows Raw Input (`RIDEV_INPUTSINK`) observer on a hidden message window.
//!
//! Strictly passive: never registers `RIDEV_NOLEGACY`, `RIDEV_CAPTUREMOUSE`, or
//! `RIDEV_EXCLUDE`, and never modifies or suppresses standard input routing.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME, RIM_TYPEKEYBOARD,
    RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GIDC_ARRIVAL,
    GIDC_REMOVAL, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HWND_MESSAGE, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, RI_KEY_BREAK, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, UnregisterClassW, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_NCCREATE,
    WM_NCDESTROY, WM_QUIT, WNDCLASSW,
};

use crate::raw_input::{
    RawDeviceKey, RawInputError, RawInputEvent, RawInputState, decode_raw_mouse_buttons,
    hash_device_path, parse_usb_id_from_device_path, scancode_to_hid_usage,
};

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;
const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;
const MAX_DEVICE_NAME_CHARS: usize = 2048;

type Callback = Arc<dyn Fn(RawInputEvent) + Send + Sync + 'static>;

struct WindowState {
    callback: Callback,
    devices: BTreeMap<u64, RawDeviceKey>,
    scratch: Vec<u8>,
}

pub(crate) struct RawInputObserver {
    thread_id: u32,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl RawInputObserver {
    pub(crate) fn start(
        on_event: impl Fn(RawInputEvent) + Send + Sync + 'static,
    ) -> Result<Self, RawInputError> {
        let callback: Callback = Arc::new(on_event);
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, RawInputError>>(1);
        let worker = thread::Builder::new()
            .name("rigpanel-raw-input".into())
            .spawn(move || run_loop(callback, worker_stopped, ready_tx))
            .map_err(|_| RawInputError::Windows {
                operation: "spawn raw input thread",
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
                Err(RawInputError::Windows {
                    operation: "raw input observer startup",
                    code: 0,
                })
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: message queue exists before `thread_id` is sent to caller.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for RawInputObserver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loop(
    callback: Callback,
    stopped: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Result<u32, RawInputError>>,
) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let mut msg = MSG::default();
    // SAFETY: ensures message queue exists before signaling ready.
    unsafe {
        let _ = PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let class_name = format!("RigPanelRawInput_{}_{}\0", std::process::id(), id);
    let class: Vec<u16> = class_name.encode_utf16().collect();
    // SAFETY: null requests the current executable module handle.
    let module = unsafe { GetModuleHandleW(ptr::null()) };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(raw_input_wnd_proc),
        hInstance: module,
        lpszClassName: class.as_ptr(),
        ..Default::default()
    };
    // SAFETY: `class` is NUL-terminated and live for this call.
    if unsafe { RegisterClassW(&wc) } == 0 {
        let code = unsafe { GetLastError() };
        let _ = ready.send(Err(RawInputError::Windows {
            operation: "RegisterClassW",
            code,
        }));
        return;
    }

    let state = Box::new(WindowState {
        callback,
        devices: BTreeMap::new(),
        scratch: vec![0u8; 256],
    });
    // SAFETY: hidden message-only window owned exclusively by this thread;
    // `state` stays boxed at a stable address until DestroyWindow returns.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            module,
            (&raw const *state).cast(),
        )
    };
    if hwnd.is_null() {
        let code = unsafe { GetLastError() };
        unsafe { UnregisterClassW(class.as_ptr(), module) };
        let _ = ready.send(Err(RawInputError::Windows {
            operation: "CreateWindowExW",
            code,
        }));
        return;
    }

    let devices = [
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            hwndTarget: hwnd,
        },
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_KEYBOARD,
            dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            hwndTarget: hwnd,
        },
    ];
    // SAFETY: registers passive read-only background sinks; never suppresses input.
    if unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        )
    } == 0
    {
        let code = unsafe { GetLastError() };
        unsafe {
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), module);
        }
        let _ = ready.send(Err(RawInputError::Windows {
            operation: "RegisterRawInputDevices",
            code,
        }));
        return;
    }

    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Ok(thread_id));

    while !stopped.load(Ordering::Acquire) {
        // SAFETY: blocking wait on this thread's message queue (zero polling).
        let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let remove = [
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: ptr::null_mut(),
        },
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_KEYBOARD,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: ptr::null_mut(),
        },
    ];
    // SAFETY: unregisters sinks before destroying the target window.
    unsafe {
        let _ = RegisterRawInputDevices(
            remove.as_ptr(),
            remove.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        );
        DestroyWindow(hwnd);
        UnregisterClassW(class.as_ptr(), module);
    }
    drop(state);
}

unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let creation = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, creation.lpCreateParams as isize) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState };
    match (message, unsafe { ptr.as_mut() }) {
        (WM_INPUT_DEVICE_CHANGE, Some(state)) => {
            if wparam as u32 == GIDC_REMOVAL || wparam as u32 == GIDC_ARRIVAL {
                state.devices.remove(&(lparam as usize as u64));
            }
            return 0;
        }
        (WM_INPUT, Some(state)) => {
            handle_raw_input(state, lparam as *mut c_void as HRAWINPUT);
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }
        (WM_NCDESTROY, _) => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn handle_raw_input(state: &mut WindowState, handle: HRAWINPUT) {
    let mut size = 0u32;
    let header_size = size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: null buffer queries the required byte length for this packet.
    let status =
        unsafe { GetRawInputData(handle, RID_INPUT, ptr::null_mut(), &mut size, header_size) };
    if status == u32::MAX || size < header_size || size > 64 * 1024 {
        return;
    }
    if state.scratch.len() < size as usize {
        state.scratch.resize(size as usize, 0);
    }
    // SAFETY: buffer holds at least `size` bytes.
    let copied = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            state.scratch.as_mut_ptr().cast(),
            &mut size,
            header_size,
        )
    };
    if copied == u32::MAX || copied < header_size {
        return;
    }
    // SAFETY: copy unaligned RAWINPUT header and matching union payload safely.
    let raw = unsafe { ptr::read_unaligned(state.scratch.as_ptr().cast::<RAWINPUT>()) };
    let device = resolve_device_key(state, raw.header.hDevice);

    match raw.header.dwType {
        RIM_TYPEKEYBOARD => {
            // SAFETY: union arm matches `dwType == RIM_TYPEKEYBOARD`.
            let keyboard = unsafe { raw.data.keyboard };
            if let Some((hid_usage, canonical_name)) =
                scancode_to_hid_usage(keyboard.MakeCode, keyboard.Flags)
            {
                let input_state = if (u32::from(keyboard.Flags) & RI_KEY_BREAK) != 0 {
                    RawInputState::Released
                } else {
                    RawInputState::Pressed
                };
                emit(
                    &state.callback,
                    RawInputEvent {
                        device,
                        hid_usage,
                        canonical_name,
                        state: input_state,
                    },
                );
            }
        }
        RIM_TYPEMOUSE => {
            // SAFETY: union arm matches `dwType == RIM_TYPEMOUSE`.
            let mouse = unsafe { raw.data.mouse };
            // SAFETY: button flags/data share the standard union arm of RAWMOUSE.
            let buttons = unsafe { mouse.Anonymous.Anonymous };
            for (hid_usage, canonical_name, input_state) in
                decode_raw_mouse_buttons(buttons.usButtonFlags, buttons.usButtonData)
            {
                emit(
                    &state.callback,
                    RawInputEvent {
                        device,
                        hid_usage,
                        canonical_name,
                        state: input_state,
                    },
                );
            }
        }
        _ => {}
    }
}

fn emit(callback: &Callback, event: RawInputEvent) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        callback(event);
    }));
}

fn resolve_device_key(state: &mut WindowState, device_handle: HANDLE) -> RawDeviceKey {
    let handle_id = device_handle as usize as u64;
    if handle_id == 0 {
        return RawDeviceKey {
            usb: None,
            device_handle: 0,
            path_hash: 0,
        };
    }
    if let Some(&cached) = state.devices.get(&handle_id) {
        return cached;
    }
    let path = query_device_path(device_handle);
    let key = match path.as_deref() {
        Some(path) => RawDeviceKey {
            usb: parse_usb_id_from_device_path(path),
            device_handle: handle_id,
            path_hash: hash_device_path(path),
        },
        None => RawDeviceKey {
            usb: None,
            device_handle: handle_id,
            path_hash: 0,
        },
    };
    state.devices.insert(handle_id, key);
    key
}

fn query_device_path(device_handle: HANDLE) -> Option<String> {
    let mut chars = 0u32;
    // SAFETY: queries character length of the Raw Input device interface name.
    let status = unsafe {
        GetRawInputDeviceInfoW(device_handle, RIDI_DEVICENAME, ptr::null_mut(), &mut chars)
    };
    if status == u32::MAX || chars == 0 || chars as usize > MAX_DEVICE_NAME_CHARS {
        return None;
    }
    let mut buf = vec![0u16; chars as usize];
    // SAFETY: buffer holds `chars` UTF-16 code units.
    let copied = unsafe {
        GetRawInputDeviceInfoW(
            device_handle,
            RIDI_DEVICENAME,
            buf.as_mut_ptr().cast(),
            &mut chars,
        )
    };
    if copied == u32::MAX || copied == 0 {
        return None;
    }
    let len = buf
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or(copied as usize);
    String::from_utf16(&buf[..len]).ok()
}
