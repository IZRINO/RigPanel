//! Seam 1B: Pure Win10 classic and Win11 XAML taskbar geometry solver, lifecycle directive
//! derivation, fullscreen classification, and 4-edge DWM-compensated flyout anchoring.
//! Zero HWND/COM/UIA/Explorer dependencies.

use std::time::Instant;

use super::controller::{
    CollapseMode, StripProjection, WidgetVisibility, WidthHysteresis, build_strip_projection,
    candidate_collapse_modes, project_entries,
};
use super::model::{
    FrameInsets, Rect, TaskbarDeviceEntry, TaskbarEdge, TaskbarWidgetConfig, scale_f32, scale_px,
};

/// Logical-pixel fallback reserve on trailing edge when Win10/Win11 tray bounds are unavailable (horizontal).
pub const FALLBACK_RESERVE_HORIZ_PX: i32 = 160;
/// Logical-pixel fallback reserve on trailing edge when vertical tray bounds are unavailable.
pub const FALLBACK_RESERVE_VERT_PX: i32 = 72;
/// Logical-pixel fallback reserve for Windows 11 widgets button when enabled and unreported by UIA.
pub const FALLBACK_WIDGETS_RESERVE_PX: i32 = 156;
/// Minimum Windows 11 OS build number.
pub const WIN11_MIN_BUILD: u32 = 22_000;
/// Base font size in logical pixels for strip percentage readout.
pub const STRIP_FONT_LOGICAL_PX: f32 = 12.0;

/// Injectable text measurement interface enabling deterministic headless layout tests.
pub trait Fonts {
    fn measure_text(&self, text: &str, dpi: u32, px_size: f32) -> (u32, u32);
}

/// Window or UIA element class name paired with its screen-space bounding rectangle.
/// Strict privacy contract: never contains titles, UIA `Name`, or process paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabeledRect {
    pub class_name: String,
    pub rect: Rect,
}

impl LabeledRect {
    pub fn new(class_name: impl Into<String>, rect: Rect) -> Self {
        Self {
            class_name: class_name.into(),
            rect,
        }
    }
}

/// Win10 classic (or laid-out-classic) child window snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassicEnv {
    pub child_rects: Vec<LabeledRect>,
}

/// Win11 XAML taskbar snapshot sourced from read-only UIA plus Win32 tray/start rects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Win11Env {
    pub aligned_center: bool,
    pub widgets_enabled: bool,
    pub uia_elements: Vec<LabeledRect>,
    pub tray_rect: Rect,
    pub start_rect: Option<Rect>,
    pub mstask_list_visible: bool,
}

/// Discriminated shell layout model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Classic(ClassicEnv),
    Win11Xaml(Win11Env),
}

/// Complete environment snapshot fed into [`solve_layout`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellEnv {
    pub os_build: u32,
    pub taskbar_edge: TaskbarEdge,
    pub taskbar_rect: Rect,
    pub monitor_rect: Rect,
    pub work_area: Rect,
    pub dpi: u32,
    pub light_taskbar: bool,
    pub auto_hide_tucked: bool,
    pub fullscreen_active: bool,
    pub system_paused: bool,
    pub explorer_generation: u64,
    pub shell_kind: ShellKind,
}

/// Lifecycle/window actions returned by [`solve_layout`] for the thin Win32 host to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostDirective {
    Hide,
    Show,
    ClickThrough(bool),
    CloseFlyout,
    PauseBackground(bool),
    ReleaseBuffers,
    DetachAndReattach,
    EnsureTopZOrder,
}

/// Result of computing strip placement, collapse state, and lifecycle directives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutResult {
    pub strip_rect: Option<Rect>,
    pub flyout_rect: Option<Rect>,
    pub projection: StripProjection,
    pub visibility: WidgetVisibility,
    pub click_through: bool,
    pub vertical: bool,
    pub directives: Vec<HostDirective>,
}

/// Returns true if the taskbar should use the Win10 classic child-rect solver.
/// Guard: Windows 11 (`build >= 22000`) is classic ONLY when `MSTaskListWClass` is `WS_VISIBLE`.
pub const fn is_laid_out_classic(os_build: u32, mstask_list_visible: bool) -> bool {
    os_build < WIN11_MIN_BUILD || mstask_list_visible
}

/// Returns true if a class name belongs to desktop/shell chrome that must never trigger fullscreen hiding.
pub fn is_ignored_shell_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
    )
}

/// Combines `SHQueryUserNotificationState` result with foreground monitor coverage check.
pub fn is_fullscreen_active(
    quns_fullscreen: bool,
    foreground_rect: Rect,
    monitor_rect: Rect,
    foreground_class: &str,
) -> bool {
    if quns_fullscreen {
        return true;
    }
    if is_ignored_shell_class(foreground_class) {
        return false;
    }
    foreground_rect.is_valid() && monitor_rect.is_valid() && foreground_rect.covers(monitor_rect)
}

/// Measured pixel dimensions of a single projected strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripMetrics {
    pub width: u32,
    pub height: u32,
}

/// Computes pixel dimensions of a projected strip for horizontal or vertical orientation.
pub fn measure_strip(
    projection: &StripProjection,
    fonts: &dyn Fonts,
    taskbar_rect: Rect,
    edge: TaskbarEdge,
    dpi: u32,
) -> StripMetrics {
    let font_px = scale_f32(STRIP_FONT_LOGICAL_PX, dpi);
    let pad_x = scale_px(6, dpi).max(2) as u32;
    let pad_y = scale_px(4, dpi).max(2) as u32;
    let icon_sz = scale_px(14, dpi).max(10) as u32;
    let icon_gap = scale_px(4, dpi).max(2) as u32;
    let item_gap = scale_px(8, dpi).max(4) as u32;
    let compact_pad_x = scale_px(4, dpi).max(2) as u32;

    if edge.is_vertical() {
        let bar_w = taskbar_rect.width().max(1) as u32;
        let width = bar_w.saturating_sub(scale_px(4, dpi).max(0) as u32).max(1);
        let row_gap = scale_px(4, dpi).max(2) as u32;
        let mut total_h = pad_y.saturating_mul(2);
        for (idx, item) in projection.items.iter().enumerate() {
            let (_, th) = fonts.measure_text(&item.percent_text, dpi, font_px);
            let row_h = icon_sz + scale_px(2, dpi).max(1) as u32 + th.max(scale_px(12, dpi) as u32);
            if idx > 0 {
                total_h = total_h.saturating_add(row_gap);
            }
            total_h = total_h.saturating_add(row_h);
        }
        if let Some(badge) = &projection.badge_text {
            let (_, bh) = fonts.measure_text(badge, dpi, font_px);
            total_h = total_h
                .saturating_add(row_gap)
                .saturating_add(bh.max(scale_px(14, dpi) as u32));
        }
        return StripMetrics {
            width,
            height: total_h,
        };
    }

    let bar_h = taskbar_rect.height().max(1) as u32;
    let strip_h = bar_h.saturating_sub(scale_px(4, dpi).max(0) as u32).max(1);
    let side_pad = if matches!(projection.mode, CollapseMode::CompactPill) {
        compact_pad_x
    } else {
        pad_x
    };
    let mut width = side_pad.saturating_mul(2);
    for (idx, item) in projection.items.iter().enumerate() {
        if idx > 0 {
            width = width.saturating_add(item_gap);
        }
        let (tw, _) = fonts.measure_text(&item.percent_text, dpi, font_px);
        width = width
            .saturating_add(icon_sz)
            .saturating_add(icon_gap)
            .saturating_add(tw);
    }
    if let Some(badge) = &projection.badge_text {
        let (bw, _) = fonts.measure_text(badge, dpi, font_px);
        let badge_pad = scale_px(4, dpi).max(2) as u32;
        width = width
            .saturating_add(scale_px(5, dpi).max(3) as u32)
            .saturating_add(bw)
            .saturating_add(badge_pad.saturating_mul(2));
    }
    StripMetrics {
        width,
        height: strip_h,
    }
}

/// Validates a UIA/Win32 rect against taskbar bounds, rejecting zero/negative/out-of-bounds rects.
fn valid_taskbar_rect(rect: Rect, taskbar_rect: Rect) -> Option<Rect> {
    if !rect.is_valid() || !taskbar_rect.is_valid() {
        return None;
    }
    // Reject rects larger than the taskbar itself (e.g. corrupt/screen-wide containers).
    if rect.width() > taskbar_rect.width().saturating_add(4)
        || rect.height() > taskbar_rect.height().saturating_add(4)
    {
        return None;
    }
    rect.intersection(taskbar_rect)
}

/// A free span `[start, end)` along the taskbar's primary axis (X for horizontal, Y for vertical).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AxisSpan {
    start: i32,
    end: i32,
}

impl AxisSpan {
    const fn len(self) -> i32 {
        self.end.saturating_sub(self.start)
    }

    const fn is_valid(self) -> bool {
        self.end > self.start
    }
}

fn is_win10_leading_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Start" | "TrayButton" | "TrayDummySearchControl" | "SearchButton"
    )
}

fn is_win10_task_list_class(class_name: &str) -> bool {
    matches!(class_name, "MSTaskListWClass" | "MSTaskSwWClass")
}

fn is_win10_trailing_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "TrayNotifyWnd" | "ClockButton" | "DynamicContent2"
    )
}

fn is_language_bar_class(class_name: &str) -> bool {
    class_name == "CiceroUIWndFrame"
}

fn compute_win10_free_span(env: &ShellEnv, classic: &ClassicEnv) -> AxisSpan {
    let tb = env.taskbar_rect;
    let vertical = env.taskbar_edge.is_vertical();
    let gap = scale_px(4, env.dpi).max(2);
    let edge_pad = scale_px(2, env.dpi).max(1);
    let (bar_start, bar_end) = if vertical {
        (tb.top, tb.bottom)
    } else {
        (tb.left, tb.right)
    };
    let mid = bar_start + (bar_end - bar_start) / 2;

    let mut leading_end = bar_start + edge_pad;
    let mut rebar_end: Option<i32> = None;
    let mut has_task_list = false;
    let mut trailing_start: Option<i32> = None;

    for child in &classic.child_rects {
        let Some(r) = valid_taskbar_rect(child.rect, tb) else {
            continue;
        };
        let (c_start, c_end) = if vertical {
            (r.top, r.bottom)
        } else {
            (r.left, r.right)
        };
        let cls = child.class_name.as_str();
        if is_win10_task_list_class(cls) {
            has_task_list = true;
            leading_end = leading_end.max(c_end + gap);
        } else if cls == "ReBarWindow32" {
            rebar_end = Some(rebar_end.map_or(c_end + gap, |prev| prev.max(c_end + gap)));
        } else if is_win10_leading_class(cls) {
            leading_end = leading_end.max(c_end + gap);
        } else if is_win10_trailing_class(cls) {
            trailing_start =
                Some(trailing_start.map_or(c_start - gap, |prev| prev.min(c_start - gap)));
        } else if is_language_bar_class(cls) {
            let center = c_start + (c_end - c_start) / 2;
            if center >= mid {
                trailing_start =
                    Some(trailing_start.map_or(c_start - gap, |prev| prev.min(c_start - gap)));
            } else {
                leading_end = leading_end.max(c_end + gap);
            }
        }
    }

    // Only fall back to overarching ReBarWindow32 when no inner MSTaskListWClass/MSTaskSwWClass was reported.
    if !has_task_list && let Some(rb) = rebar_end {
        leading_end = leading_end.max(rb);
    }

    let final_trailing = trailing_start.unwrap_or_else(|| {
        let reserve = if vertical {
            scale_px(FALLBACK_RESERVE_VERT_PX, env.dpi)
        } else {
            scale_px(FALLBACK_RESERVE_HORIZ_PX, env.dpi)
        };
        bar_end - reserve
    });

    AxisSpan {
        start: leading_end,
        end: final_trailing.min(bar_end - edge_pad),
    }
}

fn is_win11_container_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Taskbar.TaskbarFrame"
            | "Taskbar.TaskbarBackground"
            | "TaskbarFrameRepeater"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "Windows.UI.Input.InputSite.WindowClass"
            | "DesktopWindowXamlSource"
    )
}

fn is_win11_tray_class(class_name: &str) -> bool {
    class_name.starts_with("SystemTray.")
        || matches!(
            class_name,
            "TrayNotifyWnd" | "ClockButton" | "NotificationAreaIcons"
        )
}

fn is_win11_widgets_class(class_name: &str) -> bool {
    class_name.contains("AugmentedEntryPoint") || class_name == "DynamicContent2"
}

fn is_win11_button_class(class_name: &str) -> bool {
    !is_win11_container_class(class_name)
        && !is_win11_tray_class(class_name)
        && !is_win11_widgets_class(class_name)
        && (class_name.starts_with("Taskbar.")
            || matches!(class_name, "Start" | "SearchButton" | "TrayButton"))
}

/// Computes candidate free spans for Windows 11 XAML taskbar (centered dual-candidate or left single-candidate).
/// Returns `(candidates, tray_edge_left)` ordered by preference (right-before-tray first).
fn compute_win11_candidates(env: &ShellEnv, win11: &Win11Env) -> Vec<AxisSpan> {
    let tb = env.taskbar_rect;
    let gap = scale_px(6, env.dpi).max(2);
    let edge_pad = scale_px(4, env.dpi).max(2);

    let mut uia_tray_left: Option<i32> = None;
    let mut widgets_right: Option<i32> = None;
    let mut button_min_left: Option<i32> = None;
    let mut button_max_right: Option<i32> = None;

    for el in &win11.uia_elements {
        let Some(r) = valid_taskbar_rect(el.rect, tb) else {
            continue;
        };
        let cls = el.class_name.as_str();
        // Split merged TaskbarFrameRepeater children by `SystemTray.*` prefix.
        if is_win11_tray_class(cls) {
            uia_tray_left = Some(uia_tray_left.map_or(r.left, |prev| prev.min(r.left)));
        } else if is_win11_widgets_class(cls) {
            widgets_right = Some(widgets_right.map_or(r.right, |prev| prev.max(r.right)));
        } else if is_win11_button_class(cls) {
            button_min_left = Some(button_min_left.map_or(r.left, |prev| prev.min(r.left)));
            button_max_right = Some(button_max_right.map_or(r.right, |prev| prev.max(r.right)));
        }
    }

    if let Some(start_rect) = win11.start_rect.and_then(|r| valid_taskbar_rect(r, tb)) {
        button_min_left =
            Some(button_min_left.map_or(start_rect.left, |prev| prev.min(start_rect.left)));
        button_max_right =
            Some(button_max_right.map_or(start_rect.right, |prev| prev.max(start_rect.right)));
    }

    // Tray-edge `min` lag guard: take leftmost edge of valid Win32 tray rect and validated UIA tray left edge.
    let win32_tray_left = valid_taskbar_rect(win11.tray_rect, tb).map(|r| r.left);
    let tray_left = match (win32_tray_left, uia_tray_left) {
        (Some(w), Some(u)) => w.min(u),
        (Some(w), None) => w,
        (None, Some(u)) => u,
        (None, None) => tb.right - scale_px(FALLBACK_RESERVE_HORIZ_PX, env.dpi),
    };
    let right_limit = (tray_left - gap).min(tb.right - edge_pad);

    let left_after_widgets = match widgets_right {
        Some(wr) => (wr + gap).max(tb.left + edge_pad),
        None if win11.widgets_enabled => tb.left + scale_px(FALLBACK_WIDGETS_RESERVE_PX, env.dpi),
        None => tb.left + edge_pad,
    };

    if win11.aligned_center {
        let mut candidates = Vec::with_capacity(2);
        // Right candidate (preferred): after last task button (or conservative midpoint when UIA absent).
        let right_start = match button_max_right {
            Some(br) => (br + gap).max(left_after_widgets),
            None => (tb.left + (tb.width() * 55) / 100).max(left_after_widgets),
        };
        let right_span = AxisSpan {
            start: right_start,
            end: right_limit,
        };
        if right_span.is_valid() {
            candidates.push(right_span);
        }
        // Left candidate (fallback or richer fit): between Widgets/left edge and Start/first button.
        if let Some(first_left) = button_min_left {
            let left_span = AxisSpan {
                start: left_after_widgets,
                end: (first_left - gap).min(right_limit),
            };
            if left_span.is_valid() {
                candidates.push(left_span);
            }
        }
        candidates
    } else {
        // Left-aligned single candidate after buttons/widgets before tray.
        let start = match button_max_right {
            Some(br) => (br + gap).max(left_after_widgets),
            None => {
                (tb.left + scale_px(FALLBACK_RESERVE_HORIZ_PX, env.dpi)).max(left_after_widgets)
            }
        };
        let span = AxisSpan {
            start,
            end: right_limit,
        };
        if span.is_valid() {
            vec![span]
        } else {
            Vec::new()
        }
    }
}

/// Anchors the flyout card adjacent to `strip_rect` on the interior side of `taskbar_edge`,
/// compensates for DWM invisible frame margins, and clamps strictly inside `work_area`.
pub fn anchor_flyout(
    strip_rect: Rect,
    card_width: u32,
    card_height: u32,
    edge: TaskbarEdge,
    work_area: Rect,
    insets: FrameInsets,
    dpi: u32,
) -> Rect {
    let gap = scale_px(6, dpi).max(2);
    let w = card_width.max(1) as i32;
    let h = card_height.max(1) as i32;

    // Place the *visible* extended frame first, then expand by invisible DWM insets.
    let (mut vis_left, mut vis_top) = match edge {
        TaskbarEdge::Bottom => (strip_rect.right - w, strip_rect.top - gap - h),
        TaskbarEdge::Top => (strip_rect.right - w, strip_rect.bottom + gap),
        TaskbarEdge::Left => (strip_rect.right + gap, strip_rect.bottom - h),
        TaskbarEdge::Right => (strip_rect.left - gap - w, strip_rect.bottom - h),
    };

    if work_area.is_valid() {
        let min_x = work_area.left;
        let max_x = (work_area.right - w).max(min_x);
        let min_y = work_area.top;
        let max_y = (work_area.bottom - h).max(min_y);
        vis_left = vis_left.clamp(min_x, max_x);
        vis_top = vis_top.clamp(min_y, max_y);
    }

    Rect::new(
        vis_left - insets.left,
        vis_top - insets.top,
        vis_left + w + insets.right,
        vis_top + h + insets.bottom,
    )
}

/// Evaluates collapse fit across candidate spans and returns `(best_span, best_projection, metrics)`.
fn pick_best_fit(
    projected: &[super::controller::ProjectedEntry],
    density: super::model::DensityPreference,
    spans: &[AxisSpan],
    fonts: &dyn Fonts,
    taskbar_rect: Rect,
    edge: TaskbarEdge,
    dpi: u32,
) -> Option<(AxisSpan, StripProjection, StripMetrics)> {
    let modes = candidate_collapse_modes(projected.len(), density);
    if modes.is_empty() || spans.is_empty() {
        return None;
    }
    let vertical = edge.is_vertical();
    let mut best: Option<(usize, usize, AxisSpan, StripProjection, StripMetrics)> = None;

    for (span_idx, &span) in spans.iter().enumerate() {
        let avail = span.len();
        if avail <= 0 {
            continue;
        }
        for (mode_rank, &mode) in modes.iter().enumerate() {
            let proj = build_strip_projection(projected, mode);
            let metrics = measure_strip(&proj, fonts, taskbar_rect, edge, dpi);
            let needed = if vertical {
                metrics.height as i32
            } else {
                metrics.width as i32
            };
            if needed <= avail {
                let replace = match &best {
                    None => true,
                    Some((best_rank, best_span_idx, ..)) => {
                        // Prefer richer collapse mode (lower rank); tie-break by preferred span order (right-before-tray = 0).
                        mode_rank < *best_rank
                            || (mode_rank == *best_rank && span_idx < *best_span_idx)
                    }
                };
                if replace {
                    best = Some((mode_rank, span_idx, span, proj, metrics));
                }
                break;
            }
        }
    }

    best.map(|(_, _, span, proj, metrics)| (span, proj, metrics))
}

fn place_strip_in_span(
    span: AxisSpan,
    metrics: StripMetrics,
    taskbar_rect: Rect,
    edge: TaskbarEdge,
) -> Rect {
    if edge.is_vertical() {
        let w = metrics.width as i32;
        let h = metrics.height as i32;
        let left = taskbar_rect.left + (taskbar_rect.width() - w) / 2;
        let top = (span.end - h).max(span.start);
        Rect::new(left, top, left + w, top + h)
    } else {
        let w = metrics.width as i32;
        let h = metrics.height as i32;
        let top = taskbar_rect.top + (taskbar_rect.height() - h) / 2;
        let left = (span.end - w).max(span.start);
        Rect::new(left, top, left + w, top + h)
    }
}

/// Full pure layout & lifecycle solver (Seam 1B entry point).
#[allow(clippy::too_many_arguments)]
pub fn solve_layout(
    entries: &[TaskbarDeviceEntry],
    config: &TaskbarWidgetConfig,
    env: &ShellEnv,
    fonts: &dyn Fonts,
    hysteresis: &mut WidthHysteresis,
    last_explorer_generation: u64,
    flyout_size: Option<(u32, u32)>,
    flyout_insets: FrameInsets,
    now: Instant,
) -> LayoutResult {
    let vertical = env.taskbar_edge.is_vertical();
    let mut directives = Vec::new();
    let empty_projection = StripProjection {
        mode: CollapseMode::HiddenInsufficientSpace,
        items: Vec::new(),
        badge_text: None,
    };

    if env.explorer_generation != last_explorer_generation {
        directives.push(HostDirective::DetachAndReattach);
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ReleaseBuffers);
        hysteresis.clear();
    }

    if env.system_paused {
        directives.push(HostDirective::PauseBackground(true));
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ReleaseBuffers);
        directives.push(HostDirective::Hide);
        return LayoutResult {
            strip_rect: None,
            flyout_rect: None,
            projection: empty_projection,
            visibility: WidgetVisibility::HiddenPaused,
            click_through: false,
            vertical,
            directives,
        };
    } else {
        directives.push(HostDirective::PauseBackground(false));
    }

    if env.fullscreen_active {
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ReleaseBuffers);
        directives.push(HostDirective::Hide);
        return LayoutResult {
            strip_rect: None,
            flyout_rect: None,
            projection: empty_projection,
            visibility: WidgetVisibility::HiddenFullscreen,
            click_through: false,
            vertical,
            directives,
        };
    }

    if env.auto_hide_tucked {
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ClickThrough(true));
        directives.push(HostDirective::Hide);
        return LayoutResult {
            strip_rect: None,
            flyout_rect: None,
            projection: empty_projection,
            visibility: WidgetVisibility::HiddenAutoHideTucked,
            click_through: true,
            vertical,
            directives,
        };
    }

    let projected = project_entries(entries, config);
    if !config.enabled || projected.is_empty() || !env.taskbar_rect.is_valid() {
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ReleaseBuffers);
        directives.push(HostDirective::Hide);
        return LayoutResult {
            strip_rect: None,
            flyout_rect: None,
            projection: empty_projection,
            visibility: WidgetVisibility::HiddenNoEntries,
            click_through: false,
            vertical,
            directives,
        };
    }

    let spans: Vec<AxisSpan> = match &env.shell_kind {
        ShellKind::Classic(classic) => {
            let span = compute_win10_free_span(env, classic);
            if span.is_valid() {
                vec![span]
            } else {
                Vec::new()
            }
        }
        ShellKind::Win11Xaml(win11) => {
            if is_laid_out_classic(env.os_build, win11.mstask_list_visible) {
                let classic_fallback = ClassicEnv {
                    child_rects: win11.uia_elements.clone(),
                };
                let span = compute_win10_free_span(env, &classic_fallback);
                if span.is_valid() {
                    vec![span]
                } else {
                    Vec::new()
                }
            } else {
                compute_win11_candidates(env, win11)
            }
        }
    };

    let Some((span, projection, mut metrics)) = pick_best_fit(
        &projected,
        config.density,
        &spans,
        fonts,
        env.taskbar_rect,
        env.taskbar_edge,
        env.dpi,
    ) else {
        directives.push(HostDirective::CloseFlyout);
        directives.push(HostDirective::ReleaseBuffers);
        directives.push(HostDirective::Hide);
        return LayoutResult {
            strip_rect: None,
            flyout_rect: None,
            projection: empty_projection,
            visibility: WidgetVisibility::HiddenInsufficientSpace,
            click_through: false,
            vertical,
            directives,
        };
    };

    // Stabilize strip width (horizontal only) within available span to stop 99%->100% / 10%->9% jitter.
    if !vertical {
        let stabilized = hysteresis.stabilize(
            metrics.width,
            projection.items.len(),
            projection.mode,
            env.dpi,
            vertical,
            now,
        );
        metrics.width = stabilized.min(span.len().max(1) as u32);
    }

    let strip_rect = place_strip_in_span(span, metrics, env.taskbar_rect, env.taskbar_edge);
    let flyout_rect = flyout_size.map(|(fw, fh)| {
        anchor_flyout(
            strip_rect,
            fw,
            fh,
            env.taskbar_edge,
            env.work_area,
            flyout_insets,
            env.dpi,
        )
    });

    directives.push(HostDirective::ClickThrough(false));
    directives.push(HostDirective::Show);
    directives.push(HostDirective::EnsureTopZOrder);

    LayoutResult {
        strip_rect: Some(strip_rect),
        flyout_rect,
        projection,
        visibility: WidgetVisibility::Visible,
        click_through: false,
        vertical,
        directives,
    }
}
