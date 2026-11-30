use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::*,
        label::Label,
        slider::{Slider, SliderEvent, SliderScale, SliderState, SliderValue},
    },
    prelude::*,
    *,
};

use super::{BAND_FIELDS, Draft, Field, SettingsPanel};

pub(super) struct BandSliders {
    pub(super) band: usize,
    sliders: [Entity<SliderState>; 3],
    _subscriptions: Vec<Subscription>,
}

impl BandSliders {
    pub(super) fn new(
        draft: &Draft,
        band: usize,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let sliders = std::array::from_fn(|column| {
            let input = &draft.bands[band][column];
            let field = BAND_FIELDS[column];
            let (min, max) = field.limits();
            let base = &draft.base.bands[band];
            let default = match field {
                Field::Frequency => i32::from(base.frequency_hz),
                Field::Gain => i32::from(base.gain_cdb),
                Field::Q => i32::from(base.q_centi),
                Field::Preamp => 0,
            };
            let value = field.parse(&input.read(cx).value()).unwrap_or(default);
            let factor = 10_f32.powi(field.places() as i32);
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(min as f32 / factor)
                    .max(max as f32 / factor)
                    .step(field.step() as f32)
                    .default_value(value as f32 / factor)
                    .scale(if matches!(field, Field::Frequency) {
                        SliderScale::Logarithmic
                    } else {
                        SliderScale::Linear
                    })
            });
            let input = input.clone();
            subscriptions.push(cx.subscribe_in(
                &slider,
                window,
                move |view, _, event, window, cx| {
                    if view.busy.is_none()
                        && let SliderEvent::Change(SliderValue::Single(value)) = event
                    {
                        let value = (*value * factor).round() as i32;
                        input.update(cx, |state, cx| {
                            state.set_value(field.format(value.clamp(min, max)), window, cx);
                        });
                    }
                },
            ));
            slider
        });
        Self {
            band,
            sliders,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn render(
        &self,
        disabled: bool,
        cx: &mut Context<SettingsPanel>,
    ) -> impl IntoElement {
        let mut sliders =
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children((0..10).map(|band| {
                            Button::new(("eq-band", band))
                                .small()
                                .label(format!("{:02}", band + 1))
                                .accessibility_label(format!("编辑频段 {}", band + 1))
                                .selected(band == self.band)
                                .toggled(band == self.band)
                                .disabled(disabled)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.equalizer.sliders = view
                                        .equalizer
                                        .draft
                                        .as_ref()
                                        .map(|draft| Self::new(draft, band, window, cx));
                                    cx.notify();
                                }))
                        })),
                );
        let muted = cx.theme().muted_foreground;
        for (field, slider) in BAND_FIELDS.into_iter().zip(&self.sliders) {
            let SliderValue::Single(value) = slider.read(cx).value() else {
                continue;
            };
            let factor = 10_f32.powi(field.places() as i32);
            let value = field.format((value * factor).round() as i32);
            sliders = sliders.child(
                div()
                    .id(("eq-band-slider-row", field.index()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Label::new(field.name()).w_24().text_sm())
                    .child(
                        Slider::new(slider)
                            .accessibility_label(field.label(Some(self.band)))
                            .disabled(disabled)
                            .flex_1(),
                    )
                    .child(
                        Label::new(value)
                            .w_16()
                            .text_right()
                            .text_sm()
                            .text_color(muted),
                    ),
            );
        }
        sliders
    }
}
