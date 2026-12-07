use gpui_kit::{
    component::{
        label::Label,
        slider::{SliderEvent, SliderState, SliderValue},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, Controls, DigitalFilter, OutputGain, OwnedCapabilityDescriptor,
    Setting, Unit, ValueSpecView,
};
use rigpanel_presentation as text;

use crate::theme::{BODY, CAPTION, Palette, RADIUS_CARD, SECTION_TITLE, mono_font};

use super::{SettingsPanel, StagedEdits};
use crate::panel::selection::{Arrows, Choice, ChoiceGroup};
use crate::panel::slider::Slider;

struct ScalarSlider {
    id: CapabilityId,
    confirmed: f32,
    state: Entity<SliderState>,
    _subscription: Subscription,
}

impl ScalarSlider {
    fn reset(&self, window: &mut Window, cx: &mut App) {
        let value = SliderValue::Single(self.confirmed);
        if self.state.read(cx).value() != value {
            // Programmatic updates in GPUI Kit do not emit slider events.
            self.state
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }
}

#[derive(Default)]
pub(super) struct ScalarDrafts {
    sliders: Vec<ScalarSlider>,
}

impl ScalarDrafts {
    pub(super) fn refresh_from(
        &mut self,
        controls: &Controls,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        self.sliders.clear();
        for descriptor in &controls.descriptors {
            let id = descriptor.id;
            let Some((_, Ok(current))) = controls.readings.iter().find(|(known, _)| *known == id)
            else {
                continue;
            };
            let Some(confirmed) = numeric_value(current) else {
                continue;
            };
            let Some(slider) = scalar_slider_state(
                descriptor.value.view(),
                confirmed,
                controls.writable.contains(&id),
            ) else {
                continue;
            };
            let state = cx.new(|_| slider);
            let spec = descriptor.value.clone();
            let subscription = cx.subscribe_in(
                &state,
                window,
                move |view, _, event, window, cx| match event {
                    SliderEvent::Change(_) => view.cancel_staged_change(id, window, cx),
                    SliderEvent::Release(_) => {
                        let setting = released_slider_setting(id, &spec.view(), event);
                        if setting.is_none()
                            && let Some(slider) = view.scalars.slider(id)
                        {
                            slider.reset(window, cx);
                        }
                        view.stage_change(id, setting, window, cx);
                    }
                },
            );
            self.sliders.push(ScalarSlider {
                id,
                confirmed,
                state,
                _subscription: subscription,
            });
        }
    }

    fn slider(&self, id: CapabilityId) -> Option<&ScalarSlider> {
        self.sliders.iter().find(|slider| slider.id == id)
    }

    pub(super) fn reset_unapplied(&self, window: &mut Window, cx: &mut App) {
        for slider in &self.sliders {
            slider.reset(window, cx);
        }
    }

    pub(super) fn reset_unstaged(&self, staged: &StagedEdits, window: &mut Window, cx: &mut App) {
        // A write can disable a different slider before its gesture releases.
        // Keep previews only for completed gestures still awaiting a write.
        for slider in &self.sliders {
            if !staged.contains(slider.id) {
                slider.reset(window, cx);
            }
        }
    }

    pub(super) fn confirm_applied(&mut self, setting: &Setting) {
        if let Some(slider) = self
            .sliders
            .iter_mut()
            .find(|slider| slider.id == setting.capability())
            && let Some(value) = numeric_value(setting)
        {
            slider.confirmed = value;
        }
    }
}

fn scalar_slider_state(
    spec: ValueSpecView<'_>,
    confirmed: f32,
    writable: bool,
) -> Option<SliderState> {
    let ValueSpecView::Integer {
        unit,
        min,
        max,
        step,
    } = spec
    else {
        return None;
    };
    let scale = if unit == Unit::HalfDecibel { 0.5 } else { 1.0 };
    // The slider clamps to its upper end when dragging or pressing End.
    // Preserve the full reading range when the control is read-only.
    let slider_max = if unit == Unit::HalfDecibel && writable {
        spec.last_writable_integer()?
    } else {
        max
    };
    Some(
        SliderState::new()
            .min(min as f32 * scale)
            .max(slider_max as f32 * scale)
            .step(step as f32 * scale)
            .default_value(confirmed),
    )
}

fn released_slider_setting(
    id: CapabilityId,
    spec: &ValueSpecView<'_>,
    event: &SliderEvent,
) -> Option<Setting> {
    let SliderEvent::Release(SliderValue::Single(value)) = event else {
        return None;
    };
    let setting = if id == CapabilityId::AudioMicGain
        && matches!(
            spec,
            ValueSpecView::Integer {
                unit: Unit::HalfDecibel,
                ..
            }
        ) {
        let ticks = value * 2.0;
        if !ticks.is_finite() || ticks.fract() != 0.0 {
            return None;
        }
        Setting::MicGainHalfDb(i8::try_from(ticks as i64).ok()?)
    } else {
        slider_setting(id, *value)?
    };
    spec.validate(&setting.to_value()).ok()?;
    Some(setting)
}

fn slider_setting(id: CapabilityId, value: f32) -> Option<Setting> {
    if !value.is_finite() {
        return None;
    }
    let value = value.round();
    match id {
        CapabilityId::AudioDeviceVolume => Some(Setting::DeviceVolume(value.clamp(0., 100.) as u8)),
        CapabilityId::AudioMicGain => Some(Setting::MicGain(value.clamp(-12., 12.) as i8)),
        CapabilityId::AudioChannelBalance => {
            Some(Setting::ChannelBalance(value.clamp(-50., 50.) as i8))
        }
        _ => None,
    }
}

impl SettingsPanel {
    pub(super) fn render_scalars(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx);
        let list = div()
            .id("scalar-settings")
            .flex()
            .flex_col()
            .rounded(RADIUS_CARD)
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                div().px_4().pt_4().pb_3().child(
                    Label::new("设备设置")
                        .text_size(SECTION_TITLE)
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            );
        let mut descriptors = self
            .controls
            .iter()
            .flat_map(|controls| &controls.descriptors)
            .filter(|descriptor| descriptor.id != CapabilityId::AudioPeq)
            .peekable();
        if descriptors.peek().is_none() {
            let status = if !self.can_read() {
                "尚未读取设备设置"
            } else if self.device_busy() {
                "等待读取设备设置…"
            } else {
                "设备值尚不可用"
            };
            list.child(
                div()
                    .border_t_1()
                    .border_color(palette.border)
                    .px_4()
                    .py_3()
                    .child(Label::new(status).text_size(BODY).text_color(palette.muted)),
            )
        } else {
            list.children(
                descriptors
                    .enumerate()
                    .map(|(index, descriptor)| self.scalar_row(index, descriptor, cx)),
            )
        }
    }

    fn scalar_row(
        &self,
        index: usize,
        descriptor: &OwnedCapabilityDescriptor,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = descriptor.id;
        let name = scalar_name(id);
        let palette = Palette::new(cx);
        let current = self.reading(id);
        let can_edit = self.can_apply(id);
        let readout = match current {
            Some(Ok(value)) => div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Label::new("设备值")
                        .id("device-value-label")
                        .text_size(CAPTION)
                        .text_color(palette.muted),
                )
                .child(setting_label(value, CAPTION, palette.ink, cx)),
            Some(Err(err)) => div().child(
                Label::new(text::error(*err))
                    .id("device-value-unavailable")
                    .text_size(CAPTION)
                    .text_color(palette.muted)
                    .whitespace_normal(),
            ),
            None => div().child(
                Label::new("设备值未确认")
                    .id("device-value-unverified")
                    .text_size(CAPTION)
                    .text_color(palette.muted),
            ),
        };

        let mut row = div()
            .id(("scalar-row", index))
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new(name)
                                    .text_size(BODY)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .when_some(self.trust_label(id), |area, trust| {
                                area.child(
                                    Label::new(trust)
                                        .text_size(CAPTION)
                                        .text_color(palette.muted),
                                )
                            }),
                    )
                    .child(readout),
            );

        if let Some(Ok(confirmed)) = current {
            let input = div().flex().flex_wrap().gap_2().items_center().flex_1();
            if let Some(slider) = self.scalars.slider(id) {
                row = row.child(input.min_w(px(164.)).child(Slider::new(
                    &slider.state,
                    name,
                    !can_edit,
                )));
            } else if !choices(id).is_empty() {
                let group = format!("scalar-choice:{}", id.as_str());
                row = row.child(
                    input.children(
                        ChoiceGroup::new(
                            group.clone(),
                            name,
                            choices(id)
                                .iter()
                                .filter(|option| {
                                    descriptor.value.validate(&option.to_value()).is_ok()
                                })
                                .cloned()
                                .enumerate()
                                .map(|(n, option)| {
                                    let value = setting_value(&option);
                                    let accessible = format!("{name}：{value}");
                                    Choice::new(format!("{group}:{n}"), value, option)
                                        .named(accessible)
                                }),
                            confirmed.clone(),
                        )
                        .disabled(!can_edit)
                        .radio(
                            Arrows::Focus,
                            cx.listener(|view, option: &Setting, window, cx| {
                                view.apply(option.clone(), window, cx);
                            }),
                        ),
                    ),
                );
            }
        }
        row.when(
            !can_edit && !self.device_busy() && current.is_some_and(Result::is_ok),
            |row| {
                row.child(
                    Label::new("当前项仅支持查看")
                        .text_size(CAPTION)
                        .text_color(palette.muted),
                )
            },
        )
    }
}

pub(super) fn scalar_name(id: CapabilityId) -> &'static str {
    match id {
        CapabilityId::AudioDeviceVolume => "设备音量",
        CapabilityId::AudioDeviceMute => "设备静音",
        CapabilityId::AudioOutputGain => "输出增益",
        CapabilityId::AudioAmplifierMode => "功放模式",
        CapabilityId::AudioDigitalFilter => "数字滤波器",
        CapabilityId::AudioMicGain => "麦克风增益",
        CapabilityId::AudioChannelBalance => "左右平衡",
        _ => "设备设置",
    }
}

fn setting_label(setting: &Setting, size: Pixels, color: Hsla, cx: &App) -> Label {
    Label::new(setting_value(setting))
        .id("setting-readout")
        .text_size(size)
        .text_color(color)
        .when(numeric_value(setting).is_some(), |label| {
            label.font(mono_font(cx))
        })
}

fn numeric_value(setting: &Setting) -> Option<f32> {
    match *setting {
        Setting::DeviceVolume(value) => Some(f32::from(value)),
        Setting::MicGain(value) | Setting::ChannelBalance(value) => Some(f32::from(value)),
        Setting::MicGainHalfDb(ticks) => Some(f32::from(ticks) / 2.0),
        _ => None,
    }
}

fn choices(id: CapabilityId) -> &'static [Setting] {
    match id {
        CapabilityId::AudioDeviceMute => &[Setting::DeviceMute(false), Setting::DeviceMute(true)],
        CapabilityId::AudioOutputGain => &[
            Setting::OutputGain(OutputGain::Low),
            Setting::OutputGain(OutputGain::Medium),
            Setting::OutputGain(OutputGain::High),
        ],
        CapabilityId::AudioAmplifierMode => &[
            Setting::AmplifierMode(AmplifierMode::ClassH),
            Setting::AmplifierMode(AmplifierMode::ClassAb),
        ],
        CapabilityId::AudioDigitalFilter => &[
            Setting::DigitalFilter(DigitalFilter::FastLl),
            Setting::DigitalFilter(DigitalFilter::FastPc),
            Setting::DigitalFilter(DigitalFilter::SlowLl),
            Setting::DigitalFilter(DigitalFilter::SlowPc),
            Setting::DigitalFilter(DigitalFilter::NonOversampling),
        ],
        _ => &[],
    }
}

fn setting_value(setting: &Setting) -> String {
    match *setting {
        Setting::DeviceVolume(value) => return format!("{value}%"),
        Setting::DeviceMute(false) => "未静音",
        Setting::DeviceMute(true) => "静音",
        Setting::MicGain(_) | Setting::MicGainHalfDb(_) => return text::setting(setting),
        Setting::ChannelBalance(0) => "居中",
        Setting::ChannelBalance(value) if value < 0 => return format!("左 {}", value.abs()),
        Setting::ChannelBalance(value) => return format!("右 {value}"),
        Setting::OutputGain(OutputGain::Low) => "低",
        Setting::OutputGain(OutputGain::Medium) => "中",
        Setting::OutputGain(OutputGain::High) => "高",
        Setting::AmplifierMode(AmplifierMode::ClassH) => "CLASS-H",
        Setting::AmplifierMode(AmplifierMode::ClassAb) => "CLASS-AB",
        Setting::DigitalFilter(DigitalFilter::FastLl) => "FAST-LL",
        Setting::DigitalFilter(DigitalFilter::FastPc) => "FAST-PC",
        Setting::DigitalFilter(DigitalFilter::SlowLl) => "SLOW-LL",
        Setting::DigitalFilter(DigitalFilter::SlowPc) => "SLOW-PC",
        Setting::DigitalFilter(DigitalFilter::NonOversampling) => "NON-OS",
        Setting::Peq(_) => "均衡器",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::slider::{SliderEvent, SliderValue};
    use rigpanel_platform::{ControlPermissions, Controls, Unit, ValueSpecView};

    use super::{
        CapabilityId, Setting, released_slider_setting, scalar_slider_state, slider_setting,
    };

    #[test]
    fn slider_stages_only_on_release_of_a_value_within_the_declared_step() {
        let id = CapabilityId::AudioDeviceVolume;
        let controls = Controls::fixture(
            ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            vec![Setting::DeviceVolume(42)],
            None,
        );
        let descriptor = controls
            .descriptors
            .iter()
            .find(|desc| desc.id == id)
            .unwrap();
        let ValueSpecView::Integer { unit, .. } = descriptor.value.view() else {
            panic!("expected an integer volume descriptor");
        };
        let spec = ValueSpecView::Integer {
            unit,
            min: 0,
            max: 80,
            step: 5,
        };
        let slider_value = SliderValue::Single(65.0);
        assert_eq!(
            released_slider_setting(id, &spec, &SliderEvent::Change(slider_value)),
            None
        );
        assert_eq!(
            released_slider_setting(id, &spec, &SliderEvent::Release(slider_value)),
            Some(Setting::DeviceVolume(65))
        );
        for value in [66.0, 85.0, f32::NAN] {
            assert_eq!(
                released_slider_setting(
                    id,
                    &spec,
                    &SliderEvent::Release(SliderValue::Single(value))
                ),
                None
            );
        }
    }

    #[test]
    fn microphone_slider_uses_physical_decibels_for_half_decibel_settings() {
        let id = CapabilityId::AudioMicGain;
        let half_db = ValueSpecView::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 3,
        };
        let legacy = ValueSpecView::Integer {
            unit: Unit::Decibel,
            min: -12,
            max: 12,
            step: 1,
        };
        let value = SliderValue::Single(-1.5);
        assert_eq!(
            released_slider_setting(id, &half_db, &SliderEvent::Change(value)),
            None
        );
        assert_eq!(
            released_slider_setting(id, &half_db, &SliderEvent::Release(value)),
            Some(Setting::MicGainHalfDb(-3))
        );
        assert_eq!(
            released_slider_setting(
                id,
                &legacy,
                &SliderEvent::Release(SliderValue::Single(-3.0))
            ),
            Some(Setting::MicGain(-3))
        );
        assert_eq!(
            super::numeric_value(&Setting::MicGainHalfDb(-3)),
            Some(-1.5)
        );
        assert_eq!(super::setting_value(&Setting::MicGainHalfDb(-3)), "-1.5 dB");
        let off_grid = Setting::MicGainHalfDb(-1);
        assert_eq!(super::numeric_value(&off_grid), Some(-0.5));
        assert_eq!(super::setting_value(&off_grid), "-0.5 dB");
        for value in [-13.5, -1.25, -0.5, f32::NAN] {
            assert_eq!(
                released_slider_setting(
                    id,
                    &half_db,
                    &SliderEvent::Release(SliderValue::Single(value))
                ),
                None
            );
        }
    }

    #[test]
    fn microphone_slider_writes_the_last_grid_tick_at_the_upper_end() {
        let id = CapabilityId::AudioMicGain;
        let half_db = ValueSpecView::Integer {
            unit: Unit::HalfDecibel,
            min: -23,
            max: 24,
            step: 3,
        };
        let slider = scalar_slider_state(half_db, -11.5, true).unwrap();
        assert_eq!(slider.min_value(), -11.5);
        assert_eq!(slider.step_value(), 1.5);
        assert_eq!(
            released_slider_setting(
                id,
                &half_db,
                &SliderEvent::Release(SliderValue::Single(slider.max_value())),
            ),
            Some(Setting::MicGainHalfDb(22))
        );
        let read_only = scalar_slider_state(half_db, 12.0, false).unwrap();
        assert_eq!(read_only.max_value(), 12.0);
        assert_eq!(read_only.value(), SliderValue::Single(12.0));
    }

    #[test]
    fn microphone_slider_rejects_an_invalid_write_grid() {
        let half_db = ValueSpecView::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 0,
        };
        assert!(scalar_slider_state(half_db, 0.0, true).is_none());
    }

    #[test]
    fn scalar_slider_values_round_and_stay_within_capability_limits() {
        use CapabilityId::*;
        for (id, value, expected) in [
            (AudioDeviceVolume, 49.999_996, Setting::DeviceVolume(50)),
            (AudioDeviceVolume, 100.4, Setting::DeviceVolume(100)),
            (AudioDeviceVolume, 101.5, Setting::DeviceVolume(100)),
            (AudioDeviceVolume, -5.0, Setting::DeviceVolume(0)),
            (AudioMicGain, -5.999_999_5, Setting::MicGain(-6)),
            (AudioMicGain, -12.9, Setting::MicGain(-12)),
            (AudioMicGain, 12.9, Setting::MicGain(12)),
            (AudioChannelBalance, -50.4, Setting::ChannelBalance(-50)),
            (AudioChannelBalance, -51.0, Setting::ChannelBalance(-50)),
            (AudioChannelBalance, 51.0, Setting::ChannelBalance(50)),
            (AudioChannelBalance, -0.5, Setting::ChannelBalance(-1)),
        ] {
            assert_eq!(
                slider_setting(id, value),
                Some(expected),
                "{value} for {id:?}"
            );
        }
        assert_eq!(slider_setting(AudioPeq, 25.0), None);
        assert_eq!(slider_setting(AudioDeviceVolume, f32::NAN), None);
    }
}
