//! The DirectHid record is independent of every legacy Verified scope.
use super::{external, plugin_management::PluginPermissions, registry, *};
use rigpanel_plugin_api::valid_plugin_id;
use rigpanel_plugin_luau::loader::Package;

const VERSION: u8 = 1;
const MAX_BYTES: usize = 768;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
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
    generation: Generation,
    permissions: PluginPermissions,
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
    let (path, _) = registry::external_route(package, capability)?;
    let manifest = package.manifest().view();
    if path != TrustPath::DirectHid
        || !capability.is_device_setting()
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
    let manifest = package.manifest().view();
    let settings: Vec<_> = manifest
        .descriptors()
        .filter_map(|descriptor| standard_setting(package, descriptor.id).ok())
        .collect();
    let custom_route_available = registry::custom_route_available(package);
    let custom_settings: Vec<_> = package
        .manifest()
        .settings
        .iter()
        .filter(|_| custom_route_available)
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
            inspect: matches!(
                registry::external_route(package, inspect_capability),
                Ok((TrustPath::DirectHid, _))
            ) && manifest.required_grant(inspect_capability, Operation::Read)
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

fn path(root: &Path, id: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.external.direct-hid.json")))
}

pub(super) fn exists(root: &Path, id: &str) -> bool {
    path(root, id).is_ok_and(|path| fs::symlink_metadata(path).is_ok())
}

pub(super) fn remove_after_package_revoked(root: &Path, id: &str) -> Result<(), PlatformError> {
    match fs::remove_file(path(root, id)?) {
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

pub(super) fn current(
    root: &Path,
    package: &Package,
) -> Result<(Generation, PluginPermissions), PlatformError> {
    let m = package.manifest();
    let revision = external::revision(root, &m.plugin_id)?;
    let package_revision = revision.package;
    let mut generation = Generation {
        package: package_revision,
        grant: 0,
    };
    let mut permissions = PluginPermissions::default();
    if let Some(bytes) = read_small_grant(&path(root, &m.plugin_id)?, MAX_BYTES)? {
        let record: Record =
            serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
        if record.version != VERSION
            || record.plugin_id != m.plugin_id
            || record.trust != TrustPath::DirectHid
            || !(1..=revision.direct_sequence).contains(&record.generation.grant)
            || record.generation.package > package_revision
        {
            return Err(PlatformError::InvalidGrant);
        }
        if record.generation.package == package_revision {
            generation = record.generation;
            if record.grant_version == m.grant_version
                && record.content_sha256 == package.content_sha256()
                && valid_selection(record.permissions, support(package).operations)
            {
                permissions = record.permissions;
            }
        }
    }
    Ok((generation, permissions))
}

/// Caller owns both plugin authorization locks for the full compare-and-save.
pub(super) fn save(
    root: &Path,
    package: &Package,
    previous: Generation,
    permissions: PluginPermissions,
) -> Result<(), PlatformError> {
    let m = package.manifest();
    let (mut generation, _) = current(root, package)?;
    if generation != previous {
        return Err(PlatformError::Worker(CapabilityError::PermissionDenied));
    }
    if !valid_selection(permissions, support(package).operations) {
        return Err(PlatformError::Worker(CapabilityError::UnsupportedOperation));
    }
    generation.grant = external::reserve_direct_grant(root, &m.plugin_id)?;
    let record = Record {
        version: VERSION,
        plugin_id: m.plugin_id.clone(),
        grant_version: m.grant_version,
        content_sha256: package.content_sha256().into(),
        trust: TrustPath::DirectHid,
        generation,
        permissions,
    };
    let bytes = serde_json::to_vec(&record).map_err(|_| PlatformError::SaveGrant)?;
    persist_small_grant(root, path(root, &m.plugin_id)?, &bytes)
}
