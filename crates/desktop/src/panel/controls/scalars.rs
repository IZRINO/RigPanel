use gpui_kit::{
    component::{
        Disableable, Selectable, Sizable,
        button::*,
        label::Label,
        slider::{Slider, SliderState, SliderValue},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    AmplifierMode, CapabilityDescriptor, CapabilityId, Controls, DigitalFilter, OutputGain,
    Setting, ValueSpec,
};
use rigpanel_presentation as text;

use crate::theme::{BODY, CAPTION, Palette, RADIUS_CARD, SECTION_TITLE, mono_font};

use super::SettingsPanel;

enum Editor {
    Slider {
        state: Entity<SliderState>,
        _observation: Subscription,
    },
    Choices(Setting),
}

struct Field {
    descriptor: &'static CapabilityDescriptor,
    confirmed: Setting,
    editor: Editor,
}

#[derive(Default)]
pub(super) struct ScalarDrafts {
    fields: Vec<Field>,
}

impl ScalarDrafts {
    pub(super) fn refresh_from(
        &mut self,
        controls: &Controls,
        preserve: bool,
        cx: &mut Context<SettingsPanel>,
    ) {
        let mut previous = std::mem::take(&mut self.fields);
        for descriptor in &controls.descriptors {
            let id = descriptor.id;
            let old = preserve
                .then(|| previous.iter().position(|field| field.descriptor.id == id))
                .flatten()
                .map(|index| previous.remove(index))
                .filter(|field| field.changed(cx).is_some());
            let Some((_, Ok(current))) = controls.readings.iter().find(|(known, _)| *known == id)
            else {
                // A failed read does not discard an edit retained after a write failure.
                self.fields.extend(old);
                continue;
            };
            let draft = old
                .and_then(|field| field.editor.value(id, cx))
                .filter(|draft| descriptor.value.validate(&draft.to_value()).is_ok())
                .unwrap_or_else(|| current.clone());
            let editor = match (descriptor.value, numeric_value(&draft)) {
                (ValueSpec::Integer { min, max, step, .. }, Some(value)) => {
                    let state = cx.new(|_| {
                        SliderState::new()
                            .min(min as f32)
                            .max(max as f32)
                            .step(step as f32)
                            .default_value(value)
                    });
                    let observation = cx.observe(&state, |_, _, cx| cx.notify());
                    Editor::Slider {
                        state,
                        _observation: observation,
                    }
                }
                (ValueSpec::Choice(_), _) if !choices(id).is_empty() => Editor::Choices(draft),
                _ => continue,
            };
            self.fields.push(Field {
                descriptor,
                confirmed: current.clone(),
                editor,
            });
        }
    }

    fn field(&self, id: CapabilityId) -> Option<&Field> {
        self.fields.iter().find(|field| field.descriptor.id == id)
    }

    fn select(&mut self, setting: Setting) {
        if let Some(field) = self
            .fields
            .iter_mut()
            .find(|field| field.descriptor.id == setting.capability())
            && let Editor::Choices(selected) = &mut field.editor
        {
            *selected = setting;
        }
    }

    fn restore(&mut self, id: CapabilityId, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        if let Some(field) = self
            .fields
            .iter_mut()
            .find(|field| field.descriptor.id == id)
        {
            match &mut field.editor {
                Editor::Slider { state, .. } => {
                    if let Some(value) = numeric_value(&field.confirmed) {
                        state.update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                }
                Editor::Choices(draft) => *draft = field.confirmed.clone(),
            }
            cx.notify();
        }
    }

    pub(super) fn changes(&self, cx: &App) -> Vec<(Setting, Setting)> {
        self.fields
            .iter()
            .filter_map(|field| {
                field
                    .changed(cx)
                    .map(|draft| (field.confirmed.clone(), draft))
            })
            .collect()
    }

    pub(super) fn has_changes(&self, cx: &App) -> bool {
        self.fields.iter().any(|field| field.changed(cx).is_some())
    }

    pub(super) fn confirm_applied(&mut self, setting: &Setting) {
        if let Some(field) = self
            .fields
            .iter_mut()
            .find(|field| field.descriptor.id == setting.capability())
        {
            field.confirmed = setting.clone();
        }
    }
}

impl Field {
    fn changed(&self, cx: &App) -> Option<Setting> {
        self.editor
            .value(self.descriptor.id, cx)
            .filter(|draft| *draft != self.confirmed)
    }
}

impl Editor {
    fn value(&self, id: CapabilityId, cx: &App) -> Option<Setting> {
        match self {
            Self::Choices(setting) => Some(setting.clone()),
            Self::Slider { state, .. } => {
                let SliderValue::Single(value) = state.read(cx).value() else {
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
        let palette = Palette::new(cx);
        let changes = self.scalars.changes(cx);
        let can_apply_all = changes
            .iter()
            .all(|(expected, _)| self.can_apply(expected.capability()));
        let mut list = div()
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
        if changes.len() >= 2 {
            let count = changes.len();
            list = list.child(
                div()
                    .id("scalar-bulk-toolbar")
                    .bg(palette.raised)
                    .border_t_1()
                    .border_color(palette.border)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .child(
                        Label::new(format!("已修改 {count} 项"))
                            .text_size(BODY)
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("restore-all-scalars")
                                    .small()
                                    .ghost()
                                    .label("全部还原")
                                    .disabled(self.device_busy())
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if !view.device_busy() {
                                            for (expected, _) in view.scalars.changes(cx) {
                                                view.scalars.restore(
                                                    expected.capability(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }
                                    })),
                            )
                            .child(
                                Button::new("write-all-scalars")
                                    .small()
                                    .primary()
                                    .label("全部写入设备")
                                    .disabled(!can_apply_all)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.apply_scalars(window, cx);
                                    })),
                            ),
                    ),
            );
        }
        let descriptors = match &self.controls {
            Some(controls) => controls
                .descriptors
                .iter()
                .copied()
                .filter(|descriptor| descriptor.id != CapabilityId::AudioPeq)
                .collect::<Vec<_>>(),
            None => self
                .scalars
                .fields
                .iter()
                .filter(|field| field.changed(cx).is_some())
                .map(|field| field.descriptor)
                .collect(),
        };
        if descriptors.is_empty() {
            let status = if !self.permissions.read {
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
                    .into_iter()
                    .enumerate()
                    .map(|(index, descriptor)| self.scalar_row(index, descriptor, cx)),
            )
        }
    }

    fn scalar_row(
        &self,
        index: usize,
        descriptor: &CapabilityDescriptor,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = descriptor.id;
        let name = scalar_name(id);
        let palette = Palette::new(cx);
        let current = self.reading(id);
        let field = self.scalars.field(id);
        let editor = field.map(|field| &field.editor);
        let draft = editor.and_then(|editor| editor.value(id, cx));
        let writable = self.writable(id) && current.is_some_and(Result::is_ok);
        let can_edit = !self.device_busy() && writable && !self.recover_drafts;
        let changed = field.is_some_and(|field| field.changed(cx).is_some());
        let can_apply = changed && self.can_apply(id);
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
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new(name)
                                    .text_size(BODY)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .when(changed, |heading| {
                                heading.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div().size(px(5.)).rounded_full().bg(palette.warning),
                                        )
                                        .child(
                                            Label::new("未应用")
                                                .text_size(CAPTION)
                                                .text_color(palette.muted),
                                        ),
                                )
                            }),
                    )
                    .child(readout),
            );

        if let (Some(editor), Some(draft)) = (editor, draft) {
            let mut input = div().flex().flex_wrap().gap_2().items_center().flex_1();
            input = match editor {
                Editor::Slider { state, .. } => input
                    .min_w(px(164.))
                    .child(
                        Slider::new(state)
                            .accessibility_label(name)
                            .disabled(!can_edit)
                            .flex_1(),
                    )
                    .child(
                        div()
                            .id("scalar-draft-readout")
                            .text_right()
                            .min_w(px(66.))
                            .child(setting_label(&draft, BODY, palette.ink, cx)),
                    ),
                Editor::Choices(_) => input.children(
                    choices(id)
                        .iter()
                        .filter(|option| descriptor.value.validate(&option.to_value()).is_ok())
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
                                    if !view.device_busy()
                                        && !view.recover_drafts
                                        && view.writable(id)
                                    {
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
                                    .accessibility_label(format!("还原{name}"))
                                    .disabled(!changed || self.device_busy())
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if !view.device_busy() {
                                            view.scalars.restore(id, window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("apply-setting", index))
                                    .small()
                                    .label("写入设备")
                                    .accessibility_label(format!("写入{name}"))
                                    .disabled(!can_apply)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if let Some(setting) = view
                                            .scalars
                                            .field(id)
                                            .and_then(|field| field.editor.value(id, cx))
                                        {
                                            view.apply(setting, window, cx);
                                        }
                                    })),
                            ),
                    ),
            );
        }
        row.when(!writable && current.is_some_and(Result::is_ok), |row| {
            row.child(
                Label::new("当前固件仅支持查看，暂不支持修改")
                    .text_size(CAPTION)
                    .text_color(palette.muted),
            )
        })
    }
}

pub(super) fn scalar_name(id: CapabilityId) -> &'static str {
    match id {
        CapabilityId::AudioDeviceVolume => "设备音量",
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
