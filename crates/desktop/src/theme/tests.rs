//! PR checks for the layers used at paint time, including the neighboring
//! pixels. Alpha is composited in sRGB before computing relative luminance.

use gpui_kit::{Hsla, Rgba, SharedString, StyleRefinement};

use super::{
    Palette, ThemeMode, config,
    controls::{ButtonKind, Field, SwitchPaint},
    focus_outline,
};

const TEXT: f32 = 4.5;
const OUTLINE: f32 = 3.;
const MODES: [ThemeMode; 2] = [ThemeMode::Dark, ThemeMode::Light];

fn surfaces(p: Palette) -> [Hsla; 5] {
    [p.canvas, p.surface, p.raised, p.hover, p.accent_subtle]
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
fn input_outline_contrasts_with_every_form_surface() {
    for mode in MODES {
        let p = Palette::for_mode(mode);
        let colors = config(mode, "Segoe UI".into(), "Consolas".into()).colors;
        let input = kit(colors.input);
        let placeholder = kit(colors.muted_foreground);
        for base in surfaces(p) {
            check(mode, "input outline", input, base, OUTLINE);
        }
        for fill in [p.raised, p.canvas] {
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
            for color in [p.ink, p.muted, p.link] {
                check(mode, "text, reason, or link", color, base, TEXT);
            }
            for mark in [p.accent, p.online, p.warning, p.danger, p.offline] {
                check(mode, "state label", p.state_ink(mark), base, TEXT);
            }
        }
        for mark in [p.online, p.warning, p.danger, p.offline] {
            check(mode, "status icon", mark, p.raised, OUTLINE);
        }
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
        for checked in [false, true] {
            for disabled in [false, true] {
                let paint = SwitchPaint::new(p, checked, disabled);
                for adjacent in surfaces(p) {
                    let track = adjacent.blend(paint.track);
                    check(
                        mode,
                        "track edge",
                        track.blend(paint.border),
                        adjacent,
                        OUTLINE,
                    );
                    check(mode, "thumb against track", paint.thumb, track, OUTLINE);
                }
            }
        }
    }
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
        for neighbor in [p.accent, p.control_border, p.raised] {
            check(mode, "slider thumb", p.ink, neighbor, OUTLINE);
        }
        check(mode, "current curve", p.muted, p.canvas, OUTLINE);
        let guide = check(
            mode,
            "composited reference line",
            p.chart_guide(),
            p.canvas,
            OUTLINE,
        );
        println!("{mode:?} focus ≥{lowest_focus:.2}:1, reference line {guide:.2}:1");
    }
}
