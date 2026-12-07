use gpui_kit::{
    base::{Checkbox, CheckboxState},
    component::{Icon, IconName},
    prelude::*,
    *,
};

use crate::theme::{BODY, Palette, RADIUS_XS, focus_outline};

/// Keep the Kit checkbox's Toggle pattern and keyboard handling. Both the
/// label and the boundary stay legible when an operation disables the input.
pub(super) fn checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    disabled: bool,
    p: Palette,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    super::reveal_on_focus(
        Checkbox::new(id)
            .accessibility_id(id)
            .accessibility_label(label)
            .checked(checked)
            .disabled(disabled)
            .flex()
            .items_center()
            .gap_2()
            .rounded(RADIUS_XS)
            .focus_visible(move |s| focus_outline(s, p))
            .text_size(BODY)
            .text_color(if disabled { p.muted } else { p.ink })
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(16.))
                    .rounded(RADIUS_XS)
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if checked && !disabled {
                        p.accent
                    } else {
                        p.control_border
                    })
                    .bg(if checked && !disabled {
                        p.accent_fill
                    } else {
                        p.raised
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
