//! The DirectHid record is independent of every legacy Verified scope.
use super::{external, plugin_management::PluginPermissions, registry, *};
use rigpanel_devices::{HidCollection, UsbId};
use rigpanel_plugin_api::valid_plugin_id;
use rigpanel_plugin_package::loader::Package;

const MAX_BYTES: usize = 1024;

#[derive(Clone, Copy)]
enum Format {
    Legacy = 1,
    Scoped = 2,
}

pub(super) use rigpanel_plugin_host::protocol::Generation;

#[derive(Clone, Copy)]
pub(super) struct Authorization {
    pub(super) generation: Generation,
    pub(super) permissions: PluginPermissions,
    observations: ObservationGenerations,
}

impl Authorization {
    pub(super) fn inspect_epoch(self) -> Option<DirectAuthorizationEpoch> {
        self.epoch(self.observations.inspect)
    }

    pub(super) fn read_epoch(self) -> Option<DirectAuthorizationEpoch> {
        self.epoch(self.observations.read)
    }

    fn epoch(self, sequence: Option<u64>) -> Option<DirectAuthorizationEpoch> {
        sequence.map(|grant| {
            DirectAuthorizationEpoch(Generation::active(self.generation.package(), grant))
        })
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ObservationGenerations {
    inspect: Option<u64>,
    read: Option<u64>,
}

impl ObservationGenerations {
    fn inherited(permissions: PluginPermissions, grant: u64) -> Self {
        Self {
            inspect: permissions.inspect.then_some(grant),
            read: permissions.settings.read.then_some(grant),
        }
    }

    fn valid(self, permissions: PluginPermissions, grant: u64) -> bool {
        let valid_scope = |sequence, enabled| match sequence {
            Some(sequence) => enabled && (1..=grant).contains(&sequence),
            None => !enabled,
        };
        valid_scope(self.inspect, permissions.inspect)
            && valid_scope(self.read, permissions.settings.read)
    }

    fn advance(previous: Authorization, permissions: PluginPermissions, grant: u64) -> Self {
        // Explicitly reaffirming the entire selection renews each active
        // scope. Changes exclusive to another scope preserve its readings.
        let reaffirmed = previous.permissions == permissions;
        let update = |enabled, prior| match (enabled, prior) {
            (true, Some(sequence)) if !reaffirmed => Some(sequence),
            (true, _) => Some(grant),
            (false, _) => None,
        };
        Self {
            inspect: update(permissions.inspect, previous.observations.inspect),
            read: update(permissions.settings.read, previous.observations.read),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordGeneration {
    package: u64,
    grant: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observations: Option<ObservationGenerations>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    plugin_id: String,
    grant_version: u16,
    content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logical_device: Option<LogicalDeviceId>,
    trust: DirectTrust,
    generation: RecordGeneration,
    permissions: PluginPermissions,
}

impl Record {
    fn is_current(&self, revision: external::Revision) -> bool {
        self.generation.package == revision.package
            && self.generation.grant > 0
            && self.generation.grant == revision.direct_sequence
    }

    #[allow(dead_code)]
    fn grant_identity(&self) -> GrantIdentity {
        match &self.logical_device {
            Some(logical) => GrantIdentity::for_logical_device(
                &self.plugin_id,
                &self.content_sha256,
                self.grant_version,
                logical.clone(),
            ),
            None => GrantIdentity::new(&self.plugin_id, &self.content_sha256, self.grant_version),
        }
    }
}

pub(super) fn sub_device_hex_key(
    package: &Package,
    logical_device: &LogicalDeviceId,
) -> Result<String, PlatformError> {
    logical_device
        .validate()
        .map_err(|_| PlatformError::InvalidGrant)?;
    if logical_device.plugin_id != package.manifest().plugin_id {
        return Err(PlatformError::UnknownPlugin);
    }
    let Some(discriminator) = logical_device.discriminator.as_deref() else {
        return Err(PlatformError::InvalidGrant);
    };
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(discriminator.len() * 2);
    for &byte in discriminator.as_bytes() {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(out)
}

fn sub_path(root: &Path, id: &str, sub_hex: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) || sub_hex.is_empty() || !sub_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.sub.{sub_hex}.external.direct-hid.v2.json")))
}

fn load_sub(
    root: &Path,
    id: &str,
    sub_hex: &str,
    expected_logical: &LogicalDeviceId,
) -> Result<Option<Record>, PlatformError> {
    let Some(bytes) = read_small_grant(&sub_path(root, id, sub_hex)?, MAX_BYTES)? else {
        return Ok(None);
    };
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
    if record.version != Format::Scoped as u8
        || record.plugin_id != id
        || record.trust != DirectTrust::DirectHid
        || record.logical_device.as_ref() != Some(expected_logical)
    {
        return Err(PlatformError::InvalidGrant);
    }
    Ok(Some(record))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectSetting {
    pub capability: CapabilityId,
    pub write: Option<GrantClass>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectCustomSetting {
    pub key: CustomSettingKey,
    pub label: String,
    pub write: Option<GrantClass>,
}

#[derive(Default)]
pub(super) struct Support {
    pub(super) settings: Vec<DirectSetting>,
    pub(super) custom_settings: Vec<DirectCustomSetting>,
    pub(super) operations: PluginPermissions,
}

pub(super) fn standard_setting(
    package: &Package,
    capability: CapabilityId,
) -> Result<DirectSetting, CapabilityError> {
    let manifest = package.manifest();
    if !capability.is_device_setting()
        || manifest.required_grant(capability, Operation::Read) != Ok(GrantClass::Inspect)
    {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let write = manifest
        .required_grant(capability, Operation::Write)
        .ok()
        .filter(|class| matches!(class, GrantClass::Adjust | GrantClass::Onboard));
    Ok(DirectSetting { capability, write })
}

pub(super) fn support(package: &Package) -> Support {
    let manifest = package.manifest();
    let settings: Vec<_> = manifest
        .descriptors()
        .filter_map(|descriptor| standard_setting(package, descriptor.id).ok())
        .collect();
    let custom_settings: Vec<_> = package
        .manifest()
        .settings
        .iter()
        .map(|setting| DirectCustomSetting {
            key: CustomSettingKey {
                plugin_id: package.manifest().plugin_id.clone(),
                id: setting.id.clone(),
            },
            label: setting.label.clone(),
            write: setting.write_grant(),
        })
        .collect();
    let inspect_capability = CapabilityId::DeviceFirmwareVersion;
    let background_battery = registry::declares_canonical_battery(manifest);
    let supports_write = |class| {
        settings.iter().any(|s| s.write == Some(class))
            || custom_settings.iter().any(|s| s.write == Some(class))
    };
    Support {
        operations: PluginPermissions {
            inspect: manifest.required_grant(inspect_capability, Operation::Read)
                == Ok(GrantClass::Inspect),
            settings: ControlPermissions {
                read: !settings.is_empty() || !custom_settings.is_empty() || background_battery,
                adjust: supports_write(GrantClass::Adjust),
                onboard: supports_write(GrantClass::Onboard),
            },
            background_battery,
        },
        settings,
        custom_settings,
    }
}

fn path(root: &Path, id: &str, format: Format) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) {
        return Err(PlatformError::UnknownPlugin);
    }
    let suffix = match format {
        Format::Legacy => ".external.direct-hid.json",
        Format::Scoped => ".external.direct-hid.v2.json",
    };
    Ok(root.join(format!("{id}{suffix}")))
}

fn load(root: &Path, id: &str, format: Format) -> Result<Option<Record>, PlatformError> {
    let Some(bytes) = read_small_grant(&path(root, id, format)?, MAX_BYTES)? else {
        return Ok(None);
    };
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
    if record.version != format as u8
        || record.plugin_id != id
        || record.trust != DirectTrust::DirectHid
        || record.logical_device.is_some()
        || (matches!(format, Format::Legacy)
            && (record.generation.observations.is_some() || record.permissions.background_battery))
    {
        return Err(PlatformError::InvalidGrant);
    }
    Ok(Some(record))
}

pub(super) fn exists(root: &Path, id: &str) -> bool {
    path(root, id, Format::Scoped).is_ok_and(|path| fs::symlink_metadata(path).is_ok())
        || load(root, id, Format::Legacy).is_ok_and(|record| {
            record.is_some_and(|record| {
                external::revision(root, id).is_ok_and(|revision| record.is_current(revision))
            })
        })
}

pub(super) fn remove_after_package_revoked(root: &Path, id: &str) -> Result<(), PlatformError> {
    // The package revision invalidates retained Legacy bytes.
    match fs::remove_file(path(root, id, Format::Scoped)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PlatformError::RemoveGrant),
    }
}

fn valid_selection(selected: PluginPermissions, available: PluginPermissions) -> bool {
    let write = selected.settings.adjust || selected.settings.onboard;
    (!write || selected.settings.read)
        && (!selected.background_battery || selected.settings.read)
        && (!selected.settings.read || available.settings.read)
        && (!selected.settings.adjust || available.settings.adjust)
        && (!selected.settings.onboard || available.settings.onboard)
        && (!selected.inspect || available.inspect)
        && (!selected.background_battery || available.background_battery)
}

fn legacy_scope_unchanged(
    package: &Package,
    selected: PluginPermissions,
    current: &Support,
) -> bool {
    if selected.background_battery
        || (selected.settings.read
            && current.settings.is_empty()
            && current.custom_settings.is_empty())
    {
        return false;
    }
    // Frozen 0.1.0 policy evidence, independent of the live catalog and routing.
    const USB: UsbId = UsbId {
        vid: 0x3302,
        pid: 0x4322,
    };
    const COLLECTION: HidCollection = HidCollection {
        interface_number: 0,
        usage_page: 0x000c,
        usage: 1,
        input_report_bytes: 64,
        output_report_bytes: 64,
        input_report_id: 0x4b,
        output_report_id: 0x4b,
    };
    let manifest = package.manifest();
    if manifest.primary_match().usb() != USB || HidCollection::from(manifest.hid) != COLLECTION {
        return true;
    }
    // On this collection firmware was Verified, and both formerly Verified
    // writes also required reads of their settings. All custom keys were DirectHid.
    !selected.inspect
        && (!selected.settings.read
            || !current.settings.iter().any(|setting| {
                matches!(
                    setting.capability,
                    CapabilityId::AudioDeviceVolume | CapabilityId::AudioOutputGain
                )
            }))
}

pub(super) fn current(
    root: &Path,
    package: &Package,
) -> Result<(Generation, PluginPermissions), PlatformError> {
    let authorization = authorization(root, package)?;
    Ok((authorization.generation, authorization.permissions))
}

pub(super) fn authorization(
    root: &Path,
    package: &Package,
) -> Result<Authorization, PlatformError> {
    let m = package.manifest();
    let revision = external::revision(root, &m.plugin_id)?;
    let unavailable = Authorization {
        generation: Generation::unavailable(revision.package, revision.direct_sequence),
        permissions: PluginPermissions::default(),
        observations: ObservationGenerations::default(),
    };
    let (record, legacy) = match load(root, &m.plugin_id, Format::Scoped)? {
        Some(record) => (record, false),
        None => match load(root, &m.plugin_id, Format::Legacy) {
            Ok(Some(record)) => (record, true),
            Ok(None) | Err(PlatformError::InvalidGrant) => return Ok(unavailable),
            Err(error) => return Err(error),
        },
    };
    // A newer reservation (even without its record) prevents fallback or replay.
    if !record.is_current(revision)
        || record.grant_version != m.grant_version
        || record.content_sha256 != package.content_sha256()
    {
        return Ok(unavailable);
    }
    let support = support(package);
    if !valid_selection(record.permissions, support.operations)
        || (legacy && !legacy_scope_unchanged(package, record.permissions, &support))
    {
        return Ok(unavailable);
    }
    let grant = record.generation.grant;
    let observations = record
        .generation
        .observations
        .unwrap_or_else(|| ObservationGenerations::inherited(record.permissions, grant));
    if !observations.valid(record.permissions, grant) {
        return Err(PlatformError::InvalidGrant);
    }
    Ok(Authorization {
        generation: Generation::active(record.generation.package, grant),
        permissions: record.permissions,
        observations,
    })
}

/// Caller owns both plugin authorization locks for the full compare-and-save.
pub(super) fn save(
    root: &Path,
    package: &Package,
    previous: Generation,
    permissions: PluginPermissions,
) -> Result<(), PlatformError> {
    let m = package.manifest();
    let current = authorization(root, package)?;
    if current.generation != previous {
        return Err(PlatformError::Worker(CapabilityError::PermissionDenied));
    }
    if !valid_selection(permissions, support(package).operations) {
        return Err(PlatformError::Worker(CapabilityError::UnsupportedOperation));
    }
    let active_path = path(root, &m.plugin_id, Format::Scoped)?;
    let prior_revision = external::revision(root, &m.plugin_id)?;
    let grant = external::reserve_direct_grant(root, &m.plugin_id)?;
    let record = Record {
        version: Format::Scoped as u8,
        plugin_id: m.plugin_id.clone(),
        grant_version: m.grant_version,
        content_sha256: package.content_sha256().into(),
        logical_device: None,
        trust: DirectTrust::DirectHid,
        generation: RecordGeneration {
            package: current.generation.package(),
            grant,
            observations: Some(ObservationGenerations::advance(current, permissions, grant)),
        },
        permissions,
    };
    let published = serde_json::to_vec(&record)
        .map_err(|_| PlatformError::SaveGrant)
        .and_then(|bytes| persist_small_grant(root, active_path, &bytes));
    if published.is_err() {
        // Failed atomic publication left the active record untouched. Restore
        // its revision under both locks. A failed restore leaves the grant denied.
        external::restore_revision(root, &m.plugin_id, prior_revision)?;
    }
    published
}

/// Independent per-`LogicalDeviceId` authorization lookup for 1-to-N receiver
/// sub-devices. Never falls back to the top-level plugin record or another sub-device.
pub(super) fn authorization_for_sub(
    root: &Path,
    package: &Package,
    logical_device: &LogicalDeviceId,
) -> Result<Authorization, PlatformError> {
    let sub_hex = sub_device_hex_key(package, logical_device)?;
    let m = package.manifest();
    let revision = external::revision_for_sub(root, &m.plugin_id, &sub_hex)?;
    let unavailable = Authorization {
        generation: Generation::unavailable(revision.package, revision.direct_sequence),
        permissions: PluginPermissions::default(),
        observations: ObservationGenerations::default(),
    };
    let Some(record) = load_sub(root, &m.plugin_id, &sub_hex, logical_device)? else {
        return Ok(unavailable);
    };
    if !record.is_current(revision)
        || record.grant_version != m.grant_version
        || record.content_sha256 != package.content_sha256()
    {
        return Ok(unavailable);
    }
    let support = support(package);
    if !valid_selection(record.permissions, support.operations) {
        return Ok(unavailable);
    }
    let grant = record.generation.grant;
    let observations = record
        .generation
        .observations
        .unwrap_or_else(|| ObservationGenerations::inherited(record.permissions, grant));
    if !observations.valid(record.permissions, grant) {
        return Err(PlatformError::InvalidGrant);
    }
    Ok(Authorization {
        generation: Generation::active(record.generation.package, grant),
        permissions: record.permissions,
        observations,
    })
}

/// Save an independent authorization record for one 1-to-N receiver sub-device.
/// Does not bump or alter any sibling sub-device's `Generation` or observation epochs.
pub(super) fn save_for_sub(
    root: &Path,
    package: &Package,
    logical_device: &LogicalDeviceId,
    previous: Generation,
    permissions: PluginPermissions,
) -> Result<GrantIdentity, PlatformError> {
    let sub_hex = sub_device_hex_key(package, logical_device)?;
    let m = package.manifest();
    let current = authorization_for_sub(root, package, logical_device)?;
    if current.generation != previous {
        return Err(PlatformError::Worker(CapabilityError::PermissionDenied));
    }
    if !valid_selection(permissions, support(package).operations) {
        return Err(PlatformError::Worker(CapabilityError::UnsupportedOperation));
    }
    let active_path = sub_path(root, &m.plugin_id, &sub_hex)?;
    let prior_revision = external::revision_for_sub(root, &m.plugin_id, &sub_hex)?;
    let grant = external::reserve_direct_grant_for_sub(root, &m.plugin_id, &sub_hex)?;
    let record = Record {
        version: Format::Scoped as u8,
        plugin_id: m.plugin_id.clone(),
        grant_version: m.grant_version,
        content_sha256: package.content_sha256().into(),
        logical_device: Some(logical_device.clone()),
        trust: DirectTrust::DirectHid,
        generation: RecordGeneration {
            package: current.generation.package(),
            grant,
            observations: Some(ObservationGenerations::advance(current, permissions, grant)),
        },
        permissions,
    };
    let identity = record.grant_identity();
    let published = serde_json::to_vec(&record)
        .map_err(|_| PlatformError::SaveGrant)
        .and_then(|bytes| persist_small_grant(root, active_path, &bytes));
    if published.is_err() {
        external::restore_revision_for_sub(root, &m.plugin_id, &sub_hex, prior_revision)?;
    }
    published?;
    Ok(identity)
}

/// Revoke one receiver sub-device's authorization without disturbing siblings.
pub(super) fn revoke_for_sub(
    root: &Path,
    package: &Package,
    logical_device: &LogicalDeviceId,
) -> Result<(), PlatformError> {
    let sub_hex = sub_device_hex_key(package, logical_device)?;
    let m = package.manifest();
    let _ = external::reserve_direct_grant_for_sub(root, &m.plugin_id, &sub_hex)?;
    match fs::remove_file(sub_path(root, &m.plugin_id, &sub_hex)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PlatformError::RemoveGrant),
    }
}

#[cfg(test)]
mod tests;
