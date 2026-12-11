use gpui_kit::{
    component::{Disableable, Icon, IconName, Sizable, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, CustomSettingKey,
    CustomValue, EqCurve, EqPreset, GrantClass, ModelRow, Operation, SessionBinding, Setting,
    SettingsReadError, TrustPath,
    plugin_management::{self as plugins, DirectGrantPreview, ManagementError, PluginPermissions},
};
use rigpanel_presentation as text;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::theme::{BODY, CAPTION, PAGE_TITLE, Palette, RADIUS_MD, RADIUS_XS, mono_font, ui_font};

use super::{
    Notice,
    cards::{CardTelemetry, connection_label},
    debug_output::{DebugOutput, LiveFailure, LiveOperation, LiveOutcome},
    direct_consent, finish_live_debug, plugin_confirmation,
    readbacks::{FirmwareReadback, ReadEvidence, Scope},
    selection::{Choice, ChoiceGroup},
    shell::{PageShell, back_button},
    start_live_debug,
};
use crate::theme::controls::Button;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Adjust,
    Equalizer,
}

pub(super) struct BackToDevices;

pub(super) enum ControlReadPermissionChanged {
    Verified { read_confirmed: bool },
    Direct { current: Option<Box<ModelRow>> },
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
    // A fresh, authorized read may use a different route after a grant changes.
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
                    path: Some(TrustPath::DirectHid),
                    error,
                }) if unclear(*error) => {
                    for setting in &read_row.direct_settings {
                        if read_row.setting_trust_path(setting.capability) == TrustPath::DirectHid {
                            require(RecoveryRequirement::Standard(setting.capability));
                        }
                    }
                    for setting in &read_row.custom_settings {
                        require(RecoveryRequirement::Custom(CustomSettingKey {
                            plugin_id: read_row.plugin_id.clone(),
                            id: setting.id.clone(),
                        }));
                    }
                }
                Err(ReadFailure {
                    path: Some(TrustPath::Verified),
                    error,
                }) if unclear(*error) => {
                    for &capability in &read_row.verified_settings {
                        require(RecoveryRequirement::Standard(capability));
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
                let path = row.setting_trust_path(*capability);
                let authorized = match path {
                    TrustPath::Verified => {
                        row.verified_settings.contains(capability)
                            && row.control_permissions.read
                            && controls.permissions.read
                    }
                    TrustPath::DirectHid => {
                        row.direct_permissions.settings.read && controls.direct_permissions.read
                    }
                };
                authorized
                    && controls.binding.trust_path(*capability) == path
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
    /// Legacy/Verified settings. The immediate read after a Verified grant
    /// stays on its existing trust path.
    Read,
    ReadForeground {
        refresh_target: bool,
    },
    Inspect,
    SetControlPermission {
        allow: bool,
    },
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
            Self::Read
            | Self::ReadForeground { .. }
            | Self::Inspect
            | Self::SetControlPermission { .. }
            | Self::PreviewDirect
            | Self::SetDirectPermission { .. }
            | Self::Apply { .. }
            | Self::ApplyCustom { .. } => Channel::Device,
            Self::LoadPresets
            | Self::RefreshPresets
            | Self::SavePreset { .. }
            | Self::DeletePreset { .. } => Channel::Presets,
        }
    }

    fn pending(&self) -> &'static str {
        match self {
            Self::Read | Self::ReadForeground { .. } => "正在读取设备设置…",
            Self::Inspect => "正在检查固件…",
            Self::SetControlPermission { allow: true } => "正在授权设备…",
            Self::SetControlPermission { allow: false } => "正在撤销设备控制权限…",
            Self::PreviewDirect => "正在核对直通授权范围…",
            Self::SetDirectPermission { .. } => "正在更新社区直通权限…",
            Self::Apply { .. } | Self::ApplyCustom { .. } => "正在同步设备…",
            Self::LoadPresets => "正在读取本地预设…",
            Self::RefreshPresets => "正在获取官方预设…",
            Self::SavePreset { .. } => "正在保存自定义预设…",
            Self::DeletePreset { .. } => "正在删除自定义预设…",
        }
    }

    fn execute(self, row: &ModelRow) -> Update {
        use rigpanel_platform as platform;
        let id = &row.plugin_id;
        let expected_sha256 = row.content_sha256.as_deref();
        match self {
            Self::Read => readbacks::read_device(row, false, true),
            Self::ReadForeground { refresh_target } => {
                readbacks::read_device(row, refresh_target, false)
            }
            Self::Inspect => readbacks::fixed_inspection(row),
            Self::SetControlPermission { allow } => Update::Permission {
                allow,
                result: platform::set_device_control_permission(id, expected_sha256, allow),
            },
            Self::PreviewDirect => Update::DirectPreview(
                expected_sha256
                    .ok_or(ManagementError::PluginUnavailable)
                    .and_then(|hash| plugins::preview_direct_grant(id, hash))
                    .map(Box::new),
            ),
            Self::SetDirectPermission { preview, selected } => {
                let result = plugins::set_direct_permissions(&preview, selected);
                Update::DirectPermission {
                    result,
                    current: refresh_device(id).map(Box::new),
                }
            }
            Self::Apply {
                binding,
                expected,
                desired,
            } => {
                let path = binding.trust_path(desired.capability());
                let result = platform::apply_setting(&binding, expected, desired.clone());
                Update::Applied {
                    setting: desired,
                    path,
                    write: WriteReadback::observe(row, path, result),
                }
            }
            Self::ApplyCustom {
                binding,
                key,
                expected,
                desired,
            } => Update::CustomApplied {
                write: WriteReadback::observe(
                    row,
                    TrustPath::DirectHid,
                    platform::apply_custom_setting(&binding, &key, &expected, desired.clone()),
                ),
                key,
                value: desired,
            },
            Self::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: load_presets_for_row(row),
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
                result: if let Some(hash) = expected_sha256 {
                    platform::save_plugin_user_preset(
                        id,
                        hash,
                        replacing.as_deref(),
                        &name,
                        &description,
                        curve,
                    )
                } else {
                    platform::save_user_preset(id, replacing.as_deref(), &name, &description, curve)
                }
                .and_then(|_| load_presets_for_row(row)),
                changed: PresetChange::Save(name),
            },
            Self::DeletePreset { name } => Update::Presets {
                result: if let Some(hash) = expected_sha256 {
                    platform::delete_plugin_user_preset(id, hash, &name)
                } else {
                    platform::delete_user_preset(id, &name)
                }
                .and_then(|_| load_presets_for_row(row)),
                changed: PresetChange::Delete(name),
            },
        }
    }
}

fn load_presets_for_row(row: &ModelRow) -> Result<Vec<EqPreset>, CapabilityError> {
    if let Some(hash) = row.content_sha256.as_deref() {
        rigpanel_platform::load_plugin_presets(&row.plugin_id, hash)
    } else {
        rigpanel_platform::load_presets(&row.plugin_id)
    }
}

fn row_has_standard_scalars(row: &ModelRow) -> bool {
    row.controls_available
        || row
            .direct_settings
            .iter()
            .any(|setting| setting.capability != CapabilityId::AudioPeq)
}

fn row_has_adjust_tab(row: &ModelRow) -> bool {
    row_has_standard_scalars(row) || !row.custom_settings.is_empty()
}

fn row_has_equalizer(row: &ModelRow) -> bool {
    if row.content_sha256.is_none() {
        row.eq_sample_rate_hz.is_some()
    } else {
        row.package_presets_declared || row.declared_capabilities.contains(&CapabilityId::AudioPeq)
    }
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

fn refresh_device(plugin_id: &str) -> Result<ModelRow, CapabilityError> {
    let snapshot = rigpanel_platform::refresh().map_err(|error| match error {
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
    Refresh,
    Save(String),
    Delete(String),
}

#[derive(Clone, Copy)]
struct ReadFailure {
    path: Option<TrustPath>,
    error: CapabilityError,
}

impl From<SettingsReadError> for ReadFailure {
    fn from(err: SettingsReadError) -> Self {
        Self {
            path: Some(err.path),
            error: err.error,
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
    Permission {
        allow: bool,
        result: Result<(), CapabilityError>,
    },
    DirectPreview(Result<Box<DirectGrantPreview>, ManagementError>),
    DirectPermission {
        result: Result<(), ManagementError>,
        current: Result<Box<ModelRow>, CapabilityError>,
    },
    Applied {
        setting: Setting,
        path: TrustPath,
        write: WriteReadback,
    },
    CustomApplied {
        key: CustomSettingKey,
        value: CustomValue,
        write: WriteReadback,
    },
    Presets {
        changed: PresetChange,
        result: Result<Vec<EqPreset>, CapabilityError>,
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
                    path: Some(_),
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
                    Ok(controls)
                        if !controls.permissions.read && !controls.direct_permissions.read =>
                    {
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
        row: &ModelRow,
        path: TrustPath,
        result: Result<ApplyResult, CapabilityError>,
    ) -> Self {
        if row.content_sha256.is_none() {
            return Self::without_snapshot(result);
        }
        let current = refresh_device(&row.plugin_id).map(Box::new);
        let stale = match result {
            Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
                readbacks::check_write_readback(row, current.as_deref().map_err(|&e| e), path).err()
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
    row.control_permissions.read || can_read_direct_settings(row)
}

fn has_live_settings(row: &ModelRow) -> bool {
    row.controls_available
        || (row.direct_available.settings.read && has_readable_direct_settings(row))
}

fn setting_path(
    row: &ModelRow,
    controls: Option<&Controls>,
    capability: CapabilityId,
) -> TrustPath {
    if let Some(controls) = controls
        && controls.readings.iter().any(|(id, _)| *id == capability)
    {
        controls.binding.trust_path(capability)
    } else {
        row.setting_trust_path(capability)
    }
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
    #[cfg(test)]
    fixture: Option<smoke::Fixture>,
}

impl EventEmitter<BackToDevices> for SettingsPanel {}
impl EventEmitter<ControlReadPermissionChanged> for SettingsPanel {}
impl EventEmitter<TargetStateUnknown> for SettingsPanel {}

impl SettingsPanel {
    pub(super) fn new(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        prompt_on_entry: bool,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::initial_view(device, firmware, debug_output, recovery, cx);
        view.activate(prompt_on_entry, window, cx);
        view
    }

    fn initial_view(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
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
            equalizer: EqualizerEditor::new(
                device.content_sha256.is_some(),
                device.package_presets_declared,
            ),
            debug_output,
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
        } else if prompt_on_entry && self.single_target {
            cx.defer_in(window, |view, window, cx| {
                if view.row.direct_available.settings.read {
                    view.ask_direct(window, cx);
                } else {
                    view.ask_control(window, cx);
                }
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
            && ReadEvidence::capture(&self.row, Scope::Inspect(TrustPath::DirectHid)).is_some()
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

    fn has_control_permission(&self) -> bool {
        self.row
            .control_permissions
            .covers(self.row.adjust_available, self.row.onboard_available)
    }

    pub(super) fn card_telemetry(&self) -> CardTelemetry {
        if let Some(controls) = &self.controls
            && !self.needs_read
            && !self.recovery.required(&self.row)
        {
            CardTelemetry::from_controls(&self.row, controls, &self.equalizer.presets)
        } else {
            CardTelemetry::default()
        }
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
            Command::Read
                | Command::ReadForeground { .. }
                | Command::SetControlPermission { .. }
                | Command::SetDirectPermission { .. }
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
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return fixture.execute(command, &row);
            }
            command.execute(&row)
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
                    self.reconcile_readbacks(current.map(|row| *row), window, cx);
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
                self.reconcile_readbacks(current.map(|row| *row), window, cx);
                self.inspected_firmware = None;
                match result {
                    Ok(reading) => self.inspected_firmware = Some(reading),
                    Err(err) => self.error("未能检查固件", err),
                }
            }
            Update::Permission { allow, result } => match result {
                Ok(()) if allow => {
                    self.row.control_permissions = ControlPermissions {
                        read: true,
                        adjust: self.row.adjust_available,
                        onboard: self.row.onboard_available,
                    };
                    cx.emit(ControlReadPermissionChanged::Verified {
                        read_confirmed: true,
                    });
                    if self.recovery.required(&self.row) {
                        self.show_recovery_notice();
                    } else if self.can_read_direct_settings() {
                        self.invalidate_path(TrustPath::Verified, window, cx);
                        self.device_status.notice = Some(Notice::info(
                            "已允许访问已核验设置",
                            "重新读取可更新本页的设备值。".into(),
                        ));
                    } else {
                        self.begin(Command::Read, window, cx);
                    }
                }
                Ok(()) => {
                    self.row.control_permissions = ControlPermissions::default();
                    self.invalidate_path(TrustPath::Verified, window, cx);
                    self.device_status.notice =
                        Some(Notice::info("已撤销设备控制权限", String::new()));
                    cx.emit(ControlReadPermissionChanged::Verified {
                        read_confirmed: false,
                    });
                }
                Err(err) if allow => self.error("未能授权设备", err),
                Err(err) => {
                    // A storage error can occur during cleanup after the deny
                    // record is already in place. Don't use an old snapshot.
                    self.row.control_permissions = ControlPermissions::default();
                    self.invalidate_path(TrustPath::Verified, window, cx);
                    self.error("未能确认已撤销控制权限", err);
                    cx.emit(ControlReadPermissionChanged::Verified {
                        read_confirmed: false,
                    });
                }
            },
            Update::DirectPreview(result) => match result {
                Ok(preview) => self.confirm_direct(*preview, window, cx),
                Err(err) => {
                    self.device_status.notice =
                        Some(Notice::error("未能核对直通授权", err.to_string()));
                }
            },
            Update::DirectPermission { result, current } => {
                let refreshed = current.as_ref().ok().cloned();
                self.reconcile_readbacks(current.map(|row| *row), window, cx);
                cx.emit(ControlReadPermissionChanged::Direct { current: refreshed });
                match result {
                    Ok(()) => {
                        self.device_status.notice = Some(Notice::info(
                            "社区直通权限已更新",
                            if self.can_read_direct_settings() {
                                "重新读取可更新直通设置的设备值。".into()
                            } else {
                                String::new()
                            },
                        ));
                    }
                    Err(err) => {
                        self.device_status.notice =
                            Some(Notice::error("未能更新社区直通权限", err.to_string()));
                    }
                }
                if !self.row.custom_settings.is_empty() {
                    self.focus.focus(window, cx);
                }
            }
            Update::Applied {
                setting,
                path,
                write,
            } => {
                if let Some(result) = self.receive_write_readback(write, path, window, cx) {
                    self.receive_write(setting, path, result, window, cx);
                }
            }
            Update::CustomApplied { key, value, write } => {
                self.pending_custom = None;
                if let Some(result) =
                    self.receive_write_readback(write, TrustPath::DirectHid, window, cx)
                {
                    self.receive_custom_write(key, value, result, window, cx);
                }
            }
            Update::Presets { changed, result } => {
                let first_load = matches!(changed, PresetChange::Load);
                match result {
                    Ok(presets) => {
                        self.equalizer.load_presets(presets);
                        self.preset_status.notice = match changed {
                            PresetChange::Load | PresetChange::Refresh => None,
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
                    }
                    Err(err) => {
                        let title = match changed {
                            PresetChange::Load if self.row.package_presets_declared => {
                                "未能读取插件附带的预设"
                            }
                            PresetChange::Load => "未能读取本地预设",
                            PresetChange::Refresh => "未能获取官方预设",
                            PresetChange::Save(_) => "未能保存自定义预设",
                            PresetChange::Delete(_) => "未能删除自定义预设",
                        };
                        self.preset_error(title, err);
                    }
                }
                if first_load && self.row.content_sha256.is_none() {
                    self.begin(Command::RefreshPresets, window, cx);
                }
            }
        }
    }

    fn receive_write_readback(
        &mut self,
        write: WriteReadback,
        path: TrustPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Result<ApplyResult, CapabilityError>> {
        let has_current_permissions = matches!(&write.current, Some(Ok(_)));
        if let Some(current) = write.current {
            self.reconcile_readbacks(current.map(|row| *row), window, cx);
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
                readbacks::discard_write_authority(controls, path);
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
        path: TrustPath,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(failure) = apply_failure(result) {
            self.handle_write_failure(failure, path, result, window, cx);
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
        path: TrustPath,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discard_staged();
        if result == Err(CapabilityError::PermissionDenied) {
            match path {
                TrustPath::Verified => self.row.control_permissions = ControlPermissions::default(),
                TrustPath::DirectHid => {
                    self.row.direct_permissions.settings = ControlPermissions::default()
                }
            }
            self.invalidate_path(path, window, cx);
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
            Ok(controls) if controls.permissions.read || controls.direct_permissions.read => {
                self.row.control_permissions = controls.permissions;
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
                self.row.control_permissions = controls.permissions;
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

    fn invalidate_path(&mut self, path: TrustPath, window: &mut Window, cx: &mut Context<Self>) {
        self.discard_staged();
        let Some(mut controls) = self.controls.take() else {
            return;
        };
        readbacks::discard_route(&mut controls, path);
        if controls.readings.is_empty() && controls.custom_readings.is_empty() {
            self.invalidate_readings();
        } else {
            self.replace_readings(controls, window, cx);
        }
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

    fn path_for(&self, capability: CapabilityId) -> TrustPath {
        setting_path(&self.row, self.controls.as_ref(), capability)
    }

    fn permissions_for(&self, capability: CapabilityId) -> ControlPermissions {
        match self.path_for(capability) {
            TrustPath::Verified => self.row.control_permissions,
            TrustPath::DirectHid => self.row.direct_permissions.settings,
        }
    }

    fn trust_label(&self, capability: CapabilityId) -> Option<&'static str> {
        self.row.content_sha256.as_ref()?;
        Some(match self.path_for(capability) {
            TrustPath::Verified => "已核验协议",
            TrustPath::DirectHid => "社区直通",
        })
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

    fn ask_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row.controls_available
            || self.has_control_permission()
            || !self.single_target
            || self.device_busy()
            || self.consent_open
        {
            return;
        }
        let scope = if self.row.onboard_available {
            "允许读取和调节此型号的设置，包括将均衡器设置保存到设备。修改后会自动应用。"
        } else if self.row.adjust_available {
            "允许读取和调节此型号的设置。修改后会自动应用。"
        } else {
            "允许读取此型号的设备设置。"
        };
        let mut detail = format!("{}\n\n{scope}", self.row.name);
        if let Some(hash) = &self.row.content_sha256 {
            detail.push_str("\n\n");
            detail.push_str(&plugin_confirmation(
                &self.row.plugin_id,
                hash,
                &self.row.declared_capabilities,
            ));
        }
        self.consent_open = true;
        let response = window.prompt(
            PromptLevel::Warning,
            "允许操控设备？",
            Some(&detail),
            &[PromptButton::cancel("取消"), PromptButton::new("允许")],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let allowed = response.await == Ok(1);
            let _ = view.update_in(cx, |view, window, cx| {
                view.consent_open = false;
                if allowed {
                    view.begin(Command::SetControlPermission { allow: true }, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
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
        }
    }

    fn permission_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let detail = if !self.connected {
            "设备离线"
        } else if !self.single_target {
            "未能确认唯一设备"
        } else if self.row.control_permissions.read {
            if self.row.content_sha256.is_some() {
                "已核验设置的权限不完整"
            } else {
                "尚未允许完整操控"
            }
        } else if self.row.content_sha256.is_some() {
            "尚未授权已核验设置"
        } else {
            "尚未授权设备"
        };
        let palette = Palette::new(cx);
        div()
            .id("settings-control-permission")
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
                            .text_size(BODY)
                            .text_color(palette.ink)
                            .whitespace_normal(),
                    ),
            )
            .when(self.single_target, |banner| {
                banner.child(
                    Button::new("allow-device-control")
                        .small()
                        .primary()
                        .label(if self.row.content_sha256.is_some() {
                            "授权已核验设置"
                        } else {
                            "允许操控设备"
                        })
                        .disabled(self.finishing_settings())
                        .on_click(cx.listener(|view, _, window, cx| view.ask_control(window, cx))),
                )
            })
    }

    fn direct_permission_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
        let selected = self.row.direct_permissions;
        let operations = text::plugin_permissions(selected);
        let action = if operations.is_empty() {
            "授权社区直通"
        } else {
            "管理社区直通权限"
        };
        div()
            .id("settings-direct-access")
            .bg(p.raised)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(150.))
                    .gap_1()
                    .child(
                        Label::new("社区直通")
                            .text_size(BODY)
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(
                        Label::new(if operations.is_empty() {
                            "尚未授权此插件通过社区直通访问设备。".into()
                        } else {
                            format!("已允许：{}", operations.join("、"))
                        })
                        .text_size(CAPTION)
                        .text_color(p.muted)
                        .whitespace_normal(),
                    ),
            )
            .child(
                Button::new("settings-direct")
                    .accessibility_id("settings-direct")
                    .small()
                    .label(action)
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
            .children(self.firmware_readback().map(|(version, _)| {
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
        let shell = PageShell::for_width(window.viewport_size().width);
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
        if self.row.direct_available.settings.read || self.row.direct_available.inspect {
            body = body.child(self.direct_permission_hint(cx));
        }
        body = match active {
            Tab::Adjust => {
                if self.row.controls_available && !self.has_control_permission() {
                    body = body.child(self.permission_hint(cx));
                }
                body.when(self.has_standard_scalars(), |body| {
                    body.child(self.render_scalars(cx))
                })
                .when(self.shows_quick_eq(), |body| {
                    body.child(self.render_quick_eq(window.viewport_size().width, cx))
                })
                .when(!self.row.custom_settings.is_empty(), |body| {
                    body.child(self.render_custom_settings(cx))
                })
            }
            Tab::Equalizer => body
                .when(
                    self.row.controls_available && !self.has_control_permission(),
                    |body| body.child(self.permission_hint(cx)),
                )
                .when(
                    self.row.package_presets_declared && !self.peq_write_available(),
                    |body| {
                        body.child(
                            Label::new("此插件的均衡器预设当前仅供本机预览。")
                                .text_size(CAPTION)
                                .text_color(palette.muted),
                        )
                    },
                )
                .child(self.render_equalizer(window.viewport_size().width, cx)),
        };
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
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas)
            .text_color(palette.ink)
            .font(ui_font(cx))
            .child(
                shell
                    .band()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .flex_shrink_0()
                    .gap_3()
                    .py_4()
                    .child(
                        back_button("settings-back", "返回我的设备")
                            .disabled(
                                self.finishing_settings() || self.preset_status.saving_presets,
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
                                    .text_size(PAGE_TITLE)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .max_w_full()
                                    .whitespace_normal(),
                            )
                            .child(self.connection_summary(cx)),
                    )
                    .when(self.has_live_settings(), |bar| {
                        bar.child(
                            Button::new("read-device-settings")
                                .icon(IconName::RefreshCw)
                                .label("重新读取")
                                .accessibility_label("重新读取设备设置")
                                .tooltip("重新读取设备设置（F5 / Ctrl+R）")
                                .disabled(self.finishing_settings() || !self.can_read())
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.read_settings(window, cx);
                                })),
                        )
                    })
                    .when(self.row.direct_available.inspect, |bar| {
                        bar.child(
                            Button::new("inspect-device-firmware")
                                .label("检查固件")
                                .disabled(self.finishing_settings() || !self.can_inspect())
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.begin(Command::Inspect, window, cx);
                                })),
                        )
                    }),
            )
            .child(
                shell
                    .band()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .pb_3()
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
                    .when(
                        self.row.control_permissions != ControlPermissions::default(),
                        |bar| {
                            bar.child(div().flex_1()).child(
                                Button::new("revoke-device-control")
                                    .ghost()
                                    .small()
                                    .label(if self.row.content_sha256.is_some() {
                                        "撤销已核验设置权限"
                                    } else {
                                        "撤销控制权限"
                                    })
                                    .disabled(self.finishing_settings())
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.begin(
                                            Command::SetControlPermission { allow: false },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        },
                    ),
            )
            .when(self.device_busy() || self.preset_busy(), |root| {
                root.child(
                    shell
                        .band()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_3()
                        .flex_shrink_0()
                        .py_2()
                        .border_b_1()
                        .border_color(palette.border)
                        .children(
                            [self.device_status.pending, self.preset_status.pending]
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
                    let notice = status.notice.as_ref()?;
                    Some(
                        shell.band().pb_2().flex_shrink_0().child(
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
        LiveOutcome, OperationStatus, ReadFailure, ReadRecovery, Setting, StagedEdits, TrustPath,
        Update, WriteReadback, apply_failure, setting_path,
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
                path: TrustPath::Verified,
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
        let controls = Controls::fixture(
            ControlPermissions::default(),
            vec![Setting::DeviceVolume(21)],
            None,
        );
        assert_eq!(
            Update::read(Ok(controls)).live_result(),
            Some(LiveOutcome::Failed(LiveFailure::Capability(
                CapabilityError::PermissionDenied
            )))
        );
    }

    #[test]
    fn expanded_direct_availability_preserves_verified_adjustment() {
        let volume = CapabilityId::AudioDeviceVolume;
        let mut row = model(
            "fixture.overlapping-routes",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            true,
        );
        row.verified_settings = vec![volume];
        row.direct_settings = vec![DirectSetting {
            capability: volume,
            write: Some(rigpanel_platform::GrantClass::Adjust),
        }];
        row.control_permissions = ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        };
        let controls = Controls::fixture(
            row.control_permissions,
            vec![Setting::DeviceVolume(21)],
            None,
        );
        assert_eq!(
            setting_path(&row, Some(&controls), volume),
            TrustPath::Verified
        );
        assert_eq!(setting_path(&row, None, volume), TrustPath::Verified);
        row.control_permissions.read = false;
        assert_eq!(setting_path(&row, None, volume), TrustPath::DirectHid);
        assert_eq!(
            setting_path(&row, Some(&controls), volume),
            TrustPath::Verified
        );
    }

    #[test]
    fn expanded_direct_failure_can_recover_with_split_verified_and_direct_readings() {
        let volume = CapabilityId::AudioDeviceVolume;
        let gain = CapabilityId::AudioOutputGain;
        let mut row = model(
            "fixture.overlapping-routes",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            true,
        );
        row.verified_settings = vec![volume];
        row.control_permissions.read = true;
        row.direct_permissions.settings.read = true;
        row.direct_settings = vec![
            DirectSetting {
                capability: volume,
                write: None,
            },
            DirectSetting {
                capability: gain,
                write: None,
            },
        ];
        let mut previous = row.clone();
        previous.control_permissions.read = false;
        let failure = Update::Read {
            result: Box::new(Err(ReadFailure {
                path: Some(TrustPath::DirectHid),
                error: CapabilityError::Unconfirmed,
            })),
            fresh: Some(Ok(Box::new(row.clone()))),
        };
        let recovery = ReadRecovery::default();
        recovery.observe(&previous, &failure, true);
        assert!(recovery.required(&row));

        let read = Update::read(Ok(Controls::fixture(
            row.control_permissions,
            vec![
                Setting::DeviceVolume(21),
                Setting::OutputGain(rigpanel_platform::OutputGain::Low),
            ],
            None,
        )
        .with_fixture_direct(row.direct_permissions.settings, &[gain])));
        recovery.observe(&row, &read, false);
        assert!(recovery.required(&row));
        recovery.observe(&row, &read, true);
        assert!(!recovery.required(&row));
    }

    #[test]
    fn manual_recovery_confirms_the_same_setting_after_an_authorized_route_change() {
        let volume = CapabilityId::AudioDeviceVolume;
        for previous_path in [TrustPath::DirectHid, TrustPath::Verified] {
            let mut row = model(
                "fixture.switchable-routes",
                "Synthetic",
                DeviceCategory::DacAmp,
                PowerSource::WiredOnly,
                1,
                true,
            );
            row.verified_settings = vec![volume];
            row.direct_settings = vec![DirectSetting {
                capability: volume,
                write: None,
            }];
            row.direct_permissions.settings.read = true;
            row.control_permissions.read = previous_path == TrustPath::Verified;
            let recovery = ReadRecovery::default();
            recovery.observe(
                &row,
                &Update::Applied {
                    setting: Setting::DeviceVolume(21),
                    path: previous_path,
                    write: WriteReadback::without_snapshot(Ok(ApplyResult::Unconfirmed)),
                },
                false,
            );
            let mut current = row.clone();
            current.control_permissions.read = !row.control_permissions.read;
            let reported = current.setting_trust_path(volume);
            assert_ne!(reported, previous_path);
            let read = |path, has_read_authority: bool, known: bool| {
                let mut controls = Controls::fixture(
                    current.control_permissions,
                    vec![Setting::DeviceVolume(21)],
                    None,
                );
                if path == TrustPath::DirectHid {
                    controls = controls
                        .with_fixture_direct(current.direct_permissions.settings, &[volume]);
                }
                if !has_read_authority {
                    controls.permissions.read = false;
                    controls.direct_permissions.read = false;
                }
                if !known {
                    controls.readings[0].1 = Err(CapabilityError::InvalidResponse);
                }
                Update::Read {
                    result: Box::new(Ok(controls)),
                    fresh: Some(Ok(Box::new(current.clone()))),
                }
            };
            for (path, authorized, known, manual) in [
                (reported, true, true, false),
                (previous_path, true, true, true),
                (reported, false, true, true),
                (reported, true, false, true),
            ] {
                recovery.observe(&row, &read(path, authorized, known), manual);
                assert!(recovery.required(&row));
            }
            recovery.observe(&row, &read(reported, true, true), true);
            assert!(
                !recovery.required(&row),
                "{previous_path:?} -> {reported:?}"
            );
        }
    }

    #[test]
    fn verified_only_cleanup_can_be_recovered_without_direct_read_authority() {
        let mut row = model(
            "fixture.two-routes",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            true,
        );
        row.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioPeq,
            write: None,
        }];
        row.verified_settings = vec![CapabilityId::AudioDeviceVolume];
        row.control_permissions.read = true;
        let recovery = ReadRecovery::default();
        let failed = Update::read(Err(ReadFailure {
            path: Some(TrustPath::Verified),
            error: CapabilityError::CleanupPending,
        }));
        recovery.observe(&row, &failed, false);
        assert!(recovery.required(&row));

        let manual_read = Update::read(Ok(Controls::fixture(
            row.control_permissions,
            vec![Setting::DeviceVolume(21)],
            None,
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
            row.controls_available = false;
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
        row.installed = false;
        row.controls_available = false;
        row.battery_available = false;
        row.control_permissions = ControlPermissions::default();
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
