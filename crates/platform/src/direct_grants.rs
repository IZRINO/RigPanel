//! The DirectHid record is independent of every legacy Verified scope.
use super::{external, plugin_management::PluginPermissions, registry, *};
use rigpanel_devices::{HidCollection, UsbId};
use rigpanel_plugin_api::valid_plugin_id;
use rigpanel_plugin_luau::loader::Package;

const MAX_BYTES: usize = 768;

#[derive(Clone, Copy)]
enum Format {
    Legacy = 1,
    Scoped = 2,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
    package: u64,
    grant: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unavailable: bool,
}

impl Generation {
    pub(super) fn active(package: u64, grant: u64) -> Self {
        Self {
            package,
            grant,
            unavailable: false,
        }
    }
}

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
            DirectAuthorizationEpoch(Generation::active(self.generation.package, grant))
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
    trust: TrustPath,
    generation: RecordGeneration,
    permissions: PluginPermissions,
}

impl Record {
    fn is_current(&self, revision: external::Revision) -> bool {
        self.generation.package == revision.package
            && self.generation.grant > 0
            && self.generation.grant == revision.direct_sequence
    }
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
    let manifest = package.manifest().view();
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
    if !registry::direct_route_available(package) {
        return Support::default();
    }
    let manifest = package.manifest().view();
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
        || record.trust != TrustPath::DirectHid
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
    if manifest.matches.usb() != USB || HidCollection::from(manifest.hid) != COLLECTION {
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
        generation: Generation {
            package: revision.package,
            grant: revision.direct_sequence,
            unavailable: true,
        },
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
        trust: TrustPath::DirectHid,
        generation: RecordGeneration {
            package: current.generation.package,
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

#[cfg(test)]
mod tests;
