use gpui_kit::{
    base::{Checkbox, CheckboxState},
    component::{Icon, IconName},
    prelude::*,
    *,
};

use crate::theme::{BODY, LH_BODY, Palette, RADIUS_SHARP, focus_outline};

/// Keep the Kit checkbox's Toggle pattern and keyboard handling. Both the
/// label and the boundary stay legible when an operation disables the input.
pub(super) fn checkbox_described(
    id: &'static str,
    label: &'static str,
    checked: bool,
    disabled: bool,
    description: Option<&'static str>,
    p: Palette,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    super::reveal_on_focus(
        Checkbox::new(id)
            .accessibility_id(id)
            .accessibility_label(label)
            .when_some(description, |box_, text| box_.aria_description(text))
            .checked(checked)
            .disabled(disabled)
            .min_h(px(28.))
            .px(px(2.))
            .py(px(2.))
            .flex()
            .items_center()
            .gap_2()
            .rounded(RADIUS_SHARP)
            .when(disabled, |s| s.cursor_not_allowed())
            .when(!disabled, |s| {
                s.cursor_pointer().hover(move |style| style.bg(p.hover))
            })
            .focus_visible(move |s| focus_outline(s, p))
            .text_size(BODY)
            .line_height(LH_BODY)
            .text_color(if disabled { p.muted } else { p.ink })
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(16.))
                    .rounded(RADIUS_SHARP)
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if checked && !disabled {
                        p.accent
                    } else {
                        p.control_border
                    })
                    .when(disabled, |box_| box_.border_dashed())
                    .bg(if disabled {
                        p.canvas
                    } else if checked {
                        p.accent_fill
                    } else {
                        p.well
                    })
                    .when(checked, |box_| {
                        box_.child(
                            Icon::new(IconName::Check)
                                .size(px(12.))
                                .text_color(if disabled { p.muted } else { p.on_accent }),
                        )
                    }),
            )
            .child(label)
            .on_change(move |value, _, window, cx| {
                on_change(&(value == CheckboxState::Checked), window, cx)
            }),
    )
}

#[allow(dead_code)]
pub(super) fn checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    disabled: bool,
    p: Palette,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    checkbox_described(id, label, checked, disabled, None, p, on_change)
}
