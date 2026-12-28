//! Client-drawn Windows 10 / 11 title bar aligned with the active `#05` / `#L3` palette.
//!
//! Uses `TitlebarOptions { appears_transparent: true, .. }` so `gpui_platform_windows`
//! strips `WS_CAPTION` while preserving `WS_THICKFRAME` resize borders, drop shadows,
//! Aero Snap, work-area maximize clipping, Windows 10 square window chrome, and
//! Windows 11 rounded corners + Snap Layouts on `WindowControlArea::Max`.

use std::rc::Rc;

use gpui_kit::{
    App, ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Role,
    SharedString, StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowControlArea,
    component::{Icon, IconName, tooltip::Tooltip},
    div,
    prelude::FluentBuilder,
    px,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
};

use crate::theme::{CAPTION, LH_CAPTION, Palette, controls::brand_mark_tinted, display_font};

pub(super) const HEIGHT: Pixels = px(32.);
const CONTROL_WIDTH: Pixels = px(46.);

type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// `WindowOptions.titlebar` configuration that hides the native white Win32
/// title bar while keeping `"RigPanel"` as the taskbar / Alt+Tab window title.
pub(super) fn titlebar_options() -> TitlebarOptions {
    TitlebarOptions {
        title: Some("RigPanel".into()),
        appears_transparent: true,
        ..Default::default()
    }
}

/// Post `WM_CLOSE` to the window's Win32 HWND so closing from keyboard/UIA runs
/// the exact same `on_window_should_close` lifecycle path (save-before-close,
/// minimize-to-tray, or exit) as the native close control.
pub(super) fn request_close(window: &Window) {
    if let Ok(raw) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(handle) = raw.as_raw()
    {
        unsafe { PostMessageW(handle.hwnd.get() as HWND, WM_CLOSE, 0, 0) };
    }
}

#[derive(Clone, Copy)]
enum ControlAction {
    Minimize,
    MaximizeRestore { maximized: bool },
    Close,
}

impl ControlAction {
    fn id(self) -> &'static str {
        match self {
            Self::Minimize => "window-minimize",
            Self::MaximizeRestore { .. } => "window-maximize",
            Self::Close => "window-close",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Minimize => "最小化",
            Self::MaximizeRestore { maximized: true } => "向下还原",
            Self::MaximizeRestore { maximized: false } => "最大化",
            Self::Close => "关闭",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::MaximizeRestore { maximized: true } => IconName::WindowRestore,
            Self::MaximizeRestore { maximized: false } => IconName::WindowMaximize,
            Self::Close => IconName::WindowClose,
        }
    }

    fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::MaximizeRestore { .. } => WindowControlArea::Max,
            Self::Close => WindowControlArea::Close,
        }
    }
}

fn control_button(
    action: ControlAction,
    active_window: bool,
    p: Palette,
    window: &mut Window,
    cx: &mut App,
    on_close: CloseHandler,
) -> impl IntoElement {
    let id = action.id();
    let label = action.label();
    let is_close = matches!(action, ControlAction::Close);
    let hover_bg = if is_close {
        p.danger_fill
    } else {
        p.titlebar_button_hover()
    };
    let active_bg = if is_close {
        p.danger_fill_hover
    } else {
        p.titlebar_button_active()
    };
    let hover_fg = if is_close { p.on_danger } else { p.ink };
    let rest_fg = if active_window { p.ink } else { p.muted };
    let focus = window
        .use_keyed_state(id, cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let focused = focus.is_focused(window) && window.last_input_was_keyboard();

    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label)
        .track_focus(&focus.tab_stop(true))
        .window_control_area(action.area())
        .w(CONTROL_WIDTH)
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rest_fg)
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .active(move |style| style.bg(active_bg).text_color(hover_fg))
        // Inset 2px accent ring + 1px inner frame clearance stays unclipped along
        // the flush top/right window edges and contrasts even over close hover red.
        .when(focused, |style| style.border_2().border_color(p.accent))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        // Mouse clicks flow directly through `gpui_platform_windows`'s HTMIN/HTMAX/HTCLOSE
        // handler (preserving Aero Snap on Win10, Snap Layouts on Win11, and avoiding double-fire). Keyboard and
        // UIA Invoke arrive as `ClickEvent::Keyboard`, routed here explicitly.
        .on_click(move |event, window, cx| {
            if matches!(event, ClickEvent::Keyboard(_)) {
                match action {
                    ControlAction::Minimize => window.minimize_window(),
                    ControlAction::MaximizeRestore { .. } => window.zoom_window(),
                    ControlAction::Close => on_close(window, cx),
                }
            }
        })
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(focused, |inner| inner.border_1().border_color(p.frame))
                .child(Icon::new(action.icon()).size(px(12.))),
        )
}

/// Render the 32px client-drawn chassis title bar (`p.frame` + `1px` `p.border`
/// bottom rule). Left/center forms the native `HTCAPTION` drag/double-click region;
/// the three right-aligned `46×32` controls sit outside the drag region.
pub(super) fn render(
    title: impl Into<SharedString>,
    window: &mut Window,
    p: Palette,
    cx: &mut App,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let title = title.into();
    let active = window.is_window_active();
    let maximized = window.is_maximized();
    let ink = if active { p.ink } else { p.muted };
    let core = if active { p.accent } else { p.muted };
    let on_close: CloseHandler = Rc::new(on_close);

    div()
        .id("window-titlebar")
        .accessibility_id("window-titlebar")
        .role(Role::Group)
        .aria_label("窗口标题栏")
        .w_full()
        .h(HEIGHT)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .bg(p.frame)
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .id("window-titlebar-drag")
                .window_control_area(WindowControlArea::Drag)
                .flex_1()
                .min_w_0()
                .h_full()
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .child(brand_mark_tinted(px(16.), ink, core))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font(display_font(cx))
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .child(title),
                ),
        )
        .child(
            div()
                .id("window-controls")
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .child(control_button(
                    ControlAction::Minimize,
                    active,
                    p,
                    window,
                    cx,
                    Rc::clone(&on_close),
                ))
                .child(control_button(
                    ControlAction::MaximizeRestore { maximized },
                    active,
                    p,
                    window,
                    cx,
                    Rc::clone(&on_close),
                ))
                .child(control_button(
                    ControlAction::Close,
                    active,
                    p,
                    window,
                    cx,
                    on_close,
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_options_hide_native_chrome_and_preserve_window_title() {
        let options = titlebar_options();
        assert!(options.appears_transparent);
        assert_eq!(options.title.as_deref(), Some("RigPanel"));
        assert_eq!(HEIGHT, px(32.));
    }
}
