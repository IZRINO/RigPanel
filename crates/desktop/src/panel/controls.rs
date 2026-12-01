use gpui_kit::{
    component::{Disableable, Icon, IconName, Selectable, Sizable, button::*, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, EqCurve, EqPreset,
    FirmwareVersion, GrantClass, ModelRow, Operation, SessionBinding, Setting,
};
use rigpanel_presentation as text;

use crate::theme::{
    BODY, CAPTION, PAGE_TITLE, Palette, RADIUS_CARD, RADIUS_MD, RADIUS_XS, SECTION_TITLE,
    mono_font, ui_font,
};

use super::{
    Notice,
    cards::{CardTelemetry, connection_label},
};

mod equalizer;
mod scalars;
#[cfg(test)]
mod smoke;
use equalizer::EqualizerEditor;
use scalars::ScalarDrafts;

actions!(
    rigpanel_settings,
    [RereadSettings, ExitSettings, SaveEqPreset]
);

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some("RigPanelSettings");
    cx.bind_keys([
        KeyBinding::new("f5", RereadSettings, context),
        KeyBinding::new("ctrl-r", RereadSettings, context),
        KeyBinding::new("escape", ExitSettings, context),
        KeyBinding::new("ctrl-s", SaveEqPreset, context),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Adjust,
    Equalizer,
    Permissions,
}

pub(super) struct BackToDevices;

enum Command {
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
    LoadPresets,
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

#[derive(Clone, Copy)]
enum Channel {
    Device,
    Presets,
}

#[derive(Default)]
struct OperationStatus {
    pending: Option<&'static str>,
    notice: Option<Notice>,
}

impl Command {
    fn can_start(&self, device: &OperationStatus, presets: &OperationStatus) -> bool {
        let status = match self.channel() {
            Channel::Device => device,
            Channel::Presets => presets,
        };
        status.pending.is_none()
    }

    fn channel(&self) -> Channel {
        match self {
            Self::Read | Self::SetPermission { .. } | Self::Apply { .. } => Channel::Device,
            Self::LoadPresets
            | Self::RefreshPresets
            | Self::SavePreset { .. }
            | Self::DeletePreset { .. } => Channel::Presets,
        }
    }

    fn pending(&self) -> &'static str {
        match self {
            Self::Read => "正在读取设备设置…",
            Self::SetPermission { .. } => "正在更新权限…",
            Self::Apply { .. } => "正在写入设备…",
            Self::LoadPresets => "正在读取本地预设…",
            Self::RefreshPresets => "正在刷新官方预设…",
            Self::SavePreset { .. } => "正在保存自定义预设…",
            Self::DeletePreset { .. } => "正在删除自定义预设…",
        }
    }

    fn execute(self, id: &str) -> Update {
        use rigpanel_platform as platform;
        match self {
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
            Self::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: platform::load_presets(id),
            },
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
    Load,
    Refresh,
    Save(String),
    Delete(String),
}

enum Update {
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

struct ScalarWriteBatch {
    changes: Vec<(Setting, Setting)>,
    processed: usize,
    written: usize,
    stopped: bool,
}

enum BatchOutcome {
    Continue,
    Finished {
        written: usize,
        already_set: usize,
    },
    Stopped {
        written: usize,
        already_set: usize,
        failed: usize,
    },
}

impl ScalarWriteBatch {
    fn new(changes: Vec<(Setting, Setting)>) -> Option<Self> {
        (changes.len() >= 2).then_some(Self {
            changes,
            processed: 0,
            written: 0,
            stopped: false,
        })
    }

    fn current(&self) -> Option<&(Setting, Setting)> {
        self.changes.get(self.processed).filter(|_| !self.stopped)
    }

    fn resolve(&mut self, result: Result<ApplyResult, CapabilityError>) -> BatchOutcome {
        if matches!(result, Ok(ApplyResult::Applied | ApplyResult::AlreadySet)) {
            self.processed += 1;
            if result == Ok(ApplyResult::Applied) {
                self.written += 1;
            }
            if self.current().is_some() {
                BatchOutcome::Continue
            } else {
                BatchOutcome::Finished {
                    written: self.written,
                    already_set: self.processed - self.written,
                }
            }
        } else {
            self.stopped = true;
            BatchOutcome::Stopped {
                written: self.written,
                already_set: self.processed - self.written,
                failed: self.processed + 1,
            }
        }
    }
}

struct ApplyFailure {
    invalidates_readings: bool,
    notice: Notice,
}

fn apply_failure(result: Result<ApplyResult, CapabilityError>) -> Option<ApplyFailure> {
    let (invalidates_readings, notice) = match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => return None,
        Ok(ApplyResult::Unconfirmed) => (
            true,
            Notice::error(
                "无法确认是否已写入",
                "请先确认设备当前状态，再重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::CleanupPending) => (
            true,
            Notice::error("设备通信未正常结束", "请重启 RigPanel 后再试。".into()),
        ),
        Err(CapabilityError::TargetInvalid) => (
            true,
            Notice::error(
                "设备连接已中断或变化",
                "请确认设备连接后重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::ExternalChange) => (
            false,
            Notice::error(
                "设备设置已在别处更改",
                "请重新读取设备设置，确认当前值后再写入。".into(),
            ),
        ),
        Err(err) => (
            false,
            Notice::error(
                "未能写入设备",
                match err {
                    CapabilityError::PermissionDenied => "权限已变化，请检查「权限与安全」。",
                    CapabilityError::ConstraintViolation => "请检查参数是否在设备支持的范围内。",
                    _ => text::error(err),
                }
                .into(),
            ),
        ),
    };
    Some(ApplyFailure {
        invalidates_readings,
        notice,
    })
}

pub(super) struct SettingsPanel {
    plugin_id: String,
    name: String,
    focus: FocusHandle,
    connection: &'static str,
    connected: bool,
    connection_unverified: bool,
    inspected_firmware: Option<FirmwareVersion>,
    tab: Tab,
    device_status: OperationStatus,
    preset_status: OperationStatus,
    permissions: ControlPermissions,
    eq_sample_rate_hz: Option<u32>,
    controls: Option<Controls>,
    recover_drafts: bool,
    batch: Option<ScalarWriteBatch>,
    scalars: ScalarDrafts,
    equalizer: EqualizerEditor,
    #[cfg(test)]
    fixture: Option<smoke::Fixture>,
}

impl EventEmitter<BackToDevices> for SettingsPanel {}

impl SettingsPanel {
    pub(super) fn new(
        device: &ModelRow,
        firmware: Option<FirmwareVersion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::initial_view(device, firmware, cx);
        view.activate(window, cx);
        view
    }

    fn initial_view(device: &ModelRow, firmware: Option<FirmwareVersion>, cx: &App) -> Self {
        Self {
            plugin_id: device.plugin_id.clone(),
            name: device.name.clone(),
            focus: cx.focus_handle(),
            connection: connection_label(device),
            connected: device.connected,
            connection_unverified: false,
            inspected_firmware: firmware
                .filter(|_| device.connected && device.connected_count == 1 && device.installed),
            tab: Tab::Adjust,
            device_status: OperationStatus::default(),
            preset_status: OperationStatus::default(),
            permissions: device.control_permissions,
            eq_sample_rate_hz: device.eq_sample_rate_hz,
            controls: None,
            recover_drafts: false,
            batch: None,
            scalars: ScalarDrafts::default(),
            equalizer: EqualizerEditor::default(),
            #[cfg(test)]
            fixture: None,
        }
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.begin(Command::LoadPresets, window, cx);
        if self.permissions.read && self.connected {
            self.begin(Command::Read, window, cx);
        }
    }

    pub(super) fn card_telemetry(&self) -> Option<CardTelemetry> {
        if !self.permissions.read || !self.connected || self.recover_drafts {
            return None;
        }
        let controls = self.controls.as_ref()?;
        let telemetry = CardTelemetry::from_settings(
            controls
                .readings
                .iter()
                .filter_map(|(_, setting)| setting.as_ref().ok()),
            controls.firmware.as_ref(),
            &self.equalizer.presets,
        );
        (!telemetry.is_empty()).then_some(telemetry)
    }

    pub(super) fn firmware(&self) -> Option<&FirmwareVersion> {
        self.inspected_firmware.as_ref()
    }

    fn connection_firmware(&self) -> Option<&FirmwareVersion> {
        if self.permissions.read
            && !self.recover_drafts
            && let Some(firmware) = self
                .controls
                .as_ref()
                .and_then(|controls| controls.firmware.as_ref())
        {
            return Some(firmware);
        }
        self.firmware()
    }

    fn device_busy(&self) -> bool {
        self.device_status.pending.is_some()
    }

    fn preset_busy(&self) -> bool {
        self.preset_status.pending.is_some()
    }

    fn can_start(&self, command: &Command) -> bool {
        command.can_start(&self.device_status, &self.preset_status)
    }

    fn status_mut(&mut self, channel: Channel) -> &mut OperationStatus {
        match channel {
            Channel::Device => &mut self.device_status,
            Channel::Presets => &mut self.preset_status,
        }
    }

    fn begin(&mut self, command: Command, window: &Window, cx: &mut Context<Self>) {
        if !self.can_start(&command) {
            return;
        }
        let channel = command.channel();
        self.status_mut(channel).pending = Some(command.pending());
        self.status_mut(channel).notice = None;
        let plugin_id = self.plugin_id.clone();
        #[cfg(test)]
        let fixture = self.fixture.clone();
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return fixture.execute(command);
            }
            command.execute(&plugin_id)
        });
        cx.spawn_in(window, async move |view, cx| {
            let update = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.status_mut(channel).pending = None;
                view.update_settings(update, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_settings(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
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
                            self.recover_drafts = true;
                        }
                    }
                    if !self.device_busy() {
                        self.device_status.notice = Some(Notice::info(
                            if allow {
                                "授权已开启"
                            } else {
                                "授权已撤销"
                            },
                            permission_text(class).0.into(),
                        ));
                    }
                }
                Err(err) => self.error("未能更改权限", err),
            },
            Update::Applied { setting, result } => {
                self.receive_write(setting, result, window, cx);
            }
            Update::Presets { changed, result } => match result {
                Ok(presets) => {
                    self.equalizer.presets = presets;
                    self.preset_status.notice = match changed {
                        PresetChange::Load => None,
                        PresetChange::Refresh => {
                            Some(Notice::info("官方预设已刷新", String::new()))
                        }
                        PresetChange::Save(name) => {
                            self.equalizer.saved(name);
                            Some(Notice::info("自定义预设已保存到本机", String::new()))
                        }
                        PresetChange::Delete(name) => {
                            self.equalizer.deleted(&name);
                            Some(Notice::info("自定义预设已删除", String::new()))
                        }
                    };
                }
                Err(err) => {
                    let title = match changed {
                        PresetChange::Load => "未能读取本地预设",
                        PresetChange::Refresh => "未能刷新官方预设",
                        PresetChange::Save(_) => "未能保存自定义预设",
                        PresetChange::Delete(_) => "未能删除自定义预设",
                    };
                    self.preset_error(title, err);
                }
            },
        }
    }

    fn receive_write(
        &mut self,
        setting: Setting,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = self.batch.as_mut().map(|batch| batch.resolve(result));
        if let Some(failure) = apply_failure(result) {
            if failure.invalidates_readings
                || matches!(
                    result,
                    Err(CapabilityError::PermissionDenied
                        | CapabilityError::GrantUnavailable
                        | CapabilityError::TargetAmbiguous)
                )
            {
                self.controls = None;
                self.inspected_firmware = None;
                self.recover_drafts = true;
            } else if result == Err(CapabilityError::ExternalChange) {
                self.record_reading(setting.capability(), Err(CapabilityError::ExternalChange));
                self.recover_drafts = true;
            }
            if matches!(
                result,
                Err(CapabilityError::TargetInvalid | CapabilityError::TargetAmbiguous)
            ) {
                self.connection_unverified = true;
            }

            self.device_status.notice = Some(match step {
                Some(BatchOutcome::Stopped {
                    written,
                    already_set,
                    failed,
                }) => {
                    let name = scalars::scalar_name(setting.capability());
                    let detail = failure.notice.detail;
                    let matched = matched_settings(already_set);
                    Notice::error(
                        "批量写入已停止",
                        format!(
                            "已写入 {written} 项，第 {failed} 项（{name}）失败：{}。{detail}{matched} 未写入的修改已保留。",
                            failure.notice.title,
                        ),
                    )
                }
                _ => failure.notice,
            });
            self.batch = None;
            return;
        }

        let eq = if let Setting::Peq(curve) = &setting {
            self.equalizer.applied(curve, cx);
            true
        } else {
            self.scalars.confirm_applied(&setting);
            false
        };
        self.record_reading(setting.capability(), Ok(setting));
        match step {
            Some(BatchOutcome::Continue) => self.write_next_scalar(window, cx),
            Some(BatchOutcome::Finished {
                written,
                already_set,
            }) => {
                self.batch = None;
                let matched = matched_settings(already_set);
                self.device_status.notice = Some(if written == 0 {
                    Notice::info("设备设置已一致", matched.trim_start().into())
                } else {
                    Notice::info("已写入设备", format!("已写入 {written} 项设置。{matched}"))
                });
            }
            _ => {
                let notice = if result == Ok(ApplyResult::AlreadySet) {
                    Notice::info(
                        if eq {
                            "设备均衡器已一致"
                        } else {
                            "设备设置已一致"
                        },
                        "设备当前值已匹配，未重复写入。".into(),
                    )
                } else {
                    Notice::info(
                        if eq {
                            "均衡器已写入设备"
                        } else {
                            "已写入设备"
                        },
                        String::new(),
                    )
                };
                self.device_status.notice = Some(notice);
            }
        }
    }

    fn record_reading(
        &mut self,
        capability: CapabilityId,
        reading: Result<Setting, CapabilityError>,
    ) {
        if let Some(controls) = &mut self.controls
            && let Some((_, state)) = controls
                .readings
                .iter_mut()
                .find(|(id, _)| *id == capability)
        {
            *state = reading;
        }
    }

    fn receive_readings(
        &mut self,
        result: Result<Controls, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(controls) if controls.permissions.read => {
                self.permissions = controls.permissions;
                if let (Some(inspected), Some(current)) =
                    (&self.inspected_firmware, &controls.firmware)
                    && inspected != current
                {
                    self.inspected_firmware = None;
                }
                self.scalars
                    .refresh_from(&controls, self.recover_drafts, cx);
                if self.equalizer.draft.is_none()
                    && let Some((_, Ok(Setting::Peq(curve)))) = controls
                        .readings
                        .iter()
                        .find(|(id, _)| *id == CapabilityId::AudioPeq)
                {
                    self.equalizer.use_device(curve.clone(), window, cx);
                }
                self.controls = Some(controls);
                self.connected = true;
                self.connection_unverified = false;
                self.recover_drafts = false;
                self.device_status.notice = None;
            }
            Ok(controls) => {
                self.permissions = controls.permissions;
                self.read_error(CapabilityError::PermissionDenied);
            }
            Err(err) => self.read_error(err),
        }
    }

    fn read_error(&mut self, err: CapabilityError) {
        self.controls = None;
        self.recover_drafts = true;
        if matches!(
            err,
            CapabilityError::TargetInvalid | CapabilityError::TargetAmbiguous
        ) {
            self.connection_unverified = true;
        }
        if err == CapabilityError::PermissionDenied {
            self.permissions.read = false;
        }
        if matches!(
            err,
            CapabilityError::PermissionDenied
                | CapabilityError::GrantUnavailable
                | CapabilityError::CleanupPending
                | CapabilityError::TargetInvalid
                | CapabilityError::TargetAmbiguous
        ) {
            self.inspected_firmware = None;
        }
        self.error("未能读取设备设置", err);
    }

    fn error(&mut self, title: &'static str, err: CapabilityError) {
        self.device_status.notice = Some(Notice::error(title, text::error(err).into()));
    }

    fn preset_error(&mut self, title: &'static str, err: CapabilityError) {
        let detail = match err {
            CapabilityError::Busy => "预设库正在被其他操作使用，请稍后重试。",
            _ => text::error(err),
        };
        self.preset_status.notice = Some(Notice::error(title, detail.into()));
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
        !self.device_busy()
            && !self.recover_drafts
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

    fn apply_scalars(&mut self, window: &Window, cx: &mut Context<Self>) {
        let changes = self.scalars.changes(cx);
        if changes.iter().any(|(expected, _)| {
            !self.can_apply(expected.capability())
                || !matches!(self.reading(expected.capability()), Some(Ok(actual)) if actual == expected)
        }) {
            return;
        }
        if let Some(batch) = ScalarWriteBatch::new(changes) {
            self.batch = Some(batch);
            self.write_next_scalar(window, cx);
        }
    }

    fn write_next_scalar(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The channel remains reserved between writes. Each write still uses
        // the independently verified path for this binding and expected value.
        if let Some((expected, desired)) = self.batch.as_ref().and_then(ScalarWriteBatch::current)
            && let Some(controls) = &self.controls
        {
            self.begin(
                Command::Apply {
                    binding: controls.binding.clone(),
                    expected: expected.clone(),
                    desired: desired.clone(),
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
        if !self.can_start(&command) {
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
        if self.device_busy() || self.preset_busy() {
            return;
        }
        let dirty = self.equalizer.changed(cx) || self.scalars.has_changes(cx);
        if !dirty {
            cx.emit(BackToDevices);
            return;
        }
        self.confirm_action(
            "放弃草稿并返回？",
            "还有尚未写入设备或保存到本机的修改。",
            "放弃并返回",
            window,
            cx,
            |_, _, cx| cx.emit(BackToDevices),
        );
    }

    fn read_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.device_busy() || !self.permissions.read {
            return;
        }
        if self.scalars.has_changes(cx) && !self.recover_drafts {
            self.confirm(
                "重新读取设备设置？",
                "这会丢弃常规设置中尚未写入的修改。",
                "重新读取",
                Command::Read,
                window,
                cx,
            );
        } else {
            self.begin(Command::Read, window, cx);
        }
    }

    fn permission_hint(
        &self,
        id: &'static str,
        class: GrantClass,
        detail: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = Palette::new(cx);
        div()
            .id(id)
            .bg(palette.raised)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(144.))
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .text_color(palette.offline)
                            .flex_shrink_0()
                            .size_4(),
                    )
                    .child(
                        Label::new(detail)
                            .id(format!("permission-hint-message-{id}"))
                            .text_size(BODY)
                            .text_color(palette.ink)
                            .whitespace_normal(),
                    ),
            )
            .child(
                div().flex().items_center().gap_2().children([
                    Button::new(format!("permission-hint-details-{id}"))
                        .small()
                        .ghost()
                        .label("查看权限详情")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.tab = Tab::Permissions;
                            cx.notify();
                        })),
                    Button::new(format!("permission-hint-grant-{id}"))
                        .small()
                        .primary()
                        .label("开启控制权限")
                        .disabled(self.device_busy())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.permission_toggle(class, true, window, cx);
                        })),
                ]),
            )
    }

    fn permissions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx);
        let mut permissions = div()
            .id("device-permission-panel")
            .flex()
            .flex_col()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .rounded(RADIUS_CARD)
            .child(
                div().px_4().pt_4().pb_3().child(
                    Label::new("权限与安全")
                        .text_size(SECTION_TITLE)
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            );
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
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new(name)
                                    .text_size(BODY)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(
                                Label::new(description)
                                    .text_size(CAPTION)
                                    .text_color(palette.muted)
                                    .whitespace_normal(),
                            ),
                    )
                    .child(
                        Button::new(("permission", index))
                            .small()
                            .label(if allowed { "撤销" } else { "开启" })
                            .accessibility_label(format!(
                                "{}{}",
                                if allowed { "撤销" } else { "开启" },
                                name
                            ))
                            .disabled(self.device_busy())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.permission_toggle(class, !allowed, window, cx);
                            })),
                    ),
            );
        }
        permissions
    }

    fn connection_summary(&self, cx: &App) -> impl IntoElement {
        let palette = Palette::new(cx);
        let (status, color) = if self.connection_unverified {
            ("连接待确认", palette.offline)
        } else if self.connected {
            ("已连接", palette.online)
        } else {
            ("离线", palette.offline)
        };
        div()
            .id("settings-connection-summary")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .py_1()
            .rounded(RADIUS_XS)
            .bg(palette.raised)
            .text_color(palette.muted)
            .child(
                Label::new(self.connection)
                    .text_size(CAPTION)
                    .when(self.connection.is_ascii(), |label| {
                        label.font(mono_font(cx))
                    }),
            )
            .children(self.connection_firmware().map(|version| {
                div()
                    .id("settings-firmware")
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(Label::new("· 固件").text_size(CAPTION))
                    .child(
                        Label::new(version.as_str().to_owned())
                            .font(mono_font(cx))
                            .text_size(CAPTION),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(Label::new(status).text_size(CAPTION)),
            )
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx);
        let gutter = if window.viewport_size().width < px(640.) {
            px(16.)
        } else {
            px(24.)
        };
        let active = self.tab;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .py_4()
            .px(gutter)
            .w_full()
            .max_w(px(if active == Tab::Equalizer {
                1320.
            } else {
                1040.
            }))
            .mx_auto();
        body = match active {
            Tab::Adjust => {
                if !self.permissions.read {
                    body = body.child(self.permission_hint(
                        "settings-grant-read",
                        GrantClass::Inspect,
                        "开启读取权限后可以查看设备当前设置。",
                        cx,
                    ));
                } else if !self.permissions.adjust {
                    body = body.child(self.permission_hint(
                        "settings-grant-adjust",
                        GrantClass::Adjust,
                        "开启调节权限后可以写入常规设置。",
                        cx,
                    ));
                }
                body.child(self.render_scalars(cx))
                    .child(self.render_quick_eq(cx))
            }
            Tab::Equalizer => body.child(self.render_equalizer(window.viewport_size().width, cx)),
            Tab::Permissions => body.child(self.permissions(cx)),
        };
        let batch_progress = self.batch.as_ref().map(|batch| {
            format!(
                "正在写入第 {} / {} 项",
                batch.processed + 1,
                batch.changes.len()
            )
        });
        let device_pending = batch_progress.as_deref().or(self.device_status.pending);
        div()
            .id("settings-page")
            .track_focus(&self.focus)
            .key_context("RigPanelSettings")
            .on_action(cx.listener(|view, _: &RereadSettings, window, cx| {
                view.read_settings(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &ExitSettings, window, cx| {
                if !view.equalizer.close_form(cx) {
                    view.back(window, cx);
                } else {
                    view.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &SaveEqPreset, window, cx| {
                if view.tab == Tab::Equalizer {
                    view.open_eq_save_shortcut(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas)
            .text_color(palette.ink)
            .font(ui_font(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_3()
                    .px(gutter)
                    .py_4()
                    .child(
                        Button::new("settings-back")
                            .icon(IconName::ArrowLeft)
                            .accessibility_label("返回我的设备")
                            .tooltip("返回我的设备（Esc）")
                            .ghost()
                            .disabled(self.device_busy() || self.preset_busy())
                            .on_click(cx.listener(|view, _, window, cx| view.back(window, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_3()
                            .gap_y_1()
                            .child(
                                Label::new(self.name.clone())
                                    .text_size(PAGE_TITLE)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .max_w_full()
                                    .truncate(),
                            )
                            .child(self.connection_summary(cx)),
                    )
                    .child(
                        Button::new("read-device-settings")
                            .icon(IconName::RefreshCw)
                            .label("重新读取")
                            .accessibility_label("重新读取设备设置")
                            .tooltip("重新读取设备设置（F5 / Ctrl+R）")
                            .disabled(self.device_busy() || !self.permissions.read)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.read_settings(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .px(gutter)
                    .pb_3()
                    .border_b_1()
                    .border_color(palette.border)
                    .children(
                        [
                            ("tab-adjust", Tab::Adjust, "常规设置"),
                            ("tab-equalizer", Tab::Equalizer, "均衡器"),
                            ("tab-permissions", Tab::Permissions, "权限与安全"),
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
            .when(self.device_busy() || self.preset_busy(), |root| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_3()
                        .flex_shrink_0()
                        .px(gutter)
                        .py_2()
                        .border_b_1()
                        .border_color(palette.border)
                        .children(
                            [device_pending, self.preset_status.pending]
                                .into_iter()
                                .enumerate()
                                .filter_map(|(index, pending)| {
                                    pending.map(|pending| {
                                        Label::new(pending.to_owned())
                                            .id(("settings-pending", index))
                                            .text_size(BODY)
                                            .text_color(palette.muted)
                                    })
                                }),
                        ),
                )
            })
            .children(
                [
                    (
                        Channel::Device,
                        "device-notice",
                        "关闭设备操作提示",
                        &self.device_status,
                    ),
                    (
                        Channel::Presets,
                        "preset-notice",
                        "关闭预设提示",
                        &self.preset_status,
                    ),
                ]
                .into_iter()
                .filter_map(|(channel, id, label, status)| {
                    Some(
                        status.notice.as_ref()?.render(
                            id,
                            Button::new(format!("settings-dismiss-{id}"))
                                .accessibility_label(label)
                                .tooltip("关闭提示")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.status_mut(channel).notice = None;
                                    cx.notify();
                                })),
                            cx,
                        ),
                    )
                }),
            )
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
            "允许查看此型号设备的当前设置，并确认写入是否成功。",
        ),
        GrantClass::Adjust => (
            "调节设备设置",
            "只有点击「写入设备」才会修改音量、增益等常规设置。",
        ),
        GrantClass::Onboard => (
            "将均衡器写入设备",
            "点击「写入设备」会写入整条曲线，并请求设备保存设置。",
        ),
        GrantClass::SampleMic => ("采集麦克风", ""),
    }
}

fn matched_settings(count: usize) -> String {
    if count > 0 {
        format!(" {count} 项已与设备一致，未重复写入。")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApplyResult, BatchOutcome, CapabilityError, Command, OperationStatus, ScalarWriteBatch,
        Setting, apply_failure,
    };

    #[test]
    fn batch_stops_at_first_unverified_setting_and_never_issues_the_next_write() {
        let changes = [
            (Setting::DeviceVolume(21), Setting::DeviceVolume(25)),
            (Setting::MicGain(-1), Setting::MicGain(2)),
            (Setting::ChannelBalance(0), Setting::ChannelBalance(4)),
        ];
        assert!(ScalarWriteBatch::new(changes[..1].to_vec()).is_none());
        for result in [
            Ok(ApplyResult::Unconfirmed),
            Err(CapabilityError::TargetInvalid),
            Err(CapabilityError::ExternalChange),
            Err(CapabilityError::PermissionDenied),
            Err(CapabilityError::CleanupPending),
        ] {
            let mut batch = ScalarWriteBatch::new(changes.to_vec()).unwrap();
            assert_eq!(batch.current(), Some(&changes[0]));
            assert!(matches!(
                batch.resolve(Ok(ApplyResult::Applied)),
                BatchOutcome::Continue
            ));
            assert_eq!(batch.current(), Some(&changes[1]));
            assert!(matches!(
                batch.resolve(result),
                BatchOutcome::Stopped {
                    written: 1,
                    already_set: 0,
                    failed: 2
                }
            ));
            assert_eq!(batch.current(), None);
        }
    }

    #[test]
    fn a_batch_advances_past_matching_values_without_counting_them_as_written() {
        let changes = [
            (Setting::MicGain(0), Setting::MicGain(3)),
            (Setting::DeviceVolume(30), Setting::DeviceVolume(32)),
        ];
        let mut batch = ScalarWriteBatch::new(changes.to_vec()).unwrap();
        assert_eq!(batch.current(), Some(&changes[0]));
        assert!(matches!(
            batch.resolve(Ok(ApplyResult::AlreadySet)),
            BatchOutcome::Continue
        ));
        assert_eq!(batch.current(), Some(&changes[1]));
        assert!(matches!(
            batch.resolve(Ok(ApplyResult::Applied)),
            BatchOutcome::Finished {
                written: 1,
                already_set: 1,
            }
        ));
        assert_eq!(batch.current(), None);

        let mut batch = ScalarWriteBatch::new(changes.to_vec()).unwrap();
        assert!(matches!(
            batch.resolve(Ok(ApplyResult::AlreadySet)),
            BatchOutcome::Continue
        ));
        assert!(matches!(
            batch.resolve(Err(CapabilityError::ExternalChange)),
            BatchOutcome::Stopped {
                written: 0,
                already_set: 1,
                failed: 2,
            }
        ));
    }

    #[test]
    fn invalid_or_unconfirmed_apply_requires_new_readings() {
        use CapabilityError::*;
        for result in [
            Ok(ApplyResult::Unconfirmed),
            Err(CleanupPending),
            Err(TargetInvalid),
        ] {
            assert!(
                apply_failure(result).unwrap().invalidates_readings,
                "{result:?}"
            );
        }
        assert!(apply_failure(Ok(ApplyResult::Applied)).is_none());
        assert!(apply_failure(Ok(ApplyResult::AlreadySet)).is_none());
    }

    #[test]
    fn external_change_preserves_drafts_and_points_to_rereading() {
        let failure = apply_failure(Err(CapabilityError::ExternalChange)).unwrap();
        assert!(!failure.invalidates_readings);
        assert!(failure.notice.detail.contains("读取设备设置"));
    }

    #[test]
    fn apply_errors_without_invalidation_preserve_readings_and_drafts() {
        use CapabilityError::*;
        for error in [
            InvalidDescriptor,
            ConstraintViolation,
            PermissionDenied,
            TargetAmbiguous,
            UnsupportedFirmware,
            UnsafeWrite,
            Busy,
            UnsupportedCapability,
            UnsupportedOperation,
            ReadbackMismatch,
            EnumerationFailed,
            InvalidResponse,
            ResponseTooLarge,
            GrantUnavailable,
            UnsupportedPlatform,
            WorkerFailed,
            WorkerIo,
            WorkerExited,
            TimedOut,
            SettingsStorage,
            InvalidPreset,
            DuplicatePreset,
            PresetNotFound,
            PresetSource,
        ] {
            let failure = apply_failure(Err(error)).unwrap();
            assert!(!failure.invalidates_readings, "{error:?}");
            assert!(!failure.notice.detail.is_empty(), "{error:?}");
        }
    }

    #[test]
    fn device_and_preset_work_do_not_block_one_another() {
        let mut device = OperationStatus {
            pending: Some(Command::Read.pending()),
            ..Default::default()
        };
        let mut presets = OperationStatus::default();
        assert!(!Command::Read.can_start(&device, &presets));
        assert!(Command::RefreshPresets.can_start(&device, &presets));

        presets.pending = Some(Command::RefreshPresets.pending());
        assert!(!Command::RefreshPresets.can_start(&device, &presets));
        assert!(!Command::LoadPresets.can_start(&device, &presets));
        assert!(!Command::Read.can_start(&device, &presets));

        device.pending = None;
        assert!(Command::Read.can_start(&device, &presets));
        assert!(!Command::RefreshPresets.can_start(&device, &presets));
    }
}
