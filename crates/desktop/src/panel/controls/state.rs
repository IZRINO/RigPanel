//! Pure-Rust headless state machine for the device settings panel.
//!
//! Deliberately carries zero `gpui` / `gpui_kit` / `accesskit` dependencies so
//! the complete transition matrix is exercised directly by `cargo test`.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, CustomSettingKey,
    CustomValue, EqCurve, ExternalSetting, GrantClass, LoadedPluginPresets, ModelRow, Operation,
    PatchSelector, Setting,
    plugin_management::{DirectGrantPreview, ManagementError},
};
use rigpanel_presentation as text;

use crate::panel::readbacks::{FirmwareReadback, ReadEvidence, Scope};

// A release or completed input can supersede an earlier value for the same
// capability. Only the device channel can turn a staged change into a write.
pub(super) const EDIT_PAUSE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Adjust,
    Equalizer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StatusNotice {
    pub(super) error: bool,
    pub(super) title: &'static str,
    pub(super) detail: String,
}

impl StatusNotice {
    pub(super) fn error(title: &'static str, detail: String) -> Self {
        Self {
            error: true,
            title,
            detail,
        }
    }

    pub(super) fn info(title: &'static str, detail: String) -> Self {
        Self {
            error: false,
            title,
            detail,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Channel {
    Device,
    Presets,
}

#[derive(Default)]
pub(super) struct OperationStatus {
    pub(super) pending: Option<&'static str>,
    pub(super) notice: Option<StatusNotice>,
    pub(super) saving_presets: bool,
}

impl OperationStatus {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }
}

pub(super) fn can_start_channel(
    channel: Channel,
    device: &OperationStatus,
    presets: &OperationStatus,
) -> bool {
    let status = match channel {
        Channel::Device => device,
        Channel::Presets => presets,
    };
    status.pending.is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::panel) struct TargetStateUnknown {
    vendor_id: u16,
    product_id: u16,
    hid_interface: Option<u8>,
}

impl TargetStateUnknown {
    pub(in crate::panel) fn for_model(row: &ModelRow) -> Self {
        Self {
            vendor_id: row.vendor_id,
            product_id: row.product_id,
            hid_interface: None,
        }
    }

    pub(super) fn for_interface(row: &ModelRow, hid_interface: u8) -> Self {
        Self {
            hid_interface: Some(hid_interface),
            ..Self::for_model(row)
        }
    }

    pub(in crate::panel) fn affects(&self, row: &ModelRow) -> bool {
        self.vendor_id == row.vendor_id
            && self.product_id == row.product_id
            && self
                .hid_interface
                .is_none_or(|interface| row.hid_interface == Some(interface))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReadFailure {
    pub(super) dispatched: bool,
    pub(super) error: CapabilityError,
}

impl ReadFailure {
    pub(super) fn dispatched(error: CapabilityError) -> Self {
        Self {
            dispatched: true,
            error,
        }
    }

    pub(super) fn preflight(error: CapabilityError) -> Self {
        Self {
            dispatched: false,
            error,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PresetChange {
    Load,
    Save(String),
    Delete(String),
}

pub(super) struct WriteReadback {
    pub(super) result: Result<ApplyResult, CapabilityError>,
    pub(super) current: Option<Result<Box<ModelRow>, CapabilityError>>,
    pub(super) stale: Option<CapabilityError>,
}

impl WriteReadback {
    pub(super) fn without_snapshot(result: Result<ApplyResult, CapabilityError>) -> Self {
        Self {
            result,
            current: None,
            stale: None,
        }
    }

    pub(super) fn visible_result(&self) -> Result<ApplyResult, CapabilityError> {
        self.stale.map_or(self.result, Err)
    }
}

pub(super) enum Update {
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
    IndexedRead {
        result: Box<Result<Controls, ReadFailure>>,
        fresh: Option<Result<Box<ModelRow>, CapabilityError>>,
    },
    IndexedApplied {
        selector: PatchSelector,
        setting: Setting,
        write: WriteReadback,
    },
    Presets {
        changed: PresetChange,
        result: Result<LoadedPluginPresets, CapabilityError>,
    },
}

impl Update {
    #[cfg(test)]
    pub(super) fn read(result: Result<Controls, ReadFailure>) -> Self {
        Self::Read {
            result: Box::new(result),
            fresh: None,
        }
    }

    pub(super) fn state_unknown(&self) -> bool {
        match self {
            Self::Read { result, .. } => match result.as_ref() {
                Err(ReadFailure {
                    dispatched: true,
                    error,
                }) => unclear(*error),
                Ok(controls) => read_errors(controls).any(unclear),
                Err(_) => false,
            },
            Self::Applied { write, .. } | Self::IndexedApplied { write, .. } => {
                write.result == Ok(ApplyResult::Unconfirmed) || write.result.is_err_and(unclear)
            }
            Self::IndexedRead { result, .. } => match result.as_ref() {
                Err(ReadFailure {
                    dispatched: true,
                    error,
                }) => unclear(*error),
                Ok(controls) => read_errors(controls).any(unclear),
                Err(_) => false,
            },
            Self::CustomApplied { write, .. } => {
                write.result == Ok(ApplyResult::Unconfirmed)
                    || write.result.is_err_and(|error| {
                        unclear(error) || error == CapabilityError::ReadbackMismatch
                    })
            }
            _ => false,
        }
    }
}

pub(super) fn unclear(error: CapabilityError) -> bool {
    matches!(
        error,
        CapabilityError::Unconfirmed | CapabilityError::CleanupPending
    )
}

pub(super) fn read_errors(controls: &Controls) -> impl Iterator<Item = CapabilityError> + '_ {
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

/// Kept for the desktop session, independently of the current settings entity
/// and of changes to the package or connection evidence.
#[derive(Clone, Default)]
pub(in crate::panel) struct ReadRecovery(Rc<RefCell<PendingRecovery>>);

type PendingRecovery = HashMap<(u16, u16), Vec<RecoveryRequirement>>;

#[derive(PartialEq, Eq)]
enum RecoveryRequirement {
    Standard(CapabilityId),
    Custom(CustomSettingKey),
}

impl ReadRecovery {
    pub(in crate::panel) fn required(&self, row: &ModelRow) -> bool {
        self.0
            .borrow()
            .contains_key(&(row.vendor_id, row.product_id))
    }

    #[cfg(test)]
    pub(in crate::panel) fn require_for_test(&self, row: &ModelRow, capability: CapabilityId) {
        self.0.borrow_mut().insert(
            (row.vendor_id, row.product_id),
            vec![RecoveryRequirement::Standard(capability)],
        );
    }

    pub(super) fn observe(&self, row: &ModelRow, update: &Update, manual: bool) {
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
            Update::IndexedApplied { setting, .. } if update.state_unknown() => {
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

pub(super) struct ApplyFailure {
    pub(super) invalidates_readings: bool,
    pub(super) notice: StatusNotice,
}

pub(super) fn apply_failure(result: Result<ApplyResult, CapabilityError>) -> Option<ApplyFailure> {
    let (invalidates_readings, notice) = match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => return None,
        Ok(ApplyResult::Unconfirmed) | Err(CapabilityError::Unconfirmed) => (
            true,
            StatusNotice::error(
                "无法确认是否已写入",
                "请先确认设备当前状态，再重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::CleanupPending) => (
            true,
            StatusNotice::error(
                "设备通信未正常结束",
                "请等待通信结束后手动重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::TargetInvalid) => (
            true,
            StatusNotice::error(
                "设备连接已中断或变化",
                "请确认设备连接后重新读取设备设置。".into(),
            ),
        ),
        Err(CapabilityError::ExternalChange) => (
            true,
            StatusNotice::error(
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
            StatusNotice::error(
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

pub(super) fn row_has_standard_scalars(row: &ModelRow) -> bool {
    row.direct_settings
        .iter()
        .any(|setting| setting.capability != CapabilityId::AudioPeq)
}

pub(super) fn row_has_adjust_tab(row: &ModelRow) -> bool {
    row_has_standard_scalars(row) || !row.custom_settings.is_empty()
}

pub(super) fn row_has_equalizer(row: &ModelRow) -> bool {
    row.package_presets_declared || row.declared_capabilities.contains(&CapabilityId::AudioPeq)
}

pub(super) fn row_shows_quick_eq(row: &ModelRow) -> bool {
    row_has_adjust_tab(row) && row_has_equalizer(row)
}

pub(super) fn initial_tab(row: &ModelRow) -> Tab {
    if !row_has_adjust_tab(row) && row_has_equalizer(row) {
        Tab::Equalizer
    } else {
        Tab::Adjust
    }
}

pub(super) fn has_readable_direct_settings(row: &ModelRow) -> bool {
    !row.direct_settings.is_empty() || !row.custom_settings.is_empty()
}

pub(super) fn can_read_direct_settings(row: &ModelRow) -> bool {
    row.direct_permissions.settings.read && has_readable_direct_settings(row)
}

pub(super) fn can_read_settings(row: &ModelRow) -> bool {
    can_read_direct_settings(row)
}

pub(super) fn has_live_settings(row: &ModelRow) -> bool {
    row.direct_available.settings.read && has_readable_direct_settings(row)
}

pub(super) fn matches_read(before: &ModelRow, after: &ModelRow) -> bool {
    ReadEvidence::capture(before, Scope::Read).is_some_and(|proof| proof.matches(after))
}

pub(super) fn same_physical_connection(requested: &ModelRow, current: &ModelRow) -> bool {
    (current.vendor_id, current.product_id) == (requested.vendor_id, requested.product_id)
        && current.connected
        && current.connected_count == 1
        && current.connection_epoch.is_some()
        && current.connection_epoch == requested.connection_epoch
}

pub(super) fn lost_shared_connection(
    previous: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> bool {
    if previous.content_sha256.is_none()
        || previous.connected_count != 1
        || previous.connection_epoch.is_none()
    {
        return false;
    }
    match current {
        Ok(row) => {
            (row.vendor_id, row.product_id) == (previous.vendor_id, previous.product_id)
                && !same_physical_connection(previous, row)
        }
        Err(CapabilityError::EnumerationFailed | CapabilityError::TargetAmbiguous) => true,
        Err(_) => false,
    }
}

pub(super) fn invalidated_target(
    previous: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> Option<TargetStateUnknown> {
    if lost_shared_connection(previous, current) {
        return Some(TargetStateUnknown::for_model(previous));
    }
    let current = current.ok()?;
    let hid_interface = previous.hid_interface?;
    // Multiple packages can share the same PnP collection evidence.
    (same_physical_connection(previous, current)
        && current.hid_interface == Some(hid_interface)
        && previous.hid_topology.is_some()
        && previous.hid_topology != current.hid_topology)
        .then(|| TargetStateUnknown::for_interface(previous, hid_interface))
}

pub(super) fn check_write_readback(
    requested: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> Result<(), CapabilityError> {
    let current = current?;
    if current.plugin_id != requested.plugin_id
        || current.content_sha256 != requested.content_sha256
    {
        return Err(CapabilityError::PermissionDenied);
    }
    if current.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    if !same_physical_connection(requested, current)
        || current.hid_topology.is_none()
        || current.hid_topology != requested.hid_topology
    {
        return Err(CapabilityError::TargetInvalid);
    }
    if !matches_read(requested, current) {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

pub(super) fn discard_route(controls: &mut Controls) {
    discard_write_authority(controls);
    controls.readings.clear();
    controls.descriptors.clear();
    controls.direct_permissions = Default::default();
    controls.custom_readings.clear();
    controls.custom_descriptors.clear();
}

pub(super) fn discard_write_authority(controls: &mut Controls) {
    controls.writable.clear();
    controls.custom_writable.clear();
}

pub(super) fn firmware_is_current(
    readback: &FirmwareReadback,
    current: Result<&ModelRow, CapabilityError>,
) -> bool {
    current.is_ok_and(|current| readback.1.matches(current))
}

#[derive(Default)]
pub(super) struct StagedEdits(Vec<(Instant, Setting)>);

impl StagedEdits {
    pub(super) fn contains(&self, capability: CapabilityId) -> bool {
        self.0
            .iter()
            .any(|(_, setting)| setting.capability() == capability)
    }

    pub(super) fn remove(&mut self, capability: CapabilityId) {
        self.0
            .retain(|(_, setting)| setting.capability() != capability);
    }

    pub(super) fn put(&mut self, setting: Setting, deadline: Instant) {
        self.remove(setting.capability());
        self.0.push((deadline, setting));
    }

    pub(super) fn take_ready(&mut self, now: Instant) -> Option<Setting> {
        let index = self.0.iter().position(|(deadline, _)| *deadline <= now)?;
        Some(self.0.remove(index).1)
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0.iter().map(|(deadline, _)| *deadline).min()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReadOutcome {
    Replaced { peq_curve: Option<EqCurve> },
    RecoveryLocked { error: Option<CapabilityError> },
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WriteReadbackOutcome {
    Stale,
    PermissionRevokedKeepRead,
    Proceed(Result<ApplyResult, CapabilityError>),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WriteFailureOutcome {
    Invalidated,
    ResetDrafts,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReconcileOutcome {
    pub(super) invalidated_target: Option<TargetStateUnknown>,
    pub(super) lost_readbacks: bool,
    pub(super) lost_settings: bool,
    pub(super) display_state_changed: bool,
}

/// Complete non-GPUI state machine for the device settings panel.
pub(super) struct SettingsState {
    pub(super) row: ModelRow,
    pub(super) connected: bool,
    pub(super) single_target: bool,
    pub(super) connection_unverified: bool,
    pub(super) inspected_firmware: Option<FirmwareReadback>,
    pub(super) inspect_on_entry: bool,
    pub(super) tab: Tab,
    pub(super) device_status: OperationStatus,
    pub(super) preset_status: OperationStatus,
    pub(super) controls: Option<Controls>,
    pub(super) needs_read: bool,
    pub(super) recovery: ReadRecovery,
    pub(super) staged: StagedEdits,
    pub(super) consent_open: bool,
    pub(super) pending_custom: Option<CustomSettingKey>,
}

impl SettingsState {
    pub(super) fn new(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        recovery: ReadRecovery,
    ) -> Self {
        let row = device.clone();
        let tab = initial_tab(&row);
        Self {
            connected: row.connected,
            single_target: row.connected_count == 1,
            connection_unverified: row.content_sha256.is_some()
                && row.connected
                && (row.connected_count != 1
                    || row.connection_epoch.is_none()
                    || row.hid_topology.is_none()),
            inspected_firmware: firmware.filter(|(_, evidence)| evidence.matches(&row)),
            inspect_on_entry: false,
            tab,
            device_status: OperationStatus::default(),
            preset_status: OperationStatus::default(),
            controls: None,
            needs_read: recovery.required(&row),
            recovery,
            staged: StagedEdits::default(),
            consent_open: false,
            pending_custom: None,
            row,
        }
    }

    pub(super) fn device_busy(&self) -> bool {
        self.device_status.is_busy()
    }

    pub(super) fn preset_busy(&self) -> bool {
        self.preset_status.is_busy()
    }

    pub(super) fn can_start(&self, channel: Channel) -> bool {
        can_start_channel(channel, &self.device_status, &self.preset_status)
    }

    pub(super) fn status_mut(&mut self, channel: Channel) -> &mut OperationStatus {
        match channel {
            Channel::Device => &mut self.device_status,
            Channel::Presets => &mut self.preset_status,
        }
    }

    pub(super) fn begin_channel(
        &mut self,
        channel: Channel,
        pending: &'static str,
        saving_presets: bool,
        discard_drafts: bool,
    ) -> bool {
        if !self.can_start(channel) {
            return false;
        }
        if discard_drafts {
            self.staged.clear();
        }
        let status = self.status_mut(channel);
        status.pending = Some(pending);
        status.notice = None;
        status.saving_presets = saving_presets;
        true
    }

    pub(super) fn finish_channel(&mut self, channel: Channel) {
        let status = self.status_mut(channel);
        status.pending = None;
        status.saving_presets = false;
    }

    pub(super) fn finishing_settings(&self) -> bool {
        self.device_busy() || self.staged.deadline().is_some() || self.consent_open
    }

    pub(super) fn blocks_exit(&self) -> bool {
        self.finishing_settings() || self.preset_status.saving_presets
    }

    pub(super) fn show_recovery_notice(&mut self) {
        self.device_status.notice = Some(StatusNotice::error(
            "设备状态待确认",
            "请手动重新读取设备设置。".into(),
        ));
    }

    pub(super) fn error(&mut self, title: &'static str, err: CapabilityError) {
        self.device_status.notice = Some(StatusNotice::error(title, text::error(err).into()));
    }

    pub(super) fn preset_error(&mut self, title: &'static str, err: CapabilityError) {
        let detail = match err {
            CapabilityError::Busy => "预设库正在被其他操作使用，请稍后重试。",
            _ => text::error(err),
        };
        self.preset_status.notice = Some(StatusNotice::error(title, detail.into()));
    }

    pub(super) fn can_read_direct_settings(&self) -> bool {
        can_read_direct_settings(&self.row)
    }

    pub(super) fn can_read(&self) -> bool {
        can_read_settings(&self.row)
    }

    pub(super) fn can_inspect(&self) -> bool {
        self.single_target
            && !self.recovery.required(&self.row)
            && ReadEvidence::capture(&self.row, Scope::Inspect).is_some()
    }

    pub(super) fn has_live_settings(&self) -> bool {
        has_live_settings(&self.row)
    }

    pub(super) fn has_standard_scalars(&self) -> bool {
        row_has_standard_scalars(&self.row)
    }

    pub(super) fn has_adjust_tab(&self) -> bool {
        row_has_adjust_tab(&self.row)
    }

    pub(super) fn has_equalizer(&self) -> bool {
        row_has_equalizer(&self.row)
    }

    pub(super) fn shows_quick_eq(&self) -> bool {
        row_shows_quick_eq(&self.row)
    }

    pub(super) fn reading(
        &self,
        capability: CapabilityId,
    ) -> Option<&Result<Setting, CapabilityError>> {
        self.controls
            .as_ref()?
            .readings
            .iter()
            .find(|(id, _)| *id == capability)
            .map(|(_, reading)| reading)
    }

    pub(super) fn writable(&self, id: CapabilityId) -> bool {
        self.controls
            .as_ref()
            .is_some_and(|controls| controls.writable.contains(&id))
    }

    pub(super) fn permissions_for(&self, _capability: CapabilityId) -> ControlPermissions {
        self.row.direct_permissions.settings
    }

    pub(super) fn write_grant(&self, capability: CapabilityId) -> Option<GrantClass> {
        self.controls
            .as_ref()?
            .descriptors
            .iter()
            .find(|descriptor| descriptor.id == capability)?
            .access
            .iter()
            .find_map(|(operation, class)| (*operation == Operation::Write).then_some(*class))
    }

    pub(super) fn can_apply(&self, capability: CapabilityId) -> bool {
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

    pub(super) fn custom_key(&self, descriptor: &ExternalSetting) -> CustomSettingKey {
        CustomSettingKey {
            plugin_id: self.row.plugin_id.clone(),
            id: descriptor.id.clone(),
        }
    }

    pub(super) fn custom_write_available(
        &self,
        key: &CustomSettingKey,
        descriptor: &ExternalSetting,
    ) -> bool {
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

    pub(super) fn can_edit_custom(
        &self,
        key: &CustomSettingKey,
        descriptor: &ExternalSetting,
    ) -> bool {
        self.single_target
            && !self.device_busy()
            && !self.consent_open
            && !self.needs_read
            && !self.recovery.required(&self.row)
            && self.custom_write_available(key, descriptor)
    }

    pub(super) fn eq_sample_rate_hz(&self) -> Option<u32> {
        self.controls
            .as_ref()
            .and_then(|controls| controls.eq_sample_rate_hz)
            .or(self.row.eq_sample_rate_hz)
    }

    pub(super) fn peq_write_available(&self) -> bool {
        self.row.direct_settings.iter().any(|setting| {
            setting.capability == CapabilityId::AudioPeq
                && setting.write == Some(GrantClass::Onboard)
        })
    }

    pub(super) fn device_curve(&self) -> Option<&EqCurve> {
        if !self.permissions_for(CapabilityId::AudioPeq).read || self.needs_read {
            return None;
        }
        match self.reading(CapabilityId::AudioPeq) {
            Some(Ok(Setting::Peq(curve))) => Some(curve),
            _ => None,
        }
    }

    pub(super) fn invalidate_readings(&mut self) {
        self.staged.clear();
        self.controls = None;
        self.needs_read = true;
    }

    pub(super) fn read_error(&mut self, err: CapabilityError) {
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

    pub(super) fn receive_readings(
        &mut self,
        result: Result<Controls, ReadFailure>,
    ) -> ReadOutcome {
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
                    return ReadOutcome::RecoveryLocked { error };
                }
                let peq_curve = controls
                    .readings
                    .iter()
                    .find(|(id, _)| *id == CapabilityId::AudioPeq)
                    .and_then(|(_, reading)| match reading {
                        Ok(Setting::Peq(curve)) => Some(curve.clone()),
                        _ => None,
                    });
                self.controls = Some(controls);
                self.needs_read = false;
                self.connected = true;
                self.single_target = true;
                self.connection_unverified = false;
                self.device_status.notice = None;
                ReadOutcome::Replaced { peq_curve }
            }
            Ok(controls) => {
                self.row.direct_permissions.settings = controls.direct_permissions;
                self.read_error(CapabilityError::PermissionDenied);
                ReadOutcome::Failed
            }
            Err(failure) => {
                self.read_error(failure.error);
                ReadOutcome::Failed
            }
        }
    }

    pub(super) fn receive_write_readback(
        &mut self,
        write: WriteReadback,
        skip_binding_check: bool,
    ) -> (ReconcileOutcome, WriteReadbackOutcome) {
        let has_current_permissions = matches!(&write.current, Some(Ok(_)));
        let reconciled = if let Some(current) = write.current {
            self.reconcile_model_snapshot(current.map(|row| *row), skip_binding_check)
        } else {
            ReconcileOutcome {
                invalidated_target: None,
                lost_readbacks: false,
                lost_settings: false,
                display_state_changed: false,
            }
        };
        if let Some(error) = write.stale {
            self.staged.clear();
            self.error("未能确认当前设备设置", error);
            return (reconciled, WriteReadbackOutcome::Stale);
        }
        if has_current_permissions && write.result == Err(CapabilityError::PermissionDenied) {
            // The current static snapshot is authoritative for the separate read grant.
            self.staged.clear();
            if let Some(controls) = &mut self.controls {
                discard_write_authority(controls);
            }
            self.error("未能写入设备", CapabilityError::PermissionDenied);
            return (reconciled, WriteReadbackOutcome::PermissionRevokedKeepRead);
        }
        (reconciled, WriteReadbackOutcome::Proceed(write.result))
    }

    pub(super) fn handle_write_failure(
        &mut self,
        failure: ApplyFailure,
        result: Result<ApplyResult, CapabilityError>,
    ) -> WriteFailureOutcome {
        self.staged.clear();
        let outcome = if result == Err(CapabilityError::PermissionDenied) {
            self.row.direct_permissions.settings = ControlPermissions::default();
            self.invalidate_readings();
            WriteFailureOutcome::Invalidated
        } else if failure.invalidates_readings {
            self.invalidate_readings();
            self.inspected_firmware = None;
            WriteFailureOutcome::Invalidated
        } else {
            WriteFailureOutcome::ResetDrafts
        };
        if matches!(
            result,
            Err(CapabilityError::TargetInvalid | CapabilityError::TargetAmbiguous)
        ) {
            self.connection_unverified = true;
            self.single_target = false;
        }
        self.device_status.notice = Some(failure.notice);
        outcome
    }

    pub(super) fn record_reading(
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

    pub(super) fn record_custom_reading(
        &mut self,
        key: &CustomSettingKey,
        value: CustomValue,
    ) -> bool {
        if let Some(controls) = &mut self.controls
            && let Some((_, reading)) = controls
                .custom_readings
                .iter_mut()
                .find(|(id, _)| id == key)
        {
            *reading = Ok(value);
            return true;
        }
        false
    }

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

    pub(super) fn reconcile_model_snapshot(
        &mut self,
        current: Result<ModelRow, CapabilityError>,
        skip_binding_check: bool,
    ) -> ReconcileOutcome {
        let invalidated = invalidated_target(&self.row, current.as_ref().map_err(|&err| err));
        let Ok(current) = current else {
            let had_readbacks = self.controls.is_some() || self.inspected_firmware.is_some();
            self.invalidate_readings();
            self.inspected_firmware = None;
            self.connection_unverified = true;
            self.single_target = false;
            return ReconcileOutcome {
                invalidated_target: invalidated,
                lost_readbacks: had_readbacks,
                lost_settings: had_readbacks,
                display_state_changed: true,
            };
        };
        let lost_firmware = self
            .inspected_firmware
            .as_ref()
            .is_some_and(|reading| !firmware_is_current(reading, Ok(&current)));
        if lost_firmware {
            self.inspected_firmware = None;
        }
        let mut lost_settings = false;
        let loaded = self
            .controls
            .as_ref()
            .is_some_and(|controls| controls.direct_permissions.read);
        if loaded && !matches_read(&self.row, &current) {
            self.invalidate_readings();
            lost_settings = true;
        } else if loaded
            && let Some(controls) = &mut self.controls
            && !skip_binding_check
            && !controls.binding.matches_external_read(&current)
        {
            discard_write_authority(controls);
        }
        let display_state_changed = self.connected != current.connected
            || self.row.connected_count != current.connected_count
            || self.row.direct_permissions != current.direct_permissions;
        self.adopt_current_model(current);
        ReconcileOutcome {
            invalidated_target: invalidated,
            lost_readbacks: lost_firmware || lost_settings,
            lost_settings,
            display_state_changed,
        }
    }

    pub(super) fn stage_change(
        &mut self,
        capability: CapabilityId,
        desired: Option<Setting>,
        now: Instant,
    ) -> bool {
        if !self.can_apply(capability) {
            return false;
        }
        self.staged.remove(capability);
        if let Some(desired) = desired
            && desired.capability() == capability
            && !matches!(self.reading(capability), Some(Ok(current)) if current == &desired)
        {
            self.staged.put(desired, now + EDIT_PAUSE);
        }
        true
    }

    pub(super) fn cancel_staged(&mut self, capability: CapabilityId) {
        self.staged.remove(capability);
    }

    #[cfg(test)]
    pub(super) fn discard_staged(&mut self) {
        self.staged.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::smoke::model;
    use rigpanel_platform::{
        ConnectionEpoch, DeviceCategory, DirectAuthorizationEpoch, DirectSetting, EqBand,
        ExternalSetting, FirmwareVersion, HidTopologyEpoch, PowerSource,
    };

    fn direct_row(id: &str, hash: char, perms: ControlPermissions) -> ModelRow {
        let mut row = model(
            id,
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        row.content_sha256 = Some(hash.to_string().repeat(64));
        row.hid_interface = Some(0);
        row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        row.direct_available = rigpanel_platform::plugin_management::PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: true,
            },
            background_battery: false,
        };
        row.direct_permissions.settings = perms;
        row.direct_permissions.inspect = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        row.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        row.direct_read_authorization = perms.read.then(|| DirectAuthorizationEpoch::fixture(1));
        row.direct_settings = vec![
            DirectSetting {
                capability: CapabilityId::AudioDeviceVolume,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            },
        ];
        row
    }

    fn all_perms() -> ControlPermissions {
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: true,
        }
    }

    fn sample_curve() -> EqCurve {
        EqCurve {
            bands: [EqBand {
                frequency_hz: 1000,
                gain_cdb: 0,
                q_centi: 100,
            }; 10],
            preamp_db: 0,
        }
    }

    fn controls_for(perms: ControlPermissions, volume: u8) -> Controls {
        Controls::fixture(
            vec![Setting::DeviceVolume(volume), Setting::Peq(sample_curve())],
            None,
        )
        .with_fixture_direct(
            perms,
            &[CapabilityId::AudioDeviceVolume, CapabilityId::AudioPeq],
        )
    }

    fn custom_bool_setting(id: &str, access: &str) -> ExternalSetting {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","label":"{id}","group":"常规","type":"bool","access":"{access}","readback":"exact"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn device_and_preset_work_do_not_block_one_another() {
        let mut state = SettingsState::new(
            &direct_row("fixture.gate", 'a', all_perms()),
            None,
            ReadRecovery::default(),
        );
        assert!(state.begin_channel(Channel::Device, "reading", false, true));
        assert!(state.device_busy());
        assert!(!state.can_start(Channel::Device));
        assert!(!state.begin_channel(Channel::Device, "again", false, false));
        assert!(state.can_start(Channel::Presets));
        assert!(state.blocks_exit());

        assert!(state.begin_channel(Channel::Presets, "loading", true, false));
        assert!(state.preset_busy());
        assert!(!state.can_start(Channel::Presets));
        assert!(!state.can_start(Channel::Device));

        state.finish_channel(Channel::Device);
        assert!(!state.device_busy());
        assert!(state.can_start(Channel::Device));
        assert!(!state.can_start(Channel::Presets));
        assert!(state.blocks_exit());

        state.finish_channel(Channel::Presets);
        assert!(!state.blocks_exit());
    }

    #[test]
    fn finishing_settings_blocks_exit_for_busy_staged_and_consent() {
        let row = direct_row("fixture.exit", 'a', all_perms());
        let mut state = SettingsState::new(&row, None, ReadRecovery::default());
        assert!(!state.finishing_settings());
        assert!(!state.blocks_exit());

        assert!(matches!(
            state.receive_readings(Ok(controls_for(all_perms(), 40))),
            ReadOutcome::Replaced { .. }
        ));
        assert!(state.stage_change(
            CapabilityId::AudioDeviceVolume,
            Some(Setting::DeviceVolume(50)),
            Instant::now()
        ));
        assert!(state.finishing_settings());
        assert!(state.blocks_exit());

        state.discard_staged();
        assert!(!state.finishing_settings());
        state.consent_open = true;
        assert!(state.finishing_settings());
        assert!(!state.can_apply(CapabilityId::AudioDeviceVolume));
        state.consent_open = false;
        assert!(state.can_apply(CapabilityId::AudioDeviceVolume));
    }

    #[test]
    fn read_recovery_locks_on_unclear_write_and_readback_mismatch_until_manual_reread() {
        let custom_desc = custom_bool_setting("mode", "adjust");
        let mut row = direct_row("fixture.lock", 'a', all_perms());
        row.custom_settings.push(custom_desc.clone());
        let custom_key = CustomSettingKey {
            plugin_id: row.plugin_id.clone(),
            id: "mode".into(),
        };
        let recovery = ReadRecovery::default();

        // Standard apply Unconfirmed locks recovery for that capability.
        let unconfirmed = Update::Applied {
            setting: Setting::DeviceVolume(50),
            write: WriteReadback::without_snapshot(Ok(ApplyResult::Unconfirmed)),
        };
        assert!(unconfirmed.state_unknown());
        recovery.observe(&row, &unconfirmed, false);
        assert!(recovery.required(&row));

        let state = SettingsState::new(&row, None, recovery.clone());
        assert!(state.needs_read);
        assert!(!state.can_apply(CapabilityId::AudioDeviceVolume));

        // Passive read cannot unlock recovery.
        let ok_read = || {
            let mut controls = controls_for(all_perms(), 50);
            controls.custom_descriptors.push(custom_desc.clone());
            controls
                .custom_readings
                .push((custom_key.clone(), Ok(CustomValue::Bool(true))));
            Update::read(Ok(controls))
        };
        recovery.observe(&row, &ok_read(), false);
        assert!(recovery.required(&row));

        // Readback returning error for required capability does not unlock.
        let mut bad_controls = controls_for(all_perms(), 50);
        bad_controls.readings[0] = (
            CapabilityId::AudioDeviceVolume,
            Err(CapabilityError::InvalidResponse),
        );
        recovery.observe(&row, &Update::read(Ok(bad_controls)), true);
        assert!(recovery.required(&row));

        // Manual reread confirming all requirements unlocks.
        recovery.observe(&row, &ok_read(), true);
        assert!(!recovery.required(&row));

        // Custom apply ReadbackMismatch locks recovery and rejects automatic unlock.
        let mismatch = Update::CustomApplied {
            key: custom_key.clone(),
            value: CustomValue::Bool(false),
            write: WriteReadback::without_snapshot(Err(CapabilityError::ReadbackMismatch)),
        };
        assert!(mismatch.state_unknown());
        recovery.observe(&row, &mismatch, false);
        assert!(recovery.required(&row));

        // A read confirming only standard volume leaves custom requirement locked.
        recovery.observe(&row, &Update::read(Ok(controls_for(all_perms(), 50))), true);
        assert!(recovery.required(&row));

        // Manual reread confirming custom key unlocks.
        recovery.observe(&row, &ok_read(), true);
        assert!(!recovery.required(&row));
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
            write: Some(GrantClass::Onboard),
        }];

        // Pre-dispatch error does NOT lock recovery.
        let preflight = Update::Read {
            result: Box::new(Err(ReadFailure::preflight(CapabilityError::Unconfirmed))),
            fresh: Some(Ok(Box::new(row.clone()))),
        };
        let recovery = ReadRecovery::default();
        recovery.observe(&row, &preflight, true);
        assert!(!recovery.required(&row));

        let failure = Update::Read {
            result: Box::new(Err(ReadFailure::dispatched(CapabilityError::Unconfirmed))),
            fresh: Some(Ok(Box::new(row.clone()))),
        };
        recovery.observe(&row, &failure, true);
        assert!(recovery.required(&row));

        let curve = Setting::Peq(sample_curve());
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
        let row = direct_row(
            "fixture.direct-cleanup",
            'b',
            ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
        );
        let recovery = ReadRecovery::default();
        let failed = Update::read(Err(ReadFailure::dispatched(
            CapabilityError::CleanupPending,
        )));
        recovery.observe(&row, &failed, false);
        assert!(recovery.required(&row));

        let passive_read = Update::read(Ok(controls_for(row.direct_permissions.settings, 21)));
        recovery.observe(&row, &passive_read, false);
        assert!(recovery.required(&row));

        let manual_read = Update::read(Ok(controls_for(row.direct_permissions.settings, 21)));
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
    fn draft_commit_and_failure_matrix_updates_lock_and_readings() {
        let row = direct_row("fixture.draft", 'a', all_perms());
        let fw_evidence = ReadEvidence::capture(&row, Scope::Inspect).unwrap();
        let fw = (FirmwareVersion::parse("1.0").unwrap(), fw_evidence);
        let mut state = SettingsState::new(&row, Some(fw), ReadRecovery::default());
        let now = Instant::now();

        // Duplicate value does not enqueue staged write.
        assert!(matches!(
            state.receive_readings(Ok(controls_for(all_perms(), 40))),
            ReadOutcome::Replaced { .. }
        ));
        assert!(state.stage_change(
            CapabilityId::AudioDeviceVolume,
            Some(Setting::DeviceVolume(40)),
            now
        ));
        assert_eq!(state.staged.deadline(), None);

        // New value stages and commits only at deadline.
        assert!(state.stage_change(
            CapabilityId::AudioDeviceVolume,
            Some(Setting::DeviceVolume(55)),
            now
        ));
        assert_eq!(state.staged.take_ready(now), None);
        assert_eq!(
            state.staged.take_ready(now + EDIT_PAUSE),
            Some(Setting::DeviceVolume(55))
        );

        // Explicit non-invalidating error keeps readings intact and signals draft reset.
        let _ = state.stage_change(
            CapabilityId::AudioDeviceVolume,
            Some(Setting::DeviceVolume(60)),
            now,
        );
        let failure = apply_failure(Err(CapabilityError::ReadbackMismatch)).unwrap();
        assert_eq!(
            state.handle_write_failure(failure, Err(CapabilityError::ReadbackMismatch)),
            WriteFailureOutcome::ResetDrafts
        );
        assert!(!state.needs_read);
        assert!(state.controls.is_some());
        assert_eq!(state.staged.deadline(), None);
        assert!(state.inspected_firmware.is_some());

        // Write-only PermissionDenied with valid read snapshot discards write authority only.
        let (reconciled, outcome) = state.receive_write_readback(
            WriteReadback {
                result: Err(CapabilityError::PermissionDenied),
                current: Some(Ok(Box::new(row.clone()))),
                stale: None,
            },
            true,
        );
        assert!(!reconciled.lost_readbacks);
        assert_eq!(outcome, WriteReadbackOutcome::PermissionRevokedKeepRead);
        assert!(state.controls.is_some());
        assert!(!state.can_apply(CapabilityId::AudioDeviceVolume));

        // Direct PermissionDenied failure wipes permissions and readings completely.
        let failure = apply_failure(Err(CapabilityError::PermissionDenied)).unwrap();
        assert_eq!(
            state.handle_write_failure(failure, Err(CapabilityError::PermissionDenied)),
            WriteFailureOutcome::Invalidated
        );
        assert!(state.needs_read);
        assert!(state.controls.is_none());
        assert_eq!(
            state.row.direct_permissions.settings,
            ControlPermissions::default()
        );
    }

    #[test]
    fn disconnect_epoch_change_and_reconnect_recovery_lifecycle() {
        let row = direct_row("fixture.reconnect", 'a', all_perms());
        let fw_evidence = ReadEvidence::capture(&row, Scope::Inspect).unwrap();
        let fw = (FirmwareVersion::parse("1.0").unwrap(), fw_evidence);
        let mut state = SettingsState::new(&row, Some(fw), ReadRecovery::default());
        assert!(matches!(
            state.receive_readings(Ok(controls_for(all_perms(), 30))),
            ReadOutcome::Replaced { .. }
        ));
        assert!(state.connected && state.single_target && !state.connection_unverified);

        // Unplug/epoch mismatch clears readbacks, firmware, staged edits and emits target invalidation.
        let mut replugged = row.clone();
        replugged.connection_epoch = Some(ConnectionEpoch::fixture(9));
        let outcome = state.reconcile_model_snapshot(Ok(replugged.clone()), false);
        assert!(outcome.invalidated_target.is_some());
        assert!(outcome.lost_readbacks);
        assert!(outcome.lost_settings);
        assert!(state.needs_read);
        assert!(state.controls.is_none());
        assert!(state.inspected_firmware.is_none());

        // Read error with TargetInvalid marks connection unverified and non-single target.
        state.read_error(CapabilityError::TargetInvalid);
        assert!(state.connection_unverified);
        assert!(!state.single_target);

        // Revoked / replaced package SHA clears permissions and marks unverified.
        let mut replaced = row.clone();
        replaced.content_sha256 = Some("c".repeat(64));
        state.adopt_current_model(replaced);
        assert!(state.connection_unverified);
        assert!(!state.single_target);
        assert_eq!(state.row.direct_permissions, Default::default());

        // Reconnect with valid grant + manual reread restores readings while firmware stays empty.
        state.row = row.clone();
        let result = state.receive_readings(Ok(controls_for(all_perms(), 75)));
        assert!(matches!(result, ReadOutcome::Replaced { .. }));
        assert!(state.connected);
        assert!(state.single_target);
        assert!(!state.connection_unverified);
        assert!(!state.needs_read);
        assert!(state.inspected_firmware.is_none());
        assert!(state.can_apply(CapabilityId::AudioDeviceVolume));
    }

    #[test]
    fn custom_settings_gate_enforces_read_write_scopes_and_recovery_lock() {
        let adjust = custom_bool_setting("standby", "adjust");
        let onboard = custom_bool_setting("mode", "onboard");
        let readonly = custom_bool_setting("info", "read");
        let mut row = direct_row(
            "fixture.custom-gate",
            'a',
            ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
        );
        row.custom_settings = vec![adjust.clone(), onboard.clone(), readonly.clone()];
        let mut state = SettingsState::new(&row, None, ReadRecovery::default());
        let mut controls = controls_for(row.direct_permissions.settings, 42);
        for desc in &row.custom_settings {
            let key = state.custom_key(desc);
            controls.custom_descriptors.push(desc.clone());
            controls
                .custom_readings
                .push((key.clone(), Ok(CustomValue::Bool(false))));
            if desc.write_grant().is_some() {
                controls.custom_writable.push(key);
            }
        }
        assert!(matches!(
            state.receive_readings(Ok(controls)),
            ReadOutcome::Replaced { .. }
        ));
        assert!(state.can_edit_custom(&state.custom_key(&adjust), &adjust));
        assert!(!state.can_edit_custom(&state.custom_key(&onboard), &onboard));
        assert!(!state.can_edit_custom(&state.custom_key(&readonly), &readonly));

        state
            .recovery
            .require_for_test(&row, CapabilityId::AudioDeviceVolume);
        assert!(!state.can_edit_custom(&state.custom_key(&adjust), &adjust));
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
            write: Some(GrantClass::Onboard),
        }];

        assert!(has_live_settings(&row));
        assert!(!can_read_settings(&row));

        row.direct_permissions.settings.read = true;
        assert!(can_read_settings(&row));
    }

    #[test]
    fn external_peq_entry_routes_peq_only_to_equalizer_and_mixed_packages_to_quick_eq() {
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

        let mut peq_offline_no_direct = make_external("fixture.peq-metadata");
        peq_offline_no_direct.declared_capabilities = vec![CapabilityId::AudioPeq];
        assert!(peq_offline_no_direct.settings_available());
        assert_eq!(initial_tab(&peq_offline_no_direct), Tab::Equalizer);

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

        let mut custom_and_peq = make_external("fixture.custom-peq");
        custom_and_peq.declared_capabilities = vec![CapabilityId::AudioPeq];
        custom_and_peq.direct_settings = vec![DirectSetting {
            capability: CapabilityId::AudioPeq,
            write: Some(GrantClass::Onboard),
        }];
        custom_and_peq
            .custom_settings
            .push(custom_bool_setting("mode", "read"));
        assert!(custom_and_peq.settings_available());
        assert!(!row_has_standard_scalars(&custom_and_peq));
        assert!(row_has_adjust_tab(&custom_and_peq));
        assert!(row_has_equalizer(&custom_and_peq));
        assert!(row_shows_quick_eq(&custom_and_peq));
        assert_eq!(initial_tab(&custom_and_peq), Tab::Adjust);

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

        assert!(!has_live_settings(&row));
        assert!(!can_read_settings(&row));
        assert!(row.settings_available());

        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        assert!(!has_live_settings(&row));
        assert!(!can_read_settings(&row));

        row.direct_settings.push(DirectSetting {
            capability: CapabilityId::AudioDeviceVolume,
            write: None,
        });
        assert!(has_live_settings(&row));
        assert!(can_read_settings(&row));
    }

    #[test]
    fn missing_interface_evidence_discards_only_caches_for_that_interface() {
        let mut previous = model(
            "fixture.first",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        previous.content_sha256 = Some("1".repeat(64));
        previous.hid_interface = Some(3);
        previous.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        let mut unproven = previous.clone();
        unproven.hid_topology = None;

        let mut same_interface = previous.clone();
        same_interface.plugin_id = "fixture.same-interface".into();
        same_interface.content_sha256 = Some("2".repeat(64));
        let mut other_interface = same_interface.clone();
        other_interface.plugin_id = "fixture.other-interface".into();
        other_interface.hid_interface = Some(4);
        other_interface.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 4, 1, 5, 1, 0, 0]));

        let mut rebuilt = previous.clone();
        rebuilt.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 2, 0, 0]));
        for current in [&unproven, &rebuilt] {
            let target = invalidated_target(&previous, Ok(current))
                .expect("an observed evidence loss must invalidate its interface");
            assert!(target.affects(&same_interface));
            assert!(!target.affects(&other_interface));
        }
        assert!(invalidated_target(&previous, Ok(&previous)).is_none());
    }

    #[test]
    fn late_write_readback_cannot_refresh_settings_on_another_connection_or_grant() {
        let requested = direct_row(
            "fixture.write-evidence",
            '1',
            ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
        );
        let check = |current| check_write_readback(&requested, current);
        assert_eq!(check(Ok(&requested)), Ok(()));

        let mut reconnected = requested.clone();
        reconnected.connection_epoch = Some(ConnectionEpoch::fixture(2));
        assert_eq!(check(Ok(&reconnected)), Err(CapabilityError::TargetInvalid));
        assert!(lost_shared_connection(&requested, Ok(&reconnected)));

        let mut ambiguous = requested.clone();
        ambiguous.connected_count = 2;
        assert_eq!(check(Ok(&ambiguous)), Err(CapabilityError::TargetAmbiguous));
        assert!(lost_shared_connection(&requested, Ok(&ambiguous)));

        let mut missing_collection = requested.clone();
        missing_collection.hid_topology = None;
        assert_eq!(
            check(Ok(&missing_collection)),
            Err(CapabilityError::TargetInvalid)
        );
        assert_eq!(
            check(Err(CapabilityError::EnumerationFailed)),
            Err(CapabilityError::EnumerationFailed)
        );
        assert!(lost_shared_connection(
            &requested,
            Err(CapabilityError::EnumerationFailed)
        ));
        assert!(!lost_shared_connection(&requested, Ok(&missing_collection)));

        let mut replaced = requested.clone();
        replaced.content_sha256 = Some("2".repeat(64));
        assert_eq!(check(Ok(&replaced)), Err(CapabilityError::PermissionDenied));
        assert!(!lost_shared_connection(&requested, Ok(&replaced)));

        let mut renewed = requested.clone();
        renewed.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        assert_eq!(check(Ok(&renewed)), Err(CapabilityError::PermissionDenied));

        let mut inspect_changed = requested.clone();
        inspect_changed.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        inspect_changed.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        assert_eq!(check(Ok(&inspect_changed)), Ok(()));
    }
}
