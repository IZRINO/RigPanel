use gpui_kit::{
    IntoElement,
    base::{Slider as BaseSlider, SliderIndicator, SliderThumb, SliderTrack},
    component::slider::SliderState,
    prelude::*,
    *,
};

use crate::theme::{Palette, focus_outline};

/// Horizontal single-value control. Kit owns the drag, release, keyboard steps
/// and UIA RangeValue actions for the caller's existing SliderState.
#[derive(IntoElement)]
pub(super) struct Slider {
    state: Entity<SliderState>,
    label: SharedString,
    disabled: bool,
}

impl Slider {
    pub(super) fn new(
        state: &Entity<SliderState>,
        label: impl Into<SharedString>,
        disabled: bool,
    ) -> Self {
        Self {
            state: state.clone(),
            label: label.into(),
            disabled,
        }
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let end = self.state.read(cx).percentage().end;
        let focus = window
            .use_keyed_state(("value-slider", self.state.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let focused = focus.is_focused(window);
        let disabled = self.disabled;
        let thumb = SliderThumb::new(&self.state)
            .disabled(disabled)
            .absolute()
            .left(relative(end))
            .top(px(-6.))
            .ml(px(-8.))
            .size(px(16.))
            .rounded_full()
            .border_2()
            .border_color(p.ink)
            .bg(if disabled { p.raised } else { p.ink })
            .when(focused && !disabled, |s| focus_outline(s, p));
        super::reveal_on_focus(
            BaseSlider::new(&self.state)
                .disabled(disabled)
                .accessibility_label(self.label)
                .when(!disabled || focused, |s| {
                    s.track_focus(&focus.tab_stop(!disabled))
                })
                .flex_1()
                .w_full()
                .px_2()
                .child(
                    SliderTrack::new(&self.state)
                        .disabled(disabled)
                        .w_full()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .child(
                            SliderIndicator::new(&self.state)
                                .w_full()
                                .h(px(6.))
                                .relative()
                                .rounded_full()
                                .border_1()
                                .border_color(p.control_border)
                                .bg(p.raised)
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right(relative(1. - end))
                                        .h_full()
                                        .rounded_full()
                                        .bg(if disabled { p.control_border } else { p.accent }),
                                )
                                .child(thumb),
                        ),
                ),
        )
    }
}
