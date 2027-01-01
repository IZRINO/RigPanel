//! Production [`DevicePatchExecutor`] backed by `PlatformContext`, the live
//! `Dashboard` snapshot, persistent `RGP3` worker `CompareAndCommit` sessions,
//! and topology-proven `CoreAudioEndpointController` endpoints.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::controls::{
    ApplyResult, Controls, SessionBinding, apply_custom_setting_with, apply_indexed_setting_with,
    apply_setting_with, controls_for_settings_with, read_indexed_settings_with,
    sub_device_grant_state_with,
};
use crate::macros::{
    CoreAudioBackend, CoreAudioEndpointController, DevicePatchExecutor, WindowsCoreAudioBackend,
};
use crate::profiles::{ApplyOutcome, TargetAvailability};
use crate::{Dashboard, ModelRow, PlatformContext};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, LogicalDeviceId, OnboardMacroIr, PatchSelector, Setting,
    SettingKey, SettingValue, UsbId, Value,
};
use rigpanel_plugin_host::protocol::scoped_wire::direct_write_scope;
use rigpanel_plugin_package::loader::Package;
use rigpanel_transports::AudioEndpointFlow;

struct CachedReading {
    binding: SessionBinding,
    value: SettingValue,
}

enum CoreAudioSlot {
    Windows(CoreAudioEndpointController<WindowsCoreAudioBackend>),
    Custom(CoreAudioEndpointController<Box<dyn CoreAudioBackend + Send>>),
}

impl CoreAudioSlot {
    fn as_executor(&self) -> &dyn DevicePatchExecutor {
        match self {
            Self::Windows(ctrl) => ctrl,
            Self::Custom(ctrl) => ctrl,
        }
    }

    fn as_executor_mut(&mut self) -> &mut dyn DevicePatchExecutor {
        match self {
            Self::Windows(ctrl) => ctrl,
            Self::Custom(ctrl) => ctrl,
        }
    }
}

impl CoreAudioBackend for Box<dyn CoreAudioBackend + Send> {
    fn resolve_target(
        &self,
        target: rigpanel_transports::CoreAudioTarget,
    ) -> Result<rigpanel_transports::CoreAudioEndpoint, rigpanel_transports::CoreAudioError> {
        (**self).resolve_target(target)
    }

    fn read_state(
        &self,
        endpoint: &rigpanel_transports::CoreAudioEndpoint,
    ) -> Result<rigpanel_transports::CoreAudioEndpointState, rigpanel_transports::CoreAudioError>
    {
        (**self).read_state(endpoint)
    }

    fn write_volume(
        &self,
        endpoint: &rigpanel_transports::CoreAudioEndpoint,
        volume: f32,
    ) -> Result<f32, rigpanel_transports::CoreAudioError> {
        (**self).write_volume(endpoint, volume)
    }

    fn write_mute(
        &self,
        endpoint: &rigpanel_transports::CoreAudioEndpoint,
        mute: bool,
    ) -> Result<bool, rigpanel_transports::CoreAudioError> {
        (**self).write_mute(endpoint, mute)
    }
}

/// Real control-plane executor for Profiles, Foreground Linkage,
/// `DeviceControlBackend`, and `OnboardFirmwareBackend`.
///
/// Safety guarantees:
/// - Offline, missing, ambiguous, unauthorized, unverified, or unsupported
///   targets return `NotExecuted` with zero speculative writes.
/// - All plugin writes go through `RGP3` persistent worker `CompareAndCommit`.
/// - Single-use cached `Controls` bindings avoid redundant `ReadAll` calls
///   between `read_verified` and the immediately following `apply_setting`
///   without ever reusing a binding across writes.
/// - `apply_onboard_macro` strictly requires `GrantClass::Onboard` and
///   never falls back to `HostOSBackend`.
pub struct PlatformControlExecutor {
    ctx: PlatformContext,
    dashboard: Dashboard,
    core_audio: CoreAudioSlot,
    cached_reads: Mutex<BTreeMap<(LogicalDeviceId, SettingKey), CachedReading>>,
}

impl PlatformControlExecutor {
    pub fn new(ctx: PlatformContext, dashboard: Dashboard) -> Self {
        Self {
            ctx,
            dashboard,
            core_audio: CoreAudioSlot::Windows(CoreAudioEndpointController::windows()),
            cached_reads: Mutex::new(BTreeMap::new()),
        }
    }

    /// Construct with an injectable [`CoreAudioBackend`] for deterministic tests.
    pub fn with_core_audio_backend(
        ctx: PlatformContext,
        dashboard: Dashboard,
        backend: Box<dyn CoreAudioBackend + Send>,
    ) -> Self {
        Self {
            ctx,
            dashboard,
            core_audio: CoreAudioSlot::Custom(CoreAudioEndpointController::new(backend)),
            cached_reads: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn context(&self) -> &PlatformContext {
        &self.ctx
    }

    pub fn dashboard(&self) -> &Dashboard {
        &self.dashboard
    }

    /// Replace the live `Dashboard` snapshot and drop any cached session
    /// bindings so stale authorization/connection epochs are never reused.
    pub fn set_dashboard(&mut self, dashboard: Dashboard) {
        self.dashboard = dashboard;
        self.clear_cached_reads();
    }

    /// Explicitly register a topology-proven USB CoreAudio endpoint.
    /// Never registers default endpoints or grants authority implicitly.
    pub fn register_core_audio_endpoint(
        &mut self,
        target: LogicalDeviceId,
        usb: UsbId,
        flow: AudioEndpointFlow,
        authorized: bool,
    ) {
        match &mut self.core_audio {
            CoreAudioSlot::Windows(ctrl) => ctrl.register_endpoint(target, usb, flow, authorized),
            CoreAudioSlot::Custom(ctrl) => ctrl.register_endpoint(target, usb, flow, authorized),
        }
    }

    pub fn remove_core_audio_endpoint(&mut self, target: &LogicalDeviceId) {
        match &mut self.core_audio {
            CoreAudioSlot::Windows(ctrl) => ctrl.remove_endpoint(target),
            CoreAudioSlot::Custom(ctrl) => ctrl.remove_endpoint(target),
        }
    }

    /// Flash an [`OnboardMacroIr`] into `PatchSelector::MacroSlot { slot, profile }`
    /// using `GrantClass::Onboard`, v4 `encode`, `WorkerFence`,
    /// `CompareAndCommit`, and `ReadbackRule::Normalized`.
    pub fn apply_onboard_macro_in_profile(
        &mut self,
        target: &LogicalDeviceId,
        slot: u16,
        profile: Option<u16>,
        ir: &OnboardMacroIr,
    ) -> ApplyOutcome {
        if let Err(err) = ir.validate_standalone() {
            return ApplyOutcome::not_executed(format!("invalid onboard macro IR: {err}"));
        }
        let selector = PatchSelector::MacroSlot { slot, profile };
        if let Err(err) = selector.validate() {
            return ApplyOutcome::not_executed(format!("invalid macro slot selector: {err}"));
        }
        let key = SettingKey::Indexed {
            capability: CapabilityId::MacroOnboard,
            selector: selector.clone(),
        };
        let row = match self.resolve_ready_row(target, &key) {
            Ok(row) => row.clone(),
            Err(avail) => {
                return ApplyOutcome::not_executed(format!("onboard target not ready ({avail:?})"));
            }
        };
        let Some(manifest_err) = self.with_verified_package(&row, |pkg| {
            let Some(spec) = pkg.manifest().onboard_macro.as_ref() else {
                return Some("plugin does not declare [onboard_macro]".to_owned());
            };
            if let Err(err) = ir.validate_against(spec) {
                return Some(format!(
                    "onboard macro incompatible with device spec: {err}"
                ));
            }
            if let Err(err) =
                pkg.manifest()
                    .validate_selector(CapabilityId::MacroOnboard, Some(&selector), true)
            {
                return Some(format!("onboard macro slot selector rejected: {err}"));
            }
            None
        }) else {
            return ApplyOutcome::not_executed("verified plugin package unavailable");
        };
        if let Some(detail) = manifest_err {
            return ApplyOutcome::not_executed(detail);
        }
        let has_onboard_grant = if target.discriminator.is_some() {
            row.content_sha256
                .as_deref()
                .and_then(|sha| {
                    sub_device_grant_state_with(&self.ctx, &row.plugin_id, sha, target).ok()
                })
                .is_some_and(|state| state.permissions.settings.onboard)
        } else {
            row.direct_permissions.settings.onboard
        };
        if !has_onboard_grant {
            return ApplyOutcome::not_executed("missing GrantClass::Onboard permission");
        }

        let desired_setting =
            match Setting::from_value(CapabilityId::MacroOnboard, &Value::OnboardMacro(ir.clone()))
            {
                Ok(setting) => setting,
                Err(err) => {
                    return ApplyOutcome::not_executed(format!(
                        "invalid onboard macro value: {err}"
                    ));
                }
            };
        let desired_normalized = match Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(ir.normalize()),
        ) {
            Ok(setting) => setting,
            Err(err) => {
                return ApplyOutcome::not_executed(format!(
                    "invalid normalized onboard macro value: {err}"
                ));
            }
        };

        let cached = self.take_cached_read(target, &key);
        let (binding, expected_value) = match cached {
            Some(entry) => (entry.binding, entry.value),
            None => match self.read_plugin_setting(&row, target, &key) {
                Ok(Some((binding, value))) => (binding, value),
                Ok(None) => {
                    return ApplyOutcome::unverified_not_restored(
                        "missing baseline reading for onboard macro slot",
                    );
                }
                Err(err) => return map_read_error_outcome(err),
            },
        };
        let SettingValue::Indexed {
            setting: expected_setting,
            ..
        } = expected_value
        else {
            return ApplyOutcome::unverified_not_restored(
                "unexpected baseline reading type for onboard macro slot",
            );
        };

        let result = apply_indexed_setting_with(
            &self.ctx,
            &binding,
            selector.clone(),
            expected_setting,
            desired_setting,
        );
        map_apply_result(
            result,
            SettingValue::Indexed {
                selector,
                setting: desired_normalized,
            },
        )
    }

    fn clear_cached_reads(&self) {
        if let Ok(mut guard) = self.cached_reads.lock() {
            guard.clear();
        }
    }

    fn store_cached_read(&self, target: &LogicalDeviceId, key: &SettingKey, entry: CachedReading) {
        if let Ok(mut guard) = self.cached_reads.lock() {
            guard.insert((target.clone(), key.clone()), entry);
        }
    }

    fn take_cached_read(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Option<CachedReading> {
        self.cached_reads
            .lock()
            .ok()?
            .remove(&(target.clone(), key.clone()))
    }

    fn match_rows(&self, target: &LogicalDeviceId) -> Vec<&ModelRow> {
        self.dashboard
            .devices
            .iter()
            .filter(|row| {
                if let Some(logical) = &row.telemetry.logical_device {
                    if logical == target {
                        return true;
                    }
                    // Allow matching a base LogicalDeviceId against a receiver
                    // row only when targeting a sub-device discriminator of the
                    // same plugin.
                    return target.discriminator.is_some()
                        && row.plugin_id == target.plugin_id
                        && row.telemetry.subdevice_slot.is_none();
                }
                row.plugin_id == target.plugin_id && target.discriminator.is_none()
            })
            .collect()
    }

    fn row_supports_key(&self, row: &ModelRow, key: &SettingKey) -> bool {
        match key {
            SettingKey::Standard(cap) => row.declared_capabilities.contains(cap),
            SettingKey::Indexed { capability, .. } => {
                row.declared_capabilities.contains(capability)
            }
            SettingKey::Custom(custom) => {
                custom.plugin_id == row.plugin_id
                    && row.custom_settings.iter().any(|desc| desc.id == custom.id)
            }
        }
    }

    fn with_verified_package<R>(&self, row: &ModelRow, f: impl FnOnce(&Package) -> R) -> Option<R> {
        let expected_sha = row.content_sha256.as_deref()?;
        let registry = self.ctx.plugin_cache().for_id_verified(&row.plugin_id);
        let package = registry.find(&row.plugin_id)?;
        (package.content_sha256() == expected_sha).then(|| f(package))
    }

    fn check_plugin_target(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> TargetAvailability {
        let matches = self.match_rows(target);
        match matches.as_slice() {
            [] => TargetAvailability::Offline,
            [row] => self.check_single_row(row, target, key),
            _ => TargetAvailability::Ambiguous,
        }
    }

    fn check_single_row(
        &self,
        row: &ModelRow,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> TargetAvailability {
        if !row.connected || row.connected_count == 0 {
            return TargetAvailability::Offline;
        }
        if row.connected_count > 1 {
            return TargetAvailability::Ambiguous;
        }
        if row.content_sha256.is_none() || row.connection_epoch.is_none() {
            return TargetAvailability::Unverified;
        }
        if !self.row_supports_key(row, key) {
            return TargetAvailability::Unsupported;
        }
        let perms = if target.discriminator.is_some() {
            let Some(sha) = row.content_sha256.as_deref() else {
                return TargetAvailability::Unverified;
            };
            match sub_device_grant_state_with(&self.ctx, &row.plugin_id, sha, target) {
                Ok(state) => state.permissions,
                Err(_) => return TargetAvailability::Unauthorized,
            }
        } else {
            if row.direct_authorization.is_none() {
                return TargetAvailability::Unauthorized;
            }
            row.direct_permissions
        };
        if !perms.settings.read {
            return TargetAvailability::Unauthorized;
        }
        let scope_unauthorized = self
            .with_verified_package(row, |package| {
                direct_write_scope(package.manifest(), key)
                    .is_ok_and(|class| !perms.settings.permits(class))
            })
            .unwrap_or(false);
        if scope_unauthorized {
            return TargetAvailability::Unauthorized;
        }
        TargetAvailability::Ready
    }

    fn resolve_ready_row(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<&ModelRow, TargetAvailability> {
        let matches = self.match_rows(target);
        match matches.as_slice() {
            [] => Err(TargetAvailability::Offline),
            [row] => {
                let avail = self.check_single_row(row, target, key);
                if avail == TargetAvailability::Ready {
                    Ok(*row)
                } else {
                    Err(avail)
                }
            }
            _ => Err(TargetAvailability::Ambiguous),
        }
    }

    fn should_use_core_audio(&self, target: &LogicalDeviceId, key: &SettingKey) -> bool {
        if !matches!(
            key,
            SettingKey::Standard(CapabilityId::AudioDeviceVolume | CapabilityId::AudioDeviceMute)
        ) {
            return false;
        }
        let plugin_avail = self.check_plugin_target(target, key);
        matches!(
            plugin_avail,
            TargetAvailability::Offline | TargetAvailability::Unsupported
        ) && self.core_audio.as_executor().check_target(target, key) != TargetAvailability::Offline
    }

    fn read_plugin_setting(
        &self,
        row: &ModelRow,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<(SessionBinding, SettingValue)>, CapabilityError> {
        let controls: Controls = match key {
            SettingKey::Indexed {
                capability,
                selector,
            } => read_indexed_settings_with(&self.ctx, row, vec![(*capability, selector.clone())])?,
            SettingKey::Standard(_) | SettingKey::Custom(_) => {
                controls_for_settings_with(&self.ctx, row)?
            }
        };
        let binding = if target.discriminator.is_some() {
            let sha = row
                .content_sha256
                .as_deref()
                .ok_or(CapabilityError::PermissionDenied)?;
            let sub = sub_device_grant_state_with(&self.ctx, &row.plugin_id, sha, target)?;
            controls
                .binding
                .with_sub_device(target, sub.authorization)?
        } else {
            controls.binding
        };
        let value = match key {
            SettingKey::Standard(cap) => {
                let Some((_, reading)) = controls.readings.into_iter().find(|(id, _)| id == cap)
                else {
                    return Ok(None);
                };
                Some(SettingValue::Standard(reading?))
            }
            SettingKey::Indexed {
                capability,
                selector,
            } => {
                let Some((_, found_selector, reading)) = controls
                    .indexed_readings
                    .into_iter()
                    .find(|(id, sel, _)| id == capability && sel == selector)
                else {
                    return Ok(None);
                };
                Some(SettingValue::Indexed {
                    selector: found_selector,
                    setting: reading?,
                })
            }
            SettingKey::Custom(custom_key) => {
                let Some((found_key, reading)) = controls
                    .custom_readings
                    .into_iter()
                    .find(|(k, _)| k == custom_key)
                else {
                    return Ok(None);
                };
                Some(SettingValue::Custom {
                    key: found_key,
                    value: reading?,
                })
            }
        };
        Ok(value.map(|val| (binding, val)))
    }
}

impl DevicePatchExecutor for PlatformControlExecutor {
    fn check_target(&self, target: &LogicalDeviceId, key: &SettingKey) -> TargetAvailability {
        if self.should_use_core_audio(target, key) {
            return self.core_audio.as_executor().check_target(target, key);
        }
        self.check_plugin_target(target, key)
    }

    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        if self.should_use_core_audio(target, key) {
            return self.core_audio.as_executor().read_verified(target, key);
        }
        let row = self
            .resolve_ready_row(target, key)
            .map_err(availability_to_error)?;
        let Some((binding, value)) = self.read_plugin_setting(row, target, key)? else {
            return Ok(None);
        };
        self.store_cached_read(
            target,
            key,
            CachedReading {
                binding,
                value: value.clone(),
            },
        );
        Ok(Some(value))
    }

    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome {
        let key = value.key();
        if self.should_use_core_audio(target, &key) {
            return self
                .core_audio
                .as_executor_mut()
                .apply_setting(target, value);
        }
        let row = match self.resolve_ready_row(target, &key) {
            Ok(row) => row.clone(),
            Err(avail) => {
                return ApplyOutcome::not_executed(format!("target not ready ({avail:?})"));
            }
        };
        let cached = self.take_cached_read(target, &key);
        let (binding, expected) = match cached {
            Some(entry) => (entry.binding, entry.value),
            None => match self.read_plugin_setting(&row, target, &key) {
                Ok(Some((binding, current))) => (binding, current),
                Ok(None) => {
                    return ApplyOutcome::unverified_not_restored(
                        "missing verified baseline reading before write",
                    );
                }
                Err(err) => return map_read_error_outcome(err),
            },
        };
        let result = match (&expected, value) {
            (SettingValue::Standard(exp), SettingValue::Standard(des)) => {
                apply_setting_with(&self.ctx, &binding, exp.clone(), des.clone())
            }
            (
                SettingValue::Indexed {
                    selector: exp_sel,
                    setting: exp,
                },
                SettingValue::Indexed {
                    selector: des_sel,
                    setting: des,
                },
            ) if exp_sel == des_sel => apply_indexed_setting_with(
                &self.ctx,
                &binding,
                des_sel.clone(),
                exp.clone(),
                des.clone(),
            ),
            (
                SettingValue::Custom {
                    key: exp_key,
                    value: exp,
                },
                SettingValue::Custom {
                    key: des_key,
                    value: des,
                },
            ) if exp_key == des_key => {
                apply_custom_setting_with(&self.ctx, &binding, des_key, exp, des.clone())
            }
            _ => {
                return ApplyOutcome::not_executed(
                    "baseline reading kind does not match desired value",
                );
            }
        };
        map_apply_result(result, value.clone())
    }

    fn apply_onboard_macro(
        &mut self,
        target: &LogicalDeviceId,
        slot: u16,
        ir: &OnboardMacroIr,
    ) -> ApplyOutcome {
        self.apply_onboard_macro_in_profile(target, slot, None, ir)
    }
}

fn availability_to_error(avail: TargetAvailability) -> CapabilityError {
    match avail {
        TargetAvailability::Offline => CapabilityError::TargetInvalid,
        TargetAvailability::Unauthorized => CapabilityError::PermissionDenied,
        TargetAvailability::Ambiguous => CapabilityError::TargetAmbiguous,
        TargetAvailability::Unsupported => CapabilityError::UnsupportedCapability,
        TargetAvailability::Unverified | TargetAvailability::Ready => CapabilityError::Unconfirmed,
    }
}

fn map_read_error_outcome(err: CapabilityError) -> ApplyOutcome {
    match err {
        CapabilityError::Unconfirmed
        | CapabilityError::TimedOut
        | CapabilityError::ReadbackMismatch
        | CapabilityError::CleanupPending
        | CapabilityError::WorkerExited
        | CapabilityError::WorkerIo
        | CapabilityError::WorkerFailed
        | CapabilityError::InvalidResponse
        | CapabilityError::ResponseTooLarge => {
            ApplyOutcome::unverified_not_restored(format!("baseline read uncertain: {err}"))
        }
        _ => ApplyOutcome::not_executed(format!("baseline read rejected: {err}")),
    }
}

fn map_apply_result(
    result: Result<ApplyResult, CapabilityError>,
    verified_value: SettingValue,
) -> ApplyOutcome {
    match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
            ApplyOutcome::verified(verified_value)
        }
        Ok(ApplyResult::Unconfirmed) => {
            ApplyOutcome::unverified_not_restored("write unconfirmed; state not restored")
        }
        Err(
            err @ (CapabilityError::Unconfirmed
            | CapabilityError::TimedOut
            | CapabilityError::ReadbackMismatch
            | CapabilityError::CleanupPending
            | CapabilityError::WorkerExited
            | CapabilityError::WorkerIo
            | CapabilityError::WorkerFailed
            | CapabilityError::InvalidResponse
            | CapabilityError::ResponseTooLarge),
        ) => ApplyOutcome::unverified_not_restored(format!("{err}")),
        Err(err) => ApplyOutcome::not_executed(format!("{err}")),
    }
}
