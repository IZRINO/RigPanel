//! PR checks for the layers used at paint time, including the neighboring
//! pixels. Alpha is composited in sRGB before computing relative luminance.

use gpui_kit::{AssetSource, Bounds, Hsla, Rgba, SharedString, StyleRefinement, point, px, size};

use super::{
    BUNDLED_FONTS, BatteryTone, DISPLAY_FONT_CANDIDATES, MONO_FONT_CANDIDATES, Palette,
    RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP, ThemeMode, UI_FONT_CANDIDATES, battery_tone,
    battery_tone_with_threshold, choose_font_family, config,
    controls::{
        ButtonKind, CHAMFER_NORMAL_FACTOR, Field, NoticeTone, SwitchPaint, build_chamfer_path,
        build_chamfer_path_styled, slider_thumb_paint, split_telemetry_runs,
    },
    focus_outline,
};

const TEXT: f32 = 4.5;
const OUTLINE: f32 = 3.;
const MODES: [ThemeMode; 2] = [ThemeMode::Dark, ThemeMode::Light];

fn surfaces(p: Palette) -> [Hsla; 14] {
    [
        p.frame,
        p.canvas,
        p.canvas_top,
        p.canvas_bottom,
        p.rail,
        p.topbar,
        p.topbar_end,
        p.surface,
        p.surface_top,
        p.surface_bottom,
        p.hover,
        p.well,
        p.accent_subtle,
        p.danger_bg,
    ]
}

fn luminance(color: Hsla) -> f32 {
    let color = color.to_rgb();
    // The target is an 8-bit Windows composited surface.
    let linear = |component: f32| {
        let c = (component * 255.).round() / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn check(mode: ThemeMode, name: &str, foreground: Hsla, background: Hsla, floor: f32) -> f32 {
    assert_eq!(background.a, 1., "supply the already composited background");
    let a = luminance(background.blend(foreground));
    let b = luminance(background);
    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
    assert!(
        ratio >= floor,
        "{mode:?} {name}: {ratio:.3}:1, expected ≥ {floor}:1"
    );
    ratio
}

fn kit(color: Option<SharedString>) -> Hsla {
    Rgba::try_from(color.expect("RigPanel theme token").as_ref())
        .unwrap()
        .into()
}

#[test]
fn bundled_ofl_fonts_fit_budget_and_have_valid_sfnt_headers() {
    let mut total = 0usize;
    assert_eq!(BUNDLED_FONTS.len(), 5);
    for (name, bytes) in BUNDLED_FONTS {
        assert!(
            bytes.len() >= 12 && bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]),
            "bundled font {name} lacks valid TrueType SFNT header"
        );
        total += bytes.len();
    }
    assert!(
        total <= 240 * 1024,
        "bundled font subsets total {total} bytes, exceeding 240 KiB budget"
    );
    println!(
        "Bundled OFL font subsets total: {total} bytes ({:.1} KiB)",
        total as f32 / 1024.
    );
}

#[test]
fn design_system_radii_and_config_tokens_match_v2_spec() {
    assert_eq!(RADIUS_SHARP, px(2.));
    assert_eq!(RADIUS_CONTROL, px(3.));
    assert_eq!(RADIUS_CHAMFER, px(6.));
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let cfg = config(mode, "Segoe UI".into(), "Consolas".into());
        assert_eq!(cfg.radius, Some(3));
        assert_eq!(cfg.radius_lg, Some(6));
        assert_eq!(cfg.shadow, Some(false));
        assert_eq!(kit(cfg.colors.button_danger_foreground), p.on_danger);
        assert_eq!(kit(cfg.colors.link), p.accent_ink);
        assert_eq!(kit(cfg.colors.title_bar), p.frame);
    }
}

#[test]
fn font_fallbacks_resolve_cleanly_on_windows_10_without_variable_fonts() {
    let win10_zh: Vec<String> = [
        "Oxanium",
        "Martian Mono",
        "Microsoft YaHei UI",
        "Segoe UI",
        "Consolas",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        choose_font_family(&win10_zh, DISPLAY_FONT_CANDIDATES),
        "Oxanium"
    );
    assert_eq!(
        choose_font_family(&win10_zh, UI_FONT_CANDIDATES),
        "Microsoft YaHei UI"
    );
    assert_eq!(
        choose_font_family(&win10_zh, MONO_FONT_CANDIDATES),
        "Martian Mono"
    );

    let win10_en_no_bundled: Vec<String> = ["Segoe UI", "Consolas"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        choose_font_family(&win10_en_no_bundled, DISPLAY_FONT_CANDIDATES),
        "Segoe UI"
    );
    assert_eq!(
        choose_font_family(&win10_en_no_bundled, UI_FONT_CANDIDATES),
        "Segoe UI"
    );
    assert_eq!(
        choose_font_family(&win10_en_no_bundled, MONO_FONT_CANDIDATES),
        "Consolas"
    );
}

#[test]
fn chamfer_geometry_uses_exact_45_degree_normal_factor_and_rejects_degenerate_bounds() {
    assert!((CHAMFER_NORMAL_FACTOR - (2.0 - std::f32::consts::SQRT_2)).abs() < 1e-6);
    assert!(
        build_chamfer_path(
            Bounds::new(point(px(0.), px(0.)), size(px(0.), px(40.))),
            px(6.),
            px(0.),
            None,
        )
        .is_none()
    );
    assert!(
        build_chamfer_path(
            Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.))),
            px(6.),
            px(0.5),
            Some(px(1.)),
        )
        .is_none()
    );
    assert!(
        build_chamfer_path(
            Bounds::new(point(px(0.), px(0.)), size(px(80.), px(40.))),
            px(6.),
            px(-2.),
            Some(px(2.)),
        )
        .is_some()
    );
    assert!(
        build_chamfer_path_styled(
            Bounds::new(point(px(0.), px(0.)), size(px(80.), px(40.))),
            px(6.),
            px(0.5),
            Some(px(1.)),
            Some(&[px(5.), px(4.)]),
        )
        .is_some()
    );
    assert!(
        build_chamfer_path_styled(
            Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.))),
            px(6.),
            px(0.5),
            Some(px(1.)),
            Some(&[px(5.), px(4.)]),
        )
        .is_none()
    );
}

#[test]
fn desktop_icon_assets_resolve_every_used_svg() {
    use crate::panel::illustrations::DeviceAssets;
    use gpui_kit::{
        assets::IconName as AssetIcon,
        component::{IconName, IconNamed as _},
    };

    let assets = DeviceAssets;
    for path in [
        AssetIcon::Battery.path(),
        AssetIcon::BatteryCharging.path(),
        AssetIcon::BatteryLow.path(),
        AssetIcon::BatteryWarning.path(),
        AssetIcon::ChevronDown.path(),
        AssetIcon::ChevronLeft.path(),
        AssetIcon::ChevronRight.path(),
        AssetIcon::CircleAlert.path(),
        AssetIcon::CircleCheck.path(),
        AssetIcon::CircleX.path(),
        AssetIcon::EyeOff.path(),
        AssetIcon::Info.path(),
        AssetIcon::Layers.path(),
        AssetIcon::LayoutGrid.path(),
        AssetIcon::Loader.path(),
        AssetIcon::Minus.path(),
        AssetIcon::Plug.path(),
        AssetIcon::Redo2.path(),
        AssetIcon::RotateCcw.path(),
        AssetIcon::Search.path(),
        AssetIcon::Shield.path(),
        AssetIcon::TriangleAlert.path(),
        AssetIcon::Undo2.path(),
        AssetIcon::Workflow.path(),
        IconName::ArrowLeft.path(),
        IconName::Check.path(),
        IconName::ChevronDown.path(),
        IconName::ChevronRight.path(),
        IconName::CircleAlert.path(),
        IconName::CircleCheck.path(),
        IconName::Close.path(),
        IconName::Copy.path(),
        IconName::Ellipsis.path(),
        IconName::Eye.path(),
        IconName::FolderOpen.path(),
        IconName::Inbox.path(),
        IconName::Info.path(),
        IconName::Plus.path(),
        IconName::RefreshCw.path(),
        IconName::Settings.path(),
        IconName::TriangleAlert.path(),
        IconName::WindowClose.path(),
        IconName::WindowMaximize.path(),
        IconName::WindowMinimize.path(),
        IconName::WindowRestore.path(),
    ] {
        let bytes = assets
            .load(path.as_ref())
            .expect("asset source load should not error");
        assert!(
            bytes.as_ref().is_some_and(|data| !data.is_empty()),
            "missing icon asset: {path}"
        );
    }
    assert!(
        assets
            .load("icons/zodiac-aries.svg")
            .expect("unbundled lookup should not error")
            .is_none(),
        "full Lucide catalog must not be bundled"
    );
}

#[test]
fn input_outline_contrasts_with_every_form_surface() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let colors = config(mode, "Segoe UI".into(), "Consolas".into()).colors;
        let input = kit(colors.input);
        let placeholder = kit(colors.muted_foreground);
        for base in surfaces(p) {
            check(mode, "input outline", input, base, OUTLINE);
        }
        for fill in [p.well, p.canvas] {
            check(mode, "input value", p.ink, fill, TEXT);
            check(
                mode,
                "placeholder / disabled value",
                placeholder,
                fill,
                TEXT,
            );
            check(mode, "validation outline", p.danger_ink, fill, OUTLINE);
        }
    }
}

#[test]
fn disabled_field_value_and_placeholder_keep_their_text_contrast() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let frame = Field::disabled_style(StyleRefinement::default(), p);
        let ink = frame.text.color.unwrap();
        let fill = frame
            .background
            .unwrap()
            .color()
            .unwrap()
            .as_solid()
            .unwrap();
        let ratio = check(mode, "disabled value and placeholder", ink, fill, TEXT);
        println!("{mode:?} disabled field text {ratio:.2}:1");
    }
}

#[test]
fn functional_text_and_semantic_status_ink_meet_the_small_text_threshold() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        for base in surfaces(p) {
            for color in [
                p.ink,
                p.secondary,
                p.muted,
                p.online_ink,
                p.warning_ink,
                p.danger_ink,
            ] {
                check(mode, "text, reason, or semantic ink", color, base, TEXT);
            }
            // Outer chassis `frame` carries no links or accent small text; all 13
            // content surfaces (including rail, well, and danger_bg) must pass.
            if base != p.frame {
                check(mode, "accent link ink", p.link, base, TEXT);
                check(mode, "accent_ink", p.accent_ink, base, TEXT);
                for mark in [
                    p.accent,
                    p.online,
                    p.warning,
                    p.warning_mark,
                    p.danger,
                    p.offline,
                ] {
                    check(mode, "state label", p.state_ink(mark), base, TEXT);
                }
            }
        }
        for base in [p.surface, p.well, p.warning_bg, p.canvas] {
            check(mode, "warning_ink", p.warning_ink, base, TEXT);
            check(mode, "warning_mark icon", p.warning_mark, base, OUTLINE);
        }
        for mark in [p.online, p.warning, p.warning_mark, p.danger, p.offline] {
            check(mode, "status icon", mark, p.well, OUTLINE);
        }
        // Fallback line-art strokes stay legible on both stage endpoints.
        for backdrop in [p.stage, p.stage_glow] {
            check(mode, "stage line-art", p.muted, backdrop, OUTLINE);
        }
        // Title bar & brand mark contrast on chassis frame and cards.
        check(mode, "titlebar active ink", p.ink, p.frame, TEXT);
        check(mode, "titlebar inactive ink", p.muted, p.frame, TEXT);
        check(mode, "brand mark core on frame", p.accent, p.frame, OUTLINE);
        check(
            mode,
            "brand mark core on surface",
            p.accent,
            p.surface,
            OUTLINE,
        );
        check(
            mode,
            "titlebar button hover ink",
            p.ink,
            p.titlebar_button_hover(),
            TEXT,
        );
        check(
            mode,
            "titlebar button active ink",
            p.ink,
            p.titlebar_button_active(),
            TEXT,
        );
        check(
            mode,
            "titlebar close hover ink",
            p.on_danger,
            p.danger_fill,
            TEXT,
        );
        check(
            mode,
            "titlebar close active ink",
            p.on_danger,
            p.danger_fill_hover,
            TEXT,
        );
        // Solid danger buttons must never reuse dark `on_accent` (#0C1012).
        check(
            mode,
            "on_danger on danger_fill",
            p.on_danger,
            p.danger_fill,
            TEXT,
        );
        check(
            mode,
            "on_danger on danger_fill_hover",
            p.on_danger,
            p.danger_fill_hover,
            TEXT,
        );
    }
}

#[test]
fn painted_button_labels_edges_and_disabled_outlines_meet_contrast_at_rest_hover_and_press() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut lowest_text = f32::INFINITY;
        let mut lowest_disabled = f32::INFINITY;
        for kind in [
            ButtonKind::Secondary,
            ButtonKind::Primary,
            ButtonKind::DangerOutline,
            ButtonKind::Danger,
            ButtonKind::Quiet,
        ] {
            for selected in [false, true] {
                for disabled in [false, true] {
                    let paint = kind.paint(p, selected, disabled);
                    for adjacent in surfaces(p) {
                        for fill in [paint.fill, paint.hover, paint.pressed] {
                            let background = adjacent.blend(fill);
                            let text = check(mode, "button ink", paint.ink, background, TEXT);
                            lowest_text = lowest_text.min(text);
                            // A quiet icon action uses its high-contrast glyph.
                            if paint.border.a > 0. {
                                // GPUI paints the frame fill below its border.
                                // Compare that resulting pixel with both sides.
                                let painted_edge = background.blend(paint.border);
                                let edge =
                                    check(mode, "button edge", painted_edge, adjacent, OUTLINE);
                                if disabled {
                                    lowest_disabled = lowest_disabled.min(edge);
                                    check(
                                        mode,
                                        "disabled interior edge",
                                        painted_edge,
                                        background,
                                        OUTLINE,
                                    );
                                } else if matches!(kind, ButtonKind::DangerOutline) {
                                    check(
                                        mode,
                                        "danger outline interior edge",
                                        painted_edge,
                                        background,
                                        OUTLINE,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        println!(
            "{mode:?} buttons: text ≥{lowest_text:.2}:1, disabled outline ≥{lowest_disabled:.2}:1"
        );
    }
}

#[test]
fn switch_track_and_thumb_remain_visible_in_all_four_states() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut off_track_vs_surface = 0.0_f32;
        let mut off_thumb_vs_track = 0.0_f32;
        let mut on_track_vs_surface = 0.0_f32;
        let mut on_thumb_vs_track = 0.0_f32;
        let mut disabled_edge_vs_surface = 0.0_f32;
        let mut disabled_edge_vs_track = 0.0_f32;
        let mut disabled_thumb_vs_track = 0.0_f32;
        for checked in [false, true] {
            for disabled in [false, true] {
                let paint = SwitchPaint::new(p, checked, disabled);
                for adjacent in surfaces(p) {
                    let track = adjacent.blend(paint.track);
                    let painted_edge = track.blend(paint.border);
                    let edge = check(mode, "track edge", painted_edge, adjacent, OUTLINE);
                    let thumb = check(mode, "thumb against track", paint.thumb, track, OUTLINE);
                    let interior = if disabled {
                        Some(check(
                            mode,
                            "disabled interior track edge",
                            painted_edge,
                            track,
                            OUTLINE,
                        ))
                    } else {
                        None
                    };
                    if adjacent == p.surface {
                        match (checked, disabled) {
                            (false, false) => {
                                off_track_vs_surface = edge;
                                off_thumb_vs_track = thumb;
                            }
                            (true, false) => {
                                on_track_vs_surface = edge;
                                on_thumb_vs_track = thumb;
                            }
                            (false, true) => {
                                disabled_edge_vs_surface = edge;
                                disabled_edge_vs_track = interior.unwrap();
                                disabled_thumb_vs_track = thumb;
                            }
                            (true, true) => {
                                disabled_edge_vs_surface = disabled_edge_vs_surface.min(edge);
                                disabled_edge_vs_track =
                                    disabled_edge_vs_track.min(interior.unwrap());
                                disabled_thumb_vs_track = disabled_thumb_vs_track.min(thumb);
                            }
                        }
                    }
                }
            }
        }
        println!(
            "{mode:?} switches on surface: off_track={off_track_vs_surface:.2}:1, off_thumb={off_thumb_vs_track:.2}:1, on_track={on_track_vs_surface:.2}:1, on_thumb={on_thumb_vs_track:.2}:1, disabled_edge_outer={disabled_edge_vs_surface:.2}:1, disabled_edge_inner={disabled_edge_vs_track:.2}:1, disabled_thumb={disabled_thumb_vs_track:.2}:1"
        );
    }
}

#[test]
fn slider_thumb_paint_contrasts_with_every_neighbor() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let active = slider_thumb_paint(p, false);
        check(
            mode,
            "active thumb internal ring",
            active.fill,
            active.border,
            OUTLINE,
        );
        for neighbor in [p.accent, p.control_border, p.well, p.surface] {
            let border_ratio = luminance_ratio(active.border, neighbor);
            let fill_ratio = luminance_ratio(active.fill, neighbor);
            assert!(
                border_ratio.max(fill_ratio) >= OUTLINE,
                "{mode:?} active slider thumb blends into neighbor: border={border_ratio:.2}, fill={fill_ratio:.2}"
            );
        }
        let disabled = slider_thumb_paint(p, true);
        for neighbor in [p.control_border, p.well, p.surface] {
            let border_ratio = luminance_ratio(disabled.border, neighbor);
            let fill_ratio = luminance_ratio(disabled.fill, neighbor);
            assert!(
                border_ratio.max(fill_ratio) >= OUTLINE,
                "{mode:?} disabled slider thumb blends into neighbor: border={border_ratio:.2}, fill={fill_ratio:.2}"
            );
        }
    }
}

fn luminance_ratio(fg: Hsla, bg: Hsla) -> f32 {
    let a = luminance(bg.blend(fg));
    let b = luminance(bg);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn selection_focus_and_chart_and_slider_marks_contrast_with_their_neighbors() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let ring = focus_outline(StyleRefinement::default(), p)
            .box_shadow
            .unwrap();
        let [outer, gap] = ring.as_slice() else {
            panic!("expected focus band and clearance")
        };
        assert_eq!(f32::from(outer.spread_radius - gap.spread_radius), 2.);
        let mut lowest_focus = f32::INFINITY;
        for base in surfaces(p) {
            lowest_focus =
                lowest_focus.min(check(mode, "outer focus edge", outer.color, base, OUTLINE));
            check(mode, "selected edge / chart", p.accent, base, OUTLINE);
            check(
                mode,
                "open or disabled control",
                p.control_border,
                base,
                OUTLINE,
            );
        }
        check(mode, "inner focus edge", outer.color, gap.color, OUTLINE);
        for chart_bg in [p.canvas, p.stage, p.eq_canvas_top, p.eq_canvas_bottom] {
            check(mode, "current curve", p.muted, chart_bg, OUTLINE);
            check(mode, "draft curve", p.accent, chart_bg, OUTLINE);
            check(
                mode,
                "composited reference line",
                p.chart_guide(),
                chart_bg,
                OUTLINE,
            );
        }
        let guide = check(
            mode,
            "composited reference line on eq bottom",
            p.chart_guide(),
            p.eq_canvas_bottom,
            OUTLINE,
        );
        println!("{mode:?} focus ≥{lowest_focus:.2}:1, eq reference line {guide:.2}:1");
    }
}

#[test]
fn notice_bars_enforce_zero_gray_on_tint_and_contrast() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        for (name, tone) in [
            ("info", NoticeTone::Info),
            ("warning", NoticeTone::Warning),
            ("danger", NoticeTone::Danger),
            ("online", NoticeTone::Online),
        ] {
            let paint = tone.paint(p);
            if paint.is_tinted {
                assert_ne!(
                    paint.detail, p.muted,
                    "{mode:?} {name} notice violates Zero-Gray-On-Tint"
                );
            }
            check(
                mode,
                &format!("{name} title"),
                paint.title,
                paint.fill,
                TEXT,
            );
            check(
                mode,
                &format!("{name} detail"),
                paint.detail,
                paint.fill,
                TEXT,
            );
            check(
                mode,
                &format!("{name} icon"),
                paint.icon,
                paint.fill,
                OUTLINE,
            );
            if !paint.decorative_border {
                let edge = paint.fill.blend(paint.border);
                check(
                    mode,
                    &format!("{name} outer border"),
                    edge,
                    p.canvas,
                    OUTLINE,
                );
                check(
                    mode,
                    &format!("{name} inner border"),
                    edge,
                    paint.fill,
                    OUTLINE,
                );
            }
        }
    }
}

#[test]
fn tray_battery_priority_and_colors_match_palette_in_both_modes() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        for (percent, charging, expected_tone) in [
            (0, false, BatteryTone::Critical),
            (10, false, BatteryTone::Critical),
            (10, true, BatteryTone::Critical),
            (11, false, BatteryTone::Low),
            (20, false, BatteryTone::Low),
            (20, true, BatteryTone::Low),
            (21, true, BatteryTone::Charging),
            (55, true, BatteryTone::Charging),
            (21, false, BatteryTone::Normal),
            (100, false, BatteryTone::Normal),
        ] {
            assert_eq!(battery_tone(percent, charging), Some(expected_tone));
            let expected_color = p.battery_color(expected_tone);
            check(
                mode,
                "battery fill on surface",
                expected_color,
                p.surface,
                OUTLINE,
            );
            check(
                mode,
                "card battery text ink on surface",
                p.state_ink(expected_color),
                p.surface,
                TEXT,
            );
        }
        assert_eq!(battery_tone(101, false), None);
    }
}

#[test]
fn parameterized_battery_tone_respects_clamping_and_never_masks_low_with_charging() {
    // Low threshold clamps to 10..=50.
    assert_eq!(
        battery_tone_with_threshold(10, true, 0),
        Some(BatteryTone::Critical)
    );
    assert_eq!(
        battery_tone_with_threshold(11, true, 0),
        Some(BatteryTone::Charging)
    );
    assert_eq!(
        battery_tone_with_threshold(15, true, 15),
        Some(BatteryTone::Low)
    );
    assert_eq!(
        battery_tone_with_threshold(16, true, 15),
        Some(BatteryTone::Charging)
    );
    assert_eq!(
        battery_tone_with_threshold(25, true, 25),
        Some(BatteryTone::Low)
    );
    assert_eq!(
        battery_tone_with_threshold(26, false, 25),
        Some(BatteryTone::Normal)
    );
    assert_eq!(
        battery_tone_with_threshold(50, true, 99),
        Some(BatteryTone::Low)
    );
    assert_eq!(
        battery_tone_with_threshold(51, true, 99),
        Some(BatteryTone::Charging)
    );
    assert_eq!(
        battery_tone_with_threshold(10, true, 30),
        Some(BatteryTone::Critical)
    );
    assert_eq!(battery_tone_with_threshold(101, false, 30), None);
}

#[test]
fn mixed_telemetry_text_keeps_chinese_in_ui_and_measurements_in_mono() {
    let sample = "音量 64%，麦克风 -1.5 dB，采样 48 kHz，地址 0x0411，设备 3302:0A11";
    let runs = split_telemetry_runs(sample);
    let mono_parts: Vec<&str> = runs
        .iter()
        .filter(|(mono, _, _)| *mono)
        .map(|(_, s, e)| &sample[*s..*e])
        .collect();
    let ui_parts: Vec<&str> = runs
        .iter()
        .filter(|(mono, _, _)| !*mono)
        .map(|(_, s, e)| &sample[*s..*e])
        .collect();
    assert_eq!(
        mono_parts,
        vec!["64%", "-1.5 dB", "48 kHz", "0x0411", "3302:0A11"]
    );
    assert!(ui_parts.iter().all(|part| part.contains([
        '音', '量', '麦', '克', '风', '采', '样', '地', '址', '设', '备', '，', ' '
    ])));
    assert!(
        mono_parts
            .iter()
            .all(|part| !part.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
    );
}

#[test]
fn home_empty_guide_and_banners_meet_composited_text_and_non_text_contrast() {
    use crate::panel::home::HomeBannerPaint;

    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut lowest_text = f32::INFINITY;
        let mut lowest_clue = f32::INFINITY;
        for (name, paint, requires_border_contrast) in [
            ("home match banner", HomeBannerPaint::match_strip(p), true),
            (
                "home warning banner",
                HomeBannerPaint::warning_strip(p),
                true,
            ),
            (
                "home offline banner",
                HomeBannerPaint::offline_strip(p),
                false,
            ),
            ("home guide card", HomeBannerPaint::guide_card(p), false),
        ] {
            let fill = p.canvas.blend(paint.fill);
            lowest_text = lowest_text
                .min(check(
                    mode,
                    &format!("{name} title"),
                    paint.title,
                    fill,
                    TEXT,
                ))
                .min(check(
                    mode,
                    &format!("{name} detail"),
                    paint.detail,
                    fill,
                    TEXT,
                ));
            lowest_clue = lowest_clue.min(check(
                mode,
                &format!("{name} icon"),
                paint.icon,
                fill,
                OUTLINE,
            ));
            if requires_border_contrast {
                let edge = fill.blend(paint.border);
                lowest_clue = lowest_clue
                    .min(check(
                        mode,
                        &format!("{name} outer border"),
                        edge,
                        p.canvas,
                        OUTLINE,
                    ))
                    .min(check(
                        mode,
                        &format!("{name} inner border"),
                        edge,
                        fill,
                        OUTLINE,
                    ));
            }
            for kind in [
                ButtonKind::Primary,
                ButtonKind::Secondary,
                ButtonKind::Quiet,
            ] {
                for disabled in [false, true] {
                    let button = kind.paint(p, false, disabled);
                    let background = fill.blend(button.fill);
                    lowest_text = lowest_text.min(check(
                        mode,
                        &format!("{name} button ink"),
                        button.ink,
                        background,
                        TEXT,
                    ));
                    if button.border.a > 0. {
                        lowest_clue = lowest_clue.min(check(
                            mode,
                            &format!("{name} button border"),
                            background.blend(button.border),
                            fill,
                            OUTLINE,
                        ));
                    }
                }
            }
        }
        // Refresh-failed, match-found, and rejected-package cues on the guide card.
        let card_fill = p.canvas.blend(HomeBannerPaint::guide_card(p).fill);
        lowest_text = lowest_text
            .min(check(
                mode,
                "home scan error icon/text",
                p.danger_ink,
                card_fill,
                TEXT,
            ))
            .min(check(mode, "home match hint", p.link, card_fill, TEXT))
            .min(check(
                mode,
                "home rejected package hint",
                p.state_ink(p.warning),
                card_fill,
                TEXT,
            ));
        println!("{mode:?} home surfaces: text ≥{lowest_text:.2}:1, non-text ≥{lowest_clue:.2}:1");
    }
}

#[test]
fn plugin_management_direct_scope_and_consent_meet_contrast_thresholds() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut lowest_text = f32::INFINITY;
        let mut lowest_clue = f32::INFINITY;

        for (name, fg, bg) in [
            ("plugin card granted label", p.ink, p.surface),
            ("plugin card scope summary", p.muted, p.surface),
            ("plugin card items line", p.muted, p.surface),
            ("plugin status pill muted", p.muted, p.well),
            ("plugin status pill ink", p.ink, p.well),
            (
                "plugin card warning text",
                p.state_ink(p.warning),
                p.surface,
            ),
            ("direct consent body", p.ink, p.surface),
            ("direct consent callout text", p.ink, p.well),
            ("direct consent note", p.muted, p.well),
            ("direct consent disabled checkbox label", p.muted, p.surface),
        ] {
            lowest_text = lowest_text.min(check(mode, name, fg, bg, TEXT));
        }

        let ring = focus_outline(StyleRefinement::default(), p)
            .box_shadow
            .unwrap();
        let [outer, gap] = ring.as_slice() else {
            panic!("expected focus band and clearance")
        };
        for (name, fg, bg) in [
            ("plugin warning icon", p.warning, p.surface),
            (
                "direct consent warning icon",
                p.state_ink(p.warning),
                p.well,
            ),
            (
                "direct consent unchecked border on surface",
                p.control_border,
                p.surface,
            ),
            (
                "direct consent unchecked border on well",
                p.control_border,
                p.well,
            ),
            ("direct consent checked border", p.accent, p.surface),
            ("direct consent checked fill", p.accent_fill, p.surface),
            ("direct consent checkmark", p.on_accent, p.accent_fill),
            ("direct consent disabled checkmark", p.muted, p.canvas),
            ("choice tab hover border vs hover", p.ink, p.hover),
            ("choice tab hover border vs surface", p.ink, p.surface),
            ("focus ring on surface", outer.color, p.surface),
            ("focus ring vs gap", outer.color, gap.color),
        ] {
            lowest_clue = lowest_clue.min(check(mode, name, fg, bg, OUTLINE));
        }
        println!(
            "{mode:?} plugin_management/direct_consent: text ≥{lowest_text:.2}:1, non-text ≥{lowest_clue:.2}:1"
        );
    }
}

#[test]
fn app_settings_theme_segments_switches_and_copy_meet_composited_contrast() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut lowest_text = f32::INFINITY;
        let mut lowest_clue = f32::INFINITY;

        for (name, fg, bg) in [
            ("app settings section title on canvas", p.ink, p.canvas),
            ("app settings row title on surface", p.ink, p.surface),
            ("app settings disabled title on surface", p.muted, p.surface),
            (
                "app settings disabled reason on surface",
                p.muted,
                p.surface,
            ),
            (
                "app settings battery readout on surface",
                p.muted,
                p.surface,
            ),
            (
                "app settings warning on canvas",
                p.state_ink(p.warning),
                p.canvas,
            ),
            ("app settings link on surface", p.link, p.surface),
            (
                "app settings link hover on accent subtle",
                p.link,
                p.accent_subtle,
            ),
            ("segmented theme selected text", p.ink, p.accent_subtle),
            ("segmented theme unselected text", p.ink, p.well),
            ("segmented theme unselected hover text", p.link, p.well),
            (
                "segmented theme disabled unselected text",
                p.muted,
                p.canvas,
            ),
            (
                "segmented theme disabled selected text",
                p.muted,
                p.accent_subtle,
            ),
            ("close action radio label on surface", p.ink, p.surface),
            (
                "close action disabled radio label on surface",
                p.muted,
                p.surface,
            ),
        ] {
            lowest_text = lowest_text.min(check(mode, name, fg, bg, TEXT));
        }

        for (name, fg, bg) in [
            ("segmented selected border vs surface", p.accent, p.surface),
            (
                "segmented selected border vs accent subtle",
                p.accent,
                p.accent_subtle,
            ),
            (
                "segmented unselected border vs surface",
                p.control_border,
                p.surface,
            ),
            (
                "segmented unselected border vs well",
                p.control_border,
                p.well,
            ),
            (
                "segmented disabled border vs surface",
                p.control_border,
                p.surface,
            ),
            (
                "segmented disabled border vs canvas",
                p.control_border,
                p.canvas,
            ),
            (
                "vertical radio unchecked ring vs surface",
                p.control_border,
                p.surface,
            ),
            (
                "vertical radio unchecked ring vs well",
                p.control_border,
                p.well,
            ),
            (
                "vertical radio checked ring vs surface",
                p.accent,
                p.surface,
            ),
            ("vertical radio checked ring vs well", p.accent, p.well),
            ("vertical radio checked dot vs well", p.accent, p.well),
            ("vertical radio checked dot vs canvas", p.accent, p.canvas),
        ] {
            lowest_clue = lowest_clue.min(check(mode, name, fg, bg, OUTLINE));
        }

        let ring = focus_outline(StyleRefinement::default(), p)
            .box_shadow
            .unwrap();
        let [outer, gap] = ring.as_slice() else {
            panic!("expected focus band and clearance")
        };
        assert_eq!(f32::from(outer.spread_radius - gap.spread_radius), 2.);
        for (name, fg, bg) in [
            (
                "app settings focus outer vs surface",
                outer.color,
                p.surface,
            ),
            ("app settings focus outer vs canvas", outer.color, p.canvas),
            ("app settings focus outer vs gap", outer.color, gap.color),
        ] {
            lowest_clue = lowest_clue.min(check(mode, name, fg, bg, OUTLINE));
        }

        println!("{mode:?} app_settings: text ≥{lowest_text:.2}:1, non-text ≥{lowest_clue:.2}:1");
    }
}

#[test]
fn local_plugins_sources_and_template_meet_composited_contrast() {
    use crate::panel::plugin_management::CatalogBannerPaint;

    for mode in MODES {
        let p = Palette::for_mode(mode);
        let mut lowest_text = f32::INFINITY;
        let mut lowest_clue = f32::INFINITY;

        let abbrev_sha = check(
            mode,
            "abbreviated sha256 on surface",
            p.muted,
            p.surface,
            TEXT,
        );
        let full_sha_surface = check(mode, "full sha256 on surface", p.ink, p.surface, TEXT);
        let full_sha_well = check(mode, "full sha256 on well", p.ink, p.well, TEXT);
        lowest_text = lowest_text
            .min(abbrev_sha)
            .min(full_sha_surface)
            .min(full_sha_well);

        let mut lowest_pill = f32::INFINITY;
        for (name, ink) in [
            ("status pill neutral", p.muted),
            ("status pill positive", p.state_ink(p.online)),
            ("status pill accent", p.state_ink(p.accent)),
            ("status pill warning", p.state_ink(p.warning)),
            ("status pill danger", p.state_ink(p.danger)),
        ] {
            let ratio = check(mode, name, ink, p.well, TEXT);
            lowest_pill = lowest_pill.min(ratio);
            lowest_text = lowest_text.min(ratio);
        }
        let match_tag_text = check(
            mode,
            "match tag text",
            p.link,
            p.surface.blend(p.accent_subtle),
            TEXT,
        );
        let match_tag_border_outer =
            check(mode, "match tag outer border", p.accent, p.surface, OUTLINE);
        let match_tag_border_inner = check(
            mode,
            "match tag inner border",
            p.accent,
            p.accent_subtle,
            OUTLINE,
        );
        lowest_text = lowest_text.min(match_tag_text);
        lowest_clue = lowest_clue
            .min(match_tag_border_outer)
            .min(match_tag_border_inner);

        let link_rest = check(mode, "evidence link rest", p.link, p.surface, TEXT);
        let link_hover = check(mode, "evidence link hover", p.link, p.accent_subtle, TEXT);
        lowest_text = lowest_text.min(link_rest).min(link_hover);

        let mut danger_outline_text = f32::INFINITY;
        let mut danger_outline_edge = f32::INFINITY;
        let mut danger_solid_text = f32::INFINITY;
        let mut danger_solid_edge = f32::INFINITY;
        let mut primary_text = f32::INFINITY;
        for (kind, name) in [
            (ButtonKind::DangerOutline, "danger outline"),
            (ButtonKind::Danger, "danger solid"),
            (ButtonKind::Primary, "primary"),
            (ButtonKind::Secondary, "secondary"),
        ] {
            for disabled in [false, true] {
                let paint = kind.paint(p, false, disabled);
                for fill in [paint.fill, paint.hover, paint.pressed] {
                    let bg = p.surface.blend(fill);
                    let text_ratio = check(mode, &format!("{name} text"), paint.ink, bg, TEXT);
                    lowest_text = lowest_text.min(text_ratio);
                    let painted_edge = bg.blend(paint.border);
                    let edge_ratio = check(
                        mode,
                        &format!("{name} edge vs surface"),
                        painted_edge,
                        p.surface,
                        OUTLINE,
                    );
                    lowest_clue = lowest_clue.min(edge_ratio);
                    if !disabled {
                        match kind {
                            ButtonKind::DangerOutline => {
                                let inner = check(
                                    mode,
                                    "danger outline edge vs fill",
                                    painted_edge,
                                    bg,
                                    OUTLINE,
                                );
                                lowest_clue = lowest_clue.min(inner);
                                danger_outline_text = danger_outline_text.min(text_ratio);
                                danger_outline_edge =
                                    danger_outline_edge.min(edge_ratio).min(inner);
                            }
                            ButtonKind::Danger => {
                                danger_solid_text = danger_solid_text.min(text_ratio);
                                danger_solid_edge = danger_solid_edge.min(edge_ratio);
                            }
                            ButtonKind::Primary => {
                                primary_text = primary_text.min(text_ratio);
                            }
                            ButtonKind::Secondary | ButtonKind::Quiet => {}
                        }
                    }
                }
            }
        }

        let mut lowest_banner_text = f32::INFINITY;
        let mut lowest_banner_clue = f32::INFINITY;
        for (name, banner) in [
            ("catalog info banner", CatalogBannerPaint::info(p)),
            ("catalog warning banner", CatalogBannerPaint::warning(p)),
            ("catalog danger banner", CatalogBannerPaint::danger(p)),
        ] {
            let fill = p.canvas.blend(banner.fill);
            let title_r = check(mode, &format!("{name} title"), banner.title, fill, TEXT);
            let detail_r = check(mode, &format!("{name} detail"), banner.detail, fill, TEXT);
            let icon_r = check(mode, &format!("{name} icon"), banner.icon, fill, OUTLINE);
            let edge = fill.blend(banner.border);
            let outer_r = check(
                mode,
                &format!("{name} outer border"),
                edge,
                p.canvas,
                OUTLINE,
            );
            let inner_r = check(mode, &format!("{name} inner border"), edge, fill, OUTLINE);
            lowest_banner_text = lowest_banner_text.min(title_r).min(detail_r);
            lowest_banner_clue = lowest_banner_clue.min(icon_r).min(outer_r).min(inner_r);
            lowest_text = lowest_text.min(title_r).min(detail_r);
            lowest_clue = lowest_clue.min(icon_r).min(outer_r).min(inner_r);
        }

        for (name, fg, bg) in [
            ("template label", p.ink, p.surface),
            ("template help", p.muted, p.surface),
            ("template input value", p.ink, p.well),
            ("template input placeholder", p.muted, p.well),
            ("template radio active", p.ink, p.accent_subtle),
            ("template radio inactive", p.ink, p.well),
        ] {
            lowest_text = lowest_text.min(check(mode, name, fg, bg, TEXT));
        }
        for (name, fg, bg) in [
            (
                "template input border vs surface",
                p.control_border,
                p.surface,
            ),
            ("template input border vs well", p.control_border, p.well),
            ("template radio selected border", p.accent, p.surface),
            (
                "template radio unselected border",
                p.control_border,
                p.surface,
            ),
        ] {
            lowest_clue = lowest_clue.min(check(mode, name, fg, bg, OUTLINE));
        }

        let ring = focus_outline(StyleRefinement::default(), p)
            .box_shadow
            .unwrap();
        let [outer, gap] = ring.as_slice() else {
            panic!("expected focus band and clearance")
        };
        assert_eq!(f32::from(outer.spread_radius - gap.spread_radius), 2.);
        let mut lowest_focus = f32::INFINITY;
        for (name, bg) in [
            ("focus vs surface", p.surface),
            ("focus vs well", p.well),
            ("focus vs canvas", p.canvas),
            ("focus vs accent_subtle", p.accent_subtle),
            ("focus vs gap", gap.color),
        ] {
            let r = check(mode, name, outer.color, bg, OUTLINE);
            lowest_focus = lowest_focus.min(r);
            lowest_clue = lowest_clue.min(r);
        }

        println!(
            "{mode:?} #19 polish: abbrev_sha256={abbrev_sha:.2}:1, full_sha256_surface={full_sha_surface:.2}:1, full_sha256_well={full_sha_well:.2}:1, danger_outline_text={danger_outline_text:.2}:1, danger_outline_edge={danger_outline_edge:.2}:1, danger_solid_text={danger_solid_text:.2}:1, danger_solid_edge={danger_solid_edge:.2}:1, primary_text={primary_text:.2}:1, pill_min={lowest_pill:.2}:1, match_tag_text={match_tag_text:.2}:1, match_tag_border={:.2}:1, link_rest={link_rest:.2}:1, link_hover={link_hover:.2}:1, banner_text_min={lowest_banner_text:.2}:1, banner_clue_min={lowest_banner_clue:.2}:1, focus_2px_min={lowest_focus:.2}:1 (overall text ≥{lowest_text:.2}:1, non-text ≥{lowest_clue:.2}:1)",
            match_tag_border_outer.min(match_tag_border_inner)
        );
    }
}
