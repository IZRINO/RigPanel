use gpui_kit::{
    component::{ActiveTheme, Disableable, IconName, Selectable, Sizable, button::*, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, EqCurve, EqPreset,
    GrantClass, ModelRow, Operation, SessionBinding, Setting,
};
use rigpanel_presentation as text;

use super::Notice;

mod equalizer;
mod scalars;
use equalizer::EqualizerEditor;
use scalars::ScalarDrafts;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Adjust,
    Equalizer,
    Permissions,
}

pub(super) struct BackToDevices;

enum Command {
    Open {
        read: bool,
    },
    Read,
    SetPermission {
        class: GrantClass,
        allow: bool,
    },
    Apply {
        binding: SessionBinding,
        expected: Setting,
        desired: Setting,
    },
    RefreshPresets,
    SavePreset {
        replacing: Option<String>,
        name: String,
        description: String,
        curve: EqCurve,
    },
    DeletePreset {
        name: String,
    },
}

impl Command {
    fn pending(&self) -> &'static str {
        match self {
            Self::Open { .. } => "正在打开设备设置…",
            Self::Read => "正在核对当前设备并读取设置…",
            Self::SetPermission { .. } => "正在更新操作授权…",
            Self::Apply { .. } => "正在应用设置并核对设备读回…",
            Self::RefreshPresets => "正在刷新官方预设…",
            Self::SavePreset { .. } => "正在保存自定义预设…",
            Self::DeletePreset { .. } => "正在删除自定义预设…",
        }
    }

    fn execute(self, id: &str) -> Update {
        use rigpanel_platform as platform;
        match self {
            Self::Open { read } => Update::Opened {
                presets: platform::load_presets(id),
                readings: read.then(|| platform::controls(id)),
            },
            Self::Read => Update::Read(platform::controls(id)),
            Self::SetPermission { class, allow } => Update::Permission {
                class,
                allow,
                result: platform::set_control_permission(id, class, allow),
            },
            Self::Apply {
                binding,
                expected,
                desired,
            } => {
                let result = platform::apply_setting(&binding, expected, desired.clone());
                Update::Applied {
                    setting: desired,
                    result,
                }
            }
            Self::RefreshPresets => Update::Presets {
                changed: PresetChange::Refresh,
                result: platform::refresh_official_presets(id)
                    .and_then(|_| platform::load_presets(id)),
            },
            Self::SavePreset {
                replacing,
                name,
                description,
                curve,
            } => Update::Presets {
                result: platform::save_user_preset(
                    id,
                    replacing.as_deref(),
                    &name,
                    &description,
                    curve,
                )
                .and_then(|_| platform::load_presets(id)),
                changed: PresetChange::Save(name),
            },
            Self::DeletePreset { name } => Update::Presets {
                result: platform::delete_user_preset(id, &name)
                    .and_then(|_| platform::load_presets(id)),
                changed: PresetChange::Delete(name),
            },
        }
    }
}

enum PresetChange {
    Refresh,
    Save(String),
    Delete(String),
}

enum Update {
    Opened {
        presets: Result<Vec<EqPreset>, CapabilityError>,
        readings: Option<Result<Controls, CapabilityError>>,
    },
    Read(Result<Controls, CapabilityError>),
    Permission {
        class: GrantClass,
        allow: bool,
        result: Result<(), CapabilityError>,
    },
    Applied {
        setting: Setting,
        result: Result<ApplyResult, CapabilityError>,
    },
    Presets {
        changed: PresetChange,
        result: Result<Vec<EqPreset>, CapabilityError>,
    },
}

pub(super) struct SettingsPanel {
    plugin_id: String,
    name: String,
    tab: Tab,
    busy: Option<&'static str>,
    notice: Option<Notice>,
    permissions: ControlPermissions,
    eq_sample_rate_hz: Option<u32>,
    controls: Option<Controls>,
    scalars: ScalarDrafts,
    equalizer: EqualizerEditor,
}

impl EventEmitter<BackToDevices> for SettingsPanel {}

impl SettingsPanel {
    pub(super) fn new(device: &ModelRow, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            plugin_id: device.plugin_id.clone(),
            name: device.name.clone(),
            tab: Tab::Adjust,
            busy: None,
            notice: None,
            permissions: device.control_permissions,
            eq_sample_rate_hz: device.eq_sample_rate_hz,
            controls: None,
            scalars: ScalarDrafts::default(),
            equalizer: EqualizerEditor::default(),
        };
        view.begin(
            Command::Open {
                read: view.permissions.read && device.connected,
            },
            window,
            cx,
        );
        view
    }

    fn begin(&mut self, command: Command, window: &Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(command.pending());
        self.notice = None;
        let plugin_id = self.plugin_id.clone();
        let work = cx
            .background_executor()
            .spawn(async move { command.execute(&plugin_id) });
        cx.spawn_in(window, async move |view, cx| {
            let update = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = None;
                view.update_settings(update, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_settings(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Opened { presets, readings } => {
                match presets {
                    Ok(presets) => self.equalizer.presets = presets,
                    Err(err) => self.error("未能读取本地预设", err),
                }
                if let Some(readings) = readings {
                    self.receive_readings(readings, window, cx);
                }
            }
            Update::Read(result) => self.receive_readings(result, window, cx),
            Update::Permission {
                class,
                allow,
                result,
            } => match result {
                Ok(()) => {
                    match class {
                        GrantClass::Inspect => self.permissions.read = allow,
                        GrantClass::Adjust => self.permissions.adjust = allow,
                        GrantClass::Onboard => self.permissions.onboard = allow,
                        GrantClass::SampleMic => return,
                    }
                    if class == GrantClass::Inspect {
                        if allow {
                            self.begin(Command::Read, window, cx);
                        } else {
                            self.controls = None;
                            self.scalars = ScalarDrafts::default();
                        }
                    }
                    if self.busy.is_none() {
                        self.notice = Some(Notice::info(
                            if allow {
                                "授权已开启"
                            } else {
                                "授权已撤销"
                            },
                            permission_text(class).0.into(),
                        ));
                    }
                }
                Err(err) => self.error("未能更改操作授权", err),
            },
            Update::Applied { setting, result } => match result {
                Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
                    let title = if let Setting::Peq(curve) = &setting {
                        self.equalizer.applied(curve);
                        "已核对设备均衡器读回"
                    } else {
                        "已核对设备设置"
                    };
                    if let Some(controls) = &mut self.controls
                        && let Some((_, state)) = controls
                            .readings
                            .iter_mut()
                            .find(|(id, _)| *id == setting.capability())
                    {
                        *state = Ok(setting);
                    }
                    self.notice = Some(Notice::info(title, String::new()));
                }
                Ok(ApplyResult::Unconfirmed) => {
                    self.controls = None;
                    self.notice = Some(Notice::error(
                        "应用后的状态未能核实",
                        "请先核查设备。重新读取前，设备调节已暂停。".into(),
                    ));
                }
                Err(CapabilityError::CleanupPending) => {
                    self.controls = None;
                    self.notice = Some(Notice::error(
                        "未能确认设置进程已退出",
                        "请先核查设备状态。重新读取前，设备调节已暂停。".into(),
                    ));
                }
                Err(err) => {
                    self.controls = None;
                    self.error("未能应用设置，请重新读取设备", err);
                }
            },
            Update::Presets { changed, result } => match result {
                Ok(presets) => {
                    self.equalizer.presets = presets;
                    self.notice = Some(match changed {
                        PresetChange::Refresh => Notice::info("官方预设已刷新", String::new()),
                        PresetChange::Save(name) => {
                            self.equalizer.saved(name);
                            Notice::info("自定义预设已保存到本机", String::new())
                        }
                        PresetChange::Delete(name) => {
                            self.equalizer.deleted(&name);
                            Notice::info("自定义预设已删除", String::new())
                        }
                    });
                }
                Err(err) => self.error("未能更新预设", err),
            },
        }
    }

    fn receive_readings(
        &mut self,
        result: Result<Controls, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(controls) => {
                self.permissions = controls.permissions;
                self.scalars = ScalarDrafts::from_readings(&controls, cx);
                if self.equalizer.draft.is_none()
                    && let Some((_, Ok(Setting::Peq(curve)))) = controls
                        .readings
                        .iter()
                        .find(|(id, _)| *id == CapabilityId::AudioPeq)
                {
                    self.equalizer.use_device(curve.clone(), window, cx);
                }
                self.controls = Some(controls);
            }
            Err(err) => {
                self.controls = None;
                self.scalars = ScalarDrafts::default();
                if err == CapabilityError::PermissionDenied {
                    self.permissions.read = false;
                }
                self.error("未能读取设备设置", err);
            }
        }
    }

    fn error(&mut self, title: &'static str, err: CapabilityError) {
        self.notice = Some(Notice::error(title, text::error(err).into()));
    }

    fn reading(&self, capability: CapabilityId) -> Option<&Result<Setting, CapabilityError>> {
        self.controls
            .as_ref()?
            .readings
            .iter()
            .find(|(id, _)| *id == capability)
            .map(|(_, reading)| reading)
    }

    fn writable(&self, id: CapabilityId) -> bool {
        self.controls
            .as_ref()
            .is_some_and(|controls| controls.writable.contains(&id))
    }

    fn can_apply(&self, capability: CapabilityId) -> bool {
        self.busy.is_none()
            && self.permissions.read
            && self
                .write_grant(capability)
                .is_some_and(|class| match class {
                    GrantClass::Adjust => self.permissions.adjust,
                    GrantClass::Onboard => self.permissions.onboard,
                    _ => false,
                })
            && self.writable(capability)
            && self.reading(capability).is_some_and(Result::is_ok)
    }

    fn write_grant(&self, capability: CapabilityId) -> Option<GrantClass> {
        self.controls
            .as_ref()?
            .descriptors
            .iter()
            .find(|descriptor| descriptor.id == capability)?
            .access
            .iter()
            .find_map(|(operation, class)| (*operation == Operation::Write).then_some(*class))
    }

    fn apply(&mut self, desired: Setting, window: &Window, cx: &mut Context<Self>) {
        let capability = desired.capability();
        if self.can_apply(capability)
            && let Some(controls) = &self.controls
            && let Some(Ok(expected)) = self.reading(capability)
        {
            self.begin(
                Command::Apply {
                    binding: controls.binding.clone(),
                    expected: expected.clone(),
                    desired,
                },
                window,
                cx,
            );
        }
    }

    fn confirm(
        &self,
        title: &str,
        detail: &str,
        action: &'static str,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.confirm_action(
            title,
            detail,
            action,
            window,
            cx,
            move |view, window, cx| {
                view.begin(command, window, cx);
            },
        );
    }

    fn confirm_action(
        &self,
        title: &str,
        detail: &str,
        action: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_accept: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let response = window.prompt(
            PromptLevel::Warning,
            title,
            Some(detail),
            &[PromptButton::cancel("取消"), PromptButton::new(action)],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if response.await == Ok(1) {
                let _ = view.update_in(cx, on_accept);
            }
        })
        .detach();
    }

    fn permission_toggle(
        &mut self,
        class: GrantClass,
        allow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = Command::SetPermission { class, allow };
        if allow {
            let (title, detail) = permission_text(class);
            self.confirm(title, detail, "授权", command, window, cx);
        } else {
            self.begin(command, window, cx);
        }
    }

    fn back(&self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.equalizer.changed(cx)
            || self
                .controls
                .as_ref()
                .is_some_and(|controls| self.scalars.has_changes(controls, cx));
        if !dirty {
            cx.emit(BackToDevices);
            return;
        }
        self.confirm_action(
            "放弃草稿并返回设备清单？",
            "当前页面有尚未应用或保存的修改。",
            "返回设备清单",
            window,
            cx,
            |_, _, cx| cx.emit(BackToDevices),
        );
    }

    fn read_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .controls
            .as_ref()
            .is_some_and(|controls| self.scalars.has_changes(controls, cx))
        {
            self.confirm(
                "重新读取设备设置？",
                "这会丢弃设备调节页中尚未应用的修改。",
                "重新读取",
                Command::Read,
                window,
                cx,
            );
        } else {
            self.begin(Command::Read, window, cx);
        }
    }

    fn permissions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let mut permissions = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_1()
            .border_color(border)
            .rounded(theme.radius)
            .child(Label::new("操作授权").font_weight(FontWeight::SEMIBOLD));
        let rows = [
            (GrantClass::Inspect, self.permissions.read),
            (GrantClass::Adjust, self.permissions.adjust),
            (GrantClass::Onboard, self.permissions.onboard),
        ];
        for (index, (class, allowed)) in rows.into_iter().enumerate() {
            let (name, description) = permission_text(class);
            permissions = permissions.child(
                div()
                    .id(("permission-row", index))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Label::new(name).text_sm())
                            .child(Label::new(description).text_xs().text_color(muted)),
                    )
                    .child(
                        Button::new(("permission", index))
                            .small()
                            .label(if allowed { "撤销" } else { "授权" })
                            .accessibility_label(format!(
                                "{}{}",
                                if allowed { "撤销" } else { "授权" },
                                name
                            ))
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.permission_toggle(class, !allowed, window, cx);
                            })),
                    ),
            );
        }
        permissions
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let active = self.tab;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_5()
            .py_4()
            .px_6()
            .w_full()
            .max_w(px(1024.))
            .mx_auto();
        body = match active {
            Tab::Adjust => body
                .child(self.render_quick_eq(cx))
                .child(self.render_scalars(cx)),
            Tab::Equalizer => body.child(self.render_equalizer(cx)),
            Tab::Permissions => body.child(self.permissions(cx)),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .child(
                        Button::new("settings-back")
                            .icon(IconName::ArrowLeft)
                            .label("设备")
                            .accessibility_label("返回设备清单")
                            .ghost()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(|view, _, window, cx| view.back(window, cx))),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(self.name.clone())
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD),
                        ),
                    )
                    .child(
                        Button::new("read-device-settings")
                            .icon(IconName::RefreshCw)
                            .label("读取设备设置")
                            .disabled(self.busy.is_some() || !self.permissions.read)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.read_settings(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_6()
                    .pb_3()
                    .border_b_1()
                    .border_color(border)
                    .children(
                        [
                            ("tab-adjust", Tab::Adjust, "设备调节"),
                            ("tab-equalizer", Tab::Equalizer, "高级均衡器"),
                            ("tab-permissions", Tab::Permissions, "操作授权"),
                        ]
                        .into_iter()
                        .map(|(id, tab, label)| {
                            Button::new(id)
                                .label(label)
                                .selected(tab == active)
                                .toggled(tab == active)
                                .ghost()
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.tab = tab;
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .when_some(self.busy, |root, pending| {
                root.child(
                    div()
                        .px_6()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(Label::new(pending).text_sm().text_color(muted)),
                )
            })
            .when_some(self.notice.as_ref(), |root, notice| {
                root.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_6()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            Label::new(notice.title)
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if notice.error { danger } else { foreground }),
                        )
                        .when(!notice.detail.is_empty(), |d| {
                            d.child(
                                Label::new(notice.detail.clone())
                                    .text_sm()
                                    .text_color(muted),
                            )
                        }),
                )
            })
            .child(
                div()
                    .id(match active {
                        Tab::Adjust => "device-adjust-scroll",
                        Tab::Equalizer => "device-eq-scroll",
                        Tab::Permissions => "device-permissions-scroll",
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

fn permission_text(class: GrantClass) -> (&'static str, &'static str) {
    match class {
        GrantClass::Inspect => (
            "读取设备设置",
            "允许读取此型号的当前设置和用于核对写入的读回。",
        ),
        GrantClass::Adjust => (
            "设备调节",
            "调节功能正在验收。只有点击「应用」才会写入所选设置。",
        ),
        GrantClass::Onboard => (
            "板载均衡器",
            "板载存储正在验收。点击「应用到设备」会写入整条曲线并请求板载存储。",
        ),
        GrantClass::SampleMic => ("采集麦克风", ""),
    }
}
