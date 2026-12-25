use gpui_kit::{
    component::{Disableable, IconName, Sizable, WindowExt, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, CustomSettingKey,
    CustomValue, EqCurve, GrantClass, LoadedPluginPresets, ModelRow, Operation, SessionBinding,
    Setting,
    plugin_management::{self as plugins, DirectGrantPreview, ManagementError, PluginPermissions},
};
use rigpanel_presentation as text;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::theme::{
    CAPTION, LH_CAPTION, LH_PAGE_TITLE, PAGE_TITLE, Palette, RADIUS_SHARP, display_font, mono_font,
    ui_font,
};

use super::{
    Notice,
    cards::{CardTelemetry, connection_label},
    debug_output::{DebugOutput, LiveFailure, LiveOperation, LiveOutcome},
    direct_consent, finish_live_debug, rail,
    readbacks::{FirmwareReadback, ReadEvidence, Scope},
    selection::{Choice, ChoiceGroup},
    shell::{PageShell, back_button},
    start_live_debug,
};
use crate::theme::controls::{
    Button, NoticeBar, NoticeTone, busy_spinner, section_heading, topbar_success_badge,
};

mod custom;
mod equalizer;
mod readbacks;
mod scalars;
#[cfg(test)]
mod smoke;
use custom::CustomInputs;
use equalizer::EqualizerEditor;
use scalars::ScalarDrafts;
#[cfg(test)]
pub(super) use smoke::record_direct_operation;

actions!(
    rigpanel_settings,
    [RereadSettings, ExitSettings, SaveEqPreset, UndoEq, RedoEq]
);

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some("RigPanelSettings");
    cx.bind_keys([
        KeyBinding::new("f5", RereadSettings, context),
        KeyBinding::new("ctrl-r", RereadSettings, context),
        KeyBinding::new("escape", ExitSettings, context),
        KeyBinding::new("ctrl-s", SaveEqPreset, context),
        KeyBinding::new("ctrl-z", UndoEq, context),
        KeyBinding::new("ctrl-y", RedoEq, context),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Adjust,
    Equalizer,
}

pub(super) struct BackToDevices;

pub(super) struct ControlReadPermissionChanged {
    pub(super) current: Option<Box<ModelRow>>,
}

pub(super) struct TargetStateUnknown {
    vendor_id: u16,
    product_id: u16,
    hid_interface: Option<u8>,
}

impl TargetStateUnknown {
    pub(super) fn for_model(row: &ModelRow) -> Self {
        Self {
            vendor_id: row.vendor_id,
            product_id: row.product_id,
            hid_interface: None,
        }
    }

    pub(super) fn affects(&self, row: &ModelRow) -> bool {
        self.vendor_id == row.vendor_id
            && self.product_id == row.product_id
            && self
                .hid_interface
                .is_none_or(|interface| row.hid_interface == Some(interface))
    }
}

/// Kept for the desktop session, independently of the current settings entity
/// and of changes to the package or connection evidence.
#[derive(Clone, Default)]
pub(super) struct ReadRecovery(Rc<RefCell<PendingRecovery>>);

type PendingRecovery = HashMap<(u16, u16), Vec<RecoveryRequirement>>;

#[derive(PartialEq, Eq)]
enum RecoveryRequirement {
    Standard(CapabilityId),
    Custom(CustomSettingKey),
}

impl ReadRecovery {
    pub(super) fn required(&self, row: &ModelRow) -> bool {
        self.0
            .borrow()
            .contains_key(&(row.vendor_id, row.product_id))
    }

    #[cfg(test)]
    pub(super) fn require_for_test(&self, row: &ModelRow, capability: CapabilityId) {
        self.0.borrow_mut().insert(
            (row.vendor_id, row.product_id),
            vec![RecoveryRequirement::Standard(capability)],
        );
    }

    fn observe(&self, row: &ModelRow, update: &Update, manual: bool) {
        let target = (row.vendor_id, row.product_id);
        let read_row = match update {
            Update::Read {
                fresh: Some(Ok(fresh)),
                ..
            } => fresh.as_ref(),
            _ => row,
        };
        let mut pending = self.0.borrow_mut();
        let mut require = |requirement| {
            let requirements = pending.entry(target).or_default();
            if !requirements.contains(&requirement) {
                requirements.push(requirement);
            }
        };
        match update {
            Update::Read { result, .. } => match result.as_ref() {
                Err(ReadFailure {
                    dispatched: true,
                    error,
                }) if unclear(*error) => {
                    for setting in &read_row.direct_settings {
                        require(RecoveryRequirement::Standard(setting.capability));
                    }
                    for setting in &read_row.custom_settings {
                        require(RecoveryRequirement::Custom(CustomSettingKey {
                            plugin_id: read_row.plugin_id.clone(),
                            id: setting.id.clone(),
                        }));
                    }
                }
                Ok(controls) => {
                    for (id, reading) in &controls.readings {
                        if reading.as_ref().is_err_and(|&error| unclear(error)) {
                            require(RecoveryRequirement::Standard(*id));
                        }
                    }
                    for (key, reading) in &controls.custom_readings {
                        if reading.as_ref().is_err_and(|&error| unclear(error)) {
                            require(RecoveryRequirement::Custom(key.clone()));
                        }
                    }
                    if manual && let Some(requirements) = pending.get_mut(&target) {
                        requirements
                            .retain(|requirement| !requirement.confirmed(read_row, controls));
                        if requirements.is_empty() {
                            pending.remove(&target);
                        }
                    }
                }
                Err(_) => {}
            },
            Update::Applied { setting, .. } if update.state_unknown() => {
                require(RecoveryRequirement::Standard(setting.capability()));
            }
            Update::CustomApplied { key, .. } if update.state_unknown() => {
                require(RecoveryRequirement::Custom(key.clone()));
            }
            _ => {}
        }
    }
}

impl RecoveryRequirement {
    fn confirmed(&self, row: &ModelRow, controls: &Controls) -> bool {
        match self {
            Self::Standard(capability) => {
                let authorized =
                    row.direct_permissions.settings.read && controls.direct_permissions.read;
                authorized
                    && controls.readings.iter().any(|(id, reading)| {
                        id == capability
                            && reading
                                .as_ref()
                                .is_ok_and(|setting| setting.capability() == *capability)
                    })
            }
            Self::Custom(key) => {
                row.direct_permissions.settings.read
                    && controls.direct_permissions.read
                    && controls
                        .custom_reading(key)
                        .is_some_and(|state| state.is_ok())
            }
        }
    }
}

enum Command {
    ReadForeground {
        refresh_target: bool,
    },
    Inspect,
    PreviewDirect,
    SetDirectPermission {
        preview: Box<DirectGrantPreview>,
        selected: PluginPermissions,
    },
    Apply {
        binding: SessionBinding,
        expected: Setting,
        desired: Setting,
    },
    ApplyCustom {
        binding: SessionBinding,
        key: CustomSettingKey,
        expected: CustomValue,
        desired: CustomValue,
    },
    LoadPresets,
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
    saving_presets: bool,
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
            Self::ReadForeground { .. }
            | Self::Inspect
            | Self::PreviewDirect
            | Self::SetDirectPermission { .. }
            | Self::Apply { .. }
            | Self::ApplyCustom { .. } => Channel::Device,
            Self::LoadPresets | Self::SavePreset { .. } | Self::DeletePreset { .. } => {
                Channel::Presets
            }
        }
    }

    fn pending(&self) -> &'static str {
        match self {
            Self::ReadForeground { .. } => "正在读取设备设置…",
            Self::Inspect => "正在检查固件…",
            Self::PreviewDirect => "正在核对控制权限范围…",
            Self::SetDirectPermission { .. } => "正在更新设备控制权限…",
            Self::Apply { .. } | Self::ApplyCustom { .. } => "正在同步设备…",
            Self::LoadPresets => "正在读取本地预设…",
            Self::SavePreset { .. } => "正在保存自定义预设…",
            Self::DeletePreset { .. } => "正在删除自定义预设…",
        }
    }

    fn execute(self, ctx: Option<&rigpanel_platform::PlatformContext>, row: &ModelRow) -> Update {
        use rigpanel_platform as platform;
        let id = &row.plugin_id;
        let expected_sha256 = row.content_sha256.as_deref();
        match self {
            Self::ReadForeground { refresh_target } => {
                readbacks::read_device(ctx, row, refresh_target)
            }
            Self::Inspect => readbacks::fixed_inspection(ctx, row),
            Self::PreviewDirect => Update::DirectPreview(
                ctx.ok_or(ManagementError::LocalData)
                    .and_then(|ctx| {
                        expected_sha256
                            .ok_or(ManagementError::PluginUnavailable)
                            .and_then(|hash| plugins::preview_direct_grant_with(ctx, id, hash))
                    })
                    .map(Box::new),
            ),
            Self::SetDirectPermission { preview, selected } => {
                let result = ctx
                    .ok_or(ManagementError::LocalData)
                    .and_then(|ctx| plugins::set_direct_permissions_with(ctx, &preview, selected));
                Update::DirectPermission {
                    result,
                    current: refresh_device(ctx, id).map(Box::new),
                }
            }
            Self::Apply {
                binding,
                expected,
                desired,
            } => {
                let result = match ctx {
                    Some(ctx) => {
                        platform::apply_setting_with(ctx, &binding, expected, desired.clone())
                    }
                    None => Err(CapabilityError::GrantUnavailable),
                };
                Update::Applied {
                    setting: desired,
                    write: WriteReadback::observe(ctx, row, result),
                }
            }
            Self::ApplyCustom {
                binding,
                key,
                expected,
                desired,
            } => Update::CustomApplied {
                write: WriteReadback::observe(
                    ctx,
                    row,
                    match ctx {
                        Some(ctx) => platform::apply_custom_setting_with(
                            ctx,
                            &binding,
                            &key,
                            &expected,
                            desired.clone(),
                        ),
                        None => Err(CapabilityError::GrantUnavailable),
                    },
                ),
                key,
                value: desired,
            },
            Self::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: load_presets_for_row(ctx, row),
            },
            Self::SavePreset {
                replacing,
                name,
                description,
                curve,
            } => Update::Presets {
                result: ctx.ok_or(CapabilityError::SettingsStorage).and_then(|ctx| {
                    let result = if let Some(hash) = expected_sha256 {
                        platform::save_plugin_user_preset_with(
                            ctx,
                            id,
                            hash,
                            replacing.as_deref(),
                            &name,
                            &description,
                            curve,
                        )
                    } else {
                        platform::save_user_preset_with(
                            ctx,
                            id,
                            replacing.as_deref(),
                            &name,
                            &description,
                            curve,
                        )
                    };
                    result.and_then(|_| load_presets_for_row(Some(ctx), row))
                }),
                changed: PresetChange::Save(name),
            },
            Self::DeletePreset { name } => Update::Presets {
                result: ctx.ok_or(CapabilityError::SettingsStorage).and_then(|ctx| {
                    let result = if let Some(hash) = expected_sha256 {
                        platform::delete_plugin_user_preset_with(ctx, id, hash, &name)
                    } else {
                        platform::delete_user_preset_with(ctx, id, &name)
                    };
                    result.and_then(|_| load_presets_for_row(Some(ctx), row))
                }),
                changed: PresetChange::Delete(name),
            },
        }
    }
}

fn load_presets_for_row(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    row: &ModelRow,
) -> Result<LoadedPluginPresets, CapabilityError> {
    let ctx = ctx.ok_or(CapabilityError::SettingsStorage)?;
    if let Some(hash) = row.content_sha256.as_deref() {
        rigpanel_platform::load_plugin_presets_with_status_for(ctx, &row.plugin_id, hash)
    } else {
        rigpanel_platform::load_presets_with(ctx, &row.plugin_id).map(|presets| {
            LoadedPluginPresets {
                presets,
                custom_error: None,
            }
        })
    }
}

fn row_has_standard_scalars(row: &ModelRow) -> bool {
    row.direct_settings
        .iter()
        .any(|setting| setting.capability != CapabilityId::AudioPeq)
}

fn row_has_adjust_tab(row: &ModelRow) -> bool {
    row_has_standard_scalars(row) || !row.custom_settings.is_empty()
}

fn row_has_equalizer(row: &ModelRow) -> bool {
    row.package_presets_declared || row.declared_capabilities.contains(&CapabilityId::AudioPeq)
}

fn row_shows_quick_eq(row: &ModelRow) -> bool {
    row_has_adjust_tab(row) && row_has_equalizer(row)
}

fn initial_tab(row: &ModelRow) -> Tab {
    if !row_has_adjust_tab(row) && row_has_equalizer(row) {
        Tab::Equalizer
    } else {
        Tab::Adjust
    }
}

fn refresh_device(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    plugin_id: &str,
) -> Result<ModelRow, CapabilityError> {
    let ctx = ctx.ok_or(CapabilityError::EnumerationFailed)?;
    let snapshot = rigpanel_platform::refresh_with(ctx).map_err(|error| match error {
        rigpanel_platform::PlatformError::Worker(error) => error,
        _ => CapabilityError::EnumerationFailed,
    })?;
    snapshot
        .devices
        .into_iter()
        .find(|current| current.plugin_id == plugin_id)
        .ok_or(CapabilityError::TargetInvalid)
}

enum PresetChange {
    Load,
    Save(String),
    Delete(String),
}

#[derive(Clone, Copy)]
struct ReadFailure {
    dispatched: bool,
    error: CapabilityError,
}

impl ReadFailure {
    fn dispatched(error: CapabilityError) -> Self {
        Self {
            dispatched: true,
            error,
        }
    }
}

enum Update {
    Read {
        result: Box<Result<Controls, ReadFailure>>,
        fresh: Option<Result<Box<ModelRow>, CapabilityError>>,
    },
    Inspected {
        result: Result<FirmwareReadback, CapabilityError>,
        current: Result<Box<ModelRow>, CapabilityError>,
    },
    DirectPreview(Result<Box<DirectGrantPreview>, ManagementError>),
    DirectPermission {
        result: Result<(), ManagementError>,
        current: Result<Box<ModelRow>, CapabilityError>,
    },
    Applied {
        setting: Setting,
        write: WriteReadback,
    },
    CustomApplied {
        key: CustomSettingKey,
        value: CustomValue,
        write: WriteReadback,
    },
    Presets {
        changed: PresetChange,
        result: Result<LoadedPluginPresets, CapabilityError>,
    },
}

fn unclear(error: CapabilityError) -> bool {
    matches!(
        error,
        CapabilityError::Unconfirmed | CapabilityError::CleanupPending
    )
}

fn read_errors(controls: &Controls) -> impl Iterator<Item = CapabilityError> + '_ {
    controls
        .readings
        .iter()
        .filter_map(|(_, result)| result.as_ref().err().copied())
        .chain(
            controls
                .custom_readings
                .iter()
                .filter_map(|(_, result)| result.as_ref().err().copied()),
        )
}

impl Update {
    #[cfg(test)]
    fn read(result: Result<Controls, ReadFailure>) -> Self {
        Self::Read {
            result: Box::new(result),
            fresh: None,
        }
    }

    fn state_unknown(&self) -> bool {
        match self {
            Self::Read { result, .. } => match result.as_ref() {
                Err(ReadFailure {
                    dispatched: true,
                    error,
                }) => unclear(*error),
                Ok(controls) => read_errors(controls).any(unclear),
                Err(_) => false,
            },
            Self::Applied { write, .. } => {
                write.result == Ok(ApplyResult::Unconfirmed) || write.result.is_err_and(unclear)
            }
            Self::CustomApplied { write, .. } => {
                write.result == Ok(ApplyResult::Unconfirmed)
                    || write.result.is_err_and(|error| {
                        unclear(error) || error == CapabilityError::ReadbackMismatch
                    })
            }
            _ => false,
        }
    }

    fn live_result(&self) -> Option<LiveOutcome> {
        match self {
            Self::Inspected { result, current } => Some(
                match result {
                    Ok(reading)
                        if readbacks::firmware_is_current(
                            reading,
                            current.as_deref().map_err(|&error| error),
                        ) =>
                    {
                        Ok(())
                    }
                    Ok(_) => Err(CapabilityError::TargetInvalid),
                    Err(error) => Err(*error),
                }
                .into(),
            ),
            Self::Read { result, .. } => Some(
                match result.as_ref() {
                    Ok(controls) if !controls.direct_permissions.read => {
                        Err(CapabilityError::PermissionDenied)
                    }
                    Ok(controls) => read_errors(controls).next().map_or(Ok(()), Err),
                    Err(failure) => Err(failure.error),
                }
                .into(),
            ),
            Self::Applied { write, .. } | Self::CustomApplied { write, .. } => {
                Some(match write.visible_result() {
                    Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => LiveOutcome::Succeeded,
                    Ok(ApplyResult::Unconfirmed) => LiveOutcome::Failed(LiveFailure::Unconfirmed),
                    Err(error) => Err(error).into(),
                })
            }
            _ => None,
        }
    }
}

struct WriteReadback {
    result: Result<ApplyResult, CapabilityError>,
    current: Option<Result<Box<ModelRow>, CapabilityError>>,
    stale: Option<CapabilityError>,
}

impl WriteReadback {
    fn without_snapshot(result: Result<ApplyResult, CapabilityError>) -> Self {
        Self {
            result,
            current: None,
            stale: None,
        }
    }

    fn observe(
        ctx: Option<&rigpanel_platform::PlatformContext>,
        row: &ModelRow,
        result: Result<ApplyResult, CapabilityError>,
    ) -> Self {
        if row.content_sha256.is_none() {
            return Self::without_snapshot(result);
        }
        let current = refresh_device(ctx, &row.plugin_id).map(Box::new);
        let stale = match result {
            Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
                readbacks::check_write_readback(row, current.as_deref().map_err(|&e| e)).err()
            }
            Ok(ApplyResult::Unconfirmed) | Err(_) => None,
        };
        Self {
            result,
            current: Some(current),
            stale,
        }
    }

    fn visible_result(&self) -> Result<ApplyResult, CapabilityError> {
        self.stale.map_or(self.result, Err)
    }
}

struct ApplyFailure {
    invalidates_readings: bool,
    notice: Notice,
}

fn apply_failure(result: Result<ApplyResult, CapabilityError>) -> Option<ApplyFailure> {
    let (invalidates_readings, notice) = match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => return None,
        Ok(ApplyResult::Unconfirmed) | Err(CapabilityError::Unconfirmed) => (
            true,
            Notice::error(
                "无法确认是否已写入",
                "请先确认设备当前状态，再重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::CleanupPending) => (
            true,
            Notice::error(
                "设备通信未正常结束",
                "请等待通信结束后手动重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::TargetInvalid) => (
            true,
            Notice::error(
                "设备连接已中断或变化",
                "请确认设备连接后重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::ExternalChange) => (
            true,
            Notice::error(
                "设备设置已在别处更改",
                "请重新读取设备设置，确认当前值后再写入。".into(),
            ),
        ),
        Err(err) => (
            matches!(
                err,
                CapabilityError::PermissionDenied
                    | CapabilityError::GrantUnavailable
                    | CapabilityError::TargetAmbiguous
            ),
            Notice::error(
                "未能写入设备",
                match err {
                    CapabilityError::PermissionDenied => "设备控制权限已变化，请重新授权。",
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

fn has_readable_direct_settings(row: &ModelRow) -> bool {
    !row.direct_settings.is_empty() || !row.custom_settings.is_empty()
}

fn can_read_direct_settings(row: &ModelRow) -> bool {
    row.direct_permissions.settings.read && has_readable_direct_settings(row)
}

fn can_read_settings(row: &ModelRow) -> bool {
    can_read_direct_settings(row)
}

fn has_live_settings(row: &ModelRow) -> bool {
    row.direct_available.settings.read && has_readable_direct_settings(row)
}

// A release or completed input can supersede an earlier value for the same
// capability. Only the device channel can turn a staged change into a write.
const EDIT_PAUSE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct StagedEdits(Vec<(Instant, Setting)>);

impl StagedEdits {
    fn contains(&self, capability: CapabilityId) -> bool {
        self.0
            .iter()
            .any(|(_, setting)| setting.capability() == capability)
    }

    fn remove(&mut self, capability: CapabilityId) {
        self.0
            .retain(|(_, setting)| setting.capability() != capability);
    }

    fn put(&mut self, setting: Setting, deadline: Instant) {
        self.remove(setting.capability());
        self.0.push((deadline, setting));
    }

    fn take_ready(&mut self, now: Instant) -> Option<Setting> {
        let index = self.0.iter().position(|(deadline, _)| *deadline <= now)?;
        Some(self.0.remove(index).1)
    }

    fn deadline(&self) -> Option<Instant> {
        self.0.iter().map(|(deadline, _)| *deadline).min()
    }
}

pub(super) struct SettingsPanel {
    row: ModelRow,
    focus: FocusHandle,
    connection: &'static str,
    connected: bool,
    single_target: bool,
    connection_unverified: bool,
    inspected_firmware: Option<FirmwareReadback>,
    inspect_on_entry: bool,
    tab: Tab,
    device_status: OperationStatus,
    preset_status: OperationStatus,
    controls: Option<Controls>,
    needs_read: bool,
    recovery: ReadRecovery,
    staged: StagedEdits,
    edit_timer: Option<Task<()>>,
    consent_open: bool,
    scalars: ScalarDrafts,
    custom_inputs: CustomInputs,
    pending_custom: Option<CustomSettingKey>,
    readback_watch: Option<Task<()>>,
    equalizer: EqualizerEditor,
    debug_output: Entity<DebugOutput>,
    platform_ctx: Option<rigpanel_platform::PlatformContext>,
    #[cfg(test)]
    fixture: Option<smoke::Fixture>,
}

impl EventEmitter<BackToDevices> for SettingsPanel {}
impl EventEmitter<ControlReadPermissionChanged> for SettingsPanel {}
impl EventEmitter<TargetStateUnknown> for SettingsPanel {}

impl SettingsPanel {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        prompt_on_entry: bool,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view =
            Self::initial_view(device, firmware, debug_output, recovery, platform_ctx, cx);
        view.activate(prompt_on_entry, window, cx);
        view
    }

    fn initial_view(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
        cx: &App,
    ) -> Self {
        let mut view = Self {
            row: device.clone(),
            focus: cx.focus_handle(),
            connection: connection_label(device),
            connected: device.connected,
            single_target: device.connected_count == 1,
            connection_unverified: device.content_sha256.is_some()
                && device.connected
                && (device.connected_count != 1
                    || device.connection_epoch.is_none()
                    || device.hid_topology.is_none()),
            inspected_firmware: firmware.filter(|(_, evidence)| evidence.matches(device)),
            inspect_on_entry: false,
            tab: Tab::Adjust,
            device_status: OperationStatus::default(),
            preset_status: OperationStatus::default(),
            controls: None,
            needs_read: recovery.required(device),
            recovery,
            staged: StagedEdits::default(),
            edit_timer: None,
            consent_open: false,
            scalars: ScalarDrafts::default(),
            custom_inputs: CustomInputs::default(),
            pending_custom: None,
            readback_watch: None,
            equalizer: EqualizerEditor::new(device.package_presets_declared),
            debug_output,
            platform_ctx,
            #[cfg(test)]
            fixture: None,
        };
        view.tab = initial_tab(&view.row);
        view
    }

    fn activate(&mut self, prompt_on_entry: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.has_equalizer() {
            self.begin(Command::LoadPresets, window, cx);
        }
        if self.recovery.required(&self.row) {
            self.show_recovery_notice();
        } else if self.can_read() && self.single_target && !self.connection_unverified {
            self.inspect_on_entry = self.inspected_firmware.is_none() && self.can_inspect();
            self.dispatch(
                Command::ReadForeground {
                    refresh_target: false,
                },
                self.can_read_direct_settings()
                    .then_some(LiveOperation::Read),
                window,
                cx,
            );
        } else if self.inspected_firmware.is_none() && self.can_inspect() {
            self.begin(Command::Inspect, window, cx);
        } else if prompt_on_entry && self.single_target && self.row.direct_available.settings.read {
            cx.defer_in(window, |view, window, cx| {
                view.ask_direct(window, cx);
            });
        }
        self.watch_readbacks(window, cx);
    }

    fn show_recovery_notice(&mut self) {
        self.device_status.notice = Some(Notice::error(
            "设备状态待确认",
            "请手动重新读取设备设置。".into(),
        ));
    }

    fn can_read_direct_settings(&self) -> bool {
        can_read_direct_settings(&self.row)
    }

    fn can_read(&self) -> bool {
        can_read_settings(&self.row)
    }

    fn can_inspect(&self) -> bool {
        self.single_target
            && !self.recovery.required(&self.row)
            && ReadEvidence::capture(&self.row, Scope::Inspect).is_some()
    }

    fn has_live_settings(&self) -> bool {
        has_live_settings(&self.row)
    }

    fn has_standard_scalars(&self) -> bool {
        row_has_standard_scalars(&self.row)
    }

    fn has_adjust_tab(&self) -> bool {
        row_has_adjust_tab(&self.row)
    }

    fn has_equalizer(&self) -> bool {
        row_has_equalizer(&self.row)
    }

    fn shows_quick_eq(&self) -> bool {
        row_shows_quick_eq(&self.row)
    }

    pub(super) fn card_telemetry(&self) -> CardTelemetry {
        if let Some(controls) = &self.controls
            && !self.needs_read
            && !self.recovery.required(&self.row)
        {
            CardTelemetry::from_controls(
                &self.row,
                controls,
                self.equalizer
                    .presets_loaded
                    .then_some(self.equalizer.presets.as_slice()),
            )
        } else {
            CardTelemetry::default()
        }
    }

    pub(super) fn plugin_id(&self) -> &str {
        &self.row.plugin_id
    }

    pub(super) fn blocks_exit(&self) -> bool {
        self.finishing_settings() || self.preset_status.saving_presets
    }

    pub(super) fn firmware_readback(&self) -> Option<FirmwareReadback> {
        self.inspected_firmware
            .as_ref()
            .filter(|(_, evidence)| evidence.matches(&self.row))
            .cloned()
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
        let live = match command {
            Command::Apply { .. } => Some(LiveOperation::Apply),
            Command::Inspect => Some(LiveOperation::Inspect),
            _ => None,
        };
        self.dispatch(command, live, window, cx);
    }

    fn dispatch(
        &mut self,
        command: Command,
        live: Option<LiveOperation>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start(&command) {
            return;
        }
        let ticket = live.map(|operation| start_live_debug(&self.debug_output, operation, cx));
        let channel = command.channel();
        if matches!(channel, Channel::Device) {
            self.readback_watch = None;
        }
        if matches!(
            command,
            Command::ReadForeground { .. } | Command::SetDirectPermission { .. }
        ) {
            self.discard_staged();
            self.custom_inputs.clear();
        }
        let status = self.status_mut(channel);
        status.pending = Some(command.pending());
        status.notice = None;
        status.saving_presets = matches!(
            command,
            Command::SavePreset { .. } | Command::DeletePreset { .. }
        );
        let row = self.row.clone();
        let recovery_row = row.clone();
        let recovery = self.recovery.clone();
        let manual_read = matches!(
            command,
            Command::ReadForeground {
                refresh_target: true,
            }
        );
        #[cfg(test)]
        let fixture = self.fixture.clone();
        let platform_ctx = self.platform_ctx.clone();
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return fixture.execute(command, &row);
            }
            command.execute(platform_ctx.as_ref(), &row)
        });
        cx.spawn_in(window, async move |view, cx| {
            let update = work.await;
            recovery.observe(&recovery_row, &update, manual_read);
            let _ = view.update_in(cx, |view, window, cx| {
                let status = view.status_mut(channel);
                status.pending = None;
                status.saving_presets = false;
                if let (Some(ticket), Some(result)) = (ticket, update.live_result()) {
                    finish_live_debug(&view.debug_output, ticket, result, cx);
                }
                if update.state_unknown() {
                    view.inspected_firmware = None;
                    cx.emit(TargetStateUnknown::for_model(&view.row));
                }
                view.update_settings(update, window, cx);
                view.watch_readbacks(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_settings(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Read { result, fresh } => {
                if let Some(current) = fresh {
                    self.reconcile_readbacks(current.map(|row| *row), cx);
                }
                self.receive_readings(*result, window, cx);
                if std::mem::take(&mut self.inspect_on_entry) && self.can_inspect() {
                    self.begin(Command::Inspect, window, cx);
                }
            }
            Update::Inspected { result, current } => {
                let result = result.and_then(|reading| {
                    readbacks::firmware_is_current(
                        &reading,
                        current.as_deref().map_err(|&error| error),
                    )
                    .then_some(reading)
                    .ok_or(CapabilityError::TargetInvalid)
                });
                self.reconcile_readbacks(current.map(|row| *row), cx);
                self.inspected_firmware = None;
                match result {
                    Ok(reading) => self.inspected_firmware = Some(reading),
                    Err(err) => self.error("未能检查固件", err),
                }
            }
            Update::DirectPreview(result) => match result {
                Ok(preview) => self.confirm_direct(*preview, window, cx),
                Err(err) => {
                    self.device_status.notice =
                        Some(Notice::error("未能核对控制权限", err.to_string()));
                }
            },
            Update::DirectPermission { result, current } => {
                let refreshed = current.as_ref().ok().cloned();
                self.reconcile_readbacks(current.map(|row| *row), cx);
                cx.emit(ControlReadPermissionChanged { current: refreshed });
                match result {
                    Ok(()) => {
                        self.device_status.notice = Some(Notice::info(
                            "设备控制权限已更新",
                            if self.can_read_direct_settings() {
                                "重新读取可更新设备当前值。".into()
                            } else {
                                String::new()
                            },
                        ));
                    }
                    Err(err) => {
                        self.device_status.notice =
                            Some(Notice::error("未能更新设备控制权限", err.to_string()));
                    }
                }
                if !self.row.custom_settings.is_empty() {
                    self.focus.focus(window, cx);
                }
            }
            Update::Applied { setting, write } => {
                if let Some(result) = self.receive_write_readback(write, window, cx) {
                    self.receive_write(setting, result, window, cx);
                }
            }
            Update::CustomApplied { key, value, write } => {
                self.pending_custom = None;
                if let Some(result) = self.receive_write_readback(write, window, cx) {
                    self.receive_custom_write(key, value, result, window, cx);
                }
            }
            Update::Presets { changed, result } => match result {
                Ok(loaded) => {
                    self.equalizer.load_presets(loaded.presets);
                    self.preset_status.notice = match changed {
                        PresetChange::Load => None,
                        PresetChange::Save(name) => {
                            self.equalizer.saved(name);
                            Some(Notice::info("自定义预设已保存到本机", String::new()))
                        }
                        PresetChange::Delete(name) => {
                            if self.equalizer.deleted(&name) {
                                self.restore_device_eq(window, cx);
                            }
                            Some(Notice::info("自定义预设已删除", String::new()))
                        }
                    };
                    if let Some(err) = loaded.custom_error {
                        self.preset_error("未能读取本地预设", err);
                    }
                }
                Err(err) => {
                    let title = match changed {
                        PresetChange::Load if self.row.package_presets_declared => {
                            "未能读取插件附带的预设"
                        }
                        PresetChange::Load => "未能读取本地预设",
                        PresetChange::Save(_) => "未能保存自定义预设",
                        PresetChange::Delete(_) => "未能删除自定义预设",
                    };
                    self.preset_error(title, err);
                }
            },
        }
    }

    fn receive_write_readback(
        &mut self,
        write: WriteReadback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Result<ApplyResult, CapabilityError>> {
        let has_current_permissions = matches!(&write.current, Some(Ok(_)));
        if let Some(current) = write.current {
            self.reconcile_readbacks(current.map(|row| *row), cx);
        }
        if let Some(error) = write.stale {
            self.discard_staged();
            self.error("未能确认当前设备设置", error);
            return None;
        }
        if has_current_permissions && write.result == Err(CapabilityError::PermissionDenied) {
            // The current static snapshot is authoritative for the separate read grant.
            self.discard_staged();
            if let Some(controls) = &mut self.controls {
                readbacks::discard_write_authority(controls);
            }
            self.scalars.reset_unapplied(window, cx);
            self.rebuild_custom_inputs(window, cx);
            self.error("未能写入设备", CapabilityError::PermissionDenied);
            return None;
        }
        Some(write.result)
    }

    fn receive_write(
        &mut self,
        setting: Setting,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(failure) = apply_failure(result) {
            self.handle_write_failure(failure, result, window, cx);
            return;
        }

        if let Setting::Peq(curve) = &setting {
            self.equalizer.applied(curve, cx);
        } else {
            self.scalars.confirm_applied(&setting);
        }
        self.record_reading(setting.capability(), Ok(setting));
        self.scalars.reset_unstaged(&self.staged, window, cx);
        self.dispatch_staged(window, cx);
    }

    fn handle_write_failure(
        &mut self,
        failure: ApplyFailure,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discard_staged();
        if result == Err(CapabilityError::PermissionDenied) {
            self.row.direct_permissions.settings = ControlPermissions::default();
            self.invalidate_readings();
        } else if failure.invalidates_readings {
            self.invalidate_readings();
            self.inspected_firmware = None;
        } else {
            self.scalars.reset_unapplied(window, cx);
            if let Some(Ok(Setting::Peq(curve))) = self.reading(CapabilityId::AudioPeq) {
                self.equalizer.use_device(curve.clone(), window, cx);
            }
        }
        if matches!(
            result,
            Err(CapabilityError::TargetInvalid | CapabilityError::TargetAmbiguous)
        ) {
            self.connection_unverified = true;
            self.single_target = false;
        }
        self.device_status.notice = Some(failure.notice);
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
        result: Result<Controls, ReadFailure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(controls) if controls.direct_permissions.read => {
                self.row.direct_permissions.settings = controls.direct_permissions;
                if self.recovery.required(&self.row) {
                    let error = read_errors(&controls).find(|&err| unclear(err));
                    if let Some(err) = error {
                        self.read_error(err);
                    } else {
                        self.invalidate_readings();
                        self.show_recovery_notice();
                    }
                    return;
                }
                self.replace_readings(controls, window, cx);
                self.connected = true;
                self.single_target = true;
                self.connection_unverified = false;
                self.device_status.notice = None;
            }
            Ok(controls) => {
                self.row.direct_permissions.settings = controls.direct_permissions;
                self.read_error(CapabilityError::PermissionDenied);
            }
            Err(failure) => self.read_error(failure.error),
        }
    }

    fn replace_readings(
        &mut self,
        controls: Controls,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scalars.refresh_from(&controls, window, cx);
        if let Some((_, Ok(Setting::Peq(curve)))) = controls
            .readings
            .iter()
            .find(|(id, _)| *id == CapabilityId::AudioPeq)
        {
            self.equalizer.use_device(curve.clone(), window, cx);
        } else {
            self.equalizer.clear_device();
        }
        self.controls = Some(controls);
        self.needs_read = false;
        self.rebuild_custom_inputs(window, cx);
    }

    fn invalidate_readings(&mut self) {
        self.readback_watch = None;
        self.discard_staged();
        self.controls = None;
        self.needs_read = true;
        self.scalars = ScalarDrafts::default();
        self.custom_inputs.clear();
        self.equalizer.clear_device();
    }

    fn read_error(&mut self, err: CapabilityError) {
        self.invalidate_readings();
        if matches!(
            err,
            CapabilityError::TargetInvalid | CapabilityError::TargetAmbiguous
        ) {
            self.connection_unverified = true;
            self.single_target = false;
        }
        if matches!(
            err,
            CapabilityError::Unconfirmed
                | CapabilityError::CleanupPending
                | CapabilityError::EnumerationFailed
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

    fn permissions_for(&self, _capability: CapabilityId) -> ControlPermissions {
        self.row.direct_permissions.settings
    }

    fn can_apply(&self, capability: CapabilityId) -> bool {
        let permissions = self.permissions_for(capability);
        !self.device_busy()
            && !self.consent_open
            && !self.needs_read
            && !self.recovery.required(&self.row)
            && permissions.read
            && self
                .write_grant(capability)
                .is_some_and(|class| match class {
                    GrantClass::Adjust => permissions.adjust,
                    GrantClass::Onboard => permissions.onboard,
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
        self.staged.remove(desired.capability());
        if !self.transmit(desired, window, cx) {
            self.dispatch_staged(window, cx);
        }
    }

    fn transmit(&mut self, desired: Setting, window: &Window, cx: &mut Context<Self>) -> bool {
        let capability = desired.capability();
        if self.can_apply(capability)
            && let Some(controls) = &self.controls
            && let Some(Ok(expected)) = self.reading(capability)
            && expected != &desired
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
            true
        } else {
            false
        }
    }

    fn stage_change(
        &mut self,
        capability: CapabilityId,
        desired: Option<Setting>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_apply(capability) {
            self.staged.remove(capability);
            if let Some(desired) = desired
                && desired.capability() == capability
                && !matches!(self.reading(capability), Some(Ok(current)) if current == &desired)
            {
                self.staged.put(desired, Instant::now() + EDIT_PAUSE);
            }
            self.schedule_staged(window, cx);
            cx.notify();
        }
    }

    fn cancel_staged_change(
        &mut self,
        capability: CapabilityId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.staged.remove(capability);
        self.schedule_staged(window, cx);
        cx.notify();
    }

    fn stage_eq_change(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.stage_change(
            CapabilityId::AudioPeq,
            self.live_eq_curve(cx).map(Setting::Peq),
            window,
            cx,
        );
    }

    fn schedule_staged(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.edit_timer = None;
        if !self.device_busy()
            && let Some(deadline) = self.staged.deadline()
        {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()));
            self.edit_timer = Some(cx.spawn_in(window, async move |view, cx| {
                timer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    // This callback is completing; later changes can replace
                    // the next timer without canceling the running callback.
                    if let Some(task) = view.edit_timer.take() {
                        task.detach();
                    }
                    view.dispatch_staged(window, cx);
                    cx.notify();
                });
            }));
        }
    }

    fn discard_staged(&mut self) {
        self.edit_timer = None;
        self.staged = StagedEdits::default();
    }

    fn dispatch_staged(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.device_busy() {
            return;
        }
        while let Some(setting) = self.staged.take_ready(Instant::now()) {
            if let Setting::Peq(curve) = &setting
                && self.live_eq_curve(cx).as_ref() != Some(curve)
            {
                continue;
            }
            if self.transmit(setting, window, cx) {
                return;
            }
        }
        self.schedule_staged(window, cx);
    }

    fn confirm(
        &mut self,
        title: String,
        detail: &'static str,
        action: &'static str,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start(&command) || self.consent_open {
            return;
        }
        self.consent_open = true;
        let view = cx.weak_entity();
        let command = std::rc::Rc::new(std::cell::RefCell::new(Some(command)));
        let cancel_focus = cx.focus_handle();
        let did_focus = std::rc::Rc::new(std::cell::Cell::new(false));
        let cancel_view = view.clone();
        let escape_view = view.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let p = Palette::new(cx);
            let viewport = window.viewport_size();
            let dialog_width = (viewport.width - px(32.)).max(px(280.)).min(px(624.));
            let max_body_height = (viewport.height - px(160.)).max(px(120.)).min(px(460.));
            if !did_focus.replace(true) {
                window.focus(&cancel_focus, cx);
            }
            let cancel_view = cancel_view.clone();
            let escape_view = escape_view.clone();
            let confirm_view = view.clone();
            let confirm_cmd = std::rc::Rc::clone(&command);
            dialog
                .width(dialog_width)
                .centered()
                .overlay_closable(false)
                .close_button(false)
                .font(ui_font(cx))
                .text_color(p.ink)
                .title(section_heading("settings-confirm-title", title.clone(), cx))
                .on_cancel(move |_, _, cx| {
                    let _ = escape_view.update(cx, |view, cx| {
                        view.consent_open = false;
                        cx.notify();
                    });
                    true
                })
                .on_ok(|_, _, _| false)
                .child(
                    div()
                        .id("settings-confirm-body")
                        .max_h(max_body_height)
                        .overflow_y_scroll()
                        .pr_1()
                        .child(
                            NoticeBar::new("settings-confirm-warning", NoticeTone::Warning, detail)
                                .alert(true),
                        ),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("settings-confirm-cancel")
                                .accessibility_id("settings-confirm-cancel")
                                .track_focus(&cancel_focus)
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = cancel_view.update(cx, |view, cx| {
                                        view.consent_open = false;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("settings-confirm-accept")
                                .accessibility_id("settings-confirm-accept")
                                .danger()
                                .label(action)
                                .on_click(move |_, window, cx| {
                                    let next = confirm_cmd.borrow_mut().take();
                                    window.close_dialog(cx);
                                    let _ = confirm_view.update(cx, |view, cx| {
                                        view.consent_open = false;
                                        if let Some(cmd) = next {
                                            view.begin(cmd, window, cx);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                )
        });
    }

    fn ask_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if (self.row.direct_available.settings.read || self.row.direct_available.inspect)
            && !self.finishing_settings()
        {
            self.begin(Command::PreviewDirect, window, cx);
        }
    }

    fn confirm_direct(
        &mut self,
        preview: DirectGrantPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.consent_open = true;
        let view = cx.weak_entity();
        let grant = preview.clone();
        direct_consent::open(
            preview,
            move |selected, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.consent_open = false;
                    if let Some(selected) = selected {
                        view.begin(
                            Command::SetDirectPermission {
                                preview: Box::new(grant.clone()),
                                selected,
                            },
                            window,
                            cx,
                        );
                    } else {
                        if view.recovery.required(&view.row) {
                            view.show_recovery_notice();
                        }
                        view.watch_readbacks(window, cx);
                    }
                    cx.notify();
                });
            },
            window,
            cx,
        );
    }

    fn finishing_settings(&self) -> bool {
        self.device_busy() || self.staged.deadline().is_some() || self.consent_open
    }

    fn back(&self, cx: &mut Context<Self>) {
        if self.finishing_settings() || self.preset_status.saving_presets {
            return;
        }
        cx.emit(BackToDevices);
    }

    fn read_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.finishing_settings() && self.can_read() {
            self.dispatch(
                Command::ReadForeground {
                    refresh_target: true,
                },
                Some(LiveOperation::Read),
                window,
                cx,
            );
            if self.row.content_sha256.is_some()
                && self.has_equalizer()
                && !self.equalizer.form_open()
            {
                self.begin(Command::LoadPresets, window, cx);
            }
        }
    }

    fn direct_permission_action(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.row.direct_permissions;
        let operations = text::plugin_permissions(selected);
        let label = if operations.is_empty() {
            "允许操控设备"
        } else {
            "管理权限"
        };
        let description = if operations.is_empty() {
            "尚未授权此插件访问设备。".into()
        } else {
            format!("已允许：{}", operations.join("、"))
        };
        div().id("settings-direct-slot").child(
            Button::new("settings-direct")
                .accessibility_id("settings-direct")
                .aria_description(description.clone())
                .tooltip(description)
                .small()
                .outline()
                .label(label)
                .disabled(self.finishing_settings())
                .on_click(cx.listener(|view, _, window, cx| view.ask_direct(window, cx))),
        )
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
            .rounded(RADIUS_SHARP)
            .bg(palette.well)
            .text_color(palette.muted)
            .child(
                Label::new(self.connection)
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .when(self.connection.is_ascii(), |label| {
                        label.font(mono_font(cx))
                    }),
            )
            .children(self.firmware_readback().map(|(version, _)| {
                div()
                    .id("settings-firmware")
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Label::new("· 固件")
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    )
                    .child(
                        Label::new(version.as_str().to_owned())
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(
                        Label::new(status)
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    ),
            )
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx);
        let full_width = window.viewport_size().width;
        let shell = PageShell::for_viewport(full_width, rail::rail_width(full_width));
        let active = self.tab;
        let mut body = div()
            .id("detail-body")
            .accessibility_id("detail-body")
            .role(Role::TabPanel)
            .aria_label(match active {
                Tab::Adjust => "常规设置",
                Tab::Equalizer => "均衡器",
            })
            .flex()
            .flex_col()
            .gap_4()
            .py_4()
            .w_full();
        body = match active {
            Tab::Adjust => body
                .when(self.has_standard_scalars(), |body| {
                    body.child(self.render_scalars(cx))
                })
                .when(self.shows_quick_eq(), |body| {
                    body.child(self.render_quick_eq(full_width, cx))
                })
                .when(!self.row.custom_settings.is_empty(), |body| {
                    body.child(self.render_custom_settings(cx))
                }),
            Tab::Equalizer => body
                .when(
                    self.row.package_presets_declared && !self.peq_write_available(),
                    |body| {
                        body.child(
                            NoticeBar::new(
                                "eq-preview-only-notice",
                                NoticeTone::Info,
                                "此插件的均衡器预设当前仅供本机预览。",
                            )
                            .alert(false),
                        )
                    },
                )
                .child(self.render_equalizer(full_width, cx)),
        };
        let has_direct_access =
            self.row.direct_available.settings.read || self.row.direct_available.inspect;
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
                    view.back(cx);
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
            .on_action(cx.listener(|view, _: &UndoEq, window, cx| {
                if view.tab == Tab::Equalizer && view.undo_eq(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|view, _: &RedoEq, window, cx| {
                if view.tab == Tab::Equalizer && view.redo_eq(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas_background())
            .text_color(palette.ink)
            .font(ui_font(cx))
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(palette.topbar_background())
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        shell
                            .band()
                            .min_h(px(48.))
                            .py_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                back_button("settings-back", "返回我的设备")
                                    .disabled(
                                        self.finishing_settings()
                                            || self.preset_status.saving_presets,
                                    )
                                    .on_click(cx.listener(|view, _, _, cx| view.back(cx))),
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
                                        Label::new(self.row.name.clone())
                                            .font(display_font(cx))
                                            .text_size(PAGE_TITLE)
                                            .line_height(LH_PAGE_TITLE)
                                            .font_weight(FontWeight::BOLD)
                                            .max_w_full()
                                            .whitespace_normal(),
                                    )
                                    .child(self.connection_summary(cx)),
                            )
                            .when(self.has_live_settings(), |bar| {
                                bar.child(
                                    Button::new("read-device-settings")
                                        .accessibility_id("read-device-settings")
                                        .icon(IconName::RefreshCw)
                                        .label("重新读取")
                                        .accessibility_label("重新读取设备设置")
                                        .tooltip("重新读取设备设置 (F5 / Ctrl+R)")
                                        .disabled(self.finishing_settings() || !self.can_read())
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.read_settings(window, cx);
                                        })),
                                )
                            })
                            .when(self.row.direct_available.inspect, |bar| {
                                bar.child(
                                    Button::new("inspect-device-firmware")
                                        .accessibility_id("inspect-device-firmware")
                                        .label("检查固件")
                                        .disabled(self.finishing_settings() || !self.can_inspect())
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.begin(Command::Inspect, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                shell
                    .band()
                    .min_h(px(44.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        ChoiceGroup::new(
                            "device-tabs",
                            "设备设置页面",
                            [
                                ("tab-adjust", Tab::Adjust, "常规设置"),
                                ("tab-equalizer", Tab::Equalizer, "均衡器"),
                            ]
                            .into_iter()
                            .filter(|(_, tab, _)| match tab {
                                Tab::Adjust => self.has_adjust_tab(),
                                Tab::Equalizer => self.has_equalizer(),
                            })
                            .map(|(id, tab, label)| Choice::new(id, label, tab)),
                            active,
                        )
                        .tabs(
                            palette,
                            cx.listener(|view, &tab, _, cx| {
                                view.tab = tab;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .min_w(px(168.))
                                    .min_h(px(24.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .child({
                                        let pending = [
                                            self.device_status.pending,
                                            self.preset_status.pending,
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .find_map(|(i, p)| p.map(|text| (i, text)));
                                        let saved = [
                                            &self.device_status.notice,
                                            &self.preset_status.notice,
                                        ]
                                        .into_iter()
                                        .filter_map(Option::as_ref)
                                        .find(|n| !n.error && n.detail.is_empty());
                                        if let Some((index, pending)) = pending {
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .child(busy_spinner(
                                                    ("settings-pending-spin", index),
                                                    px(13.),
                                                    palette.muted,
                                                ))
                                                .child(
                                                    Label::new(pending.to_owned())
                                                        .id(("settings-pending", index))
                                                        .text_size(CAPTION)
                                                        .line_height(LH_CAPTION)
                                                        .text_color(palette.muted),
                                                )
                                                .into_any_element()
                                        } else if let Some(saved) = saved {
                                            topbar_success_badge(
                                                "settings-status-saved",
                                                saved.title,
                                                palette,
                                            )
                                        } else {
                                            div().into_any_element()
                                        }
                                    }),
                            )
                            .when(has_direct_access, |bar| {
                                bar.child(self.direct_permission_action(cx))
                            }),
                    ),
            )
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
                    let notice = status
                        .notice
                        .as_ref()
                        .filter(|n| n.error || !n.detail.is_empty())?;
                    Some(
                        shell.band().pt_2().flex_shrink_0().child(
                            notice.render(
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
                        ),
                    )
                }),
            )
            .child(shell.scroll(
                match active {
                    Tab::Adjust => "device-adjust-scroll",
                    Tab::Equalizer => "device-eq-scroll",
                },
                body,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApplyResult, CapabilityError, CapabilityId, Command, Duration, Instant, LiveFailure,
        LiveOutcome, OperationStatus, ReadFailure, ReadRecovery, Setting, StagedEdits, Update,
        WriteReadback, apply_failure,
    };
    use crate::panel::smoke::model;
    use rigpanel_platform::{
        ControlPermissions, Controls, DeviceCategory, DirectSetting, PowerSource,
    };

    #[test]
    fn live_summary_distinguishes_unconfirmed_write_from_mismatched_readback() {
        let apply = |result| {
            Update::Applied {
                setting: Setting::DeviceVolume(21),
                write: WriteReadback::without_snapshot(result),
            }
            .live_result()
        };
        assert_eq!(
            apply(Ok(ApplyResult::Unconfirmed)),
            Some(LiveOutcome::Failed(LiveFailure::Unconfirmed))
        );
        assert_eq!(
            apply(Err(CapabilityError::ReadbackMismatch)),
            Some(LiveOutcome::Failed(LiveFailure::Capability(
                CapabilityError::ReadbackMismatch
            )))
        );
    }

    #[test]
    fn live_summary_reports_permission_denied_even_with_successful_read_response() {
        let controls = Controls::fixture(vec![Setting::DeviceVolume(21)], None);
        assert_eq!(
            Update::read(Ok(controls)).live_result(),
            Some(LiveOutcome::Failed(LiveFailure::Capability(
                CapabilityError::PermissionDenied
            )))
        );
    }

    #[test]
    fn settings_visibility_and_read_authority_follow_direct_permissions() {
        let peq = CapabilityId::AudioPeq;
        let mut row = model(
            "fixture.external-direct",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            true,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.direct_available.settings = ControlPermissions {
            read: true,
            adjust: false,
            onboard: true,
        };
        row.direct_settings = vec![DirectSetting {
            capability: peq,
            write: Some(rigpanel_platform::GrantClass::Onboard),
        }];

        assert!(super::has_live_settings(&row));
        assert!(!super::can_read_settings(&row));

        row.direct_permissions.settings.read = true;
        assert!(super::can_read_settings(&row));
    }

    #[test]
    fn direct_hid_failure_requires_manual_direct_read_recovery_and_rejects_unconfirmed_or_unauthorized_reads()
     {
        let peq = CapabilityId::AudioPeq;
        let mut row = model(
            "fixture.direct-recovery",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.direct_available.settings.read = true;
        row.direct_permissions.settings.read = true;
        row.direct_settings = vec![DirectSetting {
            capability: peq,
            write: Some(rigpanel_platform::GrantClass::Onboard),
        }];

        let failure = Update::Read {
            result: Box::new(Err(ReadFailure::dispatched(CapabilityError::Unconfirmed))),
            fresh: Some(Ok(Box::new(row.clone()))),
        };
        let recovery = ReadRecovery::default();
        recovery.observe(&row, &failure, true);
        assert!(recovery.required(&row));

        let curve = Setting::Peq(rigpanel_platform::EqCurve {
            bands: [rigpanel_platform::EqBand {
                frequency_hz: 1000,
                gain_cdb: 0,
                q_centi: 100,
            }; 10],
            preamp_db: 0,
        });
        let read = |authorized: bool, known: bool| {
            let mut perms = row.direct_permissions.settings;
            perms.read = authorized;
            let mut controls =
                Controls::fixture(vec![curve.clone()], None).with_fixture_direct(perms, &[peq]);
            controls.readings[0] = if known {
                (peq, Ok(curve.clone()))
            } else {
                (peq, Err(CapabilityError::InvalidResponse))
            };
            Update::Read {
                result: Box::new(Ok(controls)),
                fresh: Some(Ok(Box::new(row.clone()))),
            }
        };

        recovery.observe(&row, &read(true, true), false);
        assert!(recovery.required(&row));
        recovery.observe(&row, &read(false, true), true);
        assert!(recovery.required(&row));
        recovery.observe(&row, &read(true, false), true);
        assert!(recovery.required(&row));

        recovery.observe(&row, &read(true, true), true);
        assert!(!recovery.required(&row));
    }

    #[test]
    fn direct_cleanup_pending_requires_manual_direct_read_recovery() {
        let mut row = model(
            "fixture.direct-cleanup",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        row.content_sha256 = Some("b".repeat(64));
        row.direct_available.settings.read = true;
        row.direct_permissions.settings.read = true;
        row.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioDeviceVolume,
            write: Some(rigpanel_platform::GrantClass::Adjust),
        }];
        let recovery = ReadRecovery::default();
        let failed = Update::read(Err(ReadFailure::dispatched(
            CapabilityError::CleanupPending,
        )));
        recovery.observe(&row, &failed, false);
        assert!(recovery.required(&row));

        let passive_read =
            Update::read(Ok(Controls::fixture(vec![Setting::DeviceVolume(21)], None)
                .with_fixture_direct(
                    row.direct_permissions.settings,
                    &[CapabilityId::AudioDeviceVolume],
                )));
        recovery.observe(&row, &passive_read, false);
        assert!(recovery.required(&row));

        let manual_read =
            Update::read(Ok(Controls::fixture(vec![Setting::DeviceVolume(21)], None)
                .with_fixture_direct(
                    row.direct_permissions.settings,
                    &[CapabilityId::AudioDeviceVolume],
                )));
        recovery.observe(&row, &manual_read, true);
        assert!(!recovery.required(&row));
    }

    #[test]
    fn consecutive_edits_submit_only_the_last_value_without_delaying_other_settings() {
        let mut edits = StagedEdits::default();
        let now = Instant::now();
        let first = now + Duration::from_millis(250);
        let last = now + Duration::from_millis(400);
        edits.put(Setting::DeviceVolume(21), first);
        edits.put(Setting::MicGain(3), first);
        edits.put(Setting::DeviceVolume(25), last);

        assert!(edits.contains(CapabilityId::AudioDeviceVolume));
        assert_eq!(edits.deadline(), Some(first));
        assert_eq!(edits.take_ready(now), None);
        assert_eq!(edits.take_ready(first), Some(Setting::MicGain(3)));
        assert_eq!(edits.take_ready(first), None);
        assert_eq!(edits.take_ready(last), Some(Setting::DeviceVolume(25)));
        assert_eq!(edits.deadline(), None);
    }

    #[test]
    fn an_interrupted_edit_can_cancel_a_staged_value() {
        let mut edits = StagedEdits::default();
        let now = Instant::now();
        edits.put(Setting::DeviceVolume(21), now);
        edits.remove(CapabilityId::AudioDeviceVolume);
        assert!(!edits.contains(CapabilityId::AudioDeviceVolume));
        assert_eq!(edits.take_ready(now), None);
    }

    #[test]
    fn invalid_or_unconfirmed_apply_requires_new_readings() {
        use CapabilityError::*;
        for result in [
            Ok(ApplyResult::Unconfirmed),
            Err(CleanupPending),
            Err(TargetInvalid),
            Err(TargetAmbiguous),
            Err(PermissionDenied),
            Err(GrantUnavailable),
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
    fn external_change_points_to_rereading() {
        let failure = apply_failure(Err(CapabilityError::ExternalChange)).unwrap();
        assert!(failure.invalidates_readings);
        assert!(failure.notice.detail.contains("读取设备设置"));
    }

    #[test]
    fn explicit_apply_errors_report_why_the_device_could_not_be_updated() {
        use CapabilityError::*;
        for error in [
            InvalidDescriptor,
            ConstraintViolation,
            UnsupportedFirmware,
            UnsafeWrite,
            Busy,
            UnsupportedCapability,
            UnsupportedOperation,
            ReadbackMismatch,
            EnumerationFailed,
            InvalidResponse,
            ResponseTooLarge,
            UnsupportedPlatform,
            WorkerFailed,
            WorkerIo,
            WorkerExited,
            TimedOut,
            SettingsStorage,
            InvalidPreset,
            DuplicatePreset,
            PresetNotFound,
        ] {
            let failure = apply_failure(Err(error)).unwrap();
            assert!(!failure.invalidates_readings, "{error:?}");
            assert!(!failure.notice.detail.is_empty(), "{error:?}");
        }
    }

    #[test]
    fn device_and_preset_work_do_not_block_one_another() {
        let read_cmd = || Command::ReadForeground {
            refresh_target: false,
        };
        let mut device = OperationStatus {
            pending: Some(read_cmd().pending()),
            ..Default::default()
        };
        let mut presets = OperationStatus::default();
        assert!(!read_cmd().can_start(&device, &presets));
        assert!(Command::LoadPresets.can_start(&device, &presets));

        let delete_cmd = Command::DeletePreset { name: "x".into() };
        presets.pending = Some(Command::LoadPresets.pending());
        assert!(!delete_cmd.can_start(&device, &presets));
        assert!(!Command::LoadPresets.can_start(&device, &presets));
        assert!(!read_cmd().can_start(&device, &presets));

        device.pending = None;
        assert!(read_cmd().can_start(&device, &presets));
        assert!(!Command::LoadPresets.can_start(&device, &presets));
    }

    #[test]
    fn external_peq_entry_routes_peq_only_to_equalizer_and_mixed_packages_to_quick_eq() {
        use super::{
            Tab, initial_tab, row_has_adjust_tab, row_has_equalizer, row_has_standard_scalars,
            row_shows_quick_eq,
        };
        use rigpanel_platform::{ExternalSetting, GrantClass};

        let make_external = |id: &str| {
            let mut row = model(
                id,
                "Synthetic",
                DeviceCategory::DacAmp,
                PowerSource::WiredOnly,
                0,
                false,
            );
            row.content_sha256 = Some("a".repeat(64));
            row.eq_sample_rate_hz = None;
            row.declared_capabilities.clear();
            row.direct_settings.clear();
            row.custom_settings.clear();
            row
        };

        // 1. PEQ-only package (even disconnected and without bundled eq_presets) opens directly on Equalizer.
        let mut peq_only = make_external("fixture.peq-only");
        peq_only.declared_capabilities = vec![CapabilityId::AudioPeq];
        peq_only.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioPeq,
            write: Some(GrantClass::Onboard),
        }];
        peq_only.direct_available.settings.read = true;
        peq_only.direct_available.settings.onboard = true;
        assert!(peq_only.settings_available());
        assert!(!row_has_adjust_tab(&peq_only));
        assert!(row_has_equalizer(&peq_only));
        assert!(!row_shows_quick_eq(&peq_only));
        assert_eq!(initial_tab(&peq_only), Tab::Equalizer);

        // Even without direct_available (e.g. policy guard or offline metadata-only row), PEQ still opens settings.
        let mut peq_offline_no_direct = make_external("fixture.peq-metadata");
        peq_offline_no_direct.declared_capabilities = vec![CapabilityId::AudioPeq];
        assert!(peq_offline_no_direct.settings_available());
        assert_eq!(initial_tab(&peq_offline_no_direct), Tab::Equalizer);

        // 2. Standard scalar + PEQ opens on Adjust with Quick EQ.
        let mut scalar_and_peq = make_external("fixture.scalar-peq");
        scalar_and_peq.declared_capabilities =
            vec![CapabilityId::AudioDeviceVolume, CapabilityId::AudioPeq];
        scalar_and_peq.direct_settings = vec![
            DirectSetting {
                capability: CapabilityId::AudioDeviceVolume,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            },
        ];
        assert!(scalar_and_peq.settings_available());
        assert!(row_has_standard_scalars(&scalar_and_peq));
        assert!(row_has_adjust_tab(&scalar_and_peq));
        assert!(row_has_equalizer(&scalar_and_peq));
        assert!(row_shows_quick_eq(&scalar_and_peq));
        assert_eq!(initial_tab(&scalar_and_peq), Tab::Adjust);

        // 3. Plugin-specific settings ONLY + PEQ opens on Adjust AND exposes Quick EQ.
        let mut custom_and_peq = make_external("fixture.custom-peq");
        custom_and_peq.declared_capabilities = vec![CapabilityId::AudioPeq];
        custom_and_peq.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioPeq,
            write: Some(GrantClass::Onboard),
        }];
        custom_and_peq.custom_settings = vec![
            serde_json::from_str::<ExternalSetting>(
                r#"{"id":"mode","label":"模式","group":"常规","type":"bool","access":"read","readback":"exact"}"#,
            )
            .unwrap(),
        ];
        assert!(custom_and_peq.settings_available());
        assert!(!row_has_standard_scalars(&custom_and_peq));
        assert!(row_has_adjust_tab(&custom_and_peq));
        assert!(row_has_equalizer(&custom_and_peq));
        assert!(row_shows_quick_eq(&custom_and_peq));
        assert_eq!(initial_tab(&custom_and_peq), Tab::Adjust);

        // 4. Non-PEQ external package disables equalizer and Quick EQ.
        let mut no_peq = make_external("fixture.no-peq");
        no_peq.declared_capabilities = vec![CapabilityId::AudioDeviceVolume];
        no_peq.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioDeviceVolume,
            write: Some(GrantClass::Adjust),
        }];
        assert!(!row_has_equalizer(&no_peq));
        assert!(!row_shows_quick_eq(&no_peq));
        assert_eq!(initial_tab(&no_peq), Tab::Adjust);
    }

    #[test]
    fn battery_only_direct_package_disables_foreground_settings_reads() {
        let mut row = model(
            "example.battery-only",
            "Battery Only Mouse",
            DeviceCategory::Mouse,
            PowerSource::Battery,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.direct_available.settings.read = true;
        row.direct_available.background_battery = true;

        // Before and after granting read + background_battery, no foreground settings read applies.
        assert!(!super::has_live_settings(&row));
        assert!(!super::can_read_settings(&row));
        assert!(row.settings_available());

        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        assert!(!super::has_live_settings(&row));
        assert!(!super::can_read_settings(&row));

        // Adding a readable direct setting enables foreground reading and the reread button.
        row.direct_settings.push(DirectSetting {
            capability: CapabilityId::AudioDeviceVolume,
            write: None,
        });
        assert!(super::has_live_settings(&row));
        assert!(super::can_read_settings(&row));
    }
}
