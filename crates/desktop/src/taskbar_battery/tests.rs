//! Comprehensive Seam 1 (headless controller + Win10/Win11 layout/lifecycle),
//! Seam 2 (real DirectWrite premultiplied BGRA surface + contrast contract), and
//! isolated in-process Win32 `untie_thread_input` tests.
//!
//! Zero contact with real Explorer / `Shell_TrayWnd` or user registry settings.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::LPARAM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, WINDOW_EX_STYLE, WNDCLASSEXW,
    WS_CHILD, WS_POPUP,
};
use windows::core::w;

use super::TaskbarBatteryHost;
use super::controller::{
    CollapseMode, FlyoutMachine, FlyoutMode, HOVER_DISMISS_DELAY, TaskbarController,
    WIDTH_HYSTERESIS_HOLD, WidgetVisibility, WidthHysteresis, build_strip_projection,
    project_entries,
};
use super::layout::{
    ClassicEnv, FALLBACK_RESERVE_HORIZ_PX, FALLBACK_RESERVE_VERT_PX, Fonts, HostDirective,
    LabeledRect, ShellEnv, ShellKind, Win11Env, anchor_flyout, is_fullscreen_active,
    is_laid_out_classic, solve_layout,
};
use super::model::{
    BatterySeverity, ConnectionBadge, DensityPreference, DeviceIconKind, FrameInsets, Rect,
    TaskbarDeviceEntry, TaskbarEdge, TaskbarWidgetConfig, TaskbarWidgetEvent, TelemetrySource,
    WidgetPalette, contrast_ratio, scale_px,
};
use super::surface::{
    DWriteEngine, HIT_TEST_ALPHA_FLOOR, PremultipliedSurface, RenderOutcome, StripRenderer,
    draw_device_icon, render_flyout_card,
};

struct MockFonts;

impl Fonts for MockFonts {
    fn measure_text(&self, text: &str, dpi: u32, px_size: f32) -> (u32, u32) {
        let char_w = (px_size * 0.62).ceil() as u32;
        let _ = dpi;
        (
            (text.chars().count() as u32) * char_w,
            px_size.ceil() as u32,
        )
    }
}

fn entry(
    key: &str,
    icon: DeviceIconKind,
    percent: u8,
    charging: bool,
    voltage_mv: Option<u16>,
) -> TaskbarDeviceEntry {
    TaskbarDeviceEntry {
        logical_key: key.to_string(),
        plugin_id: format!("plugin.{key}"),
        name: format!("Rig {key}"),
        short_name: key.to_string(),
        icon,
        connection: ConnectionBadge::Wireless24g,
        percent,
        charging,
        power_saving: false,
        voltage_mv,
        source: TelemetrySource::Push,
        age_secs: 4,
    }
}

fn enabled_config() -> TaskbarWidgetConfig {
    TaskbarWidgetConfig {
        enabled: true,
        density: DensityPreference::Adaptive,
        low_battery_threshold: 20,
        hidden_logical_keys: Vec::new(),
    }
}

fn base_win10_env(edge: TaskbarEdge, dpi: u32, classic: ClassicEnv) -> ShellEnv {
    let monitor = Rect::new(0, 0, 1920, 1080);
    let thickness = scale_px(if edge.is_vertical() { 62 } else { 40 }, dpi);
    let (taskbar, work_area) = match edge {
        TaskbarEdge::Bottom => (
            Rect::new(0, 1080 - thickness, 1920, 1080),
            Rect::new(0, 0, 1920, 1080 - thickness),
        ),
        TaskbarEdge::Top => (
            Rect::new(0, 0, 1920, thickness),
            Rect::new(0, thickness, 1920, 1080),
        ),
        TaskbarEdge::Left => (
            Rect::new(0, 0, thickness, 1080),
            Rect::new(thickness, 0, 1920, 1080),
        ),
        TaskbarEdge::Right => (
            Rect::new(1920 - thickness, 0, 1920, 1080),
            Rect::new(0, 0, 1920 - thickness, 1080),
        ),
    };
    ShellEnv {
        os_build: 19_045,
        taskbar_edge: edge,
        taskbar_rect: taskbar,
        monitor_rect: monitor,
        work_area,
        dpi,
        light_taskbar: false,
        auto_hide_tucked: false,
        fullscreen_active: false,
        system_paused: false,
        explorer_generation: 1,
        shell_kind: ShellKind::Classic(classic),
    }
}

fn base_win11_env(dpi: u32, win11: Win11Env) -> ShellEnv {
    let h = scale_px(48, dpi);
    ShellEnv {
        os_build: 22_631,
        taskbar_edge: TaskbarEdge::Bottom,
        taskbar_rect: Rect::new(0, 1080 - h, 1920, 1080),
        monitor_rect: Rect::new(0, 0, 1920, 1080),
        work_area: Rect::new(0, 0, 1920, 1080 - h),
        dpi,
        light_taskbar: false,
        auto_hide_tucked: false,
        fullscreen_active: false,
        system_paused: false,
        explorer_generation: 1,
        shell_kind: ShellKind::Win11Xaml(win11),
    }
}

// ---------- Seam 1A: Controller, severity ordering, collapse, hysteresis, flyout ----------

#[test]
fn seam1a_filters_hidden_rejects_over_100_and_orders_severity() {
    let cfg = TaskbarWidgetConfig {
        enabled: true,
        density: DensityPreference::Adaptive,
        low_battery_threshold: 25,
        hidden_logical_keys: vec!["hidden".to_string()],
    };
    let entries = vec![
        entry("invalid", DeviceIconKind::Mouse, 101, false, None),
        entry("hidden", DeviceIconKind::Keyboard, 5, false, None),
        entry("normal_b", DeviceIconKind::Mouse, 80, false, None),
        entry("normal_a", DeviceIconKind::Keyboard, 80, false, None),
        entry("charging_high", DeviceIconKind::Headset, 75, true, None),
        entry("low_charging", DeviceIconKind::Mouse, 15, true, None),
        entry("low_22", DeviceIconKind::Gamepad, 22, false, None),
        entry("crit_10", DeviceIconKind::Receiver, 10, true, None),
        entry("crit_04", DeviceIconKind::DacAmp, 4, false, None),
    ];

    let projected = project_entries(&entries, &cfg);
    let keys: Vec<&str> = projected
        .iter()
        .map(|p| p.entry.logical_key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec![
            "crit_04",
            "crit_10",
            "low_charging",
            "low_22",
            "charging_high",
            "normal_a",
            "normal_b",
        ]
    );
    assert_eq!(projected[0].severity, BatterySeverity::Critical);
    assert_eq!(projected[1].severity, BatterySeverity::Critical);
    assert_eq!(projected[2].severity, BatterySeverity::Low);
    assert_eq!(projected[3].severity, BatterySeverity::Low);
    assert_eq!(projected[4].severity, BatterySeverity::Charging);
    assert_eq!(projected[5].severity, BatterySeverity::Normal);
}

#[test]
fn seam1a_threshold_is_clamped_to_10_50() {
    let low_cfg = TaskbarWidgetConfig {
        low_battery_threshold: 3,
        ..enabled_config()
    };
    let p_low = project_entries(
        &[entry("m", DeviceIconKind::Mouse, 10, false, None)],
        &low_cfg,
    );
    assert_eq!(p_low[0].severity, BatterySeverity::Critical);

    let hi_cfg = TaskbarWidgetConfig {
        low_battery_threshold: 95,
        ..enabled_config()
    };
    let p_hi = project_entries(
        &[entry("m", DeviceIconKind::Mouse, 55, false, None)],
        &hi_cfg,
    );
    assert_eq!(p_hi[0].severity, BatterySeverity::Normal);
    let p_50 = project_entries(
        &[entry("m", DeviceIconKind::Mouse, 50, false, None)],
        &hi_cfg,
    );
    assert_eq!(p_50[0].severity, BatterySeverity::Low);
}

#[test]
fn seam1a_width_hysteresis_prevents_jitter_until_hold_expires() {
    let mut h = WidthHysteresis::default();
    let t0 = Instant::now();
    assert_eq!(h.stabilize(64, 1, CollapseMode::Inline, 96, false, t0), 64);
    assert_eq!(
        h.stabilize(
            58,
            1,
            CollapseMode::Inline,
            96,
            false,
            t0 + Duration::from_secs(2)
        ),
        64
    );
    assert_eq!(
        h.stabilize(
            70,
            1,
            CollapseMode::Inline,
            96,
            false,
            t0 + Duration::from_secs(3)
        ),
        70
    );
    assert_eq!(
        h.stabilize(
            58,
            1,
            CollapseMode::Inline,
            96,
            false,
            t0 + Duration::from_secs(3) + WIDTH_HYSTERESIS_HOLD
        ),
        58
    );
}

#[test]
fn seam1a_flyout_state_machine_hover_pin_dismiss_and_row_click() {
    let mut f = FlyoutMachine::new();
    let t0 = Instant::now();

    f.on_strip_enter();
    assert_eq!(f.mode(), FlyoutMode::HoverPreview);

    f.on_strip_leave(t0);
    assert!(!f.tick(t0 + Duration::from_millis(200)));
    assert_eq!(f.mode(), FlyoutMode::HoverPreview);

    // Entering flyout cancels dismiss deadline.
    f.on_flyout_enter();
    assert!(!f.tick(t0 + HOVER_DISMISS_DELAY + Duration::from_secs(1)));
    assert_eq!(f.mode(), FlyoutMode::HoverPreview);

    // Leaving both closes after 350 ms.
    let t1 = t0 + Duration::from_secs(2);
    f.on_flyout_leave(t1);
    assert!(f.tick(t1 + HOVER_DISMISS_DELAY));
    assert_eq!(f.mode(), FlyoutMode::Closed);

    // Click toggles pinned; Esc, outside-click, foreground close immediately.
    f.on_strip_click();
    assert_eq!(f.mode(), FlyoutMode::Pinned);
    f.on_strip_leave(t1);
    assert!(!f.tick(t1 + Duration::from_secs(10)));
    assert_eq!(f.mode(), FlyoutMode::Pinned);
    assert!(f.on_escape());
    assert_eq!(f.mode(), FlyoutMode::Closed);

    f.on_strip_click();
    assert!(f.on_outside_click());
    assert_eq!(f.mode(), FlyoutMode::Closed);

    f.on_strip_click();
    assert!(f.on_foreground_change());
    assert_eq!(f.mode(), FlyoutMode::Closed);

    // Row click emits OpenDevice and closes.
    f.on_strip_click();
    let ev = f.on_row_click("plugin.mouse".to_string());
    assert_eq!(
        ev,
        TaskbarWidgetEvent::OpenDevice {
            plugin_id: "plugin.mouse".to_string()
        }
    );
    assert_eq!(f.mode(), FlyoutMode::Closed);

    // Controller click_flyout_row wires index to projected plugin_id.
    let mut ctrl = TaskbarController::new(enabled_config());
    ctrl.set_entries(vec![
        entry("high", DeviceIconKind::Mouse, 90, false, None),
        entry("low", DeviceIconKind::Keyboard, 12, false, None),
    ]);
    ctrl.flyout.on_strip_click();
    assert_eq!(
        ctrl.click_flyout_row(0),
        Some(TaskbarWidgetEvent::OpenDevice {
            plugin_id: "plugin.low".to_string()
        })
    );
    assert!(!ctrl.flyout.is_open());
}

// ---------- Seam 1B: Win10 classic, Win11 XAML, DPI, lifecycle, flyout anchoring ----------

#[test]
fn seam1b_adaptive_inline_for_3_and_collapse_for_4_plus() {
    let fonts = MockFonts;
    let mut h = WidthHysteresis::default();
    let now = Instant::now();
    let classic = ClassicEnv {
        child_rects: vec![
            LabeledRect::new("MSTaskListWClass", Rect::new(200, 1040, 800, 1080)),
            LabeledRect::new("TrayNotifyWnd", Rect::new(1650, 1040, 1920, 1080)),
        ],
    };
    let env = base_win10_env(TaskbarEdge::Bottom, 96, classic);

    let three = vec![
        entry("a", DeviceIconKind::Mouse, 88, false, None),
        entry("b", DeviceIconKind::Keyboard, 62, true, None),
        entry("c", DeviceIconKind::Headset, 40, false, None),
    ];
    let r3 = solve_layout(
        &three,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r3.visibility, WidgetVisibility::Visible);
    assert_eq!(r3.projection.mode, CollapseMode::Inline);
    assert_eq!(r3.projection.items.len(), 3);
    assert!(r3.strip_rect.unwrap().right <= 1650);

    let mut four = three;
    four.push(entry("d", DeviceIconKind::Gamepad, 8, false, None));
    let r4 = solve_layout(
        &four,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r4.visibility, WidgetVisibility::Visible);
    assert_eq!(
        r4.projection.mode,
        CollapseMode::PriorityPlusBadge { hidden_count: 3 }
    );
    assert_eq!(r4.projection.items[0].entry.logical_key, "d");
    assert_eq!(r4.projection.badge_text.as_deref(), Some("+3"));
}

#[test]
fn seam1b_win10_four_edges_obstacles_and_fallback_reserves() {
    let fonts = MockFonts;
    let now = Instant::now();
    let entries = vec![
        entry("m", DeviceIconKind::Mouse, 75, false, None),
        entry("k", DeviceIconKind::Keyboard, 55, false, None),
    ];

    // Bottom edge with DynamicContent2 + CiceroUIWndFrame + ClockButton.
    let classic = ClassicEnv {
        child_rects: vec![
            LabeledRect::new("MSTaskListWClass", Rect::new(180, 1040, 1100, 1080)),
            LabeledRect::new("DynamicContent2", Rect::new(1480, 1040, 1600, 1080)),
            LabeledRect::new("CiceroUIWndFrame", Rect::new(1600, 1040, 1660, 1080)),
            LabeledRect::new("TrayNotifyWnd", Rect::new(1660, 1040, 1840, 1080)),
            LabeledRect::new("ClockButton", Rect::new(1840, 1040, 1920, 1080)),
        ],
    };
    let env_bot = base_win10_env(TaskbarEdge::Bottom, 96, classic);
    let mut h = WidthHysteresis::default();
    let r_bot = solve_layout(
        &entries,
        &enabled_config(),
        &env_bot,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_bot.visibility, WidgetVisibility::Visible);
    assert!(r_bot.strip_rect.unwrap().right < 1480);
    assert!(r_bot.strip_rect.unwrap().left > 1100);

    // Missing tray obstacles => horizontal fallback reserve 160px DPI-scaled.
    let env_fallback = base_win10_env(TaskbarEdge::Bottom, 144, ClassicEnv::default());
    let r_fb = solve_layout(
        &entries,
        &enabled_config(),
        &env_fallback,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_fb.visibility, WidgetVisibility::Visible);
    let expected_right = 1920 - scale_px(FALLBACK_RESERVE_HORIZ_PX, 144);
    assert!(r_fb.strip_rect.unwrap().right <= expected_right);

    // Vertical Left & Right taskbars stack vertically and honor vertical fallback reserve 72px.
    for edge in [TaskbarEdge::Left, TaskbarEdge::Right] {
        let env_v = base_win10_env(edge, 120, ClassicEnv::default());
        let r_v = solve_layout(
            &entries,
            &enabled_config(),
            &env_v,
            &fonts,
            &mut h,
            1,
            None,
            FrameInsets::default(),
            now,
        );
        assert!(r_v.vertical);
        assert_eq!(r_v.visibility, WidgetVisibility::Visible);
        let sr = r_v.strip_rect.unwrap();
        assert!(sr.bottom <= 1080 - scale_px(FALLBACK_RESERVE_VERT_PX, 120));
        assert!(sr.height() > sr.width() / 2);
    }

    // Top edge also places inside top taskbar.
    let env_top = base_win10_env(TaskbarEdge::Top, 96, ClassicEnv::default());
    let r_top = solve_layout(
        &entries,
        &enabled_config(),
        &env_top,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_top.visibility, WidgetVisibility::Visible);
    assert!(r_top.strip_rect.unwrap().bottom <= 40);

    // Extremely tight gap => HiddenInsufficientSpace (never overlaps).
    let tight = ClassicEnv {
        child_rects: vec![
            LabeledRect::new("MSTaskListWClass", Rect::new(0, 1040, 1640, 1080)),
            LabeledRect::new("TrayNotifyWnd", Rect::new(1655, 1040, 1920, 1080)),
        ],
    };
    let env_tight = base_win10_env(TaskbarEdge::Bottom, 96, tight);
    let r_tight = solve_layout(
        &entries,
        &enabled_config(),
        &env_tight,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(
        r_tight.visibility,
        WidgetVisibility::HiddenInsufficientSpace
    );
    assert!(r_tight.strip_rect.is_none());
}

#[test]
fn seam1b_win11_laid_out_classic_dual_candidate_split_lag_guard_and_invalid_uia() {
    let fonts = MockFonts;
    let now = Instant::now();
    let entries = vec![
        entry("m", DeviceIconKind::Mouse, 70, false, None),
        entry("k", DeviceIconKind::Keyboard, 45, false, None),
        entry("h", DeviceIconKind::Headset, 85, false, None),
    ];

    assert!(is_laid_out_classic(19_045, false));
    assert!(!is_laid_out_classic(22_631, false));
    assert!(is_laid_out_classic(22_631, true));

    // Centered mode: right side crowded, left side spacious -> chooses left candidate!
    let mut h = WidthHysteresis::default();
    let win11_left_wins = Win11Env {
        aligned_center: true,
        widgets_enabled: true,
        uia_elements: vec![
            LabeledRect::new(
                "Taskbar.AugmentedEntryPointButton",
                Rect::new(12, 1032, 140, 1080),
            ),
            LabeledRect::new(
                "Taskbar.ExperienceToggleButton",
                Rect::new(720, 1032, 768, 1080),
            ),
            LabeledRect::new(
                "Taskbar.TaskListButtonAutomationPeer",
                Rect::new(780, 1032, 1620, 1080),
            ),
            // Merged container child with `SystemTray.` prefix
            LabeledRect::new(
                "SystemTray.OmniButtonLeft",
                Rect::new(1680, 1032, 1780, 1080),
            ),
            LabeledRect::new("SystemTray.ClockElement", Rect::new(1780, 1032, 1920, 1080)),
            // Invalid rects (zero size and absurd screen-wide rect) must be rejected.
            LabeledRect::new("SystemTray.CorruptZero", Rect::new(500, 1032, 500, 1080)),
            LabeledRect::new("SystemTray.CorruptHuge", Rect::new(0, 0, 1920, 1080)),
        ],
        // Stale Win32 tray rect further right than UIA tray edge => min lag guard picks 1680!
        tray_rect: Rect::new(1750, 1032, 1920, 1080),
        start_rect: Some(Rect::new(720, 1032, 768, 1080)),
        mstask_list_visible: false,
    };
    let env_c = base_win11_env(96, win11_left_wins);
    let r_c = solve_layout(
        &entries,
        &enabled_config(),
        &env_c,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_c.visibility, WidgetVisibility::Visible);
    assert_eq!(r_c.projection.mode, CollapseMode::Inline);
    let sr = r_c.strip_rect.unwrap();
    assert!(
        sr.left >= 140 && sr.right < 720,
        "expected left candidate, got {sr:?}"
    );

    // Lag guard: when Win32 tray_rect is further left than UIA tray, choose min (Win32).
    let win11_lag = Win11Env {
        aligned_center: false,
        widgets_enabled: false,
        uia_elements: vec![
            LabeledRect::new(
                "Taskbar.TaskListButtonAutomationPeer",
                Rect::new(80, 1032, 600, 1080),
            ),
            LabeledRect::new("SystemTray.NormalButton", Rect::new(1760, 1032, 1920, 1080)),
        ],
        tray_rect: Rect::new(1640, 1032, 1920, 1080),
        start_rect: None,
        mstask_list_visible: false,
    };
    let env_lag = base_win11_env(96, win11_lag);
    let r_lag = solve_layout(
        &entries,
        &enabled_config(),
        &env_lag,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_lag.visibility, WidgetVisibility::Visible);
    assert!(r_lag.strip_rect.unwrap().right <= 1640 - 6);

    // All UIA invalid + invalid Win32 tray => conservative fallback reserve keeps strip clear of right edge.
    let win11_empty = Win11Env {
        aligned_center: true,
        widgets_enabled: false,
        uia_elements: vec![LabeledRect::new(
            "SystemTray.Bad",
            Rect::new(100, 1050, 100, 1050),
        )],
        tray_rect: Rect::default(),
        start_rect: None,
        mstask_list_visible: false,
    };
    let env_empty = base_win11_env(192, win11_empty);
    let r_empty = solve_layout(
        &entries,
        &enabled_config(),
        &env_empty,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_empty.visibility, WidgetVisibility::Visible);
    assert!(r_empty.strip_rect.unwrap().right <= 1920 - scale_px(FALLBACK_RESERVE_HORIZ_PX, 192));
}

#[test]
fn seam1b_lifecycle_directives_and_fullscreen_shell_class_exclusion() {
    let fonts = MockFonts;
    let now = Instant::now();
    let entries = vec![entry("m", DeviceIconKind::Mouse, 50, false, None)];
    let mut h = WidthHysteresis::default();

    // Shell classes never trigger fullscreen.
    let mon = Rect::new(0, 0, 1920, 1080);
    assert!(!is_fullscreen_active(false, mon, mon, "Progman"));
    assert!(!is_fullscreen_active(false, mon, mon, "WorkerW"));
    assert!(!is_fullscreen_active(false, mon, mon, "Shell_TrayWnd"));
    assert!(is_fullscreen_active(false, mon, mon, "GameWindowClass"));
    assert!(is_fullscreen_active(true, Rect::default(), mon, "Progman"));

    // Auto-hide tucked -> ClickThrough(true) + Hide.
    let mut env = base_win10_env(TaskbarEdge::Bottom, 96, ClassicEnv::default());
    env.auto_hide_tucked = true;
    let r_ah = solve_layout(
        &entries,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert!(r_ah.click_through);
    assert!(r_ah.directives.contains(&HostDirective::ClickThrough(true)));
    assert!(r_ah.directives.contains(&HostDirective::Hide));

    // Fullscreen -> Hide + CloseFlyout + ReleaseBuffers.
    env.auto_hide_tucked = false;
    env.fullscreen_active = true;
    let r_fs = solve_layout(
        &entries,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_fs.visibility, WidgetVisibility::HiddenFullscreen);
    assert!(r_fs.directives.contains(&HostDirective::CloseFlyout));
    assert!(r_fs.directives.contains(&HostDirective::ReleaseBuffers));

    // System paused -> PauseBackground(true) + ReleaseBuffers.
    env.fullscreen_active = false;
    env.system_paused = true;
    let r_pause = solve_layout(
        &entries,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert_eq!(r_pause.visibility, WidgetVisibility::HiddenPaused);
    assert!(
        r_pause
            .directives
            .contains(&HostDirective::PauseBackground(true))
    );
    assert!(r_pause.directives.contains(&HostDirective::ReleaseBuffers));

    // Explorer generation bump -> DetachAndReattach + ReleaseBuffers.
    env.system_paused = false;
    env.explorer_generation = 2;
    let r_re = solve_layout(
        &entries,
        &enabled_config(),
        &env,
        &fonts,
        &mut h,
        1,
        None,
        FrameInsets::default(),
        now,
    );
    assert!(r_re.directives.contains(&HostDirective::DetachAndReattach));
    assert!(r_re.directives.contains(&HostDirective::ReleaseBuffers));
}

#[test]
fn seam1b_flyout_anchoring_four_edges_clamp_and_dwm_insets() {
    let insets = FrameInsets {
        left: 7,
        top: 0,
        right: 7,
        bottom: 7,
    };
    let work = Rect::new(0, 0, 1920, 1032);
    let bottom_strip = Rect::new(1500, 1036, 1620, 1076);
    let r_bot = anchor_flyout(
        bottom_strip,
        280,
        140,
        TaskbarEdge::Bottom,
        work,
        insets,
        96,
    );
    assert_eq!(r_bot.bottom - insets.bottom, bottom_strip.top - 6);
    assert!(r_bot.bottom - insets.bottom <= work.bottom);
    assert_eq!(r_bot.right - insets.right, bottom_strip.right);

    let top_work = Rect::new(0, 48, 1920, 1080);
    let top_strip = Rect::new(1780, 4, 1910, 44);
    let r_top = anchor_flyout(top_strip, 280, 140, TaskbarEdge::Top, top_work, insets, 96);
    assert!(r_top.top + insets.top >= top_work.top);
    assert!(r_top.right - insets.right <= top_work.right);

    let left_work = Rect::new(62, 0, 1920, 1080);
    let left_strip = Rect::new(4, 900, 58, 1000);
    let r_left = anchor_flyout(
        left_strip,
        280,
        140,
        TaskbarEdge::Left,
        left_work,
        insets,
        96,
    );
    assert!(r_left.left + insets.left >= left_work.left);
    assert!(r_left.bottom - insets.bottom <= left_work.bottom);

    let right_work = Rect::new(0, 0, 1858, 1080);
    let right_strip = Rect::new(1862, 900, 1916, 1000);
    let r_right = anchor_flyout(
        right_strip,
        280,
        140,
        TaskbarEdge::Right,
        right_work,
        insets,
        96,
    );
    assert!(r_right.right - insets.right <= right_work.right);
}

// ---------- Seam 2: Real DirectWrite premultiplied BGRA surface & contrast contract ----------

#[test]
fn seam2_premultiplied_bgra_floor_bounds_and_dpi_sweep() {
    let entries = vec![
        entry("m", DeviceIconKind::Mouse, 15, true, Some(3950)),
        entry("k", DeviceIconKind::Keyboard, 88, false, None),
    ];
    let projected = project_entries(&entries, &enabled_config());
    let projection = build_strip_projection(&projected, CollapseMode::Inline);
    let mut renderer = StripRenderer::new();

    for dpi in [96u32, 120, 144, 192] {
        for light in [false, true] {
            let w = scale_px(150, dpi) as u32;
            let h = scale_px(36, dpi) as u32;
            let out = renderer.render(w, h, dpi, light, false, &projection);
            assert_eq!(out, RenderOutcome::Rendered);
            assert!(
                renderer.surface.is_premultiplied(),
                "premultiplied BGRA violated at dpi={dpi} light={light}"
            );
            // Verify hit-test alpha floor on corner padding pixel (0, 0).
            assert_eq!(renderer.surface.pixels[0], 0);
            assert_eq!(renderer.surface.pixels[1], 0);
            assert_eq!(renderer.surface.pixels[2], 0);
            assert_eq!(renderer.surface.pixels[3], HIT_TEST_ALPHA_FLOOR);

            // Verify actual non-floor ink/glyph pixels were rendered.
            let painted = renderer
                .surface
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > HIT_TEST_ALPHA_FLOOR)
                .count();
            assert!(
                painted > 20,
                "expected glyph/icon pixels at dpi={dpi} light={light}"
            );
        }
    }

    // Dirty-frame skip on identical re-render.
    let w = scale_px(150, 192) as u32;
    let h = scale_px(36, 192) as u32;
    assert_eq!(
        renderer.render(w, h, 192, true, false, &projection),
        RenderOutcome::Skipped
    );

    // release() frees pixel buffers to 0 capacity.
    renderer.release();
    assert_eq!(renderer.surface.pixels.capacity(), 0);
    assert_eq!(renderer.engine.cached_mask_count(), 0);
}

#[test]
fn seam2_all_device_icons_stay_in_bounds_and_bolt_contrast_exceeds_12_to_1() {
    for light in [false, true] {
        let p = WidgetPalette::for_taskbar(light);
        let bolt_vs_halo = contrast_ratio(p.bolt, p.bolt_halo);
        let bolt_vs_bg = contrast_ratio(p.bolt, p.surface);
        assert!(
            bolt_vs_halo >= 12.0,
            "light={light} bolt vs halo contrast {bolt_vs_halo:.2} < 12.0"
        );
        assert!(
            bolt_vs_bg >= 12.0,
            "light={light} bolt vs surface contrast {bolt_vs_bg:.2} < 12.0"
        );
    }

    let mut surface = PremultipliedSurface::default();
    for icon in DeviceIconKind::ALL {
        surface.clear_with_floor(24, 24, HIT_TEST_ALPHA_FLOOR);
        draw_device_icon(
            &mut surface,
            icon,
            4,
            4,
            16,
            WidgetPalette::for_taskbar(false).ink,
        );
        assert!(surface.is_premultiplied());
        // Pixels outside `[4..20, 4..20]` must remain exact alpha floor.
        for y in 0..24 {
            for x in 0..24 {
                if !(4..20).contains(&x) || !(4..20).contains(&y) {
                    let idx = (y * 24 + x) * 4;
                    assert_eq!(surface.pixels[idx + 3], HIT_TEST_ALPHA_FLOOR);
                }
            }
        }
    }
}

#[test]
fn seam2_flyout_card_premultiplied_bgra_and_row_rects() {
    let entries = vec![
        entry("mouse", DeviceIconKind::Mouse, 9, true, Some(3780)),
        entry("kbd", DeviceIconKind::Keyboard, 64, false, None),
    ];
    let projected = project_entries(&entries, &enabled_config());
    let mut surface = PremultipliedSurface::default();
    let mut engine = DWriteEngine::new();
    let out = render_flyout_card(&mut surface, &mut engine, &projected, Some(0), false, 120);
    assert!(surface.is_premultiplied());
    assert_eq!(out.row_rects.len(), 2);
    for rr in &out.row_rects {
        assert!(rr.left >= 0 && rr.top >= 0);
        assert!(rr.right <= out.width as i32 && rr.bottom <= out.height as i32);
    }
    // Chamfered corner (0, 0) is transparent.
    assert_eq!(surface.pixels[3], 0);
    surface.release();
    engine.release();
    assert_eq!(surface.pixels.capacity(), 0);
}

// ---------- Lazy Host & Isolated Win32 `untie_thread_input` test ----------

#[test]
fn lazy_host_spawns_nothing_when_disabled() {
    let host = TaskbarBatteryHost::new(TaskbarWidgetConfig::default(), |_| {});
    assert!(!host.is_running());
    assert!(host.last_error().is_none());
}

#[test]
fn isolated_win32_untie_thread_input_between_two_hidden_windows() {
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap().into();
    let cls = w!("RigPanel.Test.HiddenInput");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(test_wnd_proc),
        hInstance: hinstance,
        lpszClassName: cls,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let (parent_tx, parent_rx) = mpsc::channel::<(usize, u32)>();

    let parent_thread = thread::spawn(move || {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, TranslateMessage,
        };
        let hinst: windows::Win32::Foundation::HINSTANCE =
            unsafe { GetModuleHandleW(None) }.unwrap().into();
        let parent = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("RigPanel.Test.HiddenInput"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(hinst),
                None,
            )
        }
        .unwrap();
        let tid = unsafe { GetCurrentThreadId() };
        parent_tx.send((parent.0 as usize, tid)).unwrap();
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        unsafe {
            let _ = DestroyWindow(parent);
        }
    });

    let (parent_raw, parent_tid) = parent_rx.recv().unwrap();
    let parent_hwnd = windows::Win32::Foundation::HWND(parent_raw as *mut core::ffi::c_void);
    let child_hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            cls,
            w!(""),
            WS_CHILD,
            0,
            0,
            4,
            4,
            Some(parent_hwnd),
            None,
            Some(hinstance),
            None,
        )
    }
    .unwrap();

    // Production helper must detach implicit cross-thread input queues without touching Explorer.
    let detached = super::win32::untie_thread_input(child_hwnd, parent_hwnd);
    assert!(
        detached,
        "expected AttachThreadInput(..., false) to succeed"
    );
    // A second detach call must return false, confirming the queue is no longer attached.
    let second = super::win32::untie_thread_input(child_hwnd, parent_hwnd);
    assert!(!second, "expected second detach to report already detached");

    unsafe {
        let _ = DestroyWindow(child_hwnd);
        let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
            parent_tid,
            windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
            windows::Win32::Foundation::WPARAM(0),
            LPARAM(0),
        );
    }
    parent_thread.join().unwrap();
}

unsafe extern "system" fn test_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
