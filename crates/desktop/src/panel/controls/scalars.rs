use gpui_kit::{
    component::{
        Icon, IconName,
        label::Label,
        slider::{SliderEvent, SliderState, SliderValue},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, Controls, DigitalFilter, OutputGain, OwnedCapabilityDescriptor,
    Setting, Unit, Value, ValueSpecView,
};
use rigpanel_presentation as text;

use crate::theme::controls::{busy_spinner, chamfer_backdrop, section_heading};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_HERO, LH_TELEMETRY_READOUT, Palette,
    RADIUS_CHAMFER, TELEMETRY_HERO, mono_font, ui_font,
};

use super::{SettingsPanel, StagedEdits};
use crate::panel::selection::{Arrows, Choice, ChoiceGroup};
use crate::panel::slider::Slider;

struct ScalarSlider {
    id: CapabilityId,
    confirmed: f32,
    draft: Option<f32>,
    spec: ValueSpecView<'static>,
    state: Entity<SliderState>,
    _subscription: Subscription,
}

impl ScalarSlider {
    fn reset(&mut self, window: &mut Window, cx: &mut App) {
        self.draft = None;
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
            let ValueSpecView::Integer {
                unit,
                min,
                max,
                step,
            } = descriptor.value.view()
            else {
                continue;
            };
            let owned_unit = ValueSpecView::Integer {
                unit,
                min,
                max,
                step,
            };
            let subscription = cx.subscribe_in(
                &state,
                window,
                move |view, _, event, window, cx| match event {
                    SliderEvent::Change(SliderValue::Single(value)) => {
                        view.scalars.set_draft(id, Some(*value));
                        view.cancel_staged_change(id, window, cx);
                    }
                    SliderEvent::Release(SliderValue::Single(value)) => {
                        let setting = released_slider_setting(id, &spec.view(), event);
                        if setting.is_some() {
                            view.scalars.set_draft(id, Some(*value));
                        } else if let Some(slider) = view.scalars.slider_mut(id) {
                            slider.reset(window, cx);
                        }
                        view.stage_change(id, setting, window, cx);
                    }
                    _ => {}
                },
            );
            self.sliders.push(ScalarSlider {
                id,
                confirmed,
                draft: None,
                spec: owned_unit,
                state,
                _subscription: subscription,
            });
        }
    }

    fn slider(&self, id: CapabilityId) -> Option<&ScalarSlider> {
        self.sliders.iter().find(|slider| slider.id == id)
    }

    fn slider_mut(&mut self, id: CapabilityId) -> Option<&mut ScalarSlider> {
        self.sliders.iter_mut().find(|slider| slider.id == id)
    }

    fn set_draft(&mut self, id: CapabilityId, value: Option<f32>) {
        if let Some(slider) = self.slider_mut(id) {
            slider.draft = value.filter(|v| v.is_finite() && *v != slider.confirmed);
        }
    }

    pub(super) fn reset_unapplied(&mut self, window: &mut Window, cx: &mut App) {
        for slider in &mut self.sliders {
            slider.reset(window, cx);
        }
    }

    pub(super) fn reset_unstaged(
        &mut self,
        staged: &StagedEdits,
        window: &mut Window,
        cx: &mut App,
    ) {
        // A write can disable a different slider before its gesture releases.
        // Keep previews only for completed gestures still awaiting a write.
        for slider in &mut self.sliders {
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
            slider.draft = None;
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
    spec.validate_descriptor().ok()?;
    let scale = if unit == Unit::HalfDecibel { 0.5 } else { 1.0 };
    // The slider clamps to its upper end when dragging or pressing End.
    // Preserve the full reading range when the control is read-only.
    let slider_max = if writable {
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

fn snap_canonical_integer(spec: &ValueSpecView<'_>, value: f32) -> Option<i64> {
    if !value.is_finite() {
        return None;
    }
    let ValueSpecView::Integer {
        unit,
        min,
        max,
        step,
    } = *spec
    else {
        return None;
    };
    if unit == Unit::HalfDecibel || step <= 0 || min > max {
        return None;
    }
    let max_steps = (max - min) / step;
    let steps = if max_steps == 0 {
        0
    } else {
        (((f64::from(value) - min as f64) / step as f64).round() as i64).clamp(0, max_steps)
    };
    Some(min + steps * step)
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
    } else if id.is_v4_only() {
        let snapped = snap_canonical_integer(spec, *value)?;
        Setting::from_value(id, &Value::Integer(snapped)).ok()?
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
            .relative()
            .flex()
            .flex_col()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
                palette,
            ))
            .child(div().px_4().pt_4().pb_3().child(section_heading(
                "scalar-settings-heading",
                "设备设置",
                cx,
            )));
        let mut descriptors = self
            .state
            .controls
            .iter()
            .flat_map(|controls| &controls.descriptors)
            .filter(|descriptor| descriptor.id != CapabilityId::AudioPeq)
            .peekable();
        if descriptors.peek().is_none() {
            let status = if !self.can_read() {
                "尚未读取设备设置，请先授予读取权限或点击「重新读取」。"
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
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(self.device_busy(), |row| {
                        row.child(busy_spinner("scalar-waiting-spin", px(16.), palette.muted))
                    })
                    .child(
                        Label::new(status)
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .text_color(palette.secondary)
                            .whitespace_normal(),
                    ),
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
        let id_str = id.as_str();
        let name = scalar_name(id);
        let palette = Palette::new(cx);
        let current = self.reading(id);
        let can_edit = self.can_apply(id);
        let draft_setting = self.scalars.slider(id).and_then(|slider| {
            let draft = slider.draft?;
            preview_slider_setting(id, &slider.spec, draft)
        });
        let readout = match current {
            Some(Ok(value)) => {
                let has_draft = draft_setting.as_ref().is_some_and(|draft| draft != value);
                let slider_row = self.scalars.slider(id).is_some();
                let confirmed_hero = !has_draft && is_hero_numeric(value);
                let confirmed_size = if confirmed_hero {
                    TELEMETRY_HERO
                } else if has_draft {
                    CAPTION
                } else {
                    BODY
                };
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .when(slider_row, |area| area.min_h(LH_TELEMETRY_HERO))
                    .gap_x_3()
                    .gap_y_1()
                    .when_some(
                        draft_setting.as_ref().filter(|_| has_draft),
                        |area, draft| {
                            let draft_hero = is_hero_numeric(draft);
                            area.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Label::new("待确认")
                                            .id(format!("device-draft-label:{id_str}"))
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .text_color(palette.accent_ink),
                                    )
                                    .child(setting_label(
                                        format!("setting-draft:{id_str}"),
                                        draft,
                                        if draft_hero { TELEMETRY_HERO } else { BODY },
                                        palette.accent_ink,
                                        draft_hero,
                                        cx,
                                    )),
                            )
                        },
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("设备值")
                                    .id(format!("device-value-label:{id_str}"))
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.muted),
                            )
                            .child(setting_label(
                                format!("setting-readout:{id_str}"),
                                value,
                                confirmed_size,
                                if has_draft {
                                    palette.muted
                                } else {
                                    palette.ink
                                },
                                confirmed_hero,
                                cx,
                            )),
                    )
            }
            Some(Err(err)) => div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size_4()
                        .flex_shrink_0()
                        .text_color(palette.danger_ink),
                )
                .child(
                    Label::new(text::error(*err))
                        .id(format!("device-value-unavailable:{id_str}"))
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(palette.danger_ink)
                        .whitespace_normal(),
                ),
            None => div().child(
                Label::new("设备值未确认")
                    .id(format!("device-value-unverified:{id_str}"))
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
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
                        Label::new(name)
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(readout),
            );

        let mut has_control = false;
        if let Some(Ok(confirmed)) = current {
            let input = div().flex().flex_wrap().gap_2().items_center().w_full();
            let options = scalar_choices(descriptor);
            if let Some(slider) = self.scalars.slider(id) {
                has_control = true;
                let shown_setting = draft_setting.as_ref().unwrap_or(confirmed);
                let unit_text = setting_value(shown_setting);
                let zero_fraction = match slider.spec {
                    ValueSpecView::Integer { min, max, unit, .. } if min < 0 && max > 0 => {
                        let scale = if unit == Unit::HalfDecibel { 0.5 } else { 1.0 };
                        let min_f = min as f32 * scale;
                        let max_f = max as f32 * scale;
                        Some((0. - min_f) / (max_f - min_f))
                    }
                    _ => None,
                };
                let reset_setting = match id {
                    CapabilityId::AudioMicGain => match slider.spec {
                        ValueSpecView::Integer {
                            unit: Unit::HalfDecibel,
                            ..
                        } => Some(Setting::MicGainHalfDb(0)),
                        _ => Some(Setting::MicGain(0)),
                    },
                    CapabilityId::AudioChannelBalance => Some(Setting::ChannelBalance(0)),
                    other if other.is_v4_only() && zero_fraction.is_some() => {
                        Setting::from_value(other, &Value::Integer(0)).ok()
                    }
                    _ => None,
                }
                .filter(|value| descriptor.value.validate(&value.to_value()).is_ok());
                let confirmed_fraction = match slider.spec {
                    ValueSpecView::Integer { min, max, unit, .. } => {
                        let scale = if unit == Unit::HalfDecibel { 0.5 } else { 1.0 };
                        let min_f = min as f32 * scale;
                        let max_f = max as f32 * scale;
                        (max_f > min_f).then_some((slider.confirmed - min_f) / (max_f - min_f))
                    }
                    _ => None,
                };
                let mut control = Slider::new(&slider.state, name, !can_edit).value_text(unit_text);
                if let Some(confirmed) = confirmed_fraction {
                    control = control.confirmed_fraction(confirmed, false);
                }
                if let Some(zero) = zero_fraction {
                    control = control.bipolar_zero(zero);
                }
                if let Some(reset_value) = reset_setting {
                    let panel = cx.entity().downgrade();
                    let reset_state = slider.state.clone();
                    control = control.on_reset(move |window, cx| {
                        let _ = panel.update(cx, |view, cx| {
                            if !view.can_apply(id) {
                                return;
                            }
                            reset_state.update(cx, |s, cx| {
                                s.set_value(SliderValue::Single(0.), window, cx)
                            });
                            view.scalars.set_draft(id, Some(0.));
                            view.stage_change(id, Some(reset_value.clone()), window, cx);
                        });
                    });
                }
                row = row.child(input.min_w(px(164.)).child(control));
            } else if !options.is_empty() {
                has_control = true;
                let group = format!("scalar-choice:{}", id.as_str());
                row = row.child(
                    input.children(
                        ChoiceGroup::new(
                            group.clone(),
                            name,
                            options.into_iter().enumerate().map(|(n, option)| {
                                let value = setting_value(&option);
                                let accessible = format!("{name}：{value}");
                                Choice::new(format!("{group}:{n}"), value, option).named(accessible)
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
        let unsupported_control = current.is_some_and(Result::is_ok) && !has_control;
        let write_grant = self.write_grant(id);
        let permissions = self.permissions_for(id);
        let readonly_reason = if unsupported_control {
            Some("（暂不支持直接编辑）")
        } else if !permissions.adjust && write_grant == Some(rigpanel_platform::GrantClass::Adjust)
        {
            Some("（未授权调节）")
        } else if !permissions.onboard
            && write_grant == Some(rigpanel_platform::GrantClass::Onboard)
        {
            Some("（未授权板载保存）")
        } else if current.is_some_and(|r| {
            r.as_ref()
                .is_ok_and(|value| descriptor.value.validate(&value.to_value()).is_err())
        }) {
            Some("（当前值不在可写步进上）")
        } else if !self.writable(id) {
            Some("（当前固件只读）")
        } else {
            None
        };
        row.when(
            (unsupported_control || !can_edit)
                && !self.device_busy()
                && current.is_some_and(Result::is_ok),
            |row| {
                row.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .child(
                            Label::new("当前项仅支持查看")
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(palette.muted),
                        )
                        .when_some(readonly_reason, |area, reason| {
                            area.child(
                                Label::new(reason)
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.muted),
                            )
                        }),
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
        other => text::capability(other),
    }
}

fn preview_slider_setting(
    id: CapabilityId,
    spec: &ValueSpecView<'_>,
    value: f32,
) -> Option<Setting> {
    if !value.is_finite() {
        return None;
    }
    if id == CapabilityId::AudioMicGain
        && matches!(
            spec,
            ValueSpecView::Integer {
                unit: Unit::HalfDecibel,
                ..
            }
        )
    {
        let ticks = (value * 2.0).round() as i64;
        return i8::try_from(ticks).ok().map(Setting::MicGainHalfDb);
    }
    if id.is_v4_only() {
        let snapped = snap_canonical_integer(spec, value)?;
        return Setting::from_value(id, &Value::Integer(snapped)).ok();
    }
    slider_setting(id, value)
}

fn is_hero_numeric(setting: &Setting) -> bool {
    match setting {
        Setting::DeviceVolume(_) | Setting::MicGain(_) | Setting::MicGainHalfDb(_) => true,
        Setting::ChannelBalance(value) => *value != 0,
        Setting::Canonical {
            value: Value::Integer(_),
            ..
        } => true,
        _ => false,
    }
}

fn setting_label(
    id: String,
    setting: &Setting,
    size: Pixels,
    color: Hsla,
    hero: bool,
    cx: &App,
) -> AnyElement {
    let lh = if hero {
        LH_TELEMETRY_HERO
    } else if size == BODY {
        LH_BODY
    } else {
        LH_TELEMETRY_READOUT
    };
    let weight = if hero {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    if let Setting::ChannelBalance(value) = *setting
        && value != 0
    {
        let side = if value < 0 { "左" } else { "右" };
        let number = value.unsigned_abs().to_string();
        let full_text = setting_value(setting);
        return div()
            .id(id.clone())
            .accessibility_id(id)
            .role(Role::Label)
            .aria_value(full_text)
            .flex()
            .items_center()
            .gap_1()
            .text_size(size)
            .line_height(lh)
            .text_color(color)
            .child(div().font(ui_font(cx)).child(side))
            .child(div().font(mono_font(cx)).font_weight(weight).child(number))
            .into_any_element();
    }
    let use_mono = is_hero_numeric(setting);
    Label::new(setting_value(setting))
        .id(id)
        .text_size(size)
        .line_height(lh)
        .text_color(color)
        .when(use_mono, |label| {
            label.font(mono_font(cx)).font_weight(weight)
        })
        .into_any_element()
}

fn numeric_value(setting: &Setting) -> Option<f32> {
    match *setting {
        Setting::DeviceVolume(value) => Some(f32::from(value)),
        Setting::MicGain(value) | Setting::ChannelBalance(value) => Some(f32::from(value)),
        Setting::MicGainHalfDb(ticks) => Some(f32::from(ticks) / 2.0),
        Setting::Canonical {
            value: Value::Integer(number),
            ..
        } => Some(number as f32),
        _ => None,
    }
}

fn scalar_choices(descriptor: &OwnedCapabilityDescriptor) -> Vec<Setting> {
    let id = descriptor.id;
    let legacy = choices(id);
    if !legacy.is_empty() {
        return legacy
            .iter()
            .filter(|option| descriptor.value.validate(&option.to_value()).is_ok())
            .cloned()
            .collect();
    }
    if !id.is_v4_only() {
        return Vec::new();
    }
    match descriptor.value.view() {
        ValueSpecView::Bool => [false, true]
            .into_iter()
            .filter_map(|flag| Setting::from_value(id, &Value::Bool(flag)).ok())
            .collect(),
        ValueSpecView::Choice(values) => values
            .items()
            .filter_map(|item| Setting::from_value(id, &Value::Choice(item.to_owned())).ok())
            .collect(),
        _ => Vec::new(),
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
        Setting::AmplifierMode(AmplifierMode::ClassH) => "Class H",
        Setting::AmplifierMode(AmplifierMode::ClassAb) => "Class AB",
        Setting::DigitalFilter(DigitalFilter::FastLl) => "Fast LL",
        Setting::DigitalFilter(DigitalFilter::FastPc) => "Fast PC",
        Setting::DigitalFilter(DigitalFilter::SlowLl) => "Slow LL",
        Setting::DigitalFilter(DigitalFilter::SlowPc) => "Slow PC",
        Setting::DigitalFilter(DigitalFilter::NonOversampling) => "NOS",
        Setting::Peq(_) => "均衡器",
        Setting::Canonical { .. } => return text::setting(setting),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::slider::{SliderEvent, SliderValue};
    use rigpanel_platform::{Controls, Unit, ValueSpecView};

    use super::{
        CapabilityId, Setting, released_slider_setting, scalar_slider_state, slider_setting,
    };

    #[test]
    fn slider_stages_only_on_release_of_a_value_within_the_declared_step() {
        let id = CapabilityId::AudioDeviceVolume;
        let controls = Controls::fixture(vec![Setting::DeviceVolume(42)], None);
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

    #[test]
    fn canonical_mouse_scalars_generate_sliders_booleans_and_choices() {
        use rigpanel_platform::{
            AtomicUnit, GrantClass, Operation, OwnedCapabilityDescriptor, OwnedValueSpec,
            ReadbackRule, TargetRole, Value, ValueSpec,
        };

        let make_desc = |id: CapabilityId, value: OwnedValueSpec| OwnedCapabilityDescriptor {
            id,
            scope: TargetRole::PhysicalDevice,
            value,
            access: &[
                (Operation::Read, GrantClass::Inspect),
                (Operation::Write, GrantClass::Onboard),
            ],
            atomic_unit: AtomicUnit::PhysicalDevice,
            readback: ReadbackRule::Exact,
            evidence: None,
        };

        // Integer slider (sensor angle -30..=30, step 1)
        let angle_spec = ValueSpecView::Integer {
            unit: Unit::Degree,
            min: -30,
            max: 30,
            step: 1,
        };
        let slider = scalar_slider_state(angle_spec, 0.0, true).unwrap();
        assert_eq!(slider.min_value(), -30.0);
        assert_eq!(slider.max_value(), 30.0);
        assert_eq!(
            released_slider_setting(
                CapabilityId::MouseSensorAngle,
                &angle_spec,
                &SliderEvent::Release(SliderValue::Single(-3.4)),
            ),
            Some(Setting::Canonical {
                capability: CapabilityId::MouseSensorAngle,
                value: Value::Integer(-3),
            })
        );
        assert_eq!(
            super::numeric_value(&Setting::Canonical {
                capability: CapabilityId::MouseSensorAngle,
                value: Value::Integer(-3),
            }),
            Some(-3.0)
        );

        // Step-aligned canonical integer (keyboard.actuation step 100)
        let act_spec = ValueSpecView::Integer {
            unit: Unit::Micrometer,
            min: 100,
            max: 4000,
            step: 100,
        };
        assert_eq!(
            released_slider_setting(
                CapabilityId::KeyboardActuation,
                &act_spec,
                &SliderEvent::Release(SliderValue::Single(255.0)),
            ),
            Some(Setting::Canonical {
                capability: CapabilityId::KeyboardActuation,
                value: Value::Integer(300),
            })
        );
        assert_eq!(
            released_slider_setting(
                CapabilityId::KeyboardActuation,
                &act_spec,
                &SliderEvent::Release(SliderValue::Single(249.0)),
            ),
            Some(Setting::Canonical {
                capability: CapabilityId::KeyboardActuation,
                value: Value::Integer(200),
            })
        );

        // Bool choice options
        let sync_desc = make_desc(
            CapabilityId::MouseMotionSync,
            OwnedValueSpec::Static(ValueSpec::Bool),
        );
        let sync_opts = super::scalar_choices(&sync_desc);
        assert_eq!(sync_opts.len(), 2);
        assert_eq!(super::setting_value(&sync_opts[0]), "关闭");
        assert_eq!(super::setting_value(&sync_opts[1]), "开启");

        // Enum choice options
        let rate_desc = make_desc(
            CapabilityId::MousePollingRate,
            OwnedValueSpec::Choice(vec!["125".into(), "1000".into(), "8000".into()]),
        );
        let rate_opts = super::scalar_choices(&rate_desc);
        assert_eq!(rate_opts.len(), 3);
        assert_eq!(super::setting_value(&rate_opts[2]), "8000");

        // Unsupported complex descriptor yields no choice options
        let macro_desc = make_desc(
            CapabilityId::MacroOnboard,
            OwnedValueSpec::Static(ValueSpec::OnboardMacro),
        );
        assert!(super::scalar_choices(&macro_desc).is_empty());
    }
}
