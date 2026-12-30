//! Consent and package revision state for shareable device plugins.
use super::registry::Registry;
use super::*;
use rigpanel_plugin_api::valid_plugin_id;
use rigpanel_plugin_package::loader::Package;

const INSPECT: &str = "inspect";
const CONTROL: &str = "control";
const SCOPES: &[&str] = &[INSPECT, "read", "adjust", "onboard"];
pub(super) const PUBLISH_PREFIX: &str = ".rigpanel-publish-";

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    pub(super) package: u64,
    pub(super) settings: u64,
    pub(super) session: u64,
    #[serde(default, skip_serializing_if = "is_initial")]
    pub(super) direct_sequence: u64,
}

fn is_initial(sequence: &u64) -> bool {
    *sequence == 0
}

impl Revision {
    fn advanced(mut self, package: bool, settings: bool) -> Result<Self, PlatformError> {
        let next = |number: u64| number.checked_add(1).ok_or(PlatformError::InvalidGrant);
        if package {
            self.package = next(self.package)?;
        }
        if settings {
            self.settings = next(self.settings)?;
        }
        self.session = next(self.session)?;
        Ok(self)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RevisionRecord {
    prior: Revision,
    publishing: Option<String>,
}

fn revision_path(root: &Path, id: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.external-revision.json")))
}

fn publish_name(name: &str) -> bool {
    name.strip_prefix(PUBLISH_PREFIX).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

pub(super) fn revision(root: &Path, id: &str) -> Result<Revision, PlatformError> {
    let Some(bytes) = read_small_grant(&revision_path(root, id)?, 512)? else {
        return Ok(Revision::default());
    };
    let record: RevisionRecord =
        serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
    let Some(publishing) = record.publishing else {
        return Ok(record.prior);
    };
    if !publish_name(&publishing) {
        return Err(PlatformError::InvalidGrant);
    }
    // Publishing is one same-directory rename. Its source disappears at the
    // same moment the new active package appears. An interrupted save leaves
    // the source in place and keeps the prior revision effective.
    match fs::symlink_metadata(plugin_dir(root).join(publishing)) {
        Ok(_) => Ok(record.prior),
        Err(error) if error.kind() == io::ErrorKind::NotFound => record.prior.advanced(true, true),
        Err(_) => Err(PlatformError::ReadGrant),
    }
}

fn save_revision(root: &Path, id: &str, record: RevisionRecord) -> Result<(), PlatformError> {
    let bytes = serde_json::to_vec(&record).map_err(|_| PlatformError::SaveGrant)?;
    persist_small_grant(root, revision_path(root, id)?, &bytes)
}

pub(super) fn prepare_publish(
    root: &Path,
    id: &str,
    staged: &Path,
) -> Result<Revision, PlatformError> {
    if staged.parent() != Some(plugin_dir(root).as_path()) {
        return Err(PlatformError::SaveGrant);
    }
    let publishing = staged
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|name| publish_name(name))
        .ok_or(PlatformError::SaveGrant)?;
    let prior = revision(root, id)?;
    prior.advanced(true, true)?;
    save_revision(
        root,
        id,
        RevisionRecord {
            prior,
            publishing: Some(publishing.into()),
        },
    )?;
    Ok(prior)
}

pub(super) fn restore_revision(
    root: &Path,
    id: &str,
    prior: Revision,
) -> Result<(), PlatformError> {
    save_revision(
        root,
        id,
        RevisionRecord {
            prior,
            publishing: None,
        },
    )
}

/// Reserve a number before publishing the atomic DirectHid record.
/// An unmatched reservation denies DirectHid until a later explicit grant.
pub(super) fn reserve_direct_grant(root: &Path, id: &str) -> Result<u64, PlatformError> {
    let mut record = revision(root, id)?;
    record.direct_sequence = record
        .direct_sequence
        .checked_add(1)
        .ok_or(PlatformError::InvalidGrant)?;
    restore_revision(root, id, record)?;
    Ok(record.direct_sequence)
}

pub(super) fn revoke(root: &Path, id: &str) -> Result<(), PlatformError> {
    restore_revision(root, id, revision(root, id)?.advanced(true, true)?)?;
    let mut legacy = Ok(());
    for scope in SCOPES.iter().copied().chain([CONTROL]) {
        if let Err(error) = remove_grant(grant_path(root, id, scope)?) {
            legacy = Err(error);
        }
    }
    let direct = direct_grants::remove_after_package_revoked(root, id);
    let subs = remove_sub_device_files(root, id);
    legacy.and(direct).and(subs)
}

fn sub_revision_path(root: &Path, id: &str, sub_hex: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) || sub_hex.is_empty() || !sub_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.sub.{sub_hex}.external-revision.json")))
}

pub(super) fn revision_for_sub(
    root: &Path,
    id: &str,
    sub_hex: &str,
) -> Result<Revision, PlatformError> {
    let package_rev = revision(root, id)?.package;
    let Some(bytes) = read_small_grant(&sub_revision_path(root, id, sub_hex)?, 512)? else {
        return Ok(Revision {
            package: package_rev,
            ..Revision::default()
        });
    };
    let mut record: Revision =
        serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
    record.package = package_rev;
    Ok(record)
}

pub(super) fn reserve_direct_grant_for_sub(
    root: &Path,
    id: &str,
    sub_hex: &str,
) -> Result<u64, PlatformError> {
    let mut record = revision_for_sub(root, id, sub_hex)?;
    record.direct_sequence = record
        .direct_sequence
        .checked_add(1)
        .ok_or(PlatformError::InvalidGrant)?;
    restore_revision_for_sub(root, id, sub_hex, record)?;
    Ok(record.direct_sequence)
}

pub(super) fn restore_revision_for_sub(
    root: &Path,
    id: &str,
    sub_hex: &str,
    prior: Revision,
) -> Result<(), PlatformError> {
    let bytes = serde_json::to_vec(&prior).map_err(|_| PlatformError::SaveGrant)?;
    persist_small_grant(root, sub_revision_path(root, id, sub_hex)?, &bytes)
}

fn remove_sub_device_files(root: &Path, id: &str) -> Result<(), PlatformError> {
    if !valid_plugin_id(id) {
        return Err(PlatformError::UnknownPlugin);
    }
    let prefix = format!("{id}.sub.");
    let Ok(entries) = fs::read_dir(root) else {
        return Ok(());
    };
    let mut status = Ok(());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let middle = rest
            .strip_suffix(".external.direct-hid.v2.json")
            .or_else(|| rest.strip_suffix(".external-revision.json"));
        let Some(hex_key) = middle else {
            continue;
        };
        // Reject dotted sibling plugin IDs (e.g. `vendor.mouse.sub.a` when revoking `vendor.mouse`).
        if !hex_key.is_empty()
            && hex_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && let Err(err) = remove_grant(entry.path())
        {
            status = Err(err);
        }
    }
    status
}

pub(super) fn has_grant_record(root: &Path, id: &str) -> bool {
    direct_grants::exists(root, id)
        || SCOPES.iter().copied().chain([CONTROL]).any(|scope| {
            grant_path(root, id, scope).is_ok_and(|path| fs::symlink_metadata(path).is_ok())
        })
}

fn remove_grant(path: PathBuf) -> Result<(), PlatformError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PlatformError::RemoveGrant),
    }
}

fn grant_path(root: &Path, id: &str, scope: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) || (scope != CONTROL && !SCOPES.contains(&scope)) {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.external.{scope}.grant")))
}

pub(super) fn recheck(root: &Path, package: &Package) -> Result<(), CapabilityError> {
    let target = host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
        .map_err(host_error)?;
    let registry = Registry::scan(&plugin_dir(root));
    let current = registry.verify(target)?;
    if current.path() != package.path() {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}
