use super::{
    SourceError, SourceIdentity, SourceKind,
    protocol::{
        Entry, HttpTransport, IndexUrl, MAX_INDEX_BYTES, OFFICIAL_INDEX_URL, OfficialKeys,
        OfficialStamp, Version, parse_index, stream_artifact_cancellable,
    },
};
use crate::{
    Registry, external,
    plugin_management::{ManagementError, ordinary_directory},
    read_small_grant,
};
use rigpanel_plugin_api::{DeviceCategory, ExternalMatch};
use rigpanel_plugin_package::loader::{self, Package, PackageFormat};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    io::{Read, Seek},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Metadata derived from the exact distributed bytes, without running Luau.
pub struct ArtifactMetadata {
    pub plugin_id: String,
    pub version: String,
    pub device: String,
    pub short_name: String,
    pub category: DeviceCategory,
    pub device_match: ExternalMatch,
    pub extra_matches: Vec<ExternalMatch>,
    pub format: PackageFormat,
    pub size_bytes: u32,
    pub content_sha256: String,
    pub raw_sha256: String,
    pub schema_version: u16,
}

pub fn artifact_metadata(path: &Path) -> Result<ArtifactMetadata, SourceError> {
    let (format, bytes) = loader::read_package(path).map_err(ManagementError::from)?;
    let package = loader::parse(format, &bytes).map_err(ManagementError::from)?;
    let manifest = package.manifest();
    let version = manifest
        .version
        .as_ref()
        .ok_or(SourceError::ArtifactMetadata)?;
    Version::parse(version)?;
    Ok(ArtifactMetadata {
        plugin_id: manifest.plugin_id.clone(),
        version: version.clone(),
        device: manifest.device.clone(),
        short_name: manifest.short_name.clone(),
        category: manifest.category,
        device_match: manifest.primary_match(),
        extra_matches: manifest.all_matches()[1..].to_vec(),
        format,
        size_bytes: bytes.len() as u32,
        content_sha256: package.content_sha256().into(),
        raw_sha256: loader::raw_sha256(&bytes),
        schema_version: manifest.schema_version,
    })
}

pub(super) fn download(
    https: &dyn HttpTransport,
    entry: &Entry,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, Package), SourceError> {
    // A private staged file disappears at the end of validation. Only the
    // in-memory preview may carry the checked bytes into local publication.
    let mut temporary = tempfile::tempfile().map_err(|_| SourceError::InvalidArtifact)?;
    let size = stream_artifact_cancellable(
        https,
        &entry.artifact,
        entry.size_bytes as usize,
        &mut temporary,
        cancelled,
    )?;
    if size != entry.size_bytes as usize {
        return Err(SourceError::ArtifactLength);
    }
    let mut bytes = Vec::with_capacity(size);
    temporary
        .rewind()
        .and_then(|()| temporary.take(size as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| SourceError::InvalidArtifact)?;
    checked_artifact(entry, bytes)
}

fn checked_artifact(entry: &Entry, bytes: Vec<u8>) -> Result<(Vec<u8>, Package), SourceError> {
    if bytes.len() != entry.size_bytes as usize {
        return Err(SourceError::ArtifactLength);
    }
    if loader::raw_sha256(&bytes) != entry.raw_sha256 {
        return Err(SourceError::ArtifactRawDigest);
    }
    let package = loader::parse(entry.format, &bytes).map_err(ManagementError::from)?;
    if package.content_sha256() != entry.content_sha256 {
        return Err(SourceError::ArtifactContentDigest);
    }
    let m = package.manifest();
    if m.plugin_id != entry.plugin_id
        || m.schema_version != entry.schema_version
        || m.version.as_deref().and_then(|v| Version::parse(v).ok()) != Some(entry.version)
        || m.device != entry.device
        || m.short_name != entry.short_name
        || m.category != entry.category
        || m.primary_match() != entry.device_match
        || &m.all_matches()[1..] != entry.extra_matches.as_slice()
    {
        return Err(SourceError::ArtifactMetadata);
    }
    Ok((bytes, package))
}

/// The repository's immutable relative paths can be copied without rewriting
/// the signed index. Absolute references use a digest-addressed local path.
pub fn snapshot_artifact_path(entry: &Entry) -> PathBuf {
    if let Some(path) = entry.artifact.relative_path() {
        PathBuf::from(path)
    } else {
        Path::new("artifacts")
            .join("by-sha256")
            .join(&entry.raw_sha256)
            .join(format!("{}{}", entry.plugin_id, entry.format.suffix()))
    }
}

pub(super) struct Snapshot {
    root: PathBuf,
    pub entries: Vec<Arc<Entry>>,
    stamp: OfficialStamp,
}

impl Snapshot {
    pub fn read(root: &Path, keys: &OfficialKeys) -> Result<Self, SourceError> {
        Self::read_with_policy(root, keys, false)
    }

    fn read_with_policy(
        root: &Path,
        keys: &OfficialKeys,
        strict: bool,
    ) -> Result<Self, SourceError> {
        let index = read_snapshot_file(root, Path::new("index.json"), MAX_INDEX_BYTES)?
            .ok_or(SourceError::SnapshotFiles)?;
        let index = parse_index(&index, &IndexUrl::parse(OFFICIAL_INDEX_URL)?, Some(keys))?;
        let stamp = index.official.ok_or(SourceError::SnapshotFiles)?;
        let mut entries = Vec::new();
        for entry in index.entries {
            match snapshot_artifact(root, &entry) {
                Ok(Some(_)) => entries.push(Arc::new(entry)),
                Ok(None) => {}
                Err(error) if strict => return Err(error),
                Err(_) => {}
            }
        }
        Ok(Self {
            root: root.into(),
            entries,
            stamp,
        })
    }

    pub fn stamp(&self) -> &OfficialStamp {
        &self.stamp
    }

    pub fn artifact(&self, entry: &Entry) -> Result<(Vec<u8>, Package), SourceError> {
        snapshot_artifact(&self.root, entry)?.ok_or(SourceError::SnapshotFiles)
    }
}

/// Offline release tooling stages only these verified paths. Missing entries
/// are allowed: an installer need not ship the entire network catalog.
pub fn verify_snapshot(root: &Path, keys: &OfficialKeys) -> Result<Vec<PathBuf>, SourceError> {
    let snapshot = Snapshot::read_with_policy(root, keys, true)?;
    let mut paths = vec![PathBuf::from("index.json")];
    paths.extend(
        snapshot
            .entries
            .iter()
            .map(|entry| snapshot_artifact_path(entry)),
    );
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

fn snapshot_artifact(
    root: &Path,
    entry: &Entry,
) -> Result<Option<(Vec<u8>, Package)>, SourceError> {
    read_snapshot_file(
        root,
        &snapshot_artifact_path(entry),
        loader::MAX_PACKAGE_BYTES,
    )?
    .map(|bytes| checked_artifact(entry, bytes))
    .transpose()
}

fn read_snapshot_file(
    root: &Path,
    relative: &Path,
    max: usize,
) -> Result<Option<Vec<u8>>, SourceError> {
    let mut path = root.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if ordinary_directory(&metadata) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(SourceError::SnapshotFiles),
        }
        let Component::Normal(segment) = component else {
            return Err(SourceError::SnapshotFiles);
        };
        path.push(segment);
        if components.peek().is_none() {
            return read_small_grant(&path, max).map_err(|_| SourceError::SnapshotFiles);
        }
    }
    Err(SourceError::SnapshotFiles)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    identity: SourceIdentity,
    kind: SourceKind,
    content_sha256: String,
    revision: u64,
}

fn origin_path(grants: &Path, plugin_id: &str) -> PathBuf {
    grants.join(format!("{plugin_id}.source-origin.json"))
}

/// Invoked while the local package publication locks are still held. Provenance
/// is not a grant. If it cannot be saved, the package has an unknown source.
pub(crate) fn record_origin(
    grants: &Path,
    plugin_id: &str,
    content_sha256: &str,
    revision: u64,
    identity: &SourceIdentity,
    kind: SourceKind,
) {
    let origin = Origin {
        identity: identity.clone(),
        kind,
        content_sha256: content_sha256.into(),
        revision,
    };
    if let Ok(bytes) = serde_json::to_vec(&origin) {
        let _ = crate::persist_small_grant(grants, origin_path(grants, plugin_id), &bytes);
    }
}

pub(super) struct Current {
    pub version: Version,
    pub content_sha256: String,
    identity: Option<SourceIdentity>,
}

pub(super) struct Installed(HashMap<String, Current>);

fn verified_origin(grants: &Path, package: &Package) -> Option<Origin> {
    let id = &package.manifest().plugin_id;
    let revision = external::revision(grants, id).ok()?.package;
    let bytes = read_small_grant(&origin_path(grants, id), 16 * 1024).ok()??;
    let origin: Origin = serde_json::from_slice(&bytes).ok()?;
    (origin.revision == revision
        && origin.content_sha256 == package.content_sha256()
        && origin.kind.requires_signature() == (origin.identity == SourceIdentity::Official))
        .then_some(origin)
}

pub(crate) fn installed_source(grants: &Path, package: &Package) -> Option<SourceKind> {
    verified_origin(grants, package).map(|origin| origin.kind)
}

pub(crate) fn origin_conflicts(
    grants: &Path,
    current: &Package,
    replacement: &Package,
    identity: &SourceIdentity,
) -> bool {
    current.manifest().version == replacement.manifest().version
        && current.content_sha256() != replacement.content_sha256()
        && verified_origin(grants, current).is_some_and(|origin| &origin.identity == identity)
}

impl Installed {
    pub fn read(grants: &Path) -> Self {
        let packages = Registry::scan(&crate::plugin_dir(grants));
        Self(
            packages
                .entries()
                .filter_map(|package| {
                    let id = &package.manifest().plugin_id;
                    let version = Version::parse(package.manifest().version.as_deref()?).ok()?;
                    let identity = verified_origin(grants, package).map(|origin| origin.identity);
                    Some((
                        id.clone(),
                        Current {
                            version,
                            content_sha256: package.content_sha256().into(),
                            identity,
                        },
                    ))
                })
                .collect(),
        )
    }

    pub fn for_source(&self, plugin_id: &str, identity: &SourceIdentity) -> Option<&Current> {
        self.0
            .get(plugin_id)
            .filter(|installed| installed.identity.as_ref() == Some(identity))
    }

    pub fn conflicts(&self, entry: &Entry) -> bool {
        self.0.get(&entry.plugin_id).is_some_and(|installed| {
            entry.version == installed.version && entry.content_sha256 != installed.content_sha256
        })
    }
}
