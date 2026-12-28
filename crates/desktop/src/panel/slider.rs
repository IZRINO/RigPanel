use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    IntoElement,
    base::{Slider as BaseSlider, SliderIndicator, SliderThumb, SliderTrack},
    component::slider::SliderState,
    prelude::*,
    *,
};

use crate::theme::{
    Palette, RADIUS_SHARP,
    controls::{A11yDescription, MOTION_LOCKIN, ease_out_quint, slider_thumb_paint},
    focus_outline,
};

type ResetHandler = Rc<dyn Fn(&mut Window, &mut App)>;

fn quantize_fraction(fraction: f32) -> u16 {
    (fraction.clamp(0., 1.) * 1000.).round() as u16
}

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
    tick_intervals: usize,
    confirmed_fraction: Option<(f32, bool)>,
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
            tick_intervals: 10,
            confirmed_fraction: None,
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

    /// Configure the calibrated Vernier tick ruler intervals rendered below
    /// the track (`0` disables ticks).
    #[allow(dead_code)]
    pub(super) fn vernier_ticks(mut self, intervals: usize) -> Self {
        self.tick_intervals = intervals;
        self
    }

    /// Render the `2×12px` hardware-confirmed vertical datum tick (or hollow
    /// warning mark when `unconfirmed` is true), plus drag bridge & lock-in pulse.
    pub(super) fn confirmed_fraction(mut self, fraction: f32, unconfirmed: bool) -> Self {
        if fraction.is_finite() {
            self.confirmed_fraction = Some((fraction.clamp(0., 1.), unconfirmed));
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
        let curr_q = self
            .confirmed_fraction
            .filter(|(_, unconfirmed)| !*unconfirmed)
            .map(|(f, _)| quantize_fraction(f));
        let pulse_state = window.use_keyed_state(
            ("slider-confirm-pulse", self.state.entity_id()),
            cx,
            |_, _| (curr_q, 0u32, None::<Instant>),
        );
        let (prev_q, mut pulse_seq, mut anim_until) = *pulse_state.read(cx);
        let now = Instant::now();
        if prev_q != curr_q {
            if !disabled && prev_q.is_some() && curr_q.is_some() {
                pulse_seq = pulse_seq.wrapping_add(1).max(1);
                anim_until = Some(now + MOTION_LOCKIN + Duration::from_millis(16));
            }
            pulse_state.update(cx, |state, _| *state = (curr_q, pulse_seq, anim_until));
        }
        let pulsing = !disabled && pulse_seq > 0 && anim_until.is_some_and(|until| now < until);
        let tick_intervals = self.tick_intervals;
        let major_color = p.control_border.opacity(0.65);
        let minor_color = p.border_strong.opacity(0.55);
        let bridge = self
            .confirmed_fraction
            .filter(|(confirmed, _)| !disabled && (end - *confirmed).abs() > 0.002)
            .map(|(confirmed, _)| (end.min(confirmed), 1. - end.max(confirmed)));
        let entity_id = self.state.entity_id();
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
            .h(px(28.))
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
                    .when(tick_intervals > 0, |indicator| {
                        indicator.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    if bounds.size.width <= px(2.) {
                                        return;
                                    }
                                    for i in 0..=tick_intervals {
                                        let frac = i as f32 / tick_intervals as f32;
                                        let is_major = i == 0
                                            || i == tick_intervals
                                            || i * 2 == tick_intervals
                                            || i % 5 == 0;
                                        let (tick_h, color) = if is_major {
                                            (px(5.), major_color)
                                        } else {
                                            (px(3.), minor_color)
                                        };
                                        let raw_x = bounds.origin.x + bounds.size.width * frac;
                                        let x = raw_x
                                            .min(bounds.origin.x + bounds.size.width - px(1.))
                                            .max(bounds.origin.x);
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(x.round(), bounds.origin.y),
                                                size(px(1.), tick_h),
                                            ),
                                            color,
                                        ));
                                    }
                                },
                            )
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(9.))
                            .h(px(6.)),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .left(relative(fill_left))
                            .right(relative(fill_right))
                            .h_full()
                            .rounded(RADIUS_SHARP)
                            .bg(if disabled { p.control_border } else { p.accent }),
                    )
                    .when_some(bridge, |indicator, (b_left, b_right)| {
                        indicator.child(
                            div()
                                .absolute()
                                .left(relative(b_left))
                                .right(relative(b_right))
                                .top(px(1.))
                                .h(px(4.))
                                .bg(p.accent.opacity(0.32)),
                        )
                    })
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
                    .when_some(
                        self.confirmed_fraction,
                        |indicator, (confirmed, unconfirmed)| {
                            let mark = if unconfirmed {
                                div()
                                    .absolute()
                                    .left(relative(confirmed))
                                    .top(px(-4.))
                                    .ml(px(-2.))
                                    .w(px(4.))
                                    .h(px(12.))
                                    .rounded(px(1.))
                                    .border_1()
                                    .border_color(p.warning_mark)
                                    .bg(p.canvas)
                            } else {
                                div()
                                    .absolute()
                                    .left(relative(confirmed))
                                    .top(px(-4.))
                                    .ml(px(-1.))
                                    .w(px(2.))
                                    .h(px(12.))
                                    .rounded(px(1.))
                                    .bg(if disabled { p.control_border } else { p.online })
                            };
                            indicator.child(mark)
                        },
                    )
                    .when(pulsing, |indicator| {
                        if let Some((confirmed, false)) = self.confirmed_fraction {
                            let online = p.online;
                            indicator.child(div().absolute().inset_0().with_animation(
                                ElementId::Name(
                                    format!("slider-lockin-{entity_id:?}-{pulse_seq}").into(),
                                ),
                                Animation::new(MOTION_LOCKIN).with_easing(ease_out_quint),
                                move |slot, delta| {
                                    let diameter = 10. + 16. * delta;
                                    let alpha = (1. - delta) * 0.75;
                                    slot.child(
                                        canvas(
                                            |_, _, _| (),
                                            move |bounds, _, window, _| {
                                                let cx_pt =
                                                    bounds.origin.x + bounds.size.width * confirmed;
                                                let cy_pt =
                                                    bounds.origin.y + bounds.size.height * 0.5;
                                                let half = px(diameter * 0.5);
                                                // Exact half-dimension radius keeps D3D11 quad SDF valid.
                                                window.paint_quad(
                                                    fill(
                                                        Bounds::new(
                                                            point(cx_pt - half, cy_pt - half),
                                                            size(px(diameter), px(diameter)),
                                                        ),
                                                        transparent_black(),
                                                    )
                                                    .corner_radii(Corners::all(half))
                                                    .border_color(online.opacity(alpha))
                                                    .border_widths(Edges::all(px(1.5))),
                                                );
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                },
                            ))
                        } else {
                            indicator
                        }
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

#[cfg(test)]
mod tests {
    use super::quantize_fraction;

    #[test]
    fn quantize_fraction_clamps_and_rounds_to_thousandths() {
        assert_eq!(quantize_fraction(-0.2), 0);
        assert_eq!(quantize_fraction(0.0), 0);
        assert_eq!(quantize_fraction(0.3334), 333);
        assert_eq!(quantize_fraction(0.5), 500);
        assert_eq!(quantize_fraction(0.9996), 1000);
        assert_eq!(quantize_fraction(1.4), 1000);
    }
}
