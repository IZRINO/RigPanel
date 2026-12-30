//! Thin Win32 runtime hosting the layered taskbar child strip, control message window,
//! theme/session/power listeners, `500 ms` Z-order watchdog, fullscreen defense, reusable
//! top-down 32-bit `CreateDIBSection`, and dedicated worker thread.

pub mod flyout;
pub mod uia;

use std::cell::RefCell;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, SelectObject,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA, QUNS_BUSY,
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHAppBarMessage,
    SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EnumChildWindows, FindWindowExW, FindWindowW, GW_CHILD, GWL_EXSTYLE,
    GWLP_USERDATA, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, HWND_TOP, IsWindow, IsWindowVisible, KillTimer,
    MA_NOACTIVATE, MSG, MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
    PostMessageW, PostThreadMessageW, RegisterClassExW, RegisterWindowMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WM_APP, WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_POWERBROADCAST, WM_QUIT,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_CHILD,
    WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOPARENTNOTIFY, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{BOOL, w};

const WM_MOUSELEAVE: u32 = 0x02A3;

use self::flyout::{FlyoutCallbacks, FlyoutWindow};
use self::uia::UiaObserver;
use super::controller::{TaskbarController, WidgetVisibility};
use super::layout::{
    ClassicEnv, HostDirective, LabeledRect, ShellEnv, ShellKind, WIN11_MIN_BUILD, Win11Env,
    is_fullscreen_active, solve_layout,
};
use super::model::{
    FrameInsets, Rect, TaskbarDeviceEntry, TaskbarEdge, TaskbarWidgetConfig, TaskbarWidgetEvent,
};
use super::surface::{PremultipliedSurface, RenderOutcome, StripRenderer};

const TIMER_ZORDER: usize = 1;
const ZORDER_CHECK_MS: u32 = 500;
const TIMER_HOVER_TICK: usize = 3;
const HOVER_TICK_MS: u32 = 60;

const WM_APP_CMD: u32 = WM_APP + 0x20;
const WM_APP_UIA_UPDATED: u32 = WM_APP + 0x21;
const WM_APP_FLYOUT_ROW: u32 = WM_APP + 0x22;
const WM_APP_FLYOUT_DISMISS: u32 = WM_APP + 0x23;
const WM_APP_FLYOUT_HOVER: u32 = WM_APP + 0x24;

const WM_STRIP_ENTER: u32 = WM_APP + 0x25;
const WM_STRIP_LEAVE: u32 = WM_APP + 0x26;
const WM_STRIP_CLICK: u32 = WM_APP + 0x27;

enum HostCommand {
    Config(TaskbarWidgetConfig),
    Entries(Vec<TaskbarDeviceEntry>),
    Shutdown,
}

/// Immediately detaches implicit cross-thread input queues created when parenting a child
/// window across threads (e.g. our worker thread -> Explorer's `Shell_TrayWnd` thread).
///
/// Returns true if `AttachThreadInput` succeeded (or was unnecessary because both windows
/// live on the same thread).
pub(crate) fn untie_thread_input(child_hwnd: HWND, parent_hwnd: HWND) -> bool {
    let our_tid = unsafe { GetCurrentThreadId() };
    let host_tid = unsafe { GetWindowThreadProcessId(parent_hwnd, None) };
    let child_tid = unsafe { GetWindowThreadProcessId(child_hwnd, None) };
    let mut ok = true;
    if host_tid != 0 && host_tid != our_tid {
        ok &= unsafe { AttachThreadInput(our_tid, host_tid, false).as_bool() };
    }
    if child_tid != 0 && host_tid != 0 && child_tid != host_tid && child_tid != our_tid {
        ok &= unsafe { AttachThreadInput(child_tid, host_tid, false).as_bool() };
    }
    ok
}

/// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\SystemUsesLightTheme`.
/// Defaults to `false` (Dark) when missing or unreadable.
pub(crate) fn read_system_uses_light_theme() -> bool {
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    err.0 == 0 && data != 0
}

/// Reusable top-down 32-bit `CreateDIBSection` backing buffer for `UpdateLayeredWindow`.
#[derive(Default)]
pub(crate) struct DibSurface {
    hdc: Option<HDC>,
    bitmap: Option<HBITMAP>,
    old_obj: Option<HGDIOBJ>,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl DibSurface {
    pub(crate) fn upload(&mut self, surface: &PremultipliedSurface) -> Option<HDC> {
        if surface.width == 0 || surface.height == 0 {
            self.release();
            return None;
        }
        if self.width != surface.width || self.height != surface.height || self.hdc.is_none() {
            self.release();
            if !self.allocate(surface.width, surface.height) {
                return None;
            }
        }
        let len = surface.pixels.len();
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        if len != expected || self.bits.is_null() {
            return None;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(surface.pixels.as_ptr(), self.bits, len);
        }
        self.hdc
    }

    fn allocate(&mut self, width: u32, height: u32) -> bool {
        let hdc = unsafe { CreateCompatibleDC(None) };
        if hdc.is_invalid() {
            return false;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative height => top-down DIB matching `PremultipliedSurface` scanline order.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) =
            (unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
        else {
            unsafe {
                let _ = DeleteDC(hdc);
            }
            return false;
        };
        let old_obj = unsafe { SelectObject(hdc, bitmap.into()) };
        self.hdc = Some(hdc);
        self.bitmap = Some(bitmap);
        self.old_obj = Some(old_obj);
        self.bits = bits.cast();
        self.width = width;
        self.height = height;
        true
    }

    pub(crate) fn release(&mut self) {
        if let (Some(hdc), Some(old)) = (self.hdc, self.old_obj.take()) {
            unsafe {
                SelectObject(hdc, old);
            }
        }
        if let Some(bmp) = self.bitmap.take() {
            unsafe {
                let _ = DeleteObject(bmp.into());
            }
        }
        if let Some(hdc) = self.hdc.take() {
            unsafe {
                let _ = DeleteDC(hdc);
            }
        }
        self.bits = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        self.release();
    }
}

/// Handle to the lazily spawned `rigpanel-taskbar` thread.
pub(crate) struct Win32Runtime {
    tx: Sender<HostCommand>,
    thread_id: Arc<AtomicU32>,
    ctrl_hwnd: Arc<Mutex<isize>>,
    thread: Option<JoinHandle<()>>,
}

impl Win32Runtime {
    pub(crate) fn spawn(
        config: TaskbarWidgetConfig,
        entries: Vec<TaskbarDeviceEntry>,
        on_event: Arc<dyn Fn(TaskbarWidgetEvent) + Send + Sync>,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let thread_id = Arc::new(AtomicU32::new(0));
        let ctrl_hwnd = Arc::new(Mutex::new(0isize));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let tid_bg = Arc::clone(&thread_id);
        let hwnd_bg = Arc::clone(&ctrl_hwnd);
        let thread = thread::Builder::new()
            .name("rigpanel-taskbar".to_string())
            .spawn(move || {
                let my_tid = unsafe { GetCurrentThreadId() };
                tid_bg.store(my_tid, Ordering::Release);
                run_worker(config, entries, rx, on_event, hwnd_bg, ready_tx);
            })
            .map_err(|e| format!("taskbar worker spawn failed: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                thread_id,
                ctrl_hwnd,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("taskbar worker exited before ready".to_string())
            }
        }
    }

    pub(crate) fn send_config(&self, config: TaskbarWidgetConfig) {
        let _ = self.tx.send(HostCommand::Config(config));
        self.wake();
    }

    pub(crate) fn send_entries(&self, entries: Vec<TaskbarDeviceEntry>) {
        let _ = self.tx.send(HostCommand::Entries(entries));
        self.wake();
    }

    pub(crate) fn shutdown(mut self) {
        let _ = self.tx.send(HostCommand::Shutdown);
        self.wake();
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn wake(&self) {
        let hwnd_raw = self.ctrl_hwnd.lock().map(|g| *g).unwrap_or(0);
        if hwnd_raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd_raw as *mut core::ffi::c_void)),
                    WM_APP_CMD,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        } else {
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_APP_CMD, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

struct MessageFlyoutCallbacks {
    ctrl_hwnd: HWND,
}

impl FlyoutCallbacks for MessageFlyoutCallbacks {
    fn on_row_clicked(&mut self, index: usize) {
        unsafe {
            let _ = PostMessageW(
                Some(self.ctrl_hwnd),
                WM_APP_FLYOUT_ROW,
                WPARAM(index),
                LPARAM(0),
            );
        }
    }

    fn on_dismissed(&mut self) {
        unsafe {
            let _ = PostMessageW(
                Some(self.ctrl_hwnd),
                WM_APP_FLYOUT_DISMISS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn on_hover_changed(&mut self, inside: bool, hovered_row: Option<usize>) {
        let packed = hovered_row.unwrap_or(usize::MAX);
        unsafe {
            let _ = PostMessageW(
                Some(self.ctrl_hwnd),
                WM_APP_FLYOUT_HOVER,
                WPARAM(usize::from(inside)),
                LPARAM(packed as isize),
            );
        }
    }
}

struct WorkerState {
    hinstance: HINSTANCE,
    ctrl_hwnd: HWND,
    taskbar_created_msg: u32,
    os_build: u32,
    explorer_generation: u64,
    last_explorer_generation: u64,
    light_taskbar: bool,
    system_paused: bool,
    zorder_timer_active: bool,
    hover_timer_active: bool,
    host_hwnd: Option<HWND>,
    strip_hwnd: Option<HWND>,
    strip_rect: Option<Rect>,
    strip_visible: bool,
    click_through: bool,
    dib: DibSurface,
    renderer: StripRenderer,
    flyout: Option<FlyoutWindow>,
    uia: Option<UiaObserver>,
    controller: TaskbarController,
    rx: Receiver<HostCommand>,
    on_event: Arc<dyn Fn(TaskbarWidgetEvent) + Send + Sync>,
    should_quit: bool,
}

impl WorkerState {
    fn attach_strip(&mut self) {
        self.detach_strip();
        let Ok(host) = (unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }) else {
            return;
        };
        if host.0.is_null() {
            return;
        }
        let class_name = w!("RigPanel.TaskbarBattery.Strip");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(strip_wnd_proc),
            hInstance: self.hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }
        let Ok(strip) = (unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY,
                class_name,
                w!(""),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(host),
                None,
                Some(self.hinstance),
                Some((self.ctrl_hwnd.0 as usize) as *const core::ffi::c_void),
            )
        }) else {
            return;
        };
        // CRITICAL: immediately decouple implicit cross-thread input queues.
        untie_thread_input(strip, host);

        self.host_hwnd = Some(host);
        self.strip_hwnd = Some(strip);
        self.strip_visible = false;
        self.click_through = false;
        if let Some(uia) = &self.uia {
            uia.set_target_hwnd(host);
        }
        if self.flyout.is_none() {
            let cb = Box::new(MessageFlyoutCallbacks {
                ctrl_hwnd: self.ctrl_hwnd,
            });
            self.flyout = FlyoutWindow::create(self.hinstance, host, cb).ok();
        }
    }

    fn detach_strip(&mut self) {
        self.kill_zorder_timer();
        if let Some(mut flyout) = self.flyout.take() {
            flyout.hide();
        }
        if let Some(strip) = self.strip_hwnd.take() {
            unsafe {
                let _ = DestroyWindow(strip);
            }
        }
        self.host_hwnd = None;
        self.strip_rect = None;
        self.strip_visible = false;
        self.dib.release();
        self.renderer.release();
    }

    fn set_zorder_timer(&mut self, active: bool) {
        if active == self.zorder_timer_active {
            return;
        }
        unsafe {
            if active {
                let _ = SetTimer(Some(self.ctrl_hwnd), TIMER_ZORDER, ZORDER_CHECK_MS, None);
            } else {
                let _ = KillTimer(Some(self.ctrl_hwnd), TIMER_ZORDER);
            }
        }
        self.zorder_timer_active = active;
    }

    fn kill_zorder_timer(&mut self) {
        self.set_zorder_timer(false);
    }

    fn sync_hover_timer(&mut self) {
        let needed = self.controller.flyout.hover_leave_deadline().is_some();
        if needed != self.hover_timer_active {
            unsafe {
                if needed {
                    let _ = SetTimer(Some(self.ctrl_hwnd), TIMER_HOVER_TICK, HOVER_TICK_MS, None);
                } else {
                    let _ = KillTimer(Some(self.ctrl_hwnd), TIMER_HOVER_TICK);
                }
            }
            self.hover_timer_active = needed;
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                HostCommand::Config(cfg) => self.controller.set_config(cfg),
                HostCommand::Entries(entries) => self.controller.set_entries(entries),
                HostCommand::Shutdown => {
                    self.should_quit = true;
                }
            }
        }
    }

    fn set_click_through(&mut self, enabled: bool) {
        if self.click_through == enabled {
            return;
        }
        self.click_through = enabled;
        if let Some(strip) = self.strip_hwnd {
            let ex = unsafe { GetWindowLongPtrW(strip, GWL_EXSTYLE) } as u32;
            let next = if enabled {
                ex | WS_EX_TRANSPARENT.0
            } else {
                ex & !WS_EX_TRANSPARENT.0
            };
            unsafe {
                SetWindowLongPtrW(strip, GWL_EXSTYLE, next as isize);
                let _ = SetWindowPos(
                    strip,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    fn check_zorder(&self) {
        if !self.strip_visible || self.system_paused {
            return;
        }
        let (Some(host), Some(strip)) = (self.host_hwnd, self.strip_hwnd) else {
            return;
        };
        if !unsafe { IsWindow(Some(host)).as_bool() && IsWindow(Some(strip)).as_bool() } {
            return;
        }
        let top = unsafe { GetWindow(host, GW_CHILD) }.unwrap_or_default();
        if top != strip {
            unsafe {
                let _ = SetWindowPos(
                    strip,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    fn build_shell_env(&self, host: HWND) -> ShellEnv {
        let mut tb_rect = RECT::default();
        let _ = unsafe { GetWindowRect(host, &mut tb_rect) };
        let taskbar_rect = Rect::new(tb_rect.left, tb_rect.top, tb_rect.right, tb_rect.bottom);

        let monitor = unsafe { MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = unsafe { GetMonitorInfoW(monitor, &mut mi) };
        let monitor_rect = Rect::new(
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        );
        let work_area = Rect::new(
            mi.rcWork.left,
            mi.rcWork.top,
            mi.rcWork.right,
            mi.rcWork.bottom,
        );

        let edge = query_taskbar_edge(host, taskbar_rect, monitor_rect);
        let dpi = unsafe { GetDpiForWindow(host) }.max(96);
        let auto_hide_tucked = query_taskbar_auto_hide_tucked(taskbar_rect, monitor_rect, edge);
        let fullscreen_active = query_fullscreen_active(host, monitor_rect);

        let mstask_list_visible = find_mstask_list_visible(host);
        let shell_kind = if self.os_build < WIN11_MIN_BUILD || mstask_list_visible {
            ShellKind::Classic(ClassicEnv {
                child_rects: enumerate_child_rects(host),
            })
        } else {
            let tray_hwnd =
                unsafe { FindWindowExW(Some(host), None, w!("TrayNotifyWnd"), None) }.ok();
            let tray_rect = tray_hwnd
                .and_then(|h| {
                    let mut r = RECT::default();
                    unsafe { GetWindowRect(h, &mut r) }.ok()?;
                    Some(Rect::new(r.left, r.top, r.right, r.bottom))
                })
                .unwrap_or_default();
            let start_rect = unsafe { FindWindowExW(Some(host), None, w!("Start"), None) }
                .ok()
                .and_then(|h| {
                    let mut r = RECT::default();
                    unsafe { GetWindowRect(h, &mut r) }.ok()?;
                    Some(Rect::new(r.left, r.top, r.right, r.bottom))
                });
            let snap = self
                .uia
                .as_ref()
                .map(UiaObserver::snapshot)
                .unwrap_or_default();
            ShellKind::Win11Xaml(Win11Env {
                aligned_center: snap.aligned_center,
                widgets_enabled: snap.widgets_enabled,
                uia_elements: snap.elements,
                tray_rect,
                start_rect,
                mstask_list_visible,
            })
        };

        ShellEnv {
            os_build: self.os_build,
            taskbar_edge: edge,
            taskbar_rect,
            monitor_rect,
            work_area,
            dpi,
            light_taskbar: self.light_taskbar,
            auto_hide_tucked,
            fullscreen_active,
            system_paused: self.system_paused,
            explorer_generation: self.explorer_generation,
            shell_kind,
        }
    }

    fn reconcile(&mut self) {
        if self.should_quit {
            return;
        }
        let entries: Vec<TaskbarDeviceEntry> = self
            .controller
            .projected()
            .iter()
            .map(|p| p.entry.clone())
            .collect();
        let cfg = self.controller.config().clone();
        for attempt in 0..2 {
            if self
                .host_hwnd
                .is_none_or(|h| !unsafe { IsWindow(Some(h)).as_bool() })
            {
                self.attach_strip();
            }
            let Some(host) = self.host_hwnd else {
                self.kill_zorder_timer();
                return;
            };
            let env = self.build_shell_env(host);
            let now = Instant::now();
            let layout = {
                let fonts = RefCell::new(&mut self.renderer.engine);
                solve_layout(
                    &entries,
                    &cfg,
                    &env,
                    &fonts,
                    &mut self.controller.hysteresis,
                    self.last_explorer_generation,
                    None,
                    FrameInsets::default(),
                    now,
                )
            };
            self.last_explorer_generation = env.explorer_generation;

            let mut reattached = false;
            for directive in &layout.directives {
                match directive {
                    HostDirective::DetachAndReattach => {
                        self.attach_strip();
                        reattached = true;
                    }
                    HostDirective::PauseBackground(p) => {
                        if let Some(uia) = &self.uia {
                            uia.set_paused(*p);
                        }
                        if *p {
                            self.kill_zorder_timer();
                        }
                    }
                    HostDirective::CloseFlyout => {
                        self.controller.flyout.close();
                        if let Some(flyout) = &mut self.flyout {
                            flyout.hide();
                        }
                    }
                    HostDirective::ReleaseBuffers => {
                        self.dib.release();
                        self.renderer.release();
                        if let Some(flyout) = &mut self.flyout {
                            flyout.release_buffers();
                        }
                    }
                    HostDirective::ClickThrough(ct) => {
                        self.set_click_through(*ct);
                    }
                    HostDirective::Hide => {
                        self.kill_zorder_timer();
                        if let Some(strip) = self.strip_hwnd {
                            unsafe {
                                let _ = ShowWindow(strip, SW_HIDE);
                            }
                        }
                        self.strip_visible = false;
                    }
                    HostDirective::Show | HostDirective::EnsureTopZOrder => {}
                }
            }

            if reattached {
                if attempt == 0 {
                    continue;
                }
                return;
            }

            if layout.visibility != WidgetVisibility::Visible {
                return;
            }
            let (Some(strip), Some(screen_rect)) = (self.strip_hwnd, layout.strip_rect) else {
                return;
            };
            let w = screen_rect.width().max(1) as u32;
            let h = screen_rect.height().max(1) as u32;
            let outcome = self.renderer.render(
                w,
                h,
                env.dpi,
                env.light_taskbar,
                layout.vertical,
                &layout.projection,
            );
            let client_x = screen_rect.left - env.taskbar_rect.left;
            let client_y = screen_rect.top - env.taskbar_rect.top;
            if outcome == RenderOutcome::Rendered
                || self.strip_rect != Some(screen_rect)
                || !self.strip_visible
            {
                if let Some(hdc_src) = self.dib.upload(&self.renderer.surface) {
                    let pt_dst = POINT {
                        x: client_x,
                        y: client_y,
                    };
                    let size = SIZE {
                        cx: w as i32,
                        cy: h as i32,
                    };
                    let pt_src = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    unsafe {
                        let _ = UpdateLayeredWindow(
                            strip,
                            None,
                            Some(&pt_dst),
                            Some(&size),
                            Some(hdc_src),
                            Some(&pt_src),
                            COLORREF(0),
                            Some(&blend),
                            ULW_ALPHA,
                        );
                    }
                }
                unsafe {
                    let _ = ShowWindow(strip, SW_SHOWNOACTIVATE);
                }
            }
            self.strip_rect = Some(screen_rect);
            self.strip_visible = true;
            self.set_zorder_timer(true);
            self.check_zorder();

            if self.controller.flyout.is_open() {
                if let Some(flyout) = &mut self.flyout {
                    flyout.show(
                        &mut self.renderer.engine,
                        self.controller.projected(),
                        screen_rect,
                        env.taskbar_edge,
                        env.work_area,
                        env.light_taskbar,
                        env.dpi,
                        self.controller.flyout.hovered_row(),
                    );
                }
            } else if let Some(flyout) = &mut self.flyout
                && flyout.is_visible()
            {
                flyout.hide();
            }
            self.sync_hover_timer();
            return;
        }
    }

    fn set_system_paused(&mut self, paused: bool) {
        if self.system_paused == paused {
            return;
        }
        self.system_paused = paused;
        (self.on_event)(TaskbarWidgetEvent::SystemPausedChanged(paused));
        self.reconcile();
    }
}

fn query_os_build() -> u32 {
    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;
    let Ok(ntdll) = (unsafe { GetModuleHandleW(w!("ntdll.dll")) }) else {
        return WIN11_MIN_BUILD;
    };
    let Some(proc) = (unsafe { GetProcAddress(ntdll, windows::core::s!("RtlGetVersion")) }) else {
        return WIN11_MIN_BUILD;
    };
    let func: RtlGetVersionFn = unsafe { std::mem::transmute(proc) };
    let mut info = RtlOsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    if unsafe { func(&mut info) } == 0 {
        info.dw_build_number
    } else {
        WIN11_MIN_BUILD
    }
}

fn query_taskbar_edge(host: HWND, tb_rect: Rect, monitor_rect: Rect) -> TaskbarEdge {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: host,
        ..Default::default()
    };
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } != 0 {
        return match abd.uEdge {
            ABE_LEFT => TaskbarEdge::Left,
            ABE_TOP => TaskbarEdge::Top,
            ABE_RIGHT => TaskbarEdge::Right,
            ABE_BOTTOM => TaskbarEdge::Bottom,
            _ => TaskbarEdge::Bottom,
        };
    }
    if tb_rect.height() > tb_rect.width() {
        if tb_rect.left <= monitor_rect.left {
            TaskbarEdge::Left
        } else {
            TaskbarEdge::Right
        }
    } else if tb_rect.top <= monitor_rect.top {
        TaskbarEdge::Top
    } else {
        TaskbarEdge::Bottom
    }
}

fn query_taskbar_auto_hide_tucked(tb_rect: Rect, monitor_rect: Rect, edge: TaskbarEdge) -> bool {
    if !tb_rect.is_valid() || !monitor_rect.is_valid() {
        return false;
    }
    match edge {
        TaskbarEdge::Bottom => tb_rect.top >= monitor_rect.bottom - 4,
        TaskbarEdge::Top => tb_rect.bottom <= monitor_rect.top + 4,
        TaskbarEdge::Left => tb_rect.right <= monitor_rect.left + 4,
        TaskbarEdge::Right => tb_rect.left >= monitor_rect.right - 4,
    }
}

fn query_fullscreen_active(host: HWND, monitor_rect: Rect) -> bool {
    let quns_fs = unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| {
        s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_BUSY || s == QUNS_PRESENTATION_MODE
    });
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() || fg == host {
        return quns_fs;
    }
    let mut fg_rect = RECT::default();
    let _ = unsafe { GetWindowRect(fg, &mut fg_rect) };
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(fg, &mut buf) };
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    is_fullscreen_active(
        quns_fs,
        Rect::new(fg_rect.left, fg_rect.top, fg_rect.right, fg_rect.bottom),
        monitor_rect,
        &cls,
    )
}

fn find_mstask_list_visible(host: HWND) -> bool {
    let mut found = false;
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut buf = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len > 0
            && String::from_utf16_lossy(&buf[..len as usize]) == "MSTaskListWClass"
            && unsafe { IsWindowVisible(hwnd).as_bool() }
        {
            unsafe { *(lparam.0 as *mut bool) = true };
            return BOOL(0);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(
            Some(host),
            Some(cb),
            LPARAM(&mut found as *mut bool as isize),
        );
    }
    found
}

fn enumerate_child_rects(host: HWND) -> Vec<LabeledRect> {
    let mut rects = Vec::new();
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut buf = [0u16; 96];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() {
            let rect = Rect::new(r.left, r.top, r.right, r.bottom);
            if rect.is_valid() {
                let list = unsafe { &mut *(lparam.0 as *mut Vec<LabeledRect>) };
                list.push(LabeledRect::new(
                    String::from_utf16_lossy(&buf[..len as usize]),
                    rect,
                ));
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(
            Some(host),
            Some(cb),
            LPARAM((&mut rects as *mut Vec<LabeledRect>) as isize),
        );
    }
    rects
}

fn run_worker(
    config: TaskbarWidgetConfig,
    entries: Vec<TaskbarDeviceEntry>,
    rx: Receiver<HostCommand>,
    on_event: Arc<dyn Fn(TaskbarWidgetEvent) + Send + Sync>,
    ctrl_hwnd_out: Arc<Mutex<isize>>,
    ready_tx: Sender<Result<(), String>>,
) {
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None) }
        .map(Into::into)
        .unwrap_or_default();
    let ctrl_class = w!("RigPanel.TaskbarBattery.Control");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(ctrl_wnd_proc),
        hInstance: hinstance,
        lpszClassName: ctrl_class,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let os_build = query_os_build();
    let mut controller = TaskbarController::new(config);
    controller.set_entries(entries);

    let state = Box::into_raw(Box::new(WorkerState {
        hinstance,
        ctrl_hwnd: HWND::default(),
        taskbar_created_msg,
        os_build,
        explorer_generation: 0,
        last_explorer_generation: 0,
        light_taskbar: read_system_uses_light_theme(),
        system_paused: false,
        zorder_timer_active: false,
        hover_timer_active: false,
        host_hwnd: None,
        strip_hwnd: None,
        strip_rect: None,
        strip_visible: false,
        click_through: false,
        dib: DibSurface::default(),
        renderer: StripRenderer::new(),
        flyout: None,
        uia: None,
        controller,
        rx,
        on_event,
        should_quit: false,
    }));

    let ctrl_hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            ctrl_class,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            Some(state.cast()),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => {
            unsafe { drop(Box::from_raw(state)) };
            let _ = ready_tx.send(Err(format!("control window creation failed: {e}")));
            return;
        }
    };

    unsafe {
        (*state).ctrl_hwnd = ctrl_hwnd;
        let _ = ChangeWindowMessageFilterEx(ctrl_hwnd, taskbar_created_msg, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(ctrl_hwnd, WM_SETTINGCHANGE, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(ctrl_hwnd, WM_DISPLAYCHANGE, MSGFLT_ALLOW, None);
        let _ = WTSRegisterSessionNotification(ctrl_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    if let Ok(mut guard) = ctrl_hwnd_out.lock() {
        *guard = ctrl_hwnd.0 as isize;
    }

    if os_build >= WIN11_MIN_BUILD {
        let notify_hwnd = ctrl_hwnd.0 as usize;
        if let Ok(uia) = UiaObserver::spawn(move || unsafe {
            let _ = PostMessageW(
                Some(HWND(notify_hwnd as *mut core::ffi::c_void)),
                WM_APP_UIA_UPDATED,
                WPARAM(0),
                LPARAM(0),
            );
        }) {
            unsafe {
                (*state).uia = Some(uia);
            }
        }
    }

    unsafe {
        (*state).attach_strip();
        (*state).reconcile();
    }
    let _ = ready_tx.send(Ok(()));

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if unsafe { (*state).should_quit } {
            break;
        }
    }

    if let Ok(mut guard) = ctrl_hwnd_out.lock() {
        *guard = 0;
    }
    unsafe {
        if let Some(mut uia) = (*state).uia.take() {
            uia.shutdown();
        }
        (*state).detach_strip();
        let _ = WTSUnRegisterSessionNotification(ctrl_hwnd);
        let _ = DestroyWindow(ctrl_hwnd);
    }
}

unsafe extern "system" fn ctrl_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return LRESULT(1);
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WorkerState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
        state.explorer_generation = state.explorer_generation.wrapping_add(1);
        state.reconcile();
        return LRESULT(0);
    }

    match msg {
        WM_APP_CMD => {
            state.drain_commands();
            if !state.should_quit {
                state.reconcile();
            }
            LRESULT(0)
        }
        WM_APP_UIA_UPDATED | WM_DISPLAYCHANGE => {
            state.reconcile();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            state.light_taskbar = read_system_uses_light_theme();
            state.reconcile();
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => state.set_system_paused(true),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => state.set_system_paused(false),
                _ => {}
            }
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE => {
            match wparam.0 as u32 {
                WTS_SESSION_LOCK => state.set_system_paused(true),
                WTS_SESSION_UNLOCK => state.set_system_paused(false),
                _ => {}
            }
            LRESULT(0)
        }
        WM_STRIP_ENTER => {
            state.controller.flyout.on_strip_enter();
            state.sync_hover_timer();
            state.reconcile();
            LRESULT(0)
        }
        WM_STRIP_LEAVE => {
            state.controller.flyout.on_strip_leave(Instant::now());
            state.sync_hover_timer();
            LRESULT(0)
        }
        WM_STRIP_CLICK => {
            state.controller.flyout.on_strip_click();
            state.sync_hover_timer();
            state.reconcile();
            LRESULT(0)
        }
        WM_APP_FLYOUT_ROW => {
            if let Some(ev) = state.controller.click_flyout_row(wparam.0) {
                (state.on_event)(ev);
            }
            state.sync_hover_timer();
            state.reconcile();
            LRESULT(0)
        }
        WM_APP_FLYOUT_DISMISS => {
            state.controller.flyout.on_outside_click();
            state.sync_hover_timer();
            state.reconcile();
            LRESULT(0)
        }
        WM_APP_FLYOUT_HOVER => {
            let inside = wparam.0 != 0;
            let row = (lparam.0 as usize != usize::MAX).then_some(lparam.0 as usize);
            if inside {
                state.controller.flyout.on_flyout_enter();
                state.controller.flyout.set_hovered_row(row);
            } else {
                state.controller.flyout.on_flyout_leave(Instant::now());
            }
            state.sync_hover_timer();
            state.reconcile();
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ZORDER {
                state.check_zorder();
            } else if wparam.0 == TIMER_HOVER_TICK {
                let changed = state.controller.flyout.tick(Instant::now());
                state.sync_hover_timer();
                if changed {
                    state.reconcile();
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn strip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return LRESULT(1);
    }
    let ctrl_raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    let ctrl = HWND(ctrl_raw as *mut core::ffi::c_void);
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // Swallow double-click and right-click/context menu so Explorer's taskbar menu never leaks through.
        WM_LBUTTONDBLCLK | WM_RBUTTONUP | WM_CONTEXTMENU => LRESULT(0),
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
                if !ctrl.0.is_null() {
                    let _ = PostMessageW(Some(ctrl), WM_STRIP_ENTER, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !ctrl.0.is_null() {
                unsafe {
                    let _ = PostMessageW(Some(ctrl), WM_STRIP_LEAVE, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !ctrl.0.is_null() {
                unsafe {
                    let _ = PostMessageW(Some(ctrl), WM_STRIP_CLICK, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
