//! Static plugin distribution. Never used by a plugin or hardware worker.

mod artifacts;
mod cache;
pub mod protocol;

use crate::plugin_management::{ImportDisposition, ImportPreview, ManagementError, Manager};
use artifacts::{Installed, Snapshot};
use cache::{Cache, Flight, State, Store};
use protocol::{
    Entry, HttpTransport, HttpsTransport, Incompatibility, IndexResponse, IndexUrl,
    OFFICIAL_INDEX_URL, OfficialKeys, ProtocolError, fetch_index, parse_index,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub use artifacts::{ArtifactMetadata, artifact_metadata, snapshot_artifact_path, verify_snapshot};
pub(super) use artifacts::{installed_source, origin_conflicts, record_origin};
#[cfg(any(test, feature = "test-fixtures"))]
mod fixture;
#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub use fixture::fixture_sign_index;

const OFFICIAL: SourceId = SourceId(1);
const SNAPSHOT: SourceId = SourceId(0);
const MAX_SOURCES: usize = 16;
const MAX_REFRESH: usize = 2;
const NORMAL_REFRESH: u64 = 24 * 60 * 60;
const RETRY_DELAY: u64 = 30 * 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceError {
    Protocol(ProtocolError),
    Plugin(ManagementError),
    LocalData,
    StoreBusy,
    Storage,
    NotFound,
    Disabled,
    FixedSource,
    DuplicateAddress,
    TooManySources,
    Busy,
    Changed,
    Rollback,
    Equivocation,
    UnusableNotModified,
    VersionChanged,
    Incompatible(CandidateProblem),
    InvalidArtifact,
    ArtifactLength,
    ArtifactRawDigest,
    ArtifactContentDigest,
    ArtifactMetadata,
    SnapshotFiles,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Protocol(error) => return write!(f, "{error}"),
            Self::Plugin(error) => return write!(f, "{error}"),
            Self::Incompatible(reason) => return write!(f, "{reason}"),
            Self::LocalData => "找不到当前用户的本地应用数据目录",
            Self::StoreBusy => "另一应用会话正在管理当前用户的插件源",
            Self::Storage => "插件源数据无法安全读取或保存",
            Self::NotFound => "所选插件源已移除",
            Self::Disabled => "所选插件源已停用",
            Self::FixedSource => "内置来源不能编辑或移除",
            Self::DuplicateAddress => "该索引地址已配置",
            Self::TooManySources => "网络插件源最多配置 16 个（含官方源）",
            Self::Busy => "已有两个源正在刷新，请稍后重试",
            Self::Changed => "所选来源或候选已变化，请重新选择并预览",
            Self::Rollback => "官方索引序号低于已验证的发布序号",
            Self::Equivocation => "官方索引序号相同，但签名正文不同",
            Self::UnusableNotModified => "服务器返回 304，但没有可复用的已验证目录",
            Self::VersionChanged => "同一分发来源重复使用版本号，制品指纹已变化",
            Self::InvalidArtifact => "无法读取或静态解析所选制品",
            Self::ArtifactLength => "制品实际长度与索引不符",
            Self::ArtifactRawDigest => "制品原始 SHA-256 与索引不符",
            Self::ArtifactContentDigest => "包内容指纹与索引不符",
            Self::ArtifactMetadata => "包的静态清单与索引不符",
            Self::SnapshotFiles => "安装包快照目录或随附制品无法安全读取",
        })
    }
}

impl std::error::Error for SourceError {}

impl From<ProtocolError> for SourceError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

impl From<ManagementError> for SourceError {
    fn from(error: ManagementError) -> Self {
        Self::Plugin(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceId(u64);

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            OFFICIAL => f.write_str("official"),
            SNAPSHOT => f.write_str("snapshot"),
            Self(id) => write!(f, "{id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Official,
    OfficialMirror,
    ThirdParty,
    Snapshot,
}

impl SourceKind {
    fn requires_signature(self) -> bool {
        self != Self::ThirdParty
    }

    fn identity(self, url: &IndexUrl) -> SourceIdentity {
        if self.requires_signature() {
            SourceIdentity::Official
        } else {
            SourceIdentity::ThirdParty(url.to_string())
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum SourceIdentity {
    Official,
    ThirdParty(String),
}

pub enum SourceAction {
    Add {
        url: String,
        official_mirror: bool,
    },
    Edit {
        id: SourceId,
        url: String,
        official_mirror: bool,
    },
    SetEnabled {
        id: SourceId,
        enabled: bool,
    },
    Remove {
        id: SourceId,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceStatus {
    Disabled,
    NeverRefreshed,
    Refreshing,
    Current,
    Stale,
    Failed(SourceError),
}

#[derive(Clone, Debug)]
pub struct SourceRow {
    pub id: SourceId,
    pub kind: SourceKind,
    pub url: Option<String>,
    pub enabled: bool,
    pub status: SourceStatus,
    pub last_verified: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandidateProblem {
    Compatibility(Incompatibility),
    ReusedVersion,
}

impl fmt::Display for CandidateProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compatibility(reason) => write!(f, "{reason}"),
            Self::ReusedVersion => f.write_str("同源同版制品的指纹已变化"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    id: SourceId,
    generation: u64,
    entry: Arc<Entry>,
    identity: SourceIdentity,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub selection: Selection,
    pub source: SourceRow,
    pub problem: Option<CandidateProblem>,
    pub conflict: bool,
    pub update: bool,
}

impl Candidate {
    pub fn entry(&self) -> &Entry {
        &self.selection.entry
    }

    pub fn matches(&self, models: &[(u16, u16)]) -> bool {
        self.entry().all_matches().any(|device| {
            device.connection != rigpanel_plugin_api::Connection::Ble
                && models.contains(&(device.vid, device.pid))
        })
    }
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub sources: Vec<SourceRow>,
    pub candidates: Vec<Candidate>,
}

pub struct SourcePreview {
    selection: Selection,
    source: SourceRow,
    import: ImportPreview,
}

impl SourcePreview {
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn source(&self) -> &SourceRow {
        &self.source
    }

    pub fn import(&self) -> &ImportPreview {
        &self.import
    }
}

struct Service {
    grants: PathBuf,
    store: Store,
    state: Mutex<State>,
    snapshot: Option<Result<Snapshot, SourceError>>,
    keys: OfficialKeys,
    https: Arc<dyn HttpTransport>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    host_version: &'static str,
}

/// Snapshot resources are app-relative, never resolved against the working directory.
pub fn installation_snapshot_path() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(|exe| exe.with_file_name("plugin-snapshot"))
}

#[derive(Clone, Default)]
pub struct DownloadCancellation(Arc<AtomicBool>);

impl DownloadCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Shared desktop service. Call blocking operations on the background executor.
#[derive(Clone)]
pub struct PluginSources(Arc<Service>);

impl PluginSources {
    pub fn open() -> Result<Self, SourceError> {
        let ctx = crate::PlatformContext::from_env().map_err(|_| SourceError::LocalData)?;
        Self::open_with(&ctx)
    }

    pub fn open_with(ctx: &crate::PlatformContext) -> Result<Self, SourceError> {
        let snapshot = installation_snapshot_path().ok();
        let clock = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs())
        };
        Self::open_at(
            ctx.data_dir().grants(),
            snapshot.as_deref(),
            OfficialKeys::builtin(),
            Arc::new(HttpsTransport::default()),
            Arc::new(clock),
        )
    }

    fn open_at(
        grants: PathBuf,
        snapshot_dir: Option<&Path>,
        keys: OfficialKeys,
        https: Arc<dyn HttpTransport>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Result<Self, SourceError> {
        Self::open_at_version(
            grants,
            snapshot_dir,
            keys,
            https,
            clock,
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn open_at_version(
        grants: PathBuf,
        snapshot_dir: Option<&Path>,
        keys: OfficialKeys,
        https: Arc<dyn HttpTransport>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
        host_version: &'static str,
    ) -> Result<Self, SourceError> {
        let snapshot = snapshot_dir.and_then(|path| match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some(Snapshot::read(path, &keys)),
        });
        let (store, mut state) = Store::open(&grants, &keys)?;
        if let Some(Ok(snapshot)) = &snapshot
            && state.observe_snapshot(snapshot.stamp())
        {
            store.save(&state)?;
        }
        Ok(Self(Arc::new(Service {
            grants,
            store,
            state: Mutex::new(state),
            snapshot,
            keys,
            https,
            clock,
            host_version,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("plugin sources state")
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        self.0.snapshot.as_ref()?.as_ref().ok()
    }

    pub fn catalog(&self) -> Result<Catalog, SourceError> {
        let installed = Installed::read(&self.0.grants);
        let now = (self.0.clock)();
        let state = self.state();
        let mut sources = Vec::new();
        let mut candidates = Vec::new();
        for network in &state.sources {
            let usable = state.usable_cache(network, self.snapshot());
            let row = state.row(network, now, self.snapshot());
            if network.enabled
                && let Ok(Some(cache)) = usable
            {
                for entry in &cache.entries {
                    candidates.push(candidate(
                        &row,
                        network.generation,
                        network.identity(),
                        entry,
                        &installed,
                        self.0.host_version,
                    ));
                }
            }
            sources.push(row);
        }
        if let Some(snapshot) = &self.0.snapshot {
            let row = snapshot_row(snapshot);
            if let Ok(snapshot) = snapshot {
                for entry in &snapshot.entries {
                    candidates.push(candidate(
                        &row,
                        0,
                        SourceIdentity::Official,
                        entry,
                        &installed,
                        self.0.host_version,
                    ));
                }
            }
            sources.push(row);
        }
        classify_catalog(&mut candidates);
        Ok(Catalog {
            sources,
            candidates,
        })
    }

    pub fn change(&self, action: SourceAction) -> Result<(), SourceError> {
        let mut state = self.state();
        let mut next = state.clone();
        if next.change(action)? {
            self.0.store.save(&next)?;
            *state = next;
        }
        Ok(())
    }

    /// Performs at most two due requests (with a single 304 recovery each).
    /// Overlapping callers share the same slots and never duplicate a source.
    pub fn refresh_due(&self) -> usize {
        let flights = self.state().start_due((self.0.clock)(), self.snapshot());
        let count = flights.len();
        std::thread::scope(|scope| {
            for flight in flights {
                scope.spawn(move || {
                    let _ = self.run(flight);
                });
            }
        });
        count
    }

    pub fn refresh(&self, id: SourceId) -> Result<(), SourceError> {
        let flight = self.state().start_one(id, self.snapshot())?;
        if let Some(flight) = flight {
            self.run(flight)
        } else {
            Ok(())
        }
    }

    fn run(&self, flight: Flight) -> Result<(), SourceError> {
        let mut unconditional = false;
        loop {
            let sent_etag = (!unconditional).then_some(flight.etag.as_deref()).flatten();
            let reply = fetch_index(self.0.https.as_ref(), &flight.url, sent_etag)
                .map_err(SourceError::from)
                .and_then(|response| match response {
                    IndexResponse::NotModified => Ok(None),
                    IndexResponse::Modified { bytes, etag } => {
                        let keys = flight.kind.requires_signature().then_some(&self.0.keys);
                        let parsed = parse_index(&bytes, &flight.url, keys)?;
                        Ok(Some(Cache::new(bytes, etag, parsed, (self.0.clock)())))
                    }
                });
            let mut state = self.state();
            let Some(source) = state.live(&flight) else {
                state.end(&flight);
                return Err(SourceError::Changed);
            };
            if matches!(reply, Ok(None))
                && (sent_etag.is_none()
                    || state
                        .usable_cache(source, self.snapshot())
                        .ok()
                        .flatten()
                        .is_none())
                && !unconditional
            {
                unconditional = true;
                continue;
            }
            let now = (self.0.clock)();
            let mut next = state.clone();
            next.end(&flight);
            let result = reply.and_then(|result| match result {
                Some(cache) => next.accept(&flight, cache, self.snapshot()),
                None if unconditional || sent_etag.is_none() => {
                    Err(SourceError::UnusableNotModified)
                }
                None => next.revalidated(&flight, now),
            });
            if let Err(error) = result {
                next.failed(&flight, error, now);
            }
            if let Err(error) = self.0.store.save(&next) {
                state.end(&flight);
                state.failed(&flight, error, now);
                return Err(error);
            }
            *state = next;
            return result;
        }
    }

    pub fn is_current(&self, selection: &Selection) -> bool {
        self.current_row(&self.state(), selection).is_some()
    }

    pub fn preview(&self, selection: &Selection) -> Result<SourcePreview, SourceError> {
        self.preview_with(selection, &|| false)
    }

    pub fn preview_cancellable(
        &self,
        selection: &Selection,
        cancellation: &DownloadCancellation,
    ) -> Result<SourcePreview, SourceError> {
        self.preview_with(selection, &|| cancellation.is_cancelled())
    }

    fn preview_with(
        &self,
        selection: &Selection,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<SourcePreview, SourceError> {
        if cancelled() {
            return Err(ProtocolError::Cancelled.into());
        }
        let source = self
            .current_row(&self.state(), selection)
            .ok_or(SourceError::Changed)?;
        let installed = Installed::read(&self.0.grants);
        if let Some(problem) = candidate_problem(
            &selection.entry,
            &selection.identity,
            &installed,
            self.0.host_version,
        ) {
            return Err(SourceError::Incompatible(problem));
        }
        let (bytes, package) =
            if let Some(snapshot) = self.snapshot().filter(|_| selection.id == SNAPSHOT) {
                snapshot.artifact(&selection.entry)?
            } else {
                artifacts::download(self.0.https.as_ref(), &selection.entry, cancelled)?
            };
        if cancelled() {
            return Err(ProtocolError::Cancelled.into());
        }
        let import = Manager::new(self.0.grants.clone()).preview_package(
            selection.entry.format,
            bytes,
            &package,
        )?;
        if cancelled() {
            return Err(ProtocolError::Cancelled.into());
        }
        if !self.is_current(selection) {
            return Err(SourceError::Changed);
        }
        Ok(SourcePreview {
            selection: selection.clone(),
            source,
            import,
        })
    }

    pub fn confirm(&self, preview: &SourcePreview) -> Result<ImportDisposition, SourceError> {
        // Hold the catalog revision stable across local publication. The local
        // transaction independently locks and rechecks the plugin directory.
        let state = self.state();
        self.current_row(&state, &preview.selection)
            .ok_or(SourceError::Changed)?;
        Ok(Manager::new(self.0.grants.clone()).commit_sourced_import(
            &preview.import,
            &preview.selection.identity,
            preview.source.kind,
        )?)
    }

    fn current_row(&self, state: &State, selection: &Selection) -> Option<SourceRow> {
        if selection.id == SNAPSHOT {
            let snapshot = self.0.snapshot.as_ref()?;
            return snapshot
                .as_ref()
                .ok()?
                .entries
                .contains(&selection.entry)
                .then(|| snapshot_row(snapshot));
        }
        let network = state.sources.iter().find(|source| {
            source.id == selection.id && source.enabled && source.generation == selection.generation
        })?;
        let entries = &state.usable_cache(network, self.snapshot()).ok()??.entries;
        entries
            .contains(&selection.entry)
            .then(|| state.row(network, (self.0.clock)(), self.snapshot()))
    }
}

fn snapshot_row(snapshot: &Result<Snapshot, SourceError>) -> SourceRow {
    SourceRow {
        id: SNAPSHOT,
        kind: SourceKind::Snapshot,
        url: None,
        enabled: true,
        status: match snapshot {
            Ok(_) => SourceStatus::Current,
            Err(error) => SourceStatus::Failed(*error),
        },
        last_verified: None,
    }
}

fn candidate_problem(
    entry: &Entry,
    identity: &SourceIdentity,
    installed: &Installed,
    host_version: &str,
) -> Option<CandidateProblem> {
    if let Err(reason) = host_compatibility(entry, host_version) {
        return Some(CandidateProblem::Compatibility(reason));
    }
    let same = installed.for_source(&entry.plugin_id, identity)?;
    (same.version == entry.version && same.content_sha256 != entry.content_sha256)
        .then_some(CandidateProblem::ReusedVersion)
}

fn host_compatibility(entry: &Entry, cargo_version: &str) -> Result<(), Incompatibility> {
    entry.host_compatibility(cargo_version)
}

fn candidate(
    row: &SourceRow,
    generation: u64,
    identity: SourceIdentity,
    entry: &Arc<Entry>,
    installed: &Installed,
    host_version: &str,
) -> Candidate {
    let problem = candidate_problem(entry, &identity, installed, host_version);
    let update = problem.is_none()
        && installed
            .for_source(&entry.plugin_id, &identity)
            .is_some_and(|current| entry.version > current.version);
    Candidate {
        selection: Selection {
            id: row.id,
            generation,
            entry: entry.clone(),
            identity,
        },
        source: row.clone(),
        problem,
        conflict: installed.conflicts(entry),
        update,
    }
}

fn classify_catalog(candidates: &mut [Candidate]) {
    let mut fingerprints = HashMap::new();
    let mut conflicts = HashSet::new();
    let mut newest = HashMap::new();
    for candidate in candidates.iter() {
        let entry = candidate.entry();
        let key = (entry.plugin_id.clone(), entry.version);
        if fingerprints
            .entry(key.clone())
            .or_insert_with(|| entry.content_sha256.clone())
            != &entry.content_sha256
        {
            conflicts.insert(key);
        }
        if candidate.update {
            let key = (
                candidate.selection.identity.clone(),
                entry.plugin_id.clone(),
            );
            let version = newest.entry(key).or_insert(entry.version);
            *version = (*version).max(entry.version);
        }
    }
    for candidate in candidates {
        let entry = candidate.entry();
        let conflict = candidate.problem == Some(CandidateProblem::ReusedVersion)
            || conflicts.contains(&(entry.plugin_id.clone(), entry.version));
        let update = newest.get(&(
            candidate.selection.identity.clone(),
            entry.plugin_id.clone(),
        )) == Some(&entry.version);
        candidate.conflict |= conflict;
        candidate.update &= update;
    }
}

#[cfg(test)]
mod tests;
