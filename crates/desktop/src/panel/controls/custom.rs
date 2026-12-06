use std::{collections::HashMap, time::Duration};

use gpui_kit::{
    component::{
        Disableable, Selectable, Sizable,
        button::Button,
        input::{Input, InputEvent, InputState},
        label::Label,
        switch::Switch,
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    CustomSettingKey, CustomValue, ExternalSetting, GrantClass, ModelRow, ValueSpecView,
};

use super::{
    ApplyResult, CapabilityError, Command, LiveOperation, Notice, SettingsPanel,
    TargetStateUnknown, TrustPath, apply_failure, refresh_device,
};
use crate::theme::{BODY, CAPTION, Palette, RADIUS_MD, SECTION_TITLE, mono_font};

#[derive(Default)]
pub(super) struct CustomInputs(HashMap<CustomSettingKey, IntegerDraft>);

struct IntegerDraft {
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl CustomInputs {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

impl SettingsPanel {
    pub(super) fn watch_custom_snapshot(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.device_busy()
            || self.consent_open
            || self.custom_snapshot_watch.is_some()
            || !self.controls.as_ref().is_some_and(|controls| {
                controls
                    .custom_readings
                    .iter()
                    .any(|(_, state)| state.is_ok())
            })
        {
            return;
        }
        let id = self.row.plugin_id.clone();
        #[cfg(test)]
        let synthetic = self.fixture.is_some();
        let executor = cx.background_executor().clone();
        let delay = executor.timer(Duration::from_secs(2));
        self.custom_snapshot_watch = Some(cx.spawn_in(window, async move |view, cx| {
            delay.await;
            let current = executor
                .spawn(async move {
                    #[cfg(test)]
                    if synthetic {
                        return super::smoke::refresh_custom_model(&id);
                    }
                    refresh_device(&id)
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if let Some(task) = view.custom_snapshot_watch.take() {
                    task.detach();
                }
                if let Ok(current) = &current
                    && view.matches_custom_snapshot(current)
                {
                    view.watch_custom_snapshot(window, cx);
                    return;
                }
                view.invalidate_readings();
                view.inspected_firmware = None;
                view.focus.focus(window, cx);
                cx.emit(TargetStateUnknown {
                    vendor_id: view.row.vendor_id,
                    product_id: view.row.product_id,
                });
                match current {
                    Ok(current) => view.adopt_current_model(current),
                    Err(CapabilityError::TargetInvalid) => {
                        view.connected = false;
                        view.single_target = false;
                        view.row.control_permissions = Default::default();
                        view.row.direct_permissions = Default::default();
                    }
                    Err(_) => view.connection_unverified = true,
                }
                view.device_status.notice = Some(Notice::error(
                    "设备值已清除",
                    if view.can_read() {
                        "连接或授权信息已变化，请重新读取设备设置。"
                    } else {
                        "连接、插件或授权信息已变化，请返回设备列表确认。"
                    }
                    .into(),
                ));
                cx.notify();
            });
        }));
    }

    fn matches_custom_snapshot(&self, current: &ModelRow) -> bool {
        #[cfg(test)]
        if self.fixture.is_some() {
            return self.row.content_sha256 == current.content_sha256
                && self.row.direct_permissions == current.direct_permissions
                && self.row.connection_epoch == current.connection_epoch
                && current.connected_count == 1;
        }
        self.controls
            .as_ref()
            .is_some_and(|controls| controls.binding.matches_model(current))
    }

    pub(super) fn adopt_current_model(&mut self, current: ModelRow) {
        self.connected = current.connected;
        self.single_target = current.connected_count == 1;
        self.connection_unverified = current.connected;
        if self.row.content_sha256 == current.content_sha256 {
            self.row = current;
        } else {
            // The displayed descriptors belong to the package that opened the page.
            self.row.control_permissions = Default::default();
            self.row.direct_permissions = Default::default();
            self.row.direct_available = Default::default();
            self.inspected_firmware = None;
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
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |view, _, event, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => {
                        view.apply_custom_integer(&callback_key, window, cx)
                    }
                    _ => {}
                },
            );
            inputs.insert(
                key,
                IntegerDraft {
                    input,
                    _subscription: subscription,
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
            self.handle_write_failure(failure, TrustPath::DirectHid, ui_result, window, cx);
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
            .flex()
            .flex_col()
            .rounded(RADIUS_MD)
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                div().px_4().pt_4().pb_3().child(
                    Label::new("插件专属设置")
                        .text_size(SECTION_TITLE)
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            )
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
                                    .bg(palette.raised)
                                    .border_t_1()
                                    .border_color(palette.border)
                                    .px_4()
                                    .py_2()
                                    .child(
                                        Label::new(group.to_owned())
                                            .text_size(BODY)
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
        let (device_value, numeric) = match reading {
            Some(Ok(value)) => (
                format!(
                    "设备值 {}",
                    rigpanel_presentation::custom_setting(descriptor, value)
                ),
                matches!(value, CustomValue::Integer(_)),
            ),
            Some(Err(error)) => (rigpanel_presentation::error(error).to_owned(), false),
            None => ("设备值未确认".to_owned(), false),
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
                            .font_weight(FontWeight::MEDIUM)
                            .max_w_full()
                            .whitespace_normal(),
                    )
                    .child(
                        status_label(format!("custom-value:{}", descriptor.id), device_value)
                            .text_size(CAPTION)
                            .text_color(if numeric { palette.ink } else { palette.muted })
                            .when(numeric, |label| label.font(mono_font(cx)))
                            .max_w_full()
                            .whitespace_normal(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .child(
                        status_label(format!("custom-access:{}", descriptor.id), access)
                            .text_size(CAPTION)
                            .text_color(palette.muted),
                    )
                    .when(self.pending_custom.as_ref() == Some(&key), |row| {
                        row.child(
                            Label::new("提交中…")
                                .text_size(CAPTION)
                                .text_color(palette.state_ink(palette.warning)),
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
                let input = &self.custom_inputs.0.get(key)?.input;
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
                let key = key.clone();
                let field = if active {
                    Input::new(input)
                        .id(field_id.clone())
                        .accessibility_id(field_id)
                        .aria_label(label.clone())
                        .small()
                        .w(px(154.))
                        .font(mono_font(cx))
                        .when(valid.is_none(), |input| input.border_color(palette.danger))
                        .into_any_element()
                } else {
                    // Render the pending draft as text. Kit's disabled Input
                    // otherwise still exposes a writable UI Automation value.
                    div()
                        .w(px(154.))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(crate::theme::RADIUS_SM)
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.raised)
                        .child(
                            Label::new(input.read(cx).value())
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
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .gap_y_1()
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
                        )
                        .child(
                            Label::new(if valid.is_none() && active {
                                format!("请输入有效整数 · {hint}")
                            } else {
                                hint
                            })
                            .text_size(CAPTION)
                            .text_color(if valid.is_none() && active {
                                palette.state_ink(palette.danger)
                            } else {
                                palette.muted
                            })
                            .max_w_full()
                            .whitespace_normal(),
                        )
                        .into_any_element(),
                )
            }
            CustomValue::Choice(selected) if descriptor.write_grant().is_some() => Some(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(descriptor.options().iter().map(|option| {
                        let button_id = format!("custom-choice:{}:{}", descriptor.id, option.id);
                        let key = key.clone();
                        let option_id = option.id.clone();
                        let selection = option.id == *selected;
                        Button::new(button_id.clone())
                            .accessibility_id(button_id)
                            .accessibility_label(format!("{label}：{}", option.label))
                            .tooltip(option.label.clone())
                            .label(option.label.clone())
                            .max_w_full()
                            .small()
                            .selected(selection)
                            .toggled(selection)
                            .disabled(!active)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.apply_custom(
                                    &key,
                                    CustomValue::Choice(option_id.clone()),
                                    window,
                                    cx,
                                );
                            }))
                    }))
                    .into_any_element(),
            ),
            _ => None,
        }
    }
}

fn status_label(id: String, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .aria_value(text.clone())
        .child(text)
}
