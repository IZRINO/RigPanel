use std::rc::Rc;

use gpui_kit::{
    IntoElement,
    base::{Slider as BaseSlider, SliderIndicator, SliderThumb, SliderTrack},
    component::slider::SliderState,
    prelude::*,
    *,
};

use crate::theme::{
    Palette, RADIUS_SHARP,
    controls::{A11yDescription, slider_thumb_paint},
    focus_outline,
};

type ResetHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Horizontal single-value control. Kit owns the drag, release, keyboard steps
/// (`Arrow`, `PageUp`/`PageDown`, `Home`/`End`) and UIA RangeValue actions for
/// the caller's existing SliderState.
#[derive(IntoElement)]
pub(super) struct Slider {
    state: Entity<SliderState>,
    label: SharedString,
    disabled: bool,
    value_text: Option<SharedString>,
    zero_fraction: Option<f32>,
    on_reset: Option<ResetHandler>,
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
            value_text: None,
            zero_fraction: None,
            on_reset: None,
        }
    }

    pub(super) fn value_text(mut self, text: impl Into<SharedString>) -> Self {
        self.value_text = Some(text.into());
        self
    }

    /// Draw a `1px` center tick at `fraction` (`0.0..=1.0`) and anchor the
    /// active fill bar from that zero reference toward the thumb.
    pub(super) fn bipolar_zero(mut self, fraction: f32) -> Self {
        if fraction.is_finite() {
            self.zero_fraction = Some(fraction.clamp(0., 1.));
        }
        self
    }

    /// Reset callback fired on double-click or `Ctrl+Click` when enabled.
    pub(super) fn on_reset(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_reset = Some(Rc::new(handler));
        self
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
        let has_focus = focus.is_focused(window);
        let show_focus_ring = has_focus && window.last_input_was_keyboard();
        let disabled = self.disabled;
        let thumb_paint = slider_thumb_paint(p, disabled);
        let (fill_left, fill_right) = match self.zero_fraction {
            Some(zero) if end >= zero => (zero, 1. - end),
            Some(zero) => (end, 1. - zero),
            None => (0., 1. - end),
        };
        let on_reset = self.on_reset.filter(|_| !disabled);
        let thumb = SliderThumb::new(&self.state)
            .disabled(disabled)
            .absolute()
            .left(relative(end))
            .top(px(-6.))
            .ml(px(-8.))
            .size(px(16.))
            .rounded_full()
            .border_2()
            .border_color(thumb_paint.border)
            .bg(thumb_paint.fill)
            .when(disabled, |s| s.cursor_not_allowed())
            .when(!disabled, |s| s.cursor_pointer())
            .when(show_focus_ring && !disabled, |s| focus_outline(s, p));
        let track = SliderTrack::new(&self.state)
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
                    .rounded(RADIUS_SHARP)
                    .border_1()
                    .border_color(p.control_border)
                    .bg(if disabled { p.canvas } else { p.well })
                    .when(disabled, |s| s.border_dashed())
                    .child(
                        div()
                            .absolute()
                            .left(relative(fill_left))
                            .right(relative(fill_right))
                            .h_full()
                            .rounded(RADIUS_SHARP)
                            .bg(if disabled { p.control_border } else { p.accent }),
                    )
                    .when_some(self.zero_fraction, |indicator, zero| {
                        indicator.child(
                            div()
                                .absolute()
                                .left(relative(zero))
                                .top(px(-4.))
                                .w(px(1.))
                                .h(px(12.))
                                .bg(p.border_strong),
                        )
                    })
                    .child(thumb),
            );
        let slider_element = RenderOnce::render(
            BaseSlider::new(&self.state)
                .disabled(disabled)
                .accessibility_label(self.label)
                .when(!disabled || has_focus, |s| {
                    s.track_focus(&focus.tab_stop(!disabled))
                })
                .when(disabled, |s| s.cursor_not_allowed())
                .when(!disabled, |s| s.cursor_pointer())
                .w_full()
                // 12px horizontal padding clears the 8px thumb radius + 3px outset focus ring.
                .px_3()
                .child(track),
            window,
            cx,
        )
        .into_element();
        super::reveal_on_focus(
            div()
                .id(("value-slider-wrap", self.state.entity_id()))
                .flex_1()
                .w_full()
                .when_some(on_reset, |w, reset| {
                    w.capture_any_mouse_down(move |event, window, cx| {
                        if event.button == MouseButton::Left
                            && (event.click_count >= 2 || event.modifiers.control)
                        {
                            cx.stop_propagation();
                            reset(window, cx);
                        }
                    })
                })
                .child(A11yDescription::new(slider_element, self.value_text)),
        )
    }
}
