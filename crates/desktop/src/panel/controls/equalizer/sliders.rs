use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{
        Icon, IconName, Selectable, Sizable,
        input::InputState,
        label::Label,
        slider::{SliderEvent, SliderState, SliderValue, ValueMapping},
    },
    prelude::*,
    *,
};

use crate::panel::slider::Slider;
use crate::theme::controls::Button;
use crate::theme::{BODY, CAPTION, LH_BODY, LH_TELEMETRY_READOUT, Palette, mono_font};
use rigpanel_platform::CapabilityId;

use super::{BAND_FIELDS, Draft, Field, SettingsPanel};

pub(super) struct SliderField {
    input: Entity<InputState>,
    slider: Entity<SliderState>,
    adjusting: Rc<Cell<bool>>,
    recent_gesture_before: Rc<RefCell<Option<(Instant, rigpanel_platform::EqCurve)>>>,
    _subscriptions: [Subscription; 2],
}

impl SliderField {
    pub(super) fn new(
        field: Field,
        input: &Entity<InputState>,
        default: i32,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) -> Self {
        let (min, max) = field.limits();
        let value = field.parse(&input.read(cx).value()).unwrap_or(default);
        let factor = slider_factor(field);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(min as f32 / factor)
                .max(max as f32 / factor)
                .step(field.step() as f32)
                .default_value(value as f32 / factor)
                .mapping(if matches!(field, Field::Frequency) {
                    ValueMapping::Logarithmic
                } else {
                    ValueMapping::Linear
                })
        });
        let linked_input = input.clone();
        let adjusting = Rc::new(Cell::new(false));
        let gesture = adjusting.clone();
        let undo_snapshot = Rc::new(RefCell::new(None::<rigpanel_platform::EqCurve>));
        let undo_on_drag = undo_snapshot.clone();
        let recent_gesture_before =
            Rc::new(RefCell::new(None::<(Instant, rigpanel_platform::EqCurve)>));
        let recent_on_release = recent_gesture_before.clone();
        let track_slider =
            cx.subscribe_in(
                &slider,
                window,
                move |view, _, event, window, cx| match event {
                    SliderEvent::Change(SliderValue::Single(value)) if view.can_edit_eq() => {
                        if !gesture.get() {
                            *undo_on_drag.borrow_mut() =
                                view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
                        }
                        if view.equalizer.follows_device() {
                            view.cancel_staged_change(CapabilityId::AudioPeq, window, cx);
                        }
                        let units = slider_units(field, *value);
                        if field.parse(&linked_input.read(cx).value()) != Some(units) {
                            gesture.set(true);
                            view.equalizer.state.adjusting_slider = true;
                            view.equalizer.suppress_input_undo = true;
                            linked_input.update(cx, |state, cx| {
                                state.set_value(field.format(units), window, cx);
                            });
                            view.equalizer.suppress_input_undo = false;
                            cx.notify();
                        }
                    }
                    SliderEvent::Release(_) if gesture.replace(false) => {
                        view.equalizer.state.adjusting_slider = false;
                        if let Some(before) = undo_on_drag.borrow_mut().take() {
                            let after =
                                view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
                            if after.as_ref() != Some(&before) {
                                view.equalizer.push_undo(before.clone());
                                *recent_on_release.borrow_mut() = Some((Instant::now(), before));
                            }
                            view.equalizer.state.last_valid_curve = after;
                        }
                        if view.equalizer.follows_device() {
                            view.stage_eq_change(window, cx);
                        }
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let linked_slider = slider.clone();
        let track_input = cx.observe_in(input, window, move |_, input, window, cx| {
            if let Some(units) = field.parse(&input.read(cx).value()) {
                let value = SliderValue::Single(units as f32 / factor);
                if linked_slider.read(cx).value() != value {
                    // A programmatic set moves the thumb without emitting a Change event.
                    linked_slider.update(cx, |state, cx| state.set_value(value, window, cx));
                }
            }
        });
        Self {
            input: input.clone(),
            slider,
            adjusting,
            recent_gesture_before,
            _subscriptions: [track_slider, track_input],
        }
    }

    pub(super) fn is_adjusting(&self) -> bool {
        self.adjusting.get()
    }

    pub(super) fn render(
        &self,
        field: Field,
        band: Option<usize>,
        disabled: bool,
        cx: &mut Context<SettingsPanel>,
    ) -> impl IntoElement {
        let raw_val = self.input.read(cx).value();
        let unit_text = match field {
            Field::Frequency => format!("{raw_val} Hz"),
            Field::Gain | Field::Preamp => format!("{raw_val} dB"),
            Field::Q => format!("Q {raw_val}"),
        };
        let mut control = Slider::new(&self.slider, format!("{}滑块", field.label(band)), disabled)
            .value_text(unit_text);
        if matches!(field, Field::Gain | Field::Preamp) {
            let (min, max) = field.limits();
            let zero = (0. - min as f32) / (max - min) as f32;
            control = control.bipolar_zero(zero);
        }
        let reset_val = match field {
            Field::Gain | Field::Preamp => Some(0.),
            Field::Q => Some(1.0),
            Field::Frequency => None,
        };
        if let Some(target) = reset_val {
            let panel = cx.entity().downgrade();
            let slider = self.slider.clone();
            let input = self.input.clone();
            let recent_before = self.recent_gesture_before.clone();
            control = control.on_reset(move |window, cx| {
                let _ = panel.update(cx, |view, cx| {
                    if !view.can_edit_eq() {
                        return;
                    }
                    let Some(before) = view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok())
                    else {
                        return;
                    };
                    let units = slider_units(field, target);
                    let mut next = before.clone();
                    match (field, band) {
                        (Field::Preamp, None) => next.preamp_db = units as i8,
                        (Field::Gain, Some(index)) => next.bands[index].gain_cdb = units as i16,
                        (Field::Q, Some(index)) => next.bands[index].q_centi = units as u16,
                        _ => return,
                    }
                    if next == before {
                        return;
                    }
                    // If double-click's first click just moved the slider, collapse that
                    // transient step so Undo returns to the pre-double-click curve.
                    let collapsed_first_click = recent_before
                        .borrow_mut()
                        .take()
                        .filter(|(at, _)| at.elapsed() <= Duration::from_millis(600))
                        .map(|(_, original)| original);
                    if let Some(original) = collapsed_first_click
                        && view.equalizer.state.undo_stack.last() == Some(&original)
                    {
                        if next == original {
                            view.equalizer.state.undo_stack.pop();
                        }
                    } else {
                        view.equalizer.push_undo(before);
                    }
                    if view.equalizer.follows_device() {
                        view.cancel_staged_change(CapabilityId::AudioPeq, window, cx);
                    }
                    view.equalizer.suppress_input_undo = true;
                    slider.update(cx, |s, cx| {
                        s.set_value(SliderValue::Single(target), window, cx)
                    });
                    input.update(cx, |s, cx| s.set_value(field.format(units), window, cx));
                    view.equalizer.suppress_input_undo = false;
                    view.equalizer.state.last_valid_curve = Some(next);
                    if view.equalizer.follows_device() {
                        view.stage_eq_change(window, cx);
                    }
                    cx.notify();
                });
            });
        }
        div()
            .id(("eq-slider-row", field.index()))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                Label::new(field.name())
                    .w(px(108.))
                    .text_size(BODY)
                    .line_height(LH_BODY)
                    .flex_shrink_0(),
            )
            .child(control)
            .child(div().w(px(88.)).flex_shrink_0().child(super::render_field(
                field,
                band,
                &self.input,
                disabled,
                cx,
            )))
    }
}

fn slider_factor(field: Field) -> f32 {
    10_f32.powi(field.places() as i32)
}

fn slider_units(field: Field, value: f32) -> i32 {
    let (min, max) = field.limits();
    ((value * slider_factor(field)).round() as i32).clamp(min, max)
}

fn compact_frequency(hz: i32) -> String {
    if hz < 1_000 {
        return format!("{hz} Hz");
    }
    let tenths = (hz + 50) / 100;
    match tenths % 10 {
        0 => format!("{} kHz", tenths / 10),
        digit => format!("{}.{digit} kHz", tenths / 10),
    }
}

pub(super) struct BandSliders {
    pub(super) band: usize,
    sliders: [SliderField; 3],
}

impl BandSliders {
    pub(super) fn new(
        draft: &Draft,
        band: usize,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) -> Self {
        let base = &draft.base.bands[band];
        let defaults = [
            i32::from(base.frequency_hz),
            i32::from(base.gain_cdb),
            i32::from(base.q_centi),
        ];
        let sliders = std::array::from_fn(|column| {
            SliderField::new(
                BAND_FIELDS[column],
                &draft.bands[band][column],
                defaults[column],
                window,
                cx,
            )
        });
        Self { band, sliders }
    }

    pub(super) fn is_adjusting(&self) -> bool {
        self.sliders.iter().any(SliderField::is_adjusting)
    }

    pub(super) fn overview(
        &self,
        draft: &Draft,
        unstable: &[bool; 10],
        one_row: bool,
        cx: &mut Context<SettingsPanel>,
    ) -> impl IntoElement {
        let Palette {
            accent,
            accent_subtle,
            control_border,
            danger_ink,
            well,
            ..
        } = Palette::new(cx);
        div()
            .grid()
            .grid_cols(if one_row { 10 } else { 5 })
            .gap(px(6.))
            .children(draft.bands.iter().zip(unstable).enumerate().map(
                |(index, (inputs, unsafe_band))| {
                    let unsafe_band = *unsafe_band;
                    let frequency = Field::Frequency.parse(&inputs[0].read(cx).value());
                    let gain = Field::Gain.parse(&inputs[1].read(cx).value());
                    let frequency_note = frequency.map_or_else(|| "—".into(), compact_frequency);
                    let gain_note = gain.map_or_else(
                        || "—".into(),
                        |value| {
                            let value_text = Field::Gain.format(value);
                            if value > 0 {
                                format!("+{value_text} dB")
                            } else {
                                format!("{value_text} dB")
                            }
                        },
                    );
                    let spoken_frequency =
                        frequency.map_or_else(|| "频率待填写".into(), |hz| format!("{hz} Hz"));
                    let spoken_gain = if gain.is_some() {
                        gain_note.as_str()
                    } else {
                        "增益待填写"
                    };
                    let active = index == self.band;
                    Button::new(("eq-band", index))
                        .accessibility_id(format!("eq-band-{index}"))
                        .small()
                        .outline()
                        .h(px(68.))
                        .min_w_0()
                        .px(px(4.))
                        .bg(if active { accent_subtle } else { well })
                        .border_color(if unsafe_band {
                            danger_ink
                        } else if active {
                            accent
                        } else {
                            control_border
                        })
                        .accessibility_label(format!(
                            "编辑频段 {}，{spoken_frequency}，{spoken_gain}{}",
                            index + 1,
                            if unsafe_band {
                                "，超出稳定范围"
                            } else {
                                ""
                            }
                        ))
                        .selected(active)
                        .toggled(active)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_0p5()
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_TELEMETRY_READOUT)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child((index + 1).to_string())
                                        .when(unsafe_band, |row| {
                                            row.child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .size(px(12.))
                                                    .text_color(danger_ink),
                                            )
                                        }),
                                )
                                .child(frequency_note)
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(gain_note)),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.equalizer.select_band(index, window, cx);
                        }))
                },
            ))
    }

    pub(super) fn render(
        &self,
        disabled: bool,
        cx: &mut Context<SettingsPanel>,
    ) -> impl IntoElement {
        let mut column = div().flex().flex_col().gap_2().child(
            Label::new(format!("频段 {} 精调", self.band + 1))
                .text_size(BODY)
                .line_height(LH_BODY)
                .font_weight(FontWeight::SEMIBOLD),
        );
        for (field, slider) in BAND_FIELDS.into_iter().zip(&self.sliders) {
            column = column.child(slider.render(field, Some(self.band), disabled, cx));
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::{Field, compact_frequency, slider_units};

    #[test]
    fn slider_updates_match_the_precision_and_limits_of_the_draft_inputs() {
        assert_eq!(slider_units(Field::Preamp, -5.9999995), -6);
        assert_eq!(slider_units(Field::Preamp, 8.4), 8);
        assert_eq!(slider_units(Field::Gain, 6.2499995), 625);
        assert_eq!(slider_units(Field::Q, 0.19999999), 20);
    }

    #[test]
    fn overview_frequencies_fit_in_compact_band_buttons() {
        assert_eq!(compact_frequency(250), "250 Hz");
        assert_eq!(compact_frequency(4000), "4 kHz");
        assert_eq!(compact_frequency(6336), "6.3 kHz");
        assert_eq!(compact_frequency(20_000), "20 kHz");
    }
}
