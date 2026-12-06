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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordGeneration {
    package: u64,
    grant: u64,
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
    let supports_write = |class| {
        settings.iter().any(|s| s.write == Some(class))
            || custom_settings.iter().any(|s| s.write == Some(class))
    };
    Support {
        operations: PluginPermissions {
            inspect: manifest.required_grant(inspect_capability, Operation::Read)
                == Ok(GrantClass::Inspect),
            settings: ControlPermissions {
                read: !settings.is_empty() || !custom_settings.is_empty(),
                adjust: supports_write(GrantClass::Adjust),
                onboard: supports_write(GrantClass::Onboard),
            },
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
        && (!selected.settings.read || available.settings.read)
        && (!selected.settings.adjust || available.settings.adjust)
        && (!selected.settings.onboard || available.settings.onboard)
        && (!selected.inspect || available.inspect)
}

fn legacy_scope_unchanged(
    package: &Package,
    selected: PluginPermissions,
    current: &Support,
) -> bool {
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
    let m = package.manifest();
    let revision = external::revision(root, &m.plugin_id)?;
    let unavailable = (
        Generation {
            package: revision.package,
            grant: revision.direct_sequence,
            unavailable: true,
        },
        PluginPermissions::default(),
    );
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
    Ok((
        Generation {
            package: record.generation.package,
            grant: record.generation.grant,
            unavailable: false,
        },
        record.permissions,
    ))
}

/// Caller owns both plugin authorization locks for the full compare-and-save.
pub(super) fn save(
    root: &Path,
    package: &Package,
    previous: Generation,
    permissions: PluginPermissions,
) -> Result<(), PlatformError> {
    let m = package.manifest();
    let (generation, _) = current(root, package)?;
    if generation != previous {
        return Err(PlatformError::Worker(CapabilityError::PermissionDenied));
    }
    if !valid_selection(permissions, support(package).operations) {
        return Err(PlatformError::Worker(CapabilityError::UnsupportedOperation));
    }
    let active_path = path(root, &m.plugin_id, Format::Scoped)?;
    let prior_revision = external::revision(root, &m.plugin_id)?;
    let record = Record {
        version: Format::Scoped as u8,
        plugin_id: m.plugin_id.clone(),
        grant_version: m.grant_version,
        content_sha256: package.content_sha256().into(),
        trust: TrustPath::DirectHid,
        generation: RecordGeneration {
            package: generation.package,
            grant: external::reserve_direct_grant(root, &m.plugin_id)?,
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
