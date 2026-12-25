use super::*;
use rigpanel_plugin_api::DeviceControl;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{File, OpenOptions, TryLockError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

mod scoped;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use scoped::PureAuralCandidateFixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub(crate) use scoped::worker_direct_fixture;
pub use scoped::{
    apply_custom_setting, apply_custom_setting_with, controls_direct, controls_direct_with,
    controls_for_settings, controls_for_settings_with, inspect_direct, inspect_direct_for_model,
    inspect_direct_for_model_with, inspect_direct_with_context,
};

pub(super) use rigpanel_plugin_luau::DEVICE_BUDGET;

/// Checks an EQ band's Q2.30 biquad stability for a declared sample rate
/// without touching the device, grants or local storage.
pub fn check_eq_band_encoding(sample_rate_hz: u32, band: &EqBand) -> Result<(), CapabilityError> {
    band.peaking_biquad_q2_30(sample_rate_hz).map(|_| ())
}

#[derive(Clone)]
pub struct SessionBinding {
    plugin_id: String,
    content_sha256: Option<String>,
    target: [u64; 8],
    contexts: Vec<(SettingKey, u64)>,
    direct: Option<scoped::DirectBinding>,
    active: Arc<AtomicBool>,
}

impl SessionBinding {
    /// Reconcile an open device page with current discovery and consent metadata.
    pub fn matches_model(&self, row: &ModelRow) -> bool {
        self.matches_physical_model(row)
            && self.content_sha256.is_some()
            && self.direct.as_ref().is_some_and(|direct| {
                row.direct_permissions.settings.read
                    && row.direct_authorization == Some(DirectAuthorizationEpoch(direct.generation))
            })
    }

    fn matches_physical_model(&self, row: &ModelRow) -> bool {
        self.check_active().is_ok()
            && self.plugin_id == row.plugin_id
            && self.content_sha256 == row.content_sha256
            && row.connected
            && row.connected_count == 1
            && row
                .connection_epoch
                .as_ref()
                .is_some_and(|epoch| epoch.0.matches_hid_target(self.target))
    }

    /// Prove a desktop observation against the requesting snapshot.
    /// This does not renew the binding or grant write authority.
    pub fn matches_external_read(&self, row: &ModelRow) -> bool {
        self.matches_physical_model(row)
            && row.content_sha256.is_some()
            && row
                .hid_topology
                .as_ref()
                .is_some_and(|topology| topology.contains_target(self.target))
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPermissions {
    pub read: bool,
    pub adjust: bool,
    pub onboard: bool,
}

impl ControlPermissions {
    /// Do these grants cover every settings operation this device exposes?
    pub fn covers(self, adjust: bool, onboard: bool) -> bool {
        self.read && (!adjust || self.adjust) && (!onboard || self.onboard)
    }

    fn permits(self, scope: GrantClass) -> bool {
        match scope {
            GrantClass::Inspect => self.read,
            GrantClass::Adjust => self.read && self.adjust,
            GrantClass::Onboard => self.read && self.onboard,
            GrantClass::SampleMic => false,
        }
    }
}

pub struct Controls {
    pub binding: SessionBinding,
    pub readings: Vec<(CapabilityId, Result<Setting, CapabilityError>)>,
    pub firmware: Option<FirmwareVersion>,
    pub direct_permissions: ControlPermissions,
    pub descriptors: Vec<OwnedCapabilityDescriptor>,
    pub writable: Vec<CapabilityId>,
    pub custom_descriptors: Vec<ExternalSetting>,
    pub custom_readings: Vec<(CustomSettingKey, Result<CustomValue, CapabilityError>)>,
    pub custom_writable: Vec<CustomSettingKey>,
    pub eq_sample_rate_hz: Option<u32>,
}

impl Controls {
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
                target: [0; 8],
                contexts: Vec::new(),
                direct: None,
                active: Arc::new(AtomicBool::new(false)),
            },
            readings,
            firmware,
            direct_permissions: ControlPermissions::default(),
            descriptors,
            writable,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyResult {
    Applied,
    AlreadySet,
    Unconfirmed,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Readback<V> {
    value: V,
    writable: bool,
    context: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BatchReadback<K, V> {
    target: [u64; 8],
    readings: Vec<(K, Result<Readback<V>, CapabilityError>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firmware: Option<FirmwareVersion>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BatteryReadback {
    target: [u64; 8],
    reading: BatteryReading,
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
    from_worker: bool,
) -> Result<(File, Option<File>), CapabilityError> {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let usb = manifest.matches.usb();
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

fn validate_setting(
    package: &rigpanel_plugin_package::loader::Package,
    capability: CapabilityId,
    setting: &Setting,
    operation: Operation,
) -> Result<(), CapabilityError> {
    if setting.capability() != capability {
        return Err(CapabilityError::InvalidResponse);
    }
    let spec = package.manifest().descriptor(capability)?.value;
    if operation == Operation::Read {
        spec.validate_reading(&setting.to_value())
    } else {
        spec.validate(&setting.to_value())
    }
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

fn call_worker(
    root: &Path,
    package: &rigpanel_plugin_package::loader::Package,
    body: &str,
    map_error: fn(HostError) -> CapabilityError,
) -> Result<String, CapabilityError> {
    let directory = lock_directory(root)?;
    let usb = package.manifest().matches.usb();
    let worker = host::DeviceWorkerKey::new(usb.vid, usb.pid, &directory);
    let target = host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
        .map_err(host_error)?;
    worker
        .control_external(target, body, TIMEOUT)
        .map_err(map_error)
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
    apply_setting_in(&root, &plugin_dir(&root), binding, expected, desired)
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
        &dir.grants(),
        &dir.plugins(),
        Some(ctx.plugin_cache()),
        binding,
        expected,
        desired,
    )
}

fn apply_setting_in(
    root: &Path,
    plugins: &Path,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    apply_setting_cached(root, plugins, None, binding, expected, desired)
}

fn apply_setting_cached(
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
    scoped::apply(root, package, binding, expected, desired)
}

pub(super) fn worker_external(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
) -> Result<String, CapabilityError> {
    if text.starts_with("{\"scoped\"") {
        return scoped::worker(root, plugins, target, text);
    }
    encode(&Err::<(), _>(CapabilityError::UnsupportedOperation))
}

#[cfg(test)]
mod tests;
