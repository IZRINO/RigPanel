//! Read-only MTA UI Automation observer thread for Windows 11 XAML taskbar bounds
//! and Explorer `Advanced` registry policy watching (`TaskbarAl`, `TaskbarDa`).
//!
//! Privacy contract: reads **ONLY** `UIA_BoundingRectanglePropertyId` and
//! `UIA_ClassNamePropertyId` via `CacheRequest` (`CachedBoundingRectangle` /
//! `CachedClassName`). NEVER reads `Name`, window titles, or process paths.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE, REG_NOTIFY_CHANGE_LAST_SET,
    RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, TreeScope_Descendants,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
};
use windows::core::{Interface, w};

use crate::taskbar_battery::layout::LabeledRect;
use crate::taskbar_battery::model::Rect;

const UIA_TIMEOUT_MS: u32 = 1_000;
const UIA_POLL_INTERVAL_MS: u32 = 2_000;

/// Latest read-only snapshot captured by the MTA UIA observer thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiaSnapshot {
    pub aligned_center: bool,
    pub widgets_enabled: bool,
    pub elements: Vec<LabeledRect>,
}

/// Manages the dedicated read-only MTA UIA + registry-watch background thread.
pub struct UiaObserver {
    stop_event: usize,
    wake_event: usize,
    paused: Arc<AtomicBool>,
    target_hwnd: Arc<Mutex<isize>>,
    snapshot: Arc<Mutex<UiaSnapshot>>,
    thread: Option<JoinHandle<()>>,
}

impl UiaObserver {
    /// Spawns the MTA UIA observer thread and invokes `on_update` when geometry or settings change.
    pub fn spawn(on_update: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let stop = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| format!("UIA CreateEventW(stop) failed: {e}"))?;
        let wake = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
            let _ = unsafe { CloseHandle(stop) };
            format!("UIA CreateEventW(wake) failed: {e}")
        })?;

        let paused = Arc::new(AtomicBool::new(false));
        let target_hwnd = Arc::new(Mutex::new(0isize));
        let snapshot = Arc::new(Mutex::new(read_explorer_advanced_defaults()));

        let stop_raw = stop.0 as usize;
        let wake_raw = wake.0 as usize;
        let paused_bg = Arc::clone(&paused);
        let target_bg = Arc::clone(&target_hwnd);
        let snapshot_bg = Arc::clone(&snapshot);
        let on_update = Arc::new(on_update);

        let thread = thread::Builder::new()
            .name("rigpanel-taskbar-uia".to_string())
            .spawn(move || {
                run_uia_loop(
                    HANDLE(stop_raw as *mut core::ffi::c_void),
                    HANDLE(wake_raw as *mut core::ffi::c_void),
                    paused_bg,
                    target_bg,
                    snapshot_bg,
                    on_update,
                );
            })
            .map_err(|e| {
                let _ = unsafe { CloseHandle(stop) };
                let _ = unsafe { CloseHandle(wake) };
                format!("UIA thread spawn failed: {e}")
            })?;

        Ok(Self {
            stop_event: stop_raw,
            wake_event: wake_raw,
            paused,
            target_hwnd,
            snapshot,
            thread: Some(thread),
        })
    }

    pub fn set_target_hwnd(&self, hwnd: HWND) {
        if let Ok(mut guard) = self.target_hwnd.lock() {
            *guard = hwnd.0 as isize;
        }
        unsafe {
            let _ = SetEvent(HANDLE(self.wake_event as *mut core::ffi::c_void));
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let prev = self.paused.swap(paused, Ordering::AcqRel);
        if prev && !paused {
            unsafe {
                let _ = SetEvent(HANDLE(self.wake_event as *mut core::ffi::c_void));
            }
        }
    }

    pub fn snapshot(&self) -> UiaSnapshot {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn shutdown(&mut self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.stop_event as *mut core::ffi::c_void));
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        unsafe {
            let _ = CloseHandle(HANDLE(self.stop_event as *mut core::ffi::c_void));
            let _ = CloseHandle(HANDLE(self.wake_event as *mut core::ffi::c_void));
        }
    }
}

impl Drop for UiaObserver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Reads `TaskbarAl` (1=center default on Win11, 0=left) and `TaskbarDa` (widgets).
fn read_explorer_advanced_defaults() -> UiaSnapshot {
    let aligned_center = read_hkcu_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
        w!("TaskbarAl"),
    )
    .map(|v| v != 0)
    .unwrap_or(true);
    let widgets_enabled = read_hkcu_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
        w!("TaskbarDa"),
    )
    .map(|v| v != 0)
    .unwrap_or(false);
    UiaSnapshot {
        aligned_center,
        widgets_enabled,
        elements: Vec::new(),
    }
}

fn read_hkcu_dword(subkey: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (err.0 == 0).then_some(data)
}

fn run_uia_loop(
    stop: HANDLE,
    wake: HANDLE,
    paused: Arc<AtomicBool>,
    target_hwnd: Arc<Mutex<isize>>,
    snapshot: Arc<Mutex<UiaSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let com_initialized = hr.is_ok();

    let automation: Option<IUIAutomation> = if com_initialized {
        let obj: Result<IUIAutomation, _> =
            unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) };
        obj.ok().inspect(|uia| {
            if let Ok(uia2) = uia.cast::<IUIAutomation2>() {
                unsafe {
                    let _ = uia2.SetConnectionTimeout(UIA_TIMEOUT_MS);
                    let _ = uia2.SetTransactionTimeout(UIA_TIMEOUT_MS);
                }
            }
        })
    } else {
        None
    };

    // Open Explorer\Advanced for asynchronous registry change notifications.
    let mut adv_key = HKEY::default();
    let reg_event = unsafe { CreateEventW(None, false, false, None) }.ok();
    let reg_opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            None,
            KEY_NOTIFY | KEY_QUERY_VALUE,
            &mut adv_key,
        )
        .0 == 0
    };
    if reg_opened && let Some(ev) = reg_event {
        let _ = unsafe {
            RegNotifyChangeKeyValue(adv_key, false, REG_NOTIFY_CHANGE_LAST_SET, Some(ev), true)
        };
    }

    loop {
        if !paused.load(Ordering::Acquire) {
            let prefs = read_explorer_advanced_defaults();
            let hwnd_raw = target_hwnd.lock().map(|g| *g).unwrap_or(0);
            let elements = if hwnd_raw != 0 {
                if let Some(uia) = &automation {
                    probe_taskbar_elements(uia, HWND(hwnd_raw as *mut core::ffi::c_void))
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            let next = UiaSnapshot {
                aligned_center: prefs.aligned_center,
                widgets_enabled: prefs.widgets_enabled,
                elements,
            };
            let changed = if let Ok(mut guard) = snapshot.lock() {
                if *guard != next {
                    *guard = next;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                on_update();
            }
        }

        let mut handles = vec![stop, wake];
        if let Some(ev) = reg_event {
            handles.push(ev);
        }
        let wait_ms = if paused.load(Ordering::Acquire) {
            windows::Win32::System::Threading::INFINITE
        } else {
            UIA_POLL_INTERVAL_MS
        };
        let res = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
        if res == WAIT_OBJECT_0 {
            break;
        }
        if let Some(ev) = reg_event
            && res.0 == WAIT_OBJECT_0.0 + 2
            && reg_opened
        {
            let _ = unsafe {
                RegNotifyChangeKeyValue(adv_key, false, REG_NOTIFY_CHANGE_LAST_SET, Some(ev), true)
            };
        }
    }

    if reg_opened {
        unsafe {
            let _ = RegCloseKey(adv_key);
        }
    }
    if let Some(ev) = reg_event {
        unsafe {
            let _ = CloseHandle(ev);
        }
    }
    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
}

/// Strictly queries ONLY `UIA_BoundingRectanglePropertyId` and `UIA_ClassNamePropertyId`.
fn probe_taskbar_elements(uia: &IUIAutomation, hwnd: HWND) -> Vec<LabeledRect> {
    let Ok(root) = (unsafe { uia.ElementFromHandle(hwnd) }) else {
        return Vec::new();
    };
    let Ok(cache_req) = (unsafe { uia.CreateCacheRequest() }) else {
        return Vec::new();
    };
    let Ok(raw_cond) = (unsafe { uia.RawViewCondition() }) else {
        return Vec::new();
    };
    unsafe {
        if cache_req
            .AddProperty(UIA_BoundingRectanglePropertyId)
            .is_err()
        {
            return Vec::new();
        }
        if cache_req.AddProperty(UIA_ClassNamePropertyId).is_err() {
            return Vec::new();
        }
        let _ = cache_req.SetTreeFilter(&raw_cond);
        let _ = cache_req.SetTreeScope(TreeScope_Descendants);
    }
    let Ok(array) =
        (unsafe { root.FindAllBuildCache(TreeScope_Descendants, &raw_cond, &cache_req) })
    else {
        return Vec::new();
    };
    let len = unsafe { array.Length() }.unwrap_or(0).clamp(0, 256);
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let Ok(el) = (unsafe { array.GetElement(i) }) else {
            continue;
        };
        let Ok(cls_bstr) = (unsafe { el.CachedClassName() }) else {
            continue;
        };
        let Ok(r) = (unsafe { el.CachedBoundingRectangle() }) else {
            continue;
        };
        let rect = Rect::new(r.left, r.top, r.right, r.bottom);
        if rect.is_valid() {
            out.push(LabeledRect::new(cls_bstr.to_string(), rect));
        }
    }
    out
}
