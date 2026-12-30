use super::*;
use serde::{Serialize, de::DeserializeOwned};
use std::fs::{File, OpenOptions, TryLockError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

mod scoped;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use scoped::PureAuralCandidateFixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use scoped::set_test_worker_executable;
pub use scoped::{
    SubDeviceGrantState, apply_custom_setting, apply_custom_setting_with,
    apply_indexed_setting_with, controls_direct, controls_direct_with, controls_for_settings,
    controls_for_settings_with, inspect_direct, inspect_direct_for_model,
    inspect_direct_for_model_with, inspect_direct_with_context, probe_sub_devices_with,
    read_indexed_settings_with, revoke_sub_device_grant_with, save_sub_device_grant_with,
    sub_device_grant_state_with, subscribe_reports_with, unsubscribe_reports_with,
};

pub use rigpanel_plugin_host::protocol::ControlPermissions;
pub use rigpanel_plugin_host::protocol::scoped_wire::ApplyResult;

/// Checks an EQ band's Q2.30 biquad stability for a declared sample rate
/// without touching the device, grants or local storage.
pub fn check_eq_band_encoding(sample_rate_hz: u32, band: &EqBand) -> Result<(), CapabilityError> {
    band.peaking_biquad_q2_30(sample_rate_hz).map(|_| ())
}

#[derive(Clone)]
pub struct SessionBinding {
    plugin_id: String,
    content_sha256: Option<String>,
    usb: UsbId,
    attachment: AttachmentProof,
    contexts: Vec<(SettingKey, u64)>,
    direct: Option<scoped::DirectBinding>,
    active: Arc<AtomicBool>,
}

impl SessionBinding {
    pub fn attachment(&self) -> &AttachmentProof {
        &self.attachment
    }

    pub fn usb(&self) -> UsbId {
        self.usb
    }

    /// Derive an isolated sub-device binding bound to the same physical receiver
    /// attachment proof and one validated `LogicalDeviceId` discriminator.
    pub fn with_sub_device(
        &self,
        logical_device: &LogicalDeviceId,
        sub_generation: DirectAuthorizationEpoch,
    ) -> Result<Self, CapabilityError> {
        logical_device
            .validate()
            .map_err(|_| CapabilityError::ConstraintViolation)?;
        if logical_device.plugin_id != self.plugin_id {
            return Err(CapabilityError::PermissionDenied);
        }
        let Some(discriminator) = logical_device.discriminator.as_deref() else {
            return Err(CapabilityError::ConstraintViolation);
        };
        let mut cloned = self.clone();
        cloned.attachment =
            AttachmentProof::with_sub_device(self.attachment.as_raw(), discriminator);
        if let Some(direct) = cloned.direct.as_mut() {
            direct.generation = sub_generation.0;
        }
        Ok(cloned)
    }

    /// Reconcile an open device page with current discovery and consent metadata.
    pub fn matches_model(&self, row: &ModelRow) -> bool {
        self.attachment.sub_device().is_none()
            && self.matches_physical_model(row)
            && self.content_sha256.is_some()
            && self.direct.as_ref().is_some_and(|direct| {
                row.direct_permissions.settings.read
                    && row.direct_authorization == Some(DirectAuthorizationEpoch(direct.generation))
            })
    }

    /// Reconcile a sub-device binding against its own independent `LogicalDeviceId`
    /// and authorization generation so siblings can never bleed into each other.
    pub fn matches_sub_device(
        &self,
        row: &ModelRow,
        logical_device: &LogicalDeviceId,
        sub_generation: DirectAuthorizationEpoch,
    ) -> bool {
        self.matches_physical_model(row)
            && logical_device.plugin_id == self.plugin_id
            && logical_device.discriminator.is_some()
            && self.attachment.sub_device() == logical_device.discriminator.as_deref()
            && self
                .direct
                .as_ref()
                .is_some_and(|direct| direct.generation == sub_generation.0)
    }

    fn matches_physical_model(&self, row: &ModelRow) -> bool {
        self.check_active().is_ok()
            && self.plugin_id == row.plugin_id
            && self.content_sha256 == row.content_sha256
            && self.usb
                == UsbId {
                    vid: row.vendor_id,
                    pid: row.product_id,
                }
            && row.connected
            && row.connected_count == 1
            && row
                .connection_epoch
                .as_ref()
                .is_some_and(|epoch| epoch.0.matches_hid_target(self.attachment.as_raw()))
    }

    /// Prove a desktop observation against the requesting snapshot.
    /// This does not renew the binding or grant write authority.
    pub fn matches_external_read(&self, row: &ModelRow) -> bool {
        self.matches_physical_model(row)
            && row.content_sha256.is_some()
            && row
                .hid_topology
                .as_ref()
                .is_some_and(|topology| topology.contains_target(self.attachment.as_raw()))
            && self.direct.as_ref().is_some_and(|direct| {
                row.direct_permissions.settings.read
                    && row.direct_authorization == Some(DirectAuthorizationEpoch(direct.generation))
            })
    }

    fn setting_context(&self, key: &SettingKey) -> Option<u64> {
        self.contexts
            .iter()
            .find_map(|(other, context)| (other == key).then_some(*context))
    }

    fn check_active(&self) -> Result<(), CapabilityError> {
        if self.active.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(CapabilityError::TargetInvalid)
        }
    }

    fn invalidate(&self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

pub struct Controls {
    pub binding: SessionBinding,
    pub readings: Vec<(CapabilityId, Result<Setting, CapabilityError>)>,
    pub indexed_readings: Vec<(
        CapabilityId,
        PatchSelector,
        Result<Setting, CapabilityError>,
    )>,
    pub firmware: Option<FirmwareVersion>,
    pub direct_permissions: ControlPermissions,
    pub descriptors: Vec<OwnedCapabilityDescriptor>,
    pub writable: Vec<CapabilityId>,
    pub indexed_writable: Vec<(CapabilityId, PatchSelector)>,
    pub custom_descriptors: Vec<ExternalSetting>,
    pub custom_readings: Vec<(CustomSettingKey, Result<CustomValue, CapabilityError>)>,
    pub custom_writable: Vec<CustomSettingKey>,
    pub eq_sample_rate_hz: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MouseProfile {
    Number(i64),
    Label(String),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MouseSummary {
    pub dpi: Option<(u32, u32)>,
    pub report_rate_hz: Option<u32>,
    pub profile: Option<MouseProfile>,
}

impl Controls {
    pub fn active_dpi_stage_index(&self) -> Option<u16> {
        self.readings.iter().find_map(|(capability, reading)| {
            if *capability != CapabilityId::MouseDpiActive {
                return None;
            }
            let Ok(Setting::Canonical {
                value: Value::Integer(stage),
                ..
            }) = reading
            else {
                return None;
            };
            (1..=8)
                .contains(stage)
                .then_some(u16::try_from(*stage - 1).ok())?
        })
    }

    /// Extract verified mouse summary fields without falling back to stage 0
    /// when `mouse.dpi.active` is missing or unmatched.
    pub fn mouse_summary(&self) -> MouseSummary {
        let mut mouse = MouseSummary::default();
        for (capability, reading) in &self.readings {
            let Ok(Setting::Canonical { value, .. }) = reading else {
                continue;
            };
            match (capability, value) {
                (CapabilityId::MousePollingRate, Value::Integer(hz)) => {
                    mouse.report_rate_hz = u32::try_from(*hz).ok();
                }
                (CapabilityId::MousePollingRate, Value::Choice(choice)) => {
                    mouse.report_rate_hz = parse_physical_choice(*capability, choice)
                        .and_then(|hz| u32::try_from(hz).ok());
                }
                (CapabilityId::DeviceActiveProfile, Value::Integer(profile)) => {
                    mouse.profile = Some(MouseProfile::Number(*profile));
                }
                (CapabilityId::DeviceActiveProfile, Value::Choice(profile)) => {
                    mouse.profile = Some(MouseProfile::Label(profile.clone()));
                }
                _ => {}
            }
        }
        if let Some(wanted) = self.active_dpi_stage_index() {
            mouse.dpi = self
                .indexed_readings
                .iter()
                .find_map(|(cap, selector, reading)| {
                    if *cap != CapabilityId::MouseDpiStage {
                        return None;
                    }
                    let PatchSelector::Stage { index } = selector else {
                        return None;
                    };
                    if *index != wanted {
                        return None;
                    }
                    let Ok(Setting::Canonical { value, .. }) = reading else {
                        return None;
                    };
                    let (x, y) = value.as_dpi_stage()?;
                    Some((u32::try_from(x).ok()?, u32::try_from(y).ok()?))
                });
        }
        mouse
    }

    pub fn custom_descriptor(&self, key: &CustomSettingKey) -> Option<&ExternalSetting> {
        if key.plugin_id != self.binding.plugin_id {
            return None;
        }
        self.custom_descriptors
            .iter()
            .find(|desc| desc.id == key.id)
    }

    pub fn custom_reading(
        &self,
        key: &CustomSettingKey,
    ) -> Option<Result<&CustomValue, CapabilityError>> {
        self.custom_readings
            .iter()
            .find(|(other, _)| other == key)
            .map(|(_, value)| value.as_ref().map_err(|error| *error))
    }

    pub fn can_write_custom(&self, key: &CustomSettingKey) -> bool {
        self.custom_writable.contains(key)
    }
}

#[cfg(feature = "test-fixtures")]
const FIXTURE_EVIDENCE: rigpanel_plugin_api::EvidenceRef =
    rigpanel_plugin_api::EvidenceRef("offline fixture");
#[cfg(feature = "test-fixtures")]
const FIXTURE_READ_ADJUST: &[(Operation, GrantClass)] = &[
    (Operation::Read, GrantClass::Inspect),
    (Operation::Write, GrantClass::Adjust),
];
#[cfg(feature = "test-fixtures")]
const FIXTURE_READ_ONBOARD: &[(Operation, GrantClass)] = &[
    (Operation::Read, GrantClass::Inspect),
    (Operation::Write, GrantClass::Onboard),
];
#[cfg(feature = "test-fixtures")]
const FIXTURE_DESCRIPTORS: &[CapabilityDescriptor] = &[
    CapabilityDescriptor {
        id: CapabilityId::DeviceFirmwareVersion,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: rigpanel_plugin_api::FIRMWARE_VERSION,
        access: &[(Operation::Read, GrantClass::Inspect)],
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioDeviceVolume,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Integer {
            unit: Unit::Percent,
            min: 0,
            max: 100,
            step: 1,
        },
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioOutputGain,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Choice(&["low", "medium", "high"]),
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioAmplifierMode,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Choice(&["class_h", "class_ab"]),
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioDigitalFilter,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Choice(&[
            "fast_ll",
            "fast_pc",
            "slow_ll",
            "slow_pc",
            "non_oversampling",
        ]),
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioMicGain,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 3,
        },
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioChannelBalance,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Integer {
            unit: Unit::Percent,
            min: -50,
            max: 50,
            step: 1,
        },
        access: FIXTURE_READ_ADJUST,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
    CapabilityDescriptor {
        id: CapabilityId::AudioPeq,
        scope: rigpanel_plugin_api::TargetRole::PhysicalDevice,
        value: ValueSpec::Peq,
        access: FIXTURE_READ_ONBOARD,
        atomic_unit: rigpanel_plugin_api::AtomicUnit::PhysicalDevice,
        readback: rigpanel_plugin_api::ReadbackRule::Exact,
        evidence: FIXTURE_EVIDENCE,
    },
];

#[cfg(feature = "test-fixtures")]
impl Controls {
    /// Generates readings for native UI tests without I/O. Its binding cannot be dispatched.
    #[doc(hidden)]
    pub fn fixture(values: Vec<Setting>, firmware: Option<FirmwareVersion>) -> Self {
        let readings = values
            .into_iter()
            .map(|value| (value.capability(), Ok(value)))
            .collect::<Vec<_>>();
        let writable = readings.iter().map(|(id, _)| *id).collect();
        let descriptors = readings
            .iter()
            .map(|(id, _)| {
                let descriptor = FIXTURE_DESCRIPTORS
                    .iter()
                    .find(|descriptor| descriptor.id == *id)
                    .expect("fixture capability");
                rigpanel_plugin_api::DescriptorView::from(descriptor).into()
            })
            .collect();
        Self {
            binding: SessionBinding {
                plugin_id: String::new(),
                content_sha256: None,
                usb: UsbId { vid: 0, pid: 0 },
                attachment: AttachmentProof::from_raw([0; 8]),
                contexts: Vec::new(),
                direct: None,
                active: Arc::new(AtomicBool::new(false)),
            },
            readings,
            indexed_readings: Vec::new(),
            firmware,
            direct_permissions: ControlPermissions::default(),
            descriptors,
            writable,
            indexed_writable: Vec::new(),
            custom_descriptors: Vec::new(),
            custom_readings: Vec::new(),
            custom_writable: Vec::new(),
            eq_sample_rate_hz: Some(96_000),
        }
    }

    #[doc(hidden)]
    pub fn with_fixture_direct(
        mut self,
        permissions: ControlPermissions,
        capabilities: &[CapabilityId],
    ) -> Self {
        self.binding
            .content_sha256
            .get_or_insert_with(|| "0".repeat(64));
        self.direct_permissions = permissions;
        self.binding.direct = Some(scoped::DirectBinding::fixture(capabilities));
        self
    }

    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn fixture_workbench(
        plugin_id: &str,
        permissions: ControlPermissions,
        descriptors: Vec<OwnedCapabilityDescriptor>,
        readings: Vec<(CapabilityId, Result<Setting, CapabilityError>)>,
        writable: Vec<CapabilityId>,
        indexed_readings: Vec<(
            CapabilityId,
            PatchSelector,
            Result<Setting, CapabilityError>,
        )>,
        indexed_writable: Vec<(CapabilityId, PatchSelector)>,
    ) -> Self {
        Self {
            binding: SessionBinding {
                plugin_id: plugin_id.to_owned(),
                content_sha256: Some("0".repeat(64)),
                usb: UsbId { vid: 0, pid: 0 },
                attachment: AttachmentProof::from_raw([0; 8]),
                contexts: Vec::new(),
                direct: Some(scoped::DirectBinding::fixture(&[])),
                active: Arc::new(AtomicBool::new(false)),
            },
            readings,
            indexed_readings,
            firmware: None,
            direct_permissions: permissions,
            descriptors,
            writable,
            indexed_writable,
            custom_descriptors: Vec::new(),
            custom_readings: Vec::new(),
            custom_writable: Vec::new(),
            eq_sample_rate_hz: None,
        }
    }
}

fn decode<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, CapabilityError> {
    let body = serde_json::from_str(text).map_err(|_| CapabilityError::InvalidResponse)?;
    if encode(&body)? != text {
        return Err(CapabilityError::InvalidResponse);
    }
    Ok(body)
}

fn encode<T: Serialize>(value: &T) -> Result<String, CapabilityError> {
    serde_json::to_string(value).map_err(|_| CapabilityError::InvalidResponse)
}

fn lock_named(root: &Path, name: &str, from_worker: bool) -> Result<File, CapabilityError> {
    let directory = lock_directory(root)?;
    fs::create_dir_all(&directory).map_err(|_| CapabilityError::GrantUnavailable)?;
    let domain = if from_worker { "worker" } else { "host" };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{name}.{domain}.lock")))
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => CapabilityError::Busy,
        TryLockError::Error(_) => CapabilityError::GrantUnavailable,
    })?;
    Ok(file)
}

pub(super) fn lock_directory(root: &Path) -> Result<PathBuf, CapabilityError> {
    Ok(root
        .parent()
        .ok_or(CapabilityError::GrantUnavailable)?
        .join("locks"))
}

pub(super) fn lock_external_grants(
    root: &Path,
    id: &str,
    from_worker: bool,
) -> Result<File, CapabilityError> {
    if !rigpanel_plugin_api::valid_plugin_id(id) {
        return Err(CapabilityError::PermissionDenied);
    }
    lock_named(root, &format!("{id}.external-grant"), from_worker)
}

pub(super) fn lock_plugin_management(root: &Path) -> Result<File, CapabilityError> {
    lock_named(root, "plugin-directory", false)
}

pub(super) fn lock_plugin_sources(root: &Path) -> Result<File, CapabilityError> {
    lock_named(root, "plugin-sources", false)
}

fn model_lock_name(usb: rigpanel_devices::UsbId) -> Option<&'static str> {
    // Keep the on-disk lock name shared with 0.1.0 after the PureAural slot retires.
    if usb.vid == 0x3302 && usb.pid == 0x4322 {
        Some("nicehck.pureaural")
    } else {
        None
    }
}

pub(super) fn lock(
    root: &Path,
    package: &rigpanel_plugin_package::loader::Package,
    usb: UsbId,
    from_worker: bool,
) -> Result<(File, Option<File>), CapabilityError> {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let grant_lock = Some(lock_external_grants(root, id, from_worker)?);
    // All adapters for this USB model share the same physical-operation lock.
    // Use the legacy model lock name when one exists for that VID:PID.
    let device = if let Some(name) = model_lock_name(usb) {
        lock_named(root, name, from_worker)?
    } else {
        lock_named(
            root,
            &format!("usb-{:04x}-{:04x}", usb.vid, usb.pid),
            from_worker,
        )?
    };
    Ok((device, grant_lock))
}

fn root() -> Result<PathBuf, CapabilityError> {
    grant_root().map_err(|_| CapabilityError::GrantUnavailable)
}

pub(super) fn control_package<'a>(
    root: &Path,
    registry: &'a Registry,
    id: &str,
    expected: Option<&str>,
) -> Result<&'a rigpanel_plugin_package::loader::Package, CapabilityError> {
    let Some(package) = registry.find(id) else {
        return Err(
            if expected.is_some() || external::has_grant_record(root, id) {
                CapabilityError::PermissionDenied
            } else {
                CapabilityError::UnsupportedCapability
            },
        );
    };
    registry::expect_fingerprint(package, expected)
}

fn call_worker_with_supervisor(
    supervisor: Option<&host::WorkerSupervisor>,
    root: &Path,
    package: &rigpanel_plugin_package::loader::Package,
    usb: UsbId,
    body: &str,
    map_error: fn(HostError) -> CapabilityError,
) -> Result<String, CapabilityError> {
    let directory = lock_directory(root)?;
    let pool_key = WorkerPoolKey::new(
        &package.manifest().plugin_id,
        package.content_sha256(),
        PhysicalDeviceKey::from_usb(usb),
    );
    #[cfg(windows)]
    {
        static SHARED: std::sync::OnceLock<host::WorkerSupervisor> = std::sync::OnceLock::new();
        let sup = match supervisor {
            Some(s) => s,
            None => SHARED.get_or_init(host::WorkerSupervisor::default),
        };
        sup.control_external_rgp3(pool_key, &directory, body, TIMEOUT)
            .map_err(map_error)
    }
    #[cfg(not(windows))]
    {
        let _ = (supervisor, pool_key, directory, body, map_error);
        Err(CapabilityError::UnsupportedPlatform)
    }
}

/// Reads one connected, uniquely identified battery device in the control worker.
/// The discovery generation must still identify the returned HID target.
pub fn read_device_battery(row: &ModelRow) -> Result<BatteryReading, CapabilityError> {
    if !row.direct_battery_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    scoped::read_battery_direct(row)
}

pub fn read_device_battery_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<BatteryReading, CapabilityError> {
    if !row.direct_battery_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    scoped::read_battery_direct_for(ctx, row)
}

pub fn apply_setting(
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    if binding.content_sha256.is_none() {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let root = root()?;
    apply_setting_cached(
        None,
        &root,
        &plugin_dir(&root),
        None,
        binding,
        expected,
        desired,
    )
}

pub fn apply_setting_with(
    ctx: &PlatformContext,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    if binding.content_sha256.is_none() {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let dir = ctx.data_dir();
    apply_setting_cached(
        Some(ctx),
        &dir.grants(),
        &dir.plugins(),
        Some(ctx.plugin_cache()),
        binding,
        expected,
        desired,
    )
}

#[cfg(test)]
pub(super) fn apply_setting_in(
    root: &Path,
    plugins: &Path,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    apply_setting_cached(None, root, plugins, None, binding, expected, desired)
}

fn apply_setting_cached(
    ctx: Option<&PlatformContext>,
    root: &Path,
    plugins: &Path,
    cache: Option<&registry::PluginIndexCache>,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    let registry = match cache {
        Some(cache) => cache.for_id_verified(&binding.plugin_id),
        None => Registry::for_id(plugins, &binding.plugin_id),
    };
    let package = control_package(
        root,
        &registry,
        &binding.plugin_id,
        binding.content_sha256.as_deref(),
    )?;
    if binding.direct.is_none() {
        return Err(CapabilityError::PermissionDenied);
    }
    scoped::apply(ctx, root, package, binding, expected, desired)
}

#[cfg(test)]
mod tests;
