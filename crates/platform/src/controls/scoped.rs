//! RGP2 operation 6, scoped v1. The worker and caller independently enforce
//! the declared keys, trust path, grant generation and physical target.
use super::*;
use crate::direct_grants::{self, Generation};
use rigpanel_devices::DirectHidTarget;
use rigpanel_plugin_luau::{HidTransport, LuauControl, ScopedDirectHidTransport, direct_hid_error};
use rigpanel_plugin_package::loader::Package;

const VERSION: u8 = 1;
const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const BATTERY: CapabilityId = CapabilityId::PowerBattery;
const MAX_INSPECTION_TARGETS: usize = 64;

#[derive(Clone)]
pub(super) struct DirectBinding {
    pub(super) generation: Generation,
    settings: Vec<Key>,
}

impl DirectBinding {
    #[cfg(feature = "test-fixtures")]
    pub(super) fn fixture(capabilities: &[CapabilityId]) -> Self {
        Self {
            generation: Generation::default(),
            settings: capabilities.iter().copied().map(Key::Standard).collect(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Key {
    Standard(CapabilityId),
    Custom(String),
}

impl Key {
    fn attach(&self, package: &Package) -> SettingKey {
        match self {
            Self::Standard(id) => SettingKey::Standard(*id),
            Self::Custom(id) => SettingKey::Custom(CustomSettingKey {
                plugin_id: package.manifest().plugin_id.clone(),
                id: id.clone(),
            }),
        }
    }
}

// Existing batch keys and standard values keep their scoped v1 wire shape.
// Custom wire keys carry only the local ID; the package supplies the owner.
#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum BatchKey {
    Standard(CapabilityId),
    Custom { custom: String },
}

impl BatchKey {
    fn matches(&self, key: &Key) -> bool {
        match (self, key) {
            (Self::Standard(id), Key::Standard(expected)) => id == expected,
            (Self::Custom { custom }, Key::Custom(expected)) => custom == expected,
            _ => false,
        }
    }
}

impl From<&Key> for BatchKey {
    fn from(key: &Key) -> Self {
        match key {
            Key::Standard(id) => Self::Standard(*id),
            Key::Custom(id) => Self::Custom { custom: id.clone() },
        }
    }
}

#[derive(PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum WireValue {
    Standard(Setting),
    Custom(CustomValue),
}

impl From<SettingValue> for WireValue {
    fn from(value: SettingValue) -> Self {
        match value {
            SettingValue::Standard(value) => Self::Standard(value),
            SettingValue::Custom { value, .. } => Self::Custom(value),
        }
    }
}

impl WireValue {
    fn attach(&self, key: &SettingKey) -> Result<SettingValue, CapabilityError> {
        match (self, key) {
            (Self::Standard(value), SettingKey::Standard(id)) if value.capability() == *id => {
                Ok(SettingValue::Standard(value.clone()))
            }
            (Self::Custom(value), SettingKey::Custom(key)) => Ok(SettingValue::Custom {
                key: key.clone(),
                value: value.clone(),
            }),
            _ => Err(CapabilityError::InvalidResponse),
        }
    }
}

type ScopedReadback = Readback<WireValue>;
type ScopedBatch = BatchReadback<BatchKey, WireValue>;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Stamp {
    DirectHid(Generation),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Body<T> {
    Scoped(Scoped<T>),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scoped<T> {
    version: u8,
    trust: DirectTrust,
    keys: Vec<Key>,
    generation: Option<Stamp>,
    outcome: T,
}

impl<T> Body<T> {
    fn new(trust: DirectTrust, keys: Vec<Key>, outcome: T, generation: Option<Stamp>) -> Self {
        Self::Scoped(Scoped {
            version: VERSION,
            trust,
            keys,
            generation,
            outcome,
        })
    }

    fn body(self) -> Scoped<T> {
        let Self::Scoped(body) = self;
        body
    }

    #[cfg(test)]
    fn body_mut(&mut self) -> &mut Scoped<T> {
        let Self::Scoped(body) = self;
        body
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Inspect,
    InspectForModel {
        epoch: DiscoveryEvidence,
        expected_targets: Vec<[u64; 8]>,
    },
    ReadAll {
        epoch: Option<DiscoveryEvidence>,
        target: Option<[u64; 8]>,
    },
    ReadBattery {
        epoch: DiscoveryEvidence,
        expected_targets: Vec<[u64; 8]>,
    },
    Snapshot {
        target: [u64; 8],
    },
    Commit {
        target: [u64; 8],
        before: WireValue,
        desired: WireValue,
        context: Option<u64>,
    },
}

impl Command {
    fn discovery_evidence(&self) -> Option<&DiscoveryEvidence> {
        match self {
            Self::ReadAll { epoch, .. } => epoch.as_ref(),
            Self::InspectForModel { epoch, .. } | Self::ReadBattery { epoch, .. } => Some(epoch),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Inspection(Inspection),
    Inspected {
        inspection: Inspection,
        target: [u64; 8],
    },
    Settings(ScopedBatch),
    Battery(BatteryReadback),
    Snapshot(ScopedReadback),
    Committed(ApplyResult),
}

#[cfg(test)]
fn target_for(package: &Package) -> Result<host::ExternalTarget<'_>, CapabilityError> {
    host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
        .map_err(host_error)
}

fn direct_host_error(error: HostError) -> CapabilityError {
    match error {
        HostError::BeforeDispatch(_)
        | HostError::CleanupPending
        | HostError::UnsupportedPlatform
        | HostError::RequestTooLarge => host_error(error),
        _ => CapabilityError::Unconfirmed,
    }
}

/// An IPC failure after dispatch cannot establish whether queries or settings
/// reached a DirectHid target, even for a nominal read.
fn exchange_scoped_with(
    keys: Vec<Key>,
    generation: Stamp,
    command: Command,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let body = encode(&Body::new(
        DirectTrust::DirectHid,
        keys.clone(),
        command,
        Some(generation),
    ))?;
    let uncertain = CapabilityError::Unconfirmed;
    let text = call(&body)?;
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&text)
        .map_err(|_| uncertain)?
        .body();
    if reply.version != VERSION
        || reply.trust != DirectTrust::DirectHid
        || reply.generation != Some(generation)
        || reply.keys != keys
    {
        return Err(uncertain);
    }
    reply.outcome
}

fn direct_details(
    root: &Path,
    package: &Package,
) -> Result<(Generation, plugin_management::PluginPermissions), CapabilityError> {
    direct_grants::current(root, package).map_err(|_| CapabilityError::GrantUnavailable)
}

fn direct_package<'a>(
    root: &Path,
    registry: &'a Registry,
    id: &str,
    sha: &str,
) -> Result<&'a Package, CapabilityError> {
    let target =
        host::ExternalTarget::new(id, sha).map_err(|_| CapabilityError::PermissionDenied)?;
    control_package(
        root,
        registry,
        target.plugin_id(),
        Some(target.expected_sha256()),
    )
}

/// Only authorized DirectHid packages may be read on the device page.
pub fn controls_for_settings(row: &ModelRow) -> Result<Controls, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    controls_for_settings_with(&ctx, row)
}

pub fn controls_for_settings_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<Controls, CapabilityError> {
    if row.content_sha256.is_none() || !row.direct_permissions.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    read_foreground_direct_with_registry(&root, &registry, row, |package, body| {
        call_worker(&root, package, body, direct_host_error)
    })
}

#[cfg(test)]
fn read_foreground_direct(
    root: &Path,
    row: &ModelRow,
    call: impl Fn(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    let registry = Registry::for_id(&plugin_dir(root), &row.plugin_id);
    read_foreground_direct_with_registry(root, &registry, row, call)
}

fn read_foreground_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl Fn(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| row.connected_count == 1 && epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let package = direct_package(
        root,
        registry,
        &row.plugin_id,
        row.content_sha256
            .as_deref()
            .ok_or(CapabilityError::PermissionDenied)?,
    )?;
    if package.manifest().matches.usb().vid != row.vendor_id
        || package.manifest().matches.usb().pid != row.product_id
    {
        return Err(CapabilityError::TargetInvalid);
    }
    let _lock = lock(root, package, false)?;
    external::recheck(root, package)?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read
        || row.direct_authorization != Some(DirectAuthorizationEpoch(generation))
    {
        return Err(CapabilityError::PermissionDenied);
    }
    read_direct_with(root, package, Some(epoch.0.clone()), None, |body| {
        call(package, body)
    })
}

pub fn controls_direct(id: &str, sha256: &str) -> Result<Controls, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    controls_direct_with(&ctx, id, sha256)
}

pub fn controls_direct_with(
    ctx: &PlatformContext,
    id: &str,
    sha256: &str,
) -> Result<Controls, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(id);
    let package = direct_package(&root, &registry, id, sha256)?;
    let _lock = lock(&root, package, false)?;
    external::recheck(&root, package)?;
    read_direct(&root, package, None, None)
}

fn read_direct(
    root: &Path,
    package: &Package,
    epoch: Option<DiscoveryEvidence>,
    target: Option<[u64; 8]>,
) -> Result<Controls, CapabilityError> {
    read_direct_with(root, package, epoch, target, |body| {
        call_worker(root, package, body, direct_host_error)
    })
}

fn direct_read_keys(package: &Package) -> Vec<Key> {
    let support = direct_grants::support(package);
    support
        .settings
        .iter()
        .map(|setting| Key::Standard(setting.capability))
        .chain(
            support
                .custom_settings
                .iter()
                .map(|setting| Key::Custom(setting.key.id.clone())),
        )
        .collect()
}

fn read_direct_with(
    root: &Path,
    package: &Package,
    epoch: Option<DiscoveryEvidence>,
    target: Option<[u64; 8]>,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    read_direct_batch_with(root, package, Command::ReadAll { epoch, target }, call)
}

fn read_direct_batch_with(
    root: &Path,
    package: &Package,
    command: Command,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let keys = direct_read_keys(package);
    if keys.is_empty() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let epoch = command.discovery_evidence().cloned();
    let target = request_target(&command);
    let Outcome::Settings(batch) =
        exchange_scoped_with(keys.clone(), Stamp::DirectHid(generation), command, call)?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if batch.firmware.is_some()
        || batch.readings.len() != keys.len()
        || !batch
            .readings
            .iter()
            .zip(&keys)
            .all(|((received, _), expected)| received.matches(expected))
        || epoch.is_some_and(|epoch| !epoch.matches_hid_target(batch.target))
        || target.is_some_and(|expected| batch.target != expected)
    {
        return Err(CapabilityError::Unconfirmed);
    }
    let mut descriptors = Vec::new();
    let mut readings = Vec::new();
    let mut writable = Vec::new();
    let mut custom_descriptors = Vec::new();
    let mut custom_readings = Vec::new();
    let mut custom_writable = Vec::new();
    let mut contexts = Vec::new();
    for (expected_key, (_, reading)) in keys.iter().zip(batch.readings) {
        let key = expected_key.attach(package);
        let reply = match reading {
            Ok(reply) => reply,
            Err(error)
                if package.manifest().schema_version == 3 && error.is_item_read_rejection() =>
            {
                match key {
                    SettingKey::Standard(id) => {
                        descriptors.push(package.manifest().descriptor(id)?.into());
                        readings.push((id, Err(error)));
                    }
                    SettingKey::Custom(key) => {
                        custom_descriptors.push(package.manifest().custom_setting(&key)?.clone());
                        custom_readings.push((key, Err(error)));
                    }
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let value = validate_value(package, &key, &reply.value, Operation::Read)
            .map_err(|_| CapabilityError::Unconfirmed)?;
        if reply.writable
            && !direct_write_scope(package, &key).is_ok_and(|class| grants.settings.permits(class))
        {
            return Err(CapabilityError::Unconfirmed);
        }
        if let Some(context) = reply.context {
            contexts.push((key.clone(), context));
        }
        match value {
            SettingValue::Standard(value) => {
                let id = value.capability();
                descriptors.push(package.manifest().descriptor(id)?.into());
                if reply.writable {
                    writable.push(id);
                }
                readings.push((id, Ok(value)));
            }
            SettingValue::Custom { key, value } => {
                custom_descriptors.push(package.manifest().custom_setting(&key)?.clone());
                if reply.writable {
                    custom_writable.push(key.clone());
                }
                custom_readings.push((key, Ok(value)));
            }
        }
    }
    Ok(Controls {
        binding: SessionBinding {
            plugin_id: package.manifest().plugin_id.clone(),
            content_sha256: Some(package.content_sha256().into()),
            target: batch.target,
            contexts,
            direct: Some(DirectBinding {
                generation,
                settings: keys,
            }),
            active: Arc::new(AtomicBool::new(true)),
        },
        readings,
        firmware: None,
        direct_permissions: grants.settings,
        descriptors,
        writable,
        custom_descriptors,
        custom_readings,
        custom_writable,
        eq_sample_rate_hz: package.manifest().eq_sample_rate_hz,
    })
}

pub(super) fn read_battery_direct(row: &ModelRow) -> Result<BatteryReading, CapabilityError> {
    let root = root()?;
    read_battery_direct_in(&root, row)
}

pub(super) fn read_battery_direct_for(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<BatteryReading, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    read_battery_direct_with_registry(&root, &registry, row, |package, body| {
        call_worker(&root, package, body, direct_host_error)
    })
}

pub(super) fn read_battery_direct_in(
    root: &Path,
    row: &ModelRow,
) -> Result<BatteryReading, CapabilityError> {
    read_battery_direct_with(root, row, |package, body| {
        call_worker(root, package, body, direct_host_error)
    })
}

fn read_battery_direct_with(
    root: &Path,
    row: &ModelRow,
    call: impl FnOnce(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<BatteryReading, CapabilityError> {
    let registry = Registry::for_id(&plugin_dir(root), &row.plugin_id);
    read_battery_direct_with_registry(root, &registry, row, call)
}

fn read_battery_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl FnOnce(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<BatteryReading, CapabilityError> {
    if !row.direct_battery_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if !row.direct_battery_authorized() {
        return Err(CapabilityError::PermissionDenied);
    }
    let expected_authorization = row
        .direct_authorization
        .ok_or(CapabilityError::PermissionDenied)?;
    if !row.connected || row.connected_count == 0 {
        return Err(CapabilityError::TargetInvalid);
    }
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let topology = row
        .hid_topology
        .as_ref()
        .filter(|topology| !topology.0.is_empty() && topology.0.len() <= MAX_INSPECTION_TARGETS)
        .ok_or(CapabilityError::TargetInvalid)?;
    if topology
        .0
        .iter()
        .any(|&target| !epoch.0.matches_hid_target(target))
    {
        return Err(CapabilityError::TargetInvalid);
    }
    let sha = row
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::PermissionDenied)?;
    let package = direct_package(root, registry, &row.plugin_id, sha)?;
    let usb = package.manifest().matches.usb();
    if (usb.vid, usb.pid) != (row.vendor_id, row.product_id) {
        return Err(CapabilityError::TargetInvalid);
    }
    if !direct_grants::support(package)
        .operations
        .background_battery
    {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let _lock = lock(root, package, false)?;
    external::recheck(root, package)?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read
        || !grants.background_battery
        || expected_authorization != DirectAuthorizationEpoch(generation)
    {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Battery(sample) = exchange_scoped_with(
        vec![Key::Standard(BATTERY)],
        Stamp::DirectHid(generation),
        Command::ReadBattery {
            epoch: epoch.0.clone(),
            expected_targets: topology.0.clone(),
        },
        |body| call(package, body),
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if !epoch.0.matches_hid_target(sample.target) || !topology.contains_target(sample.target) {
        return Err(CapabilityError::Unconfirmed);
    }
    external::recheck(root, package)?;
    let (after_generation, after_grants) = direct_details(root, package)?;
    if after_generation != generation
        || !after_grants.settings.read
        || !after_grants.background_battery
    {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(sample.reading)
}

pub fn inspect_direct(id: &str, sha256: &str) -> Result<Inspection, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    inspect_direct_with_context(&ctx, id, sha256)
}

pub fn inspect_direct_with_context(
    ctx: &PlatformContext,
    id: &str,
    sha256: &str,
) -> Result<Inspection, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(id);
    let package = direct_package(&root, &registry, id, sha256)?;
    inspect_direct_with(&root, package, |body| {
        call_worker(&root, package, body, direct_host_error)
    })
}

/// A device-page inspection whose reply is tied to the requesting model's
/// fixed inspection authorization and its current, uniquely connected target.
pub fn inspect_direct_for_model(row: &ModelRow) -> Result<Inspection, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    inspect_direct_for_model_with(&ctx, row)
}

pub fn inspect_direct_for_model_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<Inspection, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    inspect_foreground_direct_with_registry(&root, &registry, row, |package, body| {
        call_worker(&root, package, body, direct_host_error)
    })
}

#[cfg(test)]
fn inspect_foreground_direct(
    root: &Path,
    row: &ModelRow,
    call: impl FnOnce(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    let registry = Registry::for_id(&plugin_dir(root), &row.plugin_id);
    inspect_foreground_direct_with_registry(root, &registry, row, call)
}

fn inspect_foreground_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl FnOnce(&Package, &str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    if !row.direct_permissions.inspect {
        return Err(CapabilityError::PermissionDenied);
    }
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| row.connected_count == 1 && epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let topology = row
        .hid_topology
        .as_ref()
        .filter(|topology| !topology.0.is_empty() && topology.0.len() <= MAX_INSPECTION_TARGETS)
        .ok_or(CapabilityError::TargetInvalid)?;
    let sha = row
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::PermissionDenied)?;
    let package = direct_package(root, registry, &row.plugin_id, sha)?;
    let usb = package.manifest().matches.usb();
    if (usb.vid, usb.pid) != (row.vendor_id, row.product_id) {
        return Err(CapabilityError::TargetInvalid);
    }
    let _lock = lock(root, package, false)?;
    external::recheck(root, package)?;
    let authorization = direct_grants::authorization(root, package)
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    if !authorization.permissions.inspect
        || row.direct_inspect_authorization.is_none()
        || row.direct_inspect_authorization != authorization.inspect_epoch()
    {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Inspected { inspection, target } = exchange_scoped_with(
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(authorization.generation),
        Command::InspectForModel {
            epoch: epoch.0.clone(),
            expected_targets: topology.0.clone(),
        },
        |body| call(package, body),
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if !epoch.0.matches_hid_target(target) || !topology.contains_target(target) {
        return Err(CapabilityError::Unconfirmed);
    }
    validate_inspection(package, &inspection).map_err(|_| CapabilityError::Unconfirmed)?;
    Ok(inspection)
}

fn inspect_direct_with(
    root: &Path,
    package: &Package,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    inspect_direct_rechecked(root, package, || external::recheck(root, package), call)
}

fn inspect_direct_rechecked(
    root: &Path,
    package: &Package,
    recheck: impl FnOnce() -> Result<(), CapabilityError>,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    let _lock = lock(root, package, false)?;
    recheck()?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.inspect {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Inspection(inspection) = exchange_scoped_with(
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(generation),
        Command::Inspect,
        call,
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    validate_inspection(package, &inspection).map_err(|_| CapabilityError::Unconfirmed)?;
    Ok(inspection)
}

fn validate_inspection(package: &Package, inspection: &Inspection) -> Result<(), CapabilityError> {
    if inspection.total != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    inspection.validate(package.manifest(), FIRMWARE)
}

pub(super) fn apply(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    apply_direct(
        root,
        package,
        binding,
        SettingValue::Standard(expected),
        SettingValue::Standard(desired),
    )
}

pub fn apply_custom_setting(
    binding: &SessionBinding,
    key: &CustomSettingKey,
    expected: &CustomValue,
    desired: CustomValue,
) -> Result<ApplyResult, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    apply_custom_setting_with(&ctx, binding, key, expected, desired)
}

pub fn apply_custom_setting_with(
    ctx: &PlatformContext,
    binding: &SessionBinding,
    key: &CustomSettingKey,
    expected: &CustomValue,
    desired: CustomValue,
) -> Result<ApplyResult, CapabilityError> {
    if key.plugin_id != binding.plugin_id {
        return Err(CapabilityError::PermissionDenied);
    }
    binding.check_active()?;
    let sha = binding
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::UnsupportedCapability)?;
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&binding.plugin_id);
    let package =
        direct_package(&root, &registry, &binding.plugin_id, sha).inspect_err(|error| {
            if *error == CapabilityError::PermissionDenied {
                binding.invalidate();
            }
        })?;
    apply_direct(
        &root,
        package,
        binding,
        SettingValue::Custom {
            key: key.clone(),
            value: expected.clone(),
        },
        SettingValue::Custom {
            key: key.clone(),
            value: desired,
        },
    )
}

fn apply_direct(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
) -> Result<ApplyResult, CapabilityError> {
    apply_direct_with(root, package, binding, expected, desired, |body| {
        call_worker(root, package, body, direct_host_error)
    })
}

fn apply_direct_with(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
    call: impl Fn(&str) -> Result<String, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    apply_direct_rechecked(
        root,
        package,
        binding,
        expected,
        desired,
        || external::recheck(root, package),
        call,
    )
}

fn apply_direct_rechecked(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
    recheck: impl FnOnce() -> Result<(), CapabilityError>,
    call: impl Fn(&str) -> Result<String, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let key = desired.key();
    let wire_key = match &key {
        SettingKey::Standard(id) => Key::Standard(*id),
        SettingKey::Custom(key) => Key::Custom(key.id.clone()),
    };
    if expected.key() != key {
        return Err(CapabilityError::InvalidResponse);
    }
    let result = (|| {
        let _lock = lock(root, package, false)?;
        binding.check_active()?;
        recheck()?;
        let (generation, grants) = direct_details(root, package)?;
        if !binding
            .direct
            .as_ref()
            .is_some_and(|d| d.generation == generation && d.settings.contains(&wire_key))
        {
            return Err(CapabilityError::PermissionDenied);
        }
        let class = direct_write_scope(package, &key)?;
        if !grants.settings.permits(class) {
            return Err(CapabilityError::PermissionDenied);
        }
        validate_typed_value(package, &expected, Operation::Read)?;
        validate_typed_value(package, &desired, Operation::Write)?;
        exchange_apply(binding, package, expected, desired, |command| {
            exchange_scoped_with(
                vec![wire_key.clone()],
                Stamp::DirectHid(generation),
                command,
                &call,
            )
        })
    })();
    invalidate_direct_binding(binding, &key, &result);
    match result {
        Err(CapabilityError::Unconfirmed) => Ok(ApplyResult::Unconfirmed),
        other => other,
    }
}

fn invalidate_direct_binding(
    binding: &SessionBinding,
    key: &SettingKey,
    result: &Result<ApplyResult, CapabilityError>,
) {
    if matches!(
        result,
        Err(CapabilityError::Unconfirmed
            | CapabilityError::CleanupPending
            | CapabilityError::TargetInvalid
            | CapabilityError::TargetAmbiguous
            | CapabilityError::PermissionDenied
            | CapabilityError::GrantUnavailable)
            | Ok(ApplyResult::Unconfirmed)
    ) || (matches!(key, SettingKey::Custom(_))
        && *result == Err(CapabilityError::ExternalChange))
    {
        binding.invalidate();
    }
}

fn validate_value(
    package: &Package,
    key: &SettingKey,
    value: &WireValue,
    operation: Operation,
) -> Result<SettingValue, CapabilityError> {
    let value = value.attach(key)?;
    validate_typed_value(package, &value, operation)?;
    Ok(value)
}

fn validate_typed_value(
    package: &Package,
    value: &SettingValue,
    operation: Operation,
) -> Result<(), CapabilityError> {
    match value {
        SettingValue::Standard(value) => {
            validate_setting(package, value.capability(), value, operation)
        }
        SettingValue::Custom { key, value } => {
            let descriptor = package.manifest().custom_setting(key)?;
            if operation == Operation::Write && descriptor.write_grant().is_none() {
                return Err(CapabilityError::UnsupportedOperation);
            }
            descriptor.validate_value(value)
        }
    }
}

fn exchange_apply(
    binding: &SessionBinding,
    package: &Package,
    expected: SettingValue,
    desired: SettingValue,
    exchange: impl Fn(Command) -> Result<Outcome, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let key = desired.key();
    let target = binding.target;
    let Outcome::Snapshot(fresh) = exchange(Command::Snapshot { target })? else {
        return Err(CapabilityError::Unconfirmed);
    };
    let value = validate_value(package, &key, &fresh.value, Operation::Read)
        .map_err(|_| CapabilityError::Unconfirmed)?;
    if fresh.context != binding.setting_context(&key) || value != expected {
        return Err(CapabilityError::ExternalChange);
    }
    if !fresh.writable {
        return Err(CapabilityError::UnsafeWrite);
    }
    if value == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    let Outcome::Committed(result) = exchange(Command::Commit {
        target,
        before: fresh.value,
        desired: desired.into(),
        context: fresh.context,
    })?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    Ok(result)
}

fn direct_write_scope(package: &Package, key: &SettingKey) -> Result<GrantClass, CapabilityError> {
    let class = match key {
        SettingKey::Standard(id) => direct_grants::standard_setting(package, *id)?.write,
        SettingKey::Custom(key) => package.manifest().custom_setting(key)?.write_grant(),
    };
    class
        .filter(|class| matches!(class, GrantClass::Adjust | GrantClass::Onboard))
        .ok_or(CapabilityError::UnsupportedOperation)
}

pub(super) fn worker(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
) -> Result<String, CapabilityError> {
    worker_using(root, plugins, target, text, |package, binding, deadline| {
        let m = package.manifest();
        let session =
            rigpanel_devices::open_direct_hid(m.matches.usb(), m.hid.into(), binding, deadline)
                .map_err(direct_hid_error)?;
        LuauControl::new(
            package,
            ScopedDirectHidTransport::new(session, m.hid, deadline),
            deadline,
        )
    })
}

fn worker_using<T: HidTransport>(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
    open: impl FnOnce(&Package, DirectHidTarget<'_>, Instant) -> Result<LuauControl<T>, CapabilityError>,
) -> Result<String, CapabilityError> {
    worker_using_store(
        root,
        text,
        || Registry::scan(plugins),
        |registry| registry.verify(target),
        open,
    )
}

fn worker_using_store<T: HidTransport, Store>(
    root: &Path,
    text: &str,
    scan: impl Fn() -> Store,
    verify: impl Fn(&Store) -> Result<&Package, CapabilityError>,
    open: impl FnOnce(&Package, DirectHidTarget<'_>, Instant) -> Result<LuauControl<T>, CapabilityError>,
) -> Result<String, CapabilityError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let Ok(body) = decode::<Body<Command>>(text).map(Body::body) else {
        return encode(&Body::new(
            DirectTrust::DirectHid,
            Vec::new(),
            Err::<Outcome, _>(CapabilityError::UnsupportedOperation),
            None,
        ));
    };
    let reply = (|| {
        if body.version != VERSION {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let registry = scan();
        let package = verify(&registry)?;
        let _lock = lock(root, package, true)?;
        let guard = || {
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            let live = scan();
            let current = verify(&live)?;
            if current.path() != package.path() {
                return Err(CapabilityError::PermissionDenied);
            }
            authorize_command(root, current, &body)?;
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            Ok(())
        };
        guard()?;
        let target = match &body.outcome {
            Command::InspectForModel {
                expected_targets, ..
            }
            | Command::ReadBattery {
                expected_targets, ..
            } => DirectHidTarget::Topology(expected_targets),
            command => {
                request_target(command).map_or(DirectHidTarget::Discover, DirectHidTarget::Bound)
            }
        };
        let mut device = open(package, target, deadline)?;
        guard()?;
        prove_request_target(&body.outcome, &device)?;
        let (_, grants) = direct_details(root, package)?;
        run_direct(package, &mut device, &body, grants.settings, &guard)
    })();
    encode(&Body::Scoped(Scoped {
        version: body.version,
        trust: body.trust,
        keys: body.keys,
        generation: body.generation,
        outcome: reply,
    }))
}

fn authorize_command(
    root: &Path,
    package: &Package,
    body: &Scoped<Command>,
) -> Result<(), CapabilityError> {
    let (generation, grants) = direct_details(root, package)?;
    if body.generation != Some(Stamp::DirectHid(generation)) {
        return Err(CapabilityError::PermissionDenied);
    }
    match &body.outcome {
        Command::Inspect | Command::InspectForModel { .. } => {
            if !grants.inspect {
                return Err(CapabilityError::PermissionDenied);
            }
            if let Command::InspectForModel {
                epoch,
                expected_targets,
            } = &body.outcome
                && (!epoch.valid_for(1)
                    || expected_targets.is_empty()
                    || expected_targets.len() > MAX_INSPECTION_TARGETS
                    || expected_targets
                        .iter()
                        .any(|&target| !epoch.matches_hid_target(target)))
            {
                return Err(CapabilityError::TargetInvalid);
            }
            if !direct_grants::support(package).operations.inspect
                || body.keys.as_slice() != [Key::Standard(FIRMWARE)]
            {
                return Err(CapabilityError::UnsupportedCapability);
            }
        }
        command @ Command::ReadAll { .. } => {
            if !grants.settings.read {
                return Err(CapabilityError::PermissionDenied);
            }
            let expected = direct_read_keys(package);
            if expected.is_empty() || body.keys != expected {
                return Err(CapabilityError::UnsupportedCapability);
            }
            let epoch = command.discovery_evidence();
            if epoch.is_some_and(|epoch| !epoch.valid_for(1)) {
                return Err(CapabilityError::TargetInvalid);
            }
            if let Some(target) = request_target(command)
                && !epoch.is_some_and(|epoch| epoch.matches_hid_target(target))
            {
                return Err(CapabilityError::TargetInvalid);
            }
        }
        Command::ReadBattery {
            epoch,
            expected_targets,
        } => {
            if !grants.settings.read || !grants.background_battery {
                return Err(CapabilityError::PermissionDenied);
            }
            if !direct_grants::support(package)
                .operations
                .background_battery
                || body.keys.as_slice() != [Key::Standard(BATTERY)]
            {
                return Err(CapabilityError::UnsupportedCapability);
            }
            if !epoch.valid_for(1)
                || expected_targets.is_empty()
                || expected_targets.len() > MAX_INSPECTION_TARGETS
                || expected_targets
                    .iter()
                    .any(|&target| !epoch.matches_hid_target(target))
            {
                return Err(CapabilityError::TargetInvalid);
            }
        }
        Command::Snapshot { .. } | Command::Commit { .. } => {
            let [key] = body.keys.as_slice() else {
                return Err(CapabilityError::UnsupportedCapability);
            };
            let key = key.attach(package);
            let class = direct_write_scope(package, &key)?;
            if !grants.settings.permits(class) {
                return Err(CapabilityError::PermissionDenied);
            }
            if let Command::Commit {
                before, desired, ..
            } = &body.outcome
            {
                validate_value(package, &key, before, Operation::Read)?;
                validate_value(package, &key, desired, Operation::Write)?;
            }
        }
    }
    Ok(())
}

fn request_target(command: &Command) -> Option<[u64; 8]> {
    match command {
        Command::ReadAll { target, .. } => *target,
        Command::Snapshot { target } | Command::Commit { target, .. } => Some(*target),
        Command::Inspect | Command::InspectForModel { .. } | Command::ReadBattery { .. } => None,
    }
}

fn prove_request_target(
    command: &Command,
    device: &dyn DeviceControl,
) -> Result<(), CapabilityError> {
    let binding = device.binding();
    if request_target(command).is_some_and(|expected| expected != binding)
        || command
            .discovery_evidence()
            .is_some_and(|epoch| !epoch.matches_hid_target(binding))
        || matches!(
            command,
            Command::InspectForModel {
                expected_targets, ..
            } | Command::ReadBattery {
                expected_targets, ..
            } if !expected_targets.contains(&binding)
        )
    {
        return Err(CapabilityError::TargetInvalid);
    }
    Ok(())
}

fn run_direct<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    body: &Scoped<Command>,
    permissions: ControlPermissions,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let result = match &body.outcome {
        command @ (Command::Inspect | Command::InspectForModel { .. }) => {
            device.inspect().and_then(|inspection| {
                validate_inspection(package, &inspection)?;
                match command {
                    Command::InspectForModel { .. } => Ok(Outcome::Inspected {
                        inspection,
                        target: device.binding(),
                    }),
                    _ => Ok(Outcome::Inspection(inspection)),
                }
            })
        }
        Command::ReadAll { .. } => direct_batch(package, device, &body.keys, permissions),
        Command::ReadBattery { .. } => device.read_battery().map(|reading| {
            Outcome::Battery(BatteryReadback {
                target: device.binding(),
                reading,
            })
        }),
        Command::Snapshot { .. } => {
            let key = body.keys[0].attach(package);
            direct_snapshot(package, device, &key).map(Outcome::Snapshot)
        }
        Command::Commit {
            before,
            desired,
            context,
            ..
        } => {
            let key = body.keys[0].attach(package);
            let before = validate_value(package, &key, before, Operation::Read)?;
            let desired = validate_value(package, &key, desired, Operation::Write)?;
            direct_commit(package, device, &key, &before, &desired, *context, guard)
                .map(Outcome::Committed)
        }
    };
    match result {
        Ok(value) => {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Ok(value)
        }
        // These outcomes prove a usable snapshot was acquired and the
        // settings plan did not run. Cleanup uncertainty always wins.
        Err(error @ (CapabilityError::UnsupportedFirmware | CapabilityError::ExternalChange))
            if !device.setting_may_have_submitted() =>
        {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Err(error)
        }
        Err(error) => Err(after_output(error, device.output_may_have_submitted())),
    }
}

fn after_output(error: CapabilityError, possible: bool) -> CapabilityError {
    if possible && error != CapabilityError::CleanupPending {
        CapabilityError::Unconfirmed
    } else {
        error
    }
}

fn direct_batch<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    keys: &[Key],
    permissions: ControlPermissions,
) -> Result<Outcome, CapabilityError> {
    let mut readings = Vec::with_capacity(keys.len());
    for wire_key in keys {
        let key = wire_key.attach(package);
        let reading = if package.manifest().schema_version == 3 {
            device.read_batch_setting(&key)?
        } else {
            Ok(device.read_setting(&key)?)
        };
        let value = match reading {
            Ok(value) => value,
            Err(error) => {
                readings.push((BatchKey::from(wire_key), Err(error)));
                continue;
            }
        };
        validate_typed_value(package, &value, Operation::Read)?;
        let context = device.setting_context(&key);
        let writable = direct_write_scope(package, &key)
            .is_ok_and(|class| permissions.permits(class))
            && device.check_setting_encoding(&value).is_ok()
            && device.check_batch_setting_write_support(&key)?;
        readings.push((
            BatchKey::from(wire_key),
            Ok(ScopedReadback {
                value: value.into(),
                writable,
                context,
            }),
        ));
    }
    Ok(Outcome::Settings(ScopedBatch {
        target: device.binding(),
        readings,
        firmware: None,
    }))
}

fn direct_snapshot<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    key: &SettingKey,
) -> Result<ScopedReadback, CapabilityError> {
    let value = device.read_setting(key)?;
    validate_typed_value(package, &value, Operation::Read)?;
    let context = device.setting_context(key);
    device.check_setting_write_support(key)?;
    let writable = device.check_setting_encoding(&value).is_ok();
    Ok(ScopedReadback {
        value: value.into(),
        writable,
        context,
    })
}

fn direct_commit<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    key: &SettingKey,
    before: &SettingValue,
    desired: &SettingValue,
    context: Option<u64>,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let current = device.read_setting(key)?;
    validate_typed_value(package, &current, Operation::Read)?;
    if &current != before || device.setting_context(key) != context {
        return Err(CapabilityError::ExternalChange);
    }
    device.check_setting_write_support(key)?;
    device.prepare_direct_setting_write(before, desired)?;
    if before == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    device.write_setting_with_preflight(desired, guard)?;
    let verified = device.read_setting_after_write(key)?;
    validate_typed_value(package, &verified, Operation::Read)?;
    if &verified != desired || device.setting_context(key) != context {
        return Err(CapabilityError::ReadbackMismatch);
    }
    Ok(ApplyResult::Applied)
}

#[cfg(test)]
#[path = "scoped/expansion_tests.rs"]
mod expansion_tests;
#[cfg(test)]
mod tests;
#[cfg(all(windows, feature = "test-fixtures"))]
mod worker_fixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use worker_fixture::PureAuralCandidateFixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub(crate) use worker_fixture::worker_direct_fixture;
