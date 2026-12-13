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
        // Loaded external plugin card renders on `p.surface`; status pill renders on `p.raised`.
        let mut lowest_text = f32::INFINITY;
        let mut lowest_clue = f32::INFINITY;

        for (name, fg, bg) in [
            ("plugin card granted label", p.ink, p.surface),
            ("plugin card scope summary", p.muted, p.surface),
            ("plugin card items line", p.muted, p.surface),
            ("plugin status pill muted", p.muted, p.raised),
            ("plugin status pill ink", p.ink, p.raised),
            (
                "plugin card warning text",
                p.state_ink(p.warning),
                p.surface,
            ),
            ("direct consent body", p.ink, p.surface),
            ("direct consent callout text", p.ink, p.raised),
            ("direct consent note", p.muted, p.raised),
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
                p.raised,
            ),
            (
                "direct consent unchecked border on surface",
                p.control_border,
                p.surface,
            ),
            (
                "direct consent unchecked border on raised",
                p.control_border,
                p.raised,
            ),
            ("direct consent checked border", p.accent, p.surface),
            ("direct consent checked fill", p.accent_fill, p.surface),
            ("direct consent checkmark", p.on_accent, p.accent_fill),
            ("direct consent disabled checkmark", p.muted, p.raised),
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

        // Text on App Settings surfaces: section/row titles, disabled reason, battery readout,
        // warnings, and repository link.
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
            ("segmented theme unselected text", p.ink, p.raised),
            ("segmented theme unselected hover text", p.link, p.raised),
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

        // Non-text clues on App Settings surfaces: segmented borders, vertical radio indicators,
        // and 2px focus outline.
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
                "segmented unselected border vs raised",
                p.control_border,
                p.raised,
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
                "vertical radio unchecked ring vs raised",
                p.control_border,
                p.raised,
            ),
            (
                "vertical radio checked ring vs surface",
                p.accent,
                p.surface,
            ),
            ("vertical radio checked ring vs raised", p.accent, p.raised),
            ("vertical radio checked dot vs raised", p.accent, p.raised),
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
        let full_sha_raised = check(mode, "full sha256 on raised", p.ink, p.raised, TEXT);
        lowest_text = lowest_text
            .min(abbrev_sha)
            .min(full_sha_surface)
            .min(full_sha_raised);

        // Status pills & match tag
        let mut lowest_pill = f32::INFINITY;
        for (name, ink) in [
            ("status pill neutral", p.muted),
            ("status pill positive", p.state_ink(p.online)),
            ("status pill accent", p.state_ink(p.accent)),
            ("status pill warning", p.state_ink(p.warning)),
            ("status pill danger", p.state_ink(p.danger)),
        ] {
            let ratio = check(mode, name, ink, p.raised, TEXT);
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

        // Native evidence link (rest & hover)
        let link_rest = check(mode, "evidence link rest", p.link, p.surface, TEXT);
        let link_hover = check(mode, "evidence link hover", p.link, p.accent_subtle, TEXT);
        lowest_text = lowest_text.min(link_rest).min(link_hover);

        // Destructive outline, destructive solid, primary, secondary buttons (rest, hover, pressed)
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

        // Catalog directory state banners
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

        // Template form labels, inputs, and 2px focus outline
        for (name, fg, bg) in [
            ("template label", p.ink, p.surface),
            ("template help", p.muted, p.surface),
            ("template input value", p.ink, p.raised),
            ("template input placeholder", p.muted, p.raised),
            ("template radio active", p.ink, p.accent_subtle),
            ("template radio inactive", p.ink, p.raised),
        ] {
            lowest_text = lowest_text.min(check(mode, name, fg, bg, TEXT));
        }
        for (name, fg, bg) in [
            (
                "template input border vs surface",
                p.control_border,
                p.surface,
            ),
            (
                "template input border vs raised",
                p.control_border,
                p.raised,
            ),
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
            ("focus vs raised", p.raised),
            ("focus vs canvas", p.canvas),
            ("focus vs accent_subtle", p.accent_subtle),
            ("focus vs gap", gap.color),
        ] {
            let r = check(mode, name, outer.color, bg, OUTLINE);
            lowest_focus = lowest_focus.min(r);
            lowest_clue = lowest_clue.min(r);
        }

        println!(
            "{mode:?} #19 polish: abbrev_sha256={abbrev_sha:.2}:1, full_sha256_surface={full_sha_surface:.2}:1, full_sha256_raised={full_sha_raised:.2}:1, danger_outline_text={danger_outline_text:.2}:1, danger_outline_edge={danger_outline_edge:.2}:1, danger_solid_text={danger_solid_text:.2}:1, danger_solid_edge={danger_solid_edge:.2}:1, primary_text={primary_text:.2}:1, pill_min={lowest_pill:.2}:1, match_tag_text={match_tag_text:.2}:1, match_tag_border={:.2}:1, link_rest={link_rest:.2}:1, link_hover={link_hover:.2}:1, banner_text_min={lowest_banner_text:.2}:1, banner_clue_min={lowest_banner_clue:.2}:1, focus_2px_min={lowest_focus:.2}:1 (overall text ≥{lowest_text:.2}:1, non-text ≥{lowest_clue:.2}:1)",
            match_tag_border_outer.min(match_tag_border_inner)
        );
    }
}
