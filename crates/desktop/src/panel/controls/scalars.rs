use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::*,
        label::Label,
        slider::{Slider, SliderState, SliderValue},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, Controls, DigitalFilter, OutputGain, Setting, ValueSpec,
};
use rigpanel_presentation as text;

use super::SettingsPanel;

enum Editor {
    Slider(Entity<SliderState>),
    Choices(Setting),
}

#[derive(Default)]
pub(super) struct ScalarDrafts {
    fields: Vec<(CapabilityId, Editor)>,
    _observers: Vec<Subscription>,
}

impl ScalarDrafts {
    pub(super) fn from_readings(controls: &Controls, cx: &mut Context<SettingsPanel>) -> Self {
        let mut drafts = Self::default();
        for descriptor in &controls.descriptors {
            let capability = descriptor.id;
            let Some((_, Ok(current))) = controls.readings.iter().find(|(id, _)| *id == capability)
            else {
                continue;
            };
            let editor = match (descriptor.value, numeric_value(current)) {
                (ValueSpec::Integer { min, max, step, .. }, Some(value)) => {
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(min as f32)
                            .max(max as f32)
                            .step(step as f32)
                            .default_value(value)
                    });
                    drafts
                        ._observers
                        .push(cx.observe(&slider, |_, _, cx| cx.notify()));
                    Editor::Slider(slider)
                }
                (ValueSpec::Choice(_), _) if !choices(capability).is_empty() => {
                    Editor::Choices(current.clone())
                }
                _ => continue,
            };
            drafts.fields.push((capability, editor));
        }
        drafts
    }

    fn field(&self, id: CapabilityId) -> Option<&Editor> {
        self.fields
            .iter()
            .find(|(capability, _)| *capability == id)
            .map(|(_, field)| field)
    }

    fn select(&mut self, setting: Setting) {
        if let Some((_, Editor::Choices(selected))) = self
            .fields
            .iter_mut()
            .find(|(id, _)| *id == setting.capability())
        {
            *selected = setting;
        }
    }

    fn restore(&mut self, current: Setting, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        if let Some((_, editor)) = self
            .fields
            .iter_mut()
            .find(|(id, _)| *id == current.capability())
        {
            match editor {
                Editor::Slider(slider) => {
                    if let Some(value) = numeric_value(&current) {
                        slider.update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                }
                Editor::Choices(draft) => *draft = current,
            }
            cx.notify();
        }
    }

    pub(super) fn has_changes(&self, controls: &Controls, cx: &App) -> bool {
        self.fields.iter().any(|(capability, editor)| {
            let draft = editor.value(*capability, cx);
            controls
                .readings
                .iter()
                .find(|(id, _)| id == capability)
                .is_some_and(|(_, reading)| reading.as_ref().ok() != draft.as_ref())
        })
    }
}

impl Editor {
    fn value(&self, id: CapabilityId, cx: &App) -> Option<Setting> {
        match self {
            Self::Choices(setting) => Some(setting.clone()),
            Self::Slider(slider) => {
                let SliderValue::Single(value) = slider.read(cx).value() else {
                    return None;
                };
                slider_setting(id, value)
            }
        }
    }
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
        let muted = cx.theme().muted_foreground;
        let mut list = div()
            .flex()
            .flex_col()
            .child(
                Label::new("设备设置")
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Label::new("单项应用后会重新读取设备值。")
                    .text_sm()
                    .text_color(muted),
            );
        if self.permissions.read && !self.permissions.adjust {
            list = list.child(div().pt_2().child(self.permission_hint(
                "grant-device-adjust",
                "开启设备调节权限后可应用修改。",
                cx,
            )));
        }
        if let Some(controls) = &self.controls {
            for (index, descriptor) in controls.descriptors.iter().enumerate() {
                let id = descriptor.id;
                if let Some((name, detail)) = scalar_name(id) {
                    list =
                        list.child(self.scalar_row(index, descriptor.value, id, name, detail, cx));
                }
            }
        } else if self.permissions.read {
            list = list.child(
                Label::new(if self.device_busy() {
                    "等待读取设备当前值。"
                } else {
                    "连接一台设备并读取设置，即可查看当前值。"
                })
                .pt_2()
                .text_sm()
                .text_color(muted),
            );
        } else {
            list = list.child(div().pt_2().child(self.permission_hint(
                "grant-device-read",
                "开启读取权限后可查看设备当前值。",
                cx,
            )));
        }
        list
    }

    fn scalar_row(
        &self,
        index: usize,
        value: ValueSpec,
        id: CapabilityId,
        name: &'static str,
        detail: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let warning = cx.theme().warning;
        let current = self.reading(id);
        let editor = self.scalars.field(id);
        let draft = editor.and_then(|editor| editor.value(id, cx));
        let writable = self.writable(id);
        let can_edit = !self.device_busy() && writable;
        let changed = draft
            .as_ref()
            .zip(current.and_then(|value| value.as_ref().ok()))
            .is_some_and(|(draft, current)| draft != current);
        let can_apply = changed && self.can_apply(id);
        let current_text = match current {
            Some(Ok(value)) => format!("设备值 {}", setting_value(value)),
            Some(Err(err)) => format!("未读到设备值 · {}", text::error(*err)),
            None => "等待设备读回".into(),
        };

        let mut row = div()
            .id(("scalar-row", index))
            .flex()
            .flex_col()
            .gap_2()
            .py_3()
            .border_b_1()
            .border_color(border)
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
                            .items_center()
                            .gap_2()
                            .child(Label::new(name).font_weight(FontWeight::MEDIUM))
                            .when(changed, |heading| {
                                heading.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(div().size(px(5.)).rounded_full().bg(warning))
                                        .child(Label::new("未应用").text_xs()),
                                )
                            }),
                    )
                    .child(Label::new(current_text).text_sm().text_color(muted)),
            )
            .when(!detail.is_empty(), |row| {
                row.child(Label::new(detail).text_xs().text_color(muted))
            });

        if let (Some(editor), Some(draft)) = (editor, draft) {
            let mut input = div().flex().flex_wrap().gap_2().items_center().flex_1();
            input = match editor {
                Editor::Slider(slider) => input
                    .min_w(px(164.))
                    .child(
                        Slider::new(slider)
                            .accessibility_label(name)
                            .disabled(!can_edit)
                            .flex_1(),
                    )
                    .child(
                        Label::new(setting_value(&draft))
                            .text_sm()
                            .text_right()
                            .min_w(px(66.)),
                    ),
                Editor::Choices(_) => input.children(
                    choices(id)
                        .iter()
                        .filter(|option| value.validate(&option.to_value()).is_ok())
                        .cloned()
                        .enumerate()
                        .map(|(n, option)| {
                            Button::new(("setting-choice", index * 8 + n))
                                .small()
                                .label(setting_value(&option))
                                .accessibility_label(format!("{name}：{}", setting_value(&option)))
                                .selected(option == draft)
                                .toggled(option == draft)
                                .disabled(!can_edit)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if !view.device_busy() && view.writable(id) {
                                        view.scalars.select(option.clone());
                                        cx.notify();
                                    }
                                }))
                        }),
                ),
            };
            row = row.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(input)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                Button::new(("restore-setting", index))
                                    .small()
                                    .ghost()
                                    .label("还原")
                                    .accessibility_label(format!("将{name}草稿还原为设备当前值"))
                                    .disabled(!changed || self.device_busy())
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if !view.device_busy()
                                            && let Some(Ok(current)) = view.reading(id)
                                        {
                                            view.scalars.restore(current.clone(), window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("apply-setting", index))
                                    .small()
                                    .label("应用")
                                    .accessibility_label(format!("应用{name}"))
                                    .disabled(!can_apply)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if let Some(setting) = view
                                            .scalars
                                            .field(id)
                                            .and_then(|editor| editor.value(id, cx))
                                        {
                                            view.apply(setting, window, cx);
                                        }
                                    })),
                            ),
                    ),
            );
        }
        row.when(!writable, |row| {
            row.child(
                Label::new("此次连接仅开放此项的读取。")
                    .text_xs()
                    .text_color(muted),
            )
        })
    }
}

fn scalar_name(id: CapabilityId) -> Option<(&'static str, &'static str)> {
    Some(match id {
        CapabilityId::AudioDeviceVolume => ("设备音量", "调整此设备自身的输出音量。"),
        CapabilityId::AudioOutputGain => ("输出增益", ""),
        CapabilityId::AudioAmplifierMode => ("工作模式", ""),
        CapabilityId::AudioDigitalFilter => ("数字滤波器", ""),
        CapabilityId::AudioMicGain => ("麦克风增益", "设置麦克风电平增益。"),
        CapabilityId::AudioChannelBalance => ("左右平衡", ""),
        _ => return None,
    })
}

fn numeric_value(setting: &Setting) -> Option<f32> {
    match *setting {
        Setting::DeviceVolume(value) => Some(f32::from(value)),
        Setting::MicGain(value) | Setting::ChannelBalance(value) => Some(f32::from(value)),
        _ => None,
    }
}

fn choices(id: CapabilityId) -> &'static [Setting] {
    match id {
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
        Setting::MicGain(value) => return format!("{value:+} dB"),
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
    use super::{CapabilityId, Setting, slider_setting};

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
