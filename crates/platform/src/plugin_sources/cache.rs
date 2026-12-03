use super::{
    MAX_REFRESH, MAX_SOURCES, NORMAL_REFRESH, OFFICIAL, OFFICIAL_INDEX_URL, RETRY_DELAY, Snapshot,
    SourceAction, SourceError, SourceId, SourceIdentity, SourceKind, SourceRow, SourceStatus,
};
use crate::{CapabilityError, controls, persist_small_grant, read_small_grant};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::protocol::{
    Entry, Index, IndexUrl, MAX_INDEX_BYTES, OfficialKeys, OfficialStamp, ProtocolError,
    parse_index,
};

const STATE_FILE: &str = "plugin-sources.json";
const STATE_BYTES: usize = MAX_SOURCES * (MAX_INDEX_BYTES + 32 * 1024) + 32 * 1024;
const MAX_SAVED_ETAG_BYTES: usize = 1024;

#[derive(Clone)]
pub(super) struct Parsed {
    pub entries: Vec<Arc<Entry>>,
    official: Option<OfficialStamp>,
}

impl From<Index> for Parsed {
    fn from(index: Index) -> Self {
        Self {
            entries: index.entries.into_iter().map(Arc::new).collect(),
            official: index.official,
        }
    }
}

#[derive(Clone)]
pub(super) struct Cache {
    raw: Arc<RawValue>,
    etag: Option<String>,
    verified: u64,
    index: Result<Arc<Parsed>, ProtocolError>,
}

impl Cache {
    pub fn new(bytes: Vec<u8>, etag: Option<String>, index: Index, verified: u64) -> Self {
        let json = String::from_utf8(bytes).expect("validated index is UTF-8");
        let raw = RawValue::from_string(json).expect("validated index is JSON");
        Self {
            raw: raw.into(),
            etag,
            verified,
            index: Ok(Arc::new(index.into())),
        }
    }

    fn restore(saved: DiskCache, url: &IndexUrl, keys: Option<&OfficialKeys>) -> Self {
        let index = parse_index(saved.raw.get().as_bytes(), url, keys)
            .map(|parsed| Arc::new(parsed.into()));
        Self {
            raw: saved.raw.into(),
            etag: saved.etag,
            verified: saved.verified,
            index,
        }
    }
}

#[derive(Clone)]
pub(super) struct NetworkSource {
    pub id: SourceId,
    pub generation: u64,
    pub url: IndexUrl,
    pub kind: SourceKind,
    pub enabled: bool,
    cache: Option<Cache>,
    failed_at: Option<u64>,
    error: Option<SourceError>,
}

impl NetworkSource {
    fn new(id: SourceId, url: IndexUrl, kind: SourceKind) -> Self {
        Self {
            id,
            url,
            kind,
            generation: 0,
            enabled: true,
            cache: None,
            failed_at: None,
            error: None,
        }
    }

    pub fn identity(&self) -> SourceIdentity {
        self.kind.identity(&self.url)
    }

    fn invalidate(&mut self) -> Result<(), SourceError> {
        self.generation = self.generation.checked_add(1).ok_or(SourceError::Storage)?;
        self.failed_at = None;
        self.error = None;
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Flight {
    pub id: SourceId,
    generation: u64,
    pub url: IndexUrl,
    pub kind: SourceKind,
    pub etag: Option<String>,
}

#[derive(Clone)]
pub(super) struct State {
    pub sources: Vec<NetworkSource>,
    next_id: u64,
    floor: Option<OfficialStamp>,
    floor_conflicted: bool,
    flights: Vec<Flight>,
}

impl State {
    fn initial() -> Self {
        let url = IndexUrl::parse(OFFICIAL_INDEX_URL).expect("fixed official source URL");
        Self {
            sources: vec![NetworkSource::new(OFFICIAL, url, SourceKind::Official)],
            next_id: 2,
            floor: None,
            floor_conflicted: false,
            flights: Vec::new(),
        }
    }

    fn raise_floor(&mut self, stamp: &OfficialStamp) {
        if self
            .floor
            .as_ref()
            .is_none_or(|floor| stamp.sequence > floor.sequence)
        {
            self.floor = Some(stamp.clone());
            self.floor_conflicted = false;
        }
    }

    pub fn observe_snapshot(&mut self, stamp: &OfficialStamp) -> bool {
        // A current snapshot sets an independent floor. It is not a network release.
        if !self.floor_conflicted
            && self.floor.as_ref().is_some_and(|floor| {
                stamp.sequence == floor.sequence && stamp.message_sha256 != floor.message_sha256
            })
        {
            self.floor_conflicted = true;
            return true;
        }
        false
    }

    fn check_stamp(
        &self,
        stamp: Option<&OfficialStamp>,
        snapshot: Option<&Snapshot>,
    ) -> Result<(), SourceError> {
        let Some(stamp) = stamp else {
            return Ok(());
        };
        if self.floor_conflicted
            && self
                .floor
                .as_ref()
                .is_some_and(|floor| stamp.sequence == floor.sequence)
        {
            return Err(SourceError::Equivocation);
        }
        for floor in self.floor.iter().chain(snapshot.map(Snapshot::stamp)) {
            if stamp.sequence < floor.sequence {
                return Err(SourceError::Rollback);
            }
            if stamp.sequence == floor.sequence && stamp.message_sha256 != floor.message_sha256 {
                return Err(SourceError::Equivocation);
            }
        }
        Ok(())
    }

    pub fn usable_cache<'a>(
        &self,
        source: &'a NetworkSource,
        snapshot: Option<&Snapshot>,
    ) -> Result<Option<&'a Parsed>, SourceError> {
        let Some(cache) = &source.cache else {
            return Ok(None);
        };
        let parsed = cache.index.as_deref().map_err(|error| *error)?;
        self.check_stamp(parsed.official.as_ref(), snapshot)?;
        Ok(Some(parsed))
    }

    pub fn row(&self, source: &NetworkSource, now: u64, snapshot: Option<&Snapshot>) -> SourceRow {
        let last_verified = source.cache.as_ref().map(|cache| cache.verified);
        let status = if !source.enabled {
            SourceStatus::Disabled
        } else if self
            .flights
            .iter()
            .any(|flight| flight.id == source.id && flight.generation == source.generation)
        {
            SourceStatus::Refreshing
        } else if let Some(error) = source.error {
            SourceStatus::Failed(error)
        } else if let Err(error) = self.usable_cache(source, snapshot) {
            SourceStatus::Failed(error)
        } else if source.failed_at.is_some()
            || last_verified.is_some_and(|last| now.saturating_sub(last) >= NORMAL_REFRESH)
        {
            SourceStatus::Stale
        } else if last_verified.is_some() {
            SourceStatus::Current
        } else {
            SourceStatus::NeverRefreshed
        };
        SourceRow {
            id: source.id,
            kind: source.kind,
            url: Some(source.url.to_string()),
            enabled: source.enabled,
            status,
            last_verified,
        }
    }

    fn available(&self, source: &NetworkSource) -> bool {
        !self
            .flights
            .iter()
            .any(|flight| flight.id == source.id || flight.url == source.url)
    }

    fn flight(&self, source: &NetworkSource, snapshot: Option<&Snapshot>) -> Flight {
        let etag = self
            .usable_cache(source, snapshot)
            .ok()
            .flatten()
            .and_then(|_| source.cache.as_ref()?.etag.clone());
        Flight {
            id: source.id,
            generation: source.generation,
            url: source.url.clone(),
            kind: source.kind,
            etag,
        }
    }

    pub fn start_due(&mut self, now: u64, snapshot: Option<&Snapshot>) -> Vec<Flight> {
        let due: Vec<_> = self
            .sources
            .iter()
            .filter(|source| {
                source.enabled
                    && self.available(source)
                    && match source.failed_at {
                        Some(at) => now.saturating_sub(at) >= RETRY_DELAY,
                        None => {
                            self.usable_cache(source, snapshot).ok().flatten().is_none()
                                || source.cache.as_ref().is_none_or(|cache| {
                                    now.saturating_sub(cache.verified) >= NORMAL_REFRESH
                                })
                        }
                    }
            })
            .take(MAX_REFRESH - self.flights.len())
            .map(|source| self.flight(source, snapshot))
            .collect();
        self.flights.extend_from_slice(&due);
        due
    }

    pub fn start_one(
        &mut self,
        id: SourceId,
        snapshot: Option<&Snapshot>,
    ) -> Result<Option<Flight>, SourceError> {
        let source = self
            .sources
            .iter()
            .find(|source| source.id == id)
            .ok_or(SourceError::NotFound)?;
        if !source.enabled {
            return Err(SourceError::Disabled);
        }
        if !self.available(source) {
            return Ok(None);
        }
        if self.flights.len() == MAX_REFRESH {
            return Err(SourceError::Busy);
        }
        let flight = self.flight(source, snapshot);
        self.flights.push(flight.clone());
        Ok(Some(flight))
    }

    pub fn live(&self, flight: &Flight) -> Option<&NetworkSource> {
        self.sources.iter().find(|source| {
            source.id == flight.id && source.enabled && source.generation == flight.generation
        })
    }

    pub fn end(&mut self, flight: &Flight) {
        self.flights.retain(|other| other.id != flight.id);
    }

    pub fn accept(
        &mut self,
        flight: &Flight,
        cache: Cache,
        snapshot: Option<&Snapshot>,
    ) -> Result<(), SourceError> {
        let parsed = cache.index.as_deref().map_err(|error| *error)?;
        self.check_stamp(parsed.official.as_ref(), snapshot)?;
        let identity = flight.kind.identity(&flight.url);
        let versions: HashMap<_, _> = parsed
            .entries
            .iter()
            .map(|entry| {
                (
                    (entry.plugin_id.as_str(), entry.version),
                    entry.content_sha256.as_str(),
                )
            })
            .collect();
        let prior = self
            .sources
            .iter()
            .filter(|source| source.identity() == identity)
            .filter_map(|source| source.cache.as_ref()?.index.as_ref().ok())
            .flat_map(|index| &index.entries)
            .chain(
                snapshot
                    .filter(|_| identity == SourceIdentity::Official)
                    .into_iter()
                    .flat_map(|snapshot| &snapshot.entries),
            );
        if prior.into_iter().any(|entry| {
            versions
                .get(&(entry.plugin_id.as_str(), entry.version))
                .is_some_and(|fingerprint| *fingerprint != entry.content_sha256)
        }) {
            return Err(SourceError::VersionChanged);
        }
        if let Some(stamp) = &parsed.official {
            self.raise_floor(stamp);
        }
        let source = self.source_mut(flight.id)?;
        source.cache = Some(cache);
        source.failed_at = None;
        source.error = None;
        Ok(())
    }

    pub fn revalidated(&mut self, flight: &Flight, now: u64) -> Result<(), SourceError> {
        let source = self.source_mut(flight.id)?;
        let cache = source
            .cache
            .as_mut()
            .ok_or(SourceError::UnusableNotModified)?;
        cache.verified = now;
        source.failed_at = None;
        source.error = None;
        Ok(())
    }

    pub fn failed(&mut self, flight: &Flight, error: SourceError, now: u64) {
        if let Ok(source) = self.source_mut(flight.id) {
            source.failed_at = Some(now);
            source.error = Some(error);
        }
    }

    fn source_mut(&mut self, id: SourceId) -> Result<&mut NetworkSource, SourceError> {
        self.sources
            .iter_mut()
            .find(|source| source.id == id)
            .ok_or(SourceError::NotFound)
    }

    pub fn change(&mut self, action: SourceAction) -> Result<bool, SourceError> {
        match action {
            SourceAction::Add {
                url,
                official_mirror,
            } => {
                if self.sources.len() >= MAX_SOURCES {
                    return Err(SourceError::TooManySources);
                }
                let url = self.unique_url(&url, None)?;
                let id = SourceId(self.next_id);
                self.next_id = self.next_id.checked_add(1).ok_or(SourceError::Storage)?;
                self.sources
                    .push(NetworkSource::new(id, url, custom_kind(official_mirror)));
            }
            SourceAction::Edit {
                id,
                url,
                official_mirror,
            } => {
                if id.0 < 2 {
                    return Err(SourceError::FixedSource);
                }
                let url = self.unique_url(&url, Some(id))?;
                let kind = custom_kind(official_mirror);
                let source = self.source_mut(id)?;
                if source.url == url && source.kind == kind {
                    return Ok(false);
                }
                source.invalidate()?;
                source.url = url;
                source.kind = kind;
                source.cache = None;
            }
            SourceAction::SetEnabled { id, enabled } => {
                let source = self.source_mut(id)?;
                if source.enabled == enabled {
                    return Ok(false);
                }
                source.invalidate()?;
                source.enabled = enabled;
            }
            SourceAction::Remove { id } => {
                if id.0 < 2 {
                    return Err(SourceError::FixedSource);
                }
                let index = self
                    .sources
                    .iter()
                    .position(|source| source.id == id)
                    .ok_or(SourceError::NotFound)?;
                self.sources.remove(index);
            }
        }
        Ok(true)
    }

    fn unique_url(&self, raw: &str, except: Option<SourceId>) -> Result<IndexUrl, SourceError> {
        let url = IndexUrl::parse(raw)?;
        if self
            .sources
            .iter()
            .any(|s| Some(s.id) != except && s.url == url)
        {
            return Err(SourceError::DuplicateAddress);
        }
        Ok(url)
    }
}

fn custom_kind(official: bool) -> SourceKind {
    if official {
        SourceKind::OfficialMirror
    } else {
        SourceKind::ThirdParty
    }
}

pub(super) struct Store {
    root: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(grants: &Path, keys: &OfficialKeys) -> Result<(Self, State), SourceError> {
        let root = grants.parent().ok_or(SourceError::LocalData)?.to_path_buf();
        // Same user across Windows logon sessions must not race the watermark.
        let lock = controls::lock_plugin_sources(grants).map_err(|error| {
            if error == CapabilityError::Busy {
                SourceError::StoreBusy
            } else {
                SourceError::Storage
            }
        })?;
        let state = match read_small_grant(&root.join(STATE_FILE), STATE_BYTES)
            .map_err(|_| SourceError::Storage)?
        {
            Some(bytes) => DiskState::read(&bytes, keys)?,
            None => State::initial(),
        };
        Ok((Self { root, _lock: lock }, state))
    }

    pub fn save(&self, state: &State) -> Result<(), SourceError> {
        let document = DiskState {
            version: 1,
            next_id: state.next_id,
            floor: state.floor.clone(),
            floor_conflicted: state.floor_conflicted,
            sources: state
                .sources
                .iter()
                .map(|source| DiskSource {
                    id: source.id,
                    generation: source.generation,
                    url: source.url.to_string(),
                    kind: source.kind,
                    enabled: source.enabled,
                    failed_at: source.failed_at,
                    cache: source.cache.as_ref().map(|cache| DiskCache {
                        raw: cache.raw.as_ref().to_owned(),
                        etag: cache.etag.clone(),
                        verified: cache.verified,
                    }),
                })
                .collect(),
        };
        let bytes = serde_json::to_vec(&document).map_err(|_| SourceError::Storage)?;
        if bytes.len() > STATE_BYTES {
            return Err(SourceError::Storage);
        }
        persist_small_grant(&self.root, self.root.join(STATE_FILE), &bytes)
            .map_err(|_| SourceError::Storage)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskState {
    version: u8,
    next_id: u64,
    floor: Option<OfficialStamp>,
    #[serde(default)]
    floor_conflicted: bool,
    sources: Vec<DiskSource>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskSource {
    id: SourceId,
    generation: u64,
    url: String,
    kind: SourceKind,
    enabled: bool,
    failed_at: Option<u64>,
    cache: Option<DiskCache>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskCache {
    raw: Box<RawValue>,
    etag: Option<String>,
    verified: u64,
}

impl DiskState {
    fn read(bytes: &[u8], keys: &OfficialKeys) -> Result<State, SourceError> {
        let disk: Self = serde_json::from_slice(bytes).map_err(|_| SourceError::Storage)?;
        if disk.version != 1
            || !(1..=MAX_SOURCES).contains(&disk.sources.len())
            || disk.next_id < 2
            || disk.floor_conflicted && disk.floor.is_none()
            || disk.floor.as_ref().is_some_and(|stamp| {
                !(1..=(1 << 53) - 1).contains(&stamp.sequence)
                    || !valid_digest(&stamp.message_sha256)
            })
        {
            return Err(SourceError::Storage);
        }
        let mut ids = HashSet::new();
        let mut urls = HashSet::new();
        let mut sources = Vec::new();
        for (index, saved) in disk.sources.into_iter().enumerate() {
            let url = IndexUrl::parse(&saved.url).map_err(|_| SourceError::Storage)?;
            if !ids.insert(saved.id)
                || !urls.insert(url.clone())
                || saved.id.0 >= disk.next_id
                || (if index == 0 {
                    saved.id != OFFICIAL
                        || saved.kind != SourceKind::Official
                        || url.as_str() != OFFICIAL_INDEX_URL
                } else {
                    saved.id.0 < 2
                        || !matches!(
                            saved.kind,
                            SourceKind::OfficialMirror | SourceKind::ThirdParty
                        )
                })
            {
                return Err(SourceError::Storage);
            }
            let cache = saved.cache.map(|mut cache| {
                cache.etag = cache.etag.filter(|etag| etag.len() <= MAX_SAVED_ETAG_BYTES);
                Cache::restore(cache, &url, saved.kind.requires_signature().then_some(keys))
            });
            sources.push(NetworkSource {
                id: saved.id,
                generation: saved.generation,
                kind: saved.kind,
                url,
                enabled: saved.enabled,
                cache,
                failed_at: saved.failed_at,
                error: None,
            });
        }
        Ok(State {
            sources,
            next_id: disk.next_id,
            floor: disk.floor,
            floor_conflicted: disk.floor_conflicted,
            flights: Vec::new(),
        })
    }
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
