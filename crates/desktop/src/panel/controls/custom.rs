use std::collections::HashMap;

use gpui_kit::{
    component::{
        Disableable, Icon, IconName, Sizable,
        input::{InputEvent, InputState},
        label::Label,
        slider::{SliderEvent, SliderState, SliderValue},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    CustomSettingKey, CustomValue, ExternalSetting, GrantClass, ModelRow, ValueSpecView,
};

use super::{ApplyResult, CapabilityError, Command, LiveOperation, SettingsPanel, apply_failure};
use crate::panel::selection::{Arrows, Choice, ChoiceGroup};
use crate::panel::slider::Slider;
use crate::theme::controls::{
    Button, Field, Switch, busy_spinner, chamfer_backdrop, mixed_telemetry_text, section_heading,
    status_pill,
};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
    RADIUS_CONTROL, display_font, mono_font, ui_font,
};

/// Largest integer magnitude represented exactly in IEEE 754 `f32` (`2^24`).
const MAX_EXACT_F32_INT: i64 = 16_777_216;

fn snap_custom_slider(value: f32, min: i64, max: i64, step: i64) -> Option<i64> {
    if !value.is_finite() || step <= 0 || min >= max {
        return None;
    }
    let max_steps = (max - min) / step;
    let steps =
        (((f64::from(value) - min as f64) / step as f64).round() as i64).clamp(0, max_steps);
    Some(min + steps * step)
}

#[derive(Default)]
pub(super) struct CustomInputs(HashMap<CustomSettingKey, IntegerDraft>);

struct IntegerDraft {
    input: Entity<InputState>,
    slider: Option<Entity<SliderState>>,
    _subscriptions: Vec<Subscription>,
}

impl CustomInputs {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

impl SettingsPanel {
    pub(super) fn adopt_current_model(&mut self, current: ModelRow) {
        self.connected = current.connected;
        self.single_target = current.connected_count == 1;
        self.connection_unverified = current.connected
            && (!self.single_target
                || current.connection_epoch.is_none()
                || (current.content_sha256.is_some() && current.hid_topology.is_none()));
        if self.row.plugin_id == current.plugin_id
            && self.row.content_sha256 == current.content_sha256
        {
            self.row = current;
        } else {
            // The displayed descriptors belong to the package that opened the page.
            self.single_target = false;
            self.connection_unverified = true;
            self.row.direct_permissions = Default::default();
            self.row.direct_available = Default::default();
        }
    }

    fn custom_key(&self, descriptor: &ExternalSetting) -> CustomSettingKey {
        CustomSettingKey {
            plugin_id: self.row.plugin_id.clone(),
            id: descriptor.id.clone(),
        }
    }

    fn custom_write_available(&self, key: &CustomSettingKey, descriptor: &ExternalSetting) -> bool {
        let permissions = self.row.direct_permissions.settings;
        permissions.read
            && match descriptor.write_grant() {
                Some(GrantClass::Adjust) => permissions.adjust,
                Some(GrantClass::Onboard) => permissions.onboard,
                _ => false,
            }
            && self.controls.as_ref().is_some_and(|controls| {
                controls.can_write_custom(key)
                    && controls
                        .custom_reading(key)
                        .is_some_and(|value| value.is_ok())
            })
    }

    fn can_edit_custom(&self, key: &CustomSettingKey, descriptor: &ExternalSetting) -> bool {
        self.single_target
            && !self.device_busy()
            && !self.consent_open
            && !self.needs_read
            && !self.recovery.required(&self.row)
            && self.custom_write_available(key, descriptor)
    }

    pub(super) fn rebuild_custom_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut inputs = HashMap::new();
        for descriptor in &self.row.custom_settings {
            let key = self.custom_key(descriptor);
            if !self.custom_write_available(&key, descriptor) {
                continue;
            }
            let Some(Ok(CustomValue::Integer(value))) = self
                .controls
                .as_ref()
                .and_then(|controls| controls.custom_reading(&key))
            else {
                continue;
            };
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
            let callback_key = key.clone();
            let mut subscriptions = vec![cx.subscribe_in(
                &input,
                window,
                move |view, _, event, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => {
                        view.apply_custom_integer(&callback_key, window, cx)
                    }
                    _ => {}
                },
            )];
            let slider = match descriptor.value_spec() {
                ValueSpecView::Integer { min, max, step, .. }
                    if min < max
                        && step > 0
                        && min >= -MAX_EXACT_F32_INT
                        && max <= MAX_EXACT_F32_INT
                        && (max - min) / step <= 200 =>
                {
                    let slider_max = min + ((max - min) / step) * step;
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(min as f32)
                            .max(slider_max as f32)
                            .step(step as f32)
                            .default_value(*value as f32)
                    });
                    let linked_input = input.clone();
                    subscriptions.push(cx.subscribe_in(
                        &slider,
                        window,
                        move |_, _, event, window, cx| {
                            if let SliderEvent::Change(SliderValue::Single(v)) = event
                                && let Some(snapped) = snap_custom_slider(*v, min, max, step)
                            {
                                let text = snapped.to_string();
                                if linked_input.read(cx).value().as_ref() != text.as_str() {
                                    linked_input.update(cx, |s, cx| s.set_value(text, window, cx));
                                    cx.notify();
                                }
                            }
                        },
                    ));
                    let linked_slider = slider.clone();
                    subscriptions.push(cx.observe_in(
                        &input,
                        window,
                        move |_, input, window, cx| {
                            if let Ok(parsed) = input.read(cx).value().parse::<i32>()
                                && (min..=slider_max).contains(&i64::from(parsed))
                            {
                                let val = SliderValue::Single(parsed as f32);
                                if linked_slider.read(cx).value() != val {
                                    linked_slider.update(cx, |s, cx| s.set_value(val, window, cx));
                                }
                            }
                        },
                    ));
                    Some(slider)
                }
                _ => None,
            };
            inputs.insert(
                key,
                IntegerDraft {
                    input,
                    slider,
                    _subscriptions: subscriptions,
                },
            );
        }
        self.custom_inputs = CustomInputs(inputs);
    }

    fn custom_integer(&self, key: &CustomSettingKey, cx: &App) -> Option<CustomValue> {
        let input = self.custom_inputs.0.get(key)?;
        Some(CustomValue::Integer(
            input.input.read(cx).value().parse::<i32>().ok()?,
        ))
    }

    fn apply_custom_integer(
        &mut self,
        key: &CustomSettingKey,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(value) = self.custom_integer(key, cx) {
            self.apply_custom(key, value, window, cx);
        }
    }

    fn apply_custom(
        &mut self,
        key: &CustomSettingKey,
        desired: CustomValue,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if key.plugin_id != self.row.plugin_id {
            return;
        }
        if let Some(descriptor) = self
            .row
            .custom_settings
            .iter()
            .find(|setting| setting.id == key.id)
            && self.can_edit_custom(key, descriptor)
            && descriptor.validate_value(&desired).is_ok()
            && let Some(controls) = &self.controls
            && let Some(Ok(expected)) = controls.custom_reading(key)
            && *expected != desired
        {
            let command = Command::ApplyCustom {
                binding: controls.binding.clone(),
                key: key.clone(),
                expected: expected.clone(),
                desired,
            };
            self.pending_custom = Some(key.clone());
            self.dispatch(command, Some(LiveOperation::Apply), window, cx);
        }
    }

    pub(super) fn receive_custom_write(
        &mut self,
        key: CustomSettingKey,
        value: CustomValue,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui_result = match result {
            Err(CapabilityError::ReadbackMismatch) => Ok(ApplyResult::Unconfirmed),
            other => other,
        };
        if let Some(failure) = apply_failure(ui_result) {
            self.handle_write_failure(failure, ui_result, window, cx);
            self.rebuild_custom_inputs(window, cx);
            self.focus.focus(window, cx);
            return;
        }
        if let Some(controls) = &mut self.controls
            && let Some((_, reading)) = controls
                .custom_readings
                .iter_mut()
                .find(|(id, _)| *id == key)
        {
            if let Some(draft) = self.custom_inputs.0.get(&key)
                && let CustomValue::Integer(number) = &value
            {
                draft.input.update(cx, |input, cx| {
                    input.set_value(number.to_string(), window, cx)
                });
            }
            *reading = Ok(value);
        }
        self.dispatch_staged(window, cx);
    }

    pub(super) fn render_custom_settings(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = Palette::new(cx);
        let mut groups: Vec<(&str, Vec<&ExternalSetting>)> = Vec::new();
        for descriptor in &self.row.custom_settings {
            if let Some((_, settings)) = groups
                .iter_mut()
                .find(|(group, _)| *group == descriptor.group)
            {
                settings.push(descriptor);
            } else {
                groups.push((&descriptor.group, vec![descriptor]));
            }
        }

        div()
            .id("custom-settings")
            .relative()
            .flex()
            .flex_col()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
            ))
            .child(div().px_4().pt_4().pb_3().child(section_heading(
                "custom-settings-heading",
                "插件专属设置",
                cx,
            )))
            .children(
                groups
                    .into_iter()
                    .enumerate()
                    .map(|(index, (group, settings))| {
                        div()
                            .id(("custom-group", index))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .bg(palette.well)
                                    .border_t_1()
                                    .border_color(palette.border)
                                    .px_4()
                                    .py_2()
                                    .child(
                                        Label::new(group.to_owned())
                                            .font(display_font(cx))
                                            .text_size(BODY)
                                            .line_height(LH_BODY)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .whitespace_normal(),
                                    ),
                            )
                            .children(
                                settings
                                    .into_iter()
                                    .map(|setting| self.custom_row(setting, cx)),
                            )
                    }),
            )
    }

    fn custom_row(
        &self,
        descriptor: &ExternalSetting,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = self.custom_key(descriptor);
        let palette = Palette::new(cx);
        let reading = self
            .controls
            .as_ref()
            .and_then(|controls| controls.custom_reading(&key));
        let current = reading.and_then(Result::ok);
        let pending_this = self.pending_custom.as_ref() == Some(&key);
        let draft_integer = if let (Some(CustomValue::Integer(_)), Some(draft)) =
            (current, self.custom_integer(&key, cx))
            && Some(&draft) != current
        {
            Some(draft)
        } else {
            None
        };
        let (confirmed_text, formatted_value, numeric) = match reading {
            Some(Ok(value)) => {
                let formatted = rigpanel_presentation::custom_setting(descriptor, value);
                (
                    format!("设备值 {formatted}"),
                    Some(formatted),
                    matches!(value, CustomValue::Integer(_)),
                )
            }
            Some(Err(error)) => (rigpanel_presentation::error(error).to_owned(), None, false),
            None => ("设备值未确认".to_owned(), None, false),
        };
        let permissions = self.row.direct_permissions.settings;
        let access = if !permissions.read {
            "未授权读取"
        } else {
            match descriptor.write_grant() {
                None => "只读",
                Some(GrantClass::Adjust) if permissions.adjust => "可调节",
                Some(GrantClass::Onboard) if permissions.onboard => "可保存到设备",
                Some(GrantClass::Onboard) => "未授权板载保存",
                _ => "未授权调节",
            }
        };
        let has_draft = draft_integer.is_some();
        let value_node = {
            let id = format!("custom-value:{}", descriptor.id);
            let container = div()
                .id(id.clone())
                .accessibility_id(id)
                .role(Role::Label)
                .aria_label(confirmed_text.clone())
                .aria_value(confirmed_text.clone())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .text_size(CAPTION)
                .line_height(LH_CAPTION)
                .max_w_full();
            if let Some(formatted) = formatted_value {
                container
                    .child(
                        div()
                            .font(ui_font(cx))
                            .text_color(palette.muted)
                            .child("设备值"),
                    )
                    .child(
                        div()
                            .when(numeric, |d| {
                                d.font(mono_font(cx))
                                    .line_height(LH_TELEMETRY_READOUT)
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(!numeric, |d| d.font(ui_font(cx)))
                            .text_color(if has_draft {
                                palette.muted
                            } else {
                                palette.ink
                            })
                            .child(formatted),
                    )
            } else {
                container
                    .text_color(if matches!(reading, Some(Err(_))) {
                        palette.danger_ink
                    } else {
                        palette.muted
                    })
                    .child(confirmed_text)
            }
        };

        div()
            .id(format!("custom-row:{}", descriptor.id))
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(palette.border)
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_1()
                    .child(
                        Label::new(descriptor.label.clone())
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .max_w_full()
                            .whitespace_normal(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_3()
                            .gap_y_1()
                            .when_some(draft_integer, |area, draft| {
                                let draft_text =
                                    rigpanel_presentation::custom_setting(descriptor, &draft);
                                area.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .child(
                                            div()
                                                .font(ui_font(cx))
                                                .text_color(palette.accent_ink)
                                                .child("待确认"),
                                        )
                                        .child(
                                            div()
                                                .font(mono_font(cx))
                                                .line_height(LH_TELEMETRY_READOUT)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(palette.accent_ink)
                                                .child(draft_text),
                                        ),
                                )
                            })
                            .child(value_node),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .child(status_pill(
                        format!("custom-access:{}", descriptor.id),
                        access,
                        palette.muted,
                        palette,
                    ))
                    .when(pending_this, |row| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(busy_spinner(
                                    format!("custom-pending-spin:{}", descriptor.id),
                                    px(12.),
                                    palette.warning_mark,
                                ))
                                .child(
                                    Label::new("提交中…")
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .text_color(palette.warning_ink),
                                ),
                        )
                    }),
            )
            .children(
                current.and_then(|value| self.render_custom_editor(&key, descriptor, value, cx)),
            )
    }

    fn render_custom_editor(
        &self,
        key: &CustomSettingKey,
        descriptor: &ExternalSetting,
        current: &CustomValue,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self.can_edit_custom(key, descriptor);
        let field_id = format!("custom-edit:{}", descriptor.id);
        let label = descriptor.label.clone();
        match current {
            CustomValue::Bool(checked) => {
                let key = key.clone();
                Some(
                    Switch::new(field_id)
                        .accessibility_label(label)
                        .checked(*checked)
                        .disabled(!active)
                        .on_change(cx.listener(move |view, &checked, window, cx| {
                            view.apply_custom(&key, CustomValue::Bool(checked), window, cx);
                        }))
                        .into_any_element(),
                )
            }
            CustomValue::Integer(_) => {
                let draft_entry = self.custom_inputs.0.get(key)?;
                let input = &draft_entry.input;
                let slider_entity = draft_entry.slider.as_ref();
                let palette = Palette::new(cx);
                let valid = self
                    .custom_integer(key, cx)
                    .filter(|value| descriptor.validate_value(value).is_ok());
                let enabled = active && valid.as_ref().is_some_and(|value| value != current);
                let apply_id = format!("custom-apply:{}", descriptor.id);
                let ValueSpecView::Integer { min, max, step, .. } = descriptor.value_spec() else {
                    return None;
                };
                let hint = format!("范围 {min} 至 {max} · 步长 {step}");
                let error_text = format!("请输入有效整数 · {hint}");
                let invalid_active = valid.is_none() && active;
                let active_hint = if invalid_active {
                    error_text.clone()
                } else {
                    hint.clone()
                };
                let key = key.clone();
                let busy = self.device_busy();
                let field_value = input.read(cx).value();
                let field = if active {
                    Field::text(input)
                        .id(field_id.clone())
                        .accessibility_id(field_id)
                        .aria_label(label.clone())
                        .aria_description(active_hint.clone())
                        .mono()
                        .small()
                        .w(px(154.))
                        .when(valid.is_none(), |input| {
                            input.border_color(palette.danger_ink)
                        })
                        .into_any_element()
                } else {
                    // Render the pending draft as text. Kit's disabled Input
                    // otherwise still exposes a writable UI Automation value.
                    // Omit accessibility_id while a write is in flight so UIA
                    // reflects that no second edit is available.
                    div()
                        .id(format!("{field_id}:readonly"))
                        .when(!busy, |d| d.accessibility_id(field_id))
                        .role(Role::TextInput)
                        .aria_label(label.clone())
                        .aria_description(hint.clone())
                        .aria_value(field_value.clone())
                        .a11y_synthetic_children(|tree| {
                            tree.parent_node().set_disabled();
                            tree.parent_node().set_read_only();
                        })
                        .w(px(154.))
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(RADIUS_CONTROL)
                        .border_1()
                        .border_dashed()
                        .border_color(palette.control_border)
                        .bg(palette.canvas)
                        .cursor_not_allowed()
                        .child(
                            Label::new(field_value)
                                .text_size(BODY)
                                .text_color(palette.muted)
                                .font(mono_font(cx))
                                .truncate(),
                        )
                        .into_any_element()
                };
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .id(format!("custom-controls:{}", descriptor.id))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_x_2()
                                .gap_y_1()
                                .when_some(slider_entity, |row, slider| {
                                    row.child(
                                        div().flex_1().min_w(px(140.)).child(
                                            Slider::new(slider, label.clone(), !active)
                                                .value_text(active_hint.clone()),
                                        ),
                                    )
                                })
                                .child(field)
                                .child(
                                    Button::new(apply_id.clone())
                                        .accessibility_id(apply_id)
                                        .accessibility_label(format!("应用 {label}"))
                                        .label("应用")
                                        .small()
                                        .disabled(!enabled)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.apply_custom_integer(&key, window, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id(format!("custom-hint:{}", descriptor.id))
                                .when(invalid_active, |d| {
                                    d.role(Role::Alert).aria_label(active_hint.clone())
                                })
                                .when(!invalid_active, |d| {
                                    d.role(Role::Label).aria_value(active_hint.clone())
                                })
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .max_w(px(640.))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .when(invalid_active, |d| {
                                    d.child(
                                        Icon::new(IconName::CircleAlert)
                                            .size(px(14.))
                                            .flex_shrink_0()
                                            .text_color(palette.danger_ink),
                                    )
                                })
                                .child(
                                    div()
                                        .id(format!("custom-hint-text:{}", descriptor.id))
                                        .when(invalid_active, |d| {
                                            d.role(Role::Label).aria_value(active_hint.clone())
                                        })
                                        .child(mixed_telemetry_text(
                                            active_hint,
                                            if invalid_active {
                                                palette.danger_ink
                                            } else {
                                                palette.muted
                                            },
                                            cx,
                                        )),
                                ),
                        )
                        .into_any_element(),
                )
            }
            CustomValue::Choice(selected) if descriptor.write_grant().is_some() => {
                let key = key.clone();
                ChoiceGroup::new(
                    format!("custom-choices:{}", descriptor.id),
                    label.clone(),
                    descriptor.options().iter().map(|option| {
                        Choice::new(
                            format!("custom-choice:{}:{}", descriptor.id, option.id),
                            option.label.clone(),
                            option.id.clone(),
                        )
                        .named(format!("{label}：{}", option.label))
                    }),
                    selected.clone(),
                )
                .disabled(!active)
                .radio(
                    Arrows::Focus,
                    cx.listener(move |view, value: &String, window, cx| {
                        view.apply_custom(&key, CustomValue::Choice(value.clone()), window, cx);
                    }),
                )
                .map(IntoElement::into_any_element)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::snap_custom_slider;

    #[test]
    fn custom_slider_snaps_to_min_plus_step_multiples_within_bounds() {
        assert_eq!(snap_custom_slider(10.0, 10, 100, 15), Some(10));
        assert_eq!(snap_custom_slider(18.0, 10, 100, 15), Some(25));
        assert_eq!(snap_custom_slider(100.0, 10, 100, 15), Some(100));
        assert_eq!(snap_custom_slider(100.0, 10, 99, 15), Some(85));
        assert_eq!(snap_custom_slider(f32::NAN, 10, 100, 15), None);
    }
}
