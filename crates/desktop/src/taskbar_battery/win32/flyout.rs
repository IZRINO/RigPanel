//! Independent layered flyout popup (`WS_POPUP | WS_EX_LAYERED | WS_EX_TOOLWINDOW |
//! WS_EX_NOACTIVATE | WS_EX_TOPMOST`) with `MA_NOACTIVATE`, out-of-context
//! `EVENT_SYSTEM_FOREGROUND` dismissal, `Esc` / outside-click / `350 ms` hover-leave timer,
//! DWM extended-frame inset compensation, and row hit-testing.

use std::cell::RefCell;

use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, EVENT_SYSTEM_FOREGROUND,
    GWLP_USERDATA, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsWindowVisible, KillTimer,
    MA_NOACTIVATE, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer, SetWindowLongPtrW,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WINEVENT_OUTOFCONTEXT, WM_APP, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::w;

const WM_MOUSELEAVE: u32 = 0x02A3;

use super::DibSurface;
use crate::taskbar_battery::controller::ProjectedEntry;
use crate::taskbar_battery::layout::anchor_flyout;
use crate::taskbar_battery::model::{FrameInsets, Rect, TaskbarEdge};
use crate::taskbar_battery::surface::{DWriteEngine, PremultipliedSurface, render_flyout_card};

const TIMER_HOVER_DISMISS: usize = 2;
#[allow(dead_code)]
const HOVER_DISMISS_MS: u32 = 350;
pub const WM_FLYOUT_FOREGROUND_CHANGED: u32 = WM_APP + 0x31;

thread_local! {
    static ACTIVE_FLYOUT_HWND: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

/// Callback interface delivered from the flyout window back to the host worker.
pub trait FlyoutCallbacks {
    fn on_row_clicked(&mut self, index: usize);
    fn on_dismissed(&mut self);
    fn on_hover_changed(&mut self, inside: bool, hovered_row: Option<usize>);
}

struct FlyoutState {
    hwnd: HWND,
    host_hwnd: HWND,
    dib: DibSurface,
    surface: PremultipliedSurface,
    row_rects: Vec<Rect>,
    hovered_row: Option<usize>,
    fg_hook: Option<HWINEVENTHOOK>,
    callbacks: Option<Box<dyn FlyoutCallbacks>>,
}

/// Owned native flyout popup managed exclusively on the taskbar worker thread.
pub struct FlyoutWindow {
    hwnd: HWND,
    state: *mut FlyoutState,
}

impl FlyoutWindow {
    pub fn create(
        hinstance: HINSTANCE,
        host_hwnd: HWND,
        callbacks: Box<dyn FlyoutCallbacks>,
    ) -> Result<Self, String> {
        let class_name = w!("RigPanel.TaskbarBattery.Flyout");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(flyout_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }

        let state = Box::into_raw(Box::new(FlyoutState {
            hwnd: HWND::default(),
            host_hwnd,
            dib: DibSurface::default(),
            surface: PremultipliedSurface::default(),
            row_rects: Vec::new(),
            hovered_row: None,
            fg_hook: None,
            callbacks: Some(callbacks),
        }));

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class_name,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinstance),
                Some(state.cast()),
            )
        }
        .map_err(|e| {
            unsafe { drop(Box::from_raw(state)) };
            format!("Flyout CreateWindowExW failed: {e}")
        })?;

        unsafe {
            (*state).hwnd = hwnd;
        }
        Ok(Self { hwnd, state })
    }

    #[allow(dead_code)]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        engine: &mut DWriteEngine,
        entries: &[ProjectedEntry],
        strip_rect: Rect,
        edge: TaskbarEdge,
        work_area: Rect,
        light_taskbar: bool,
        dpi: u32,
        hovered_row: Option<usize>,
    ) {
        let state = unsafe { &mut *self.state };
        state.hovered_row = hovered_row;
        let out = render_flyout_card(
            &mut state.surface,
            engine,
            entries,
            hovered_row,
            light_taskbar,
            dpi,
        );
        state.row_rects = out.row_rects;
        let insets = query_dwm_insets(self.hwnd);
        let target = anchor_flyout(
            strip_rect, out.width, out.height, edge, work_area, insets, dpi,
        );
        commit_layered(
            self.hwnd,
            &mut state.dib,
            &state.surface,
            target.left,
            target.top,
        );
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        if state.fg_hook.is_none() {
            ACTIVE_FLYOUT_HWND.with(|slot| *slot.borrow_mut() = Some(self.hwnd));
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(foreground_win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !hook.is_invalid() {
                state.fg_hook = Some(hook);
            }
        }
    }

    pub fn hide(&mut self) {
        let state = unsafe { &mut *self.state };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_DISMISS);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if let Some(hook) = state.fg_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
            ACTIVE_FLYOUT_HWND.with(|slot| {
                if *slot.borrow() == Some(self.hwnd) {
                    *slot.borrow_mut() = None;
                }
            });
        }
        state.hovered_row = None;
        state.row_rects.clear();
        state.surface.release();
        state.dib.release();
    }

    #[allow(dead_code)]
    pub fn arm_hover_dismiss(&mut self) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_HOVER_DISMISS, HOVER_DISMISS_MS, None);
        }
    }

    #[allow(dead_code)]
    pub fn cancel_hover_dismiss(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_DISMISS);
        }
    }

    pub fn release_buffers(&mut self) {
        let state = unsafe { &mut *self.state };
        state.surface.release();
        state.dib.release();
    }
}

impl Drop for FlyoutWindow {
    fn drop(&mut self) {
        self.hide();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn query_dwm_insets(hwnd: HWND) -> FrameInsets {
    let mut win_rect = RECT::default();
    let mut ext_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
        return FrameInsets::default();
    }
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut ext_rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr.is_err() {
        return FrameInsets::default();
    }
    FrameInsets::from_window_and_frame(
        Rect::new(win_rect.left, win_rect.top, win_rect.right, win_rect.bottom),
        Rect::new(ext_rect.left, ext_rect.top, ext_rect.right, ext_rect.bottom),
    )
}

fn commit_layered(
    hwnd: HWND,
    dib: &mut DibSurface,
    surface: &PremultipliedSurface,
    screen_x: i32,
    screen_y: i32,
) {
    let Some(hdc_src) = dib.upload(surface) else {
        return;
    };
    let pt_dst = POINT {
        x: screen_x,
        y: screen_y,
    };
    let size = SIZE {
        cx: surface.width as i32,
        cy: surface.height as i32,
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
            hwnd,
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

unsafe extern "system" fn foreground_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    ACTIVE_FLYOUT_HWND.with(|slot| {
        if let Some(flyout_hwnd) = *slot.borrow()
            && hwnd != flyout_hwnd
        {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(flyout_hwnd),
                    WM_FLYOUT_FOREGROUND_CHANGED,
                    WPARAM(hwnd.0 as usize),
                    LPARAM(0),
                )
            };
        }
    });
}

fn hit_test_row(rects: &[Rect], x: i32, y: i32) -> Option<usize> {
    rects.iter().position(|r| r.contains_point(x, y))
}

unsafe extern "system" fn flyout_wnd_proc(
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

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut FlyoutState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0
                && let Some(cb) = &mut state.callbacks
            {
                cb.on_dismissed();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
                let _ = KillTimer(Some(hwnd), TIMER_HOVER_DISMISS);
            }
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let row = hit_test_row(&state.row_rects, x, y);
            if row != state.hovered_row {
                state.hovered_row = row;
                if let Some(cb) = &mut state.callbacks {
                    cb.on_hover_changed(true, row);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.hovered_row = None;
            if let Some(cb) = &mut state.callbacks {
                cb.on_hover_changed(false, None);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                let mut rc = RECT::default();
                if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok()
                    && !Rect::new(rc.left, rc.top, rc.right, rc.bottom).contains_point(pt.x, pt.y)
                    && let Some(cb) = &mut state.callbacks
                {
                    cb.on_dismissed();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            if let Some(idx) = hit_test_row(&state.row_rects, x, y)
                && let Some(cb) = &mut state.callbacks
            {
                cb.on_row_clicked(idx);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_HOVER_DISMISS {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_HOVER_DISMISS);
                }
                if let Some(cb) = &mut state.callbacks {
                    cb.on_dismissed();
                }
            }
            LRESULT(0)
        }
        WM_FLYOUT_FOREGROUND_CHANGED => {
            let fg = HWND(wparam.0 as *mut core::ffi::c_void);
            if fg != state.host_hwnd
                && fg != state.hwnd
                && let Some(cb) = &mut state.callbacks
            {
                cb.on_dismissed();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if let Some(hook) = state.fg_hook.take() {
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
