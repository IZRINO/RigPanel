//! Content-addressed plugin index cache and registry lookups.
//!
//! No adapter is opened here. Authorization remains strictly bound to the
//! cryptographic `content_sha256` computed by `rigpanel-plugin-package`.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use super::*;
use rigpanel_devices::{DirectoryPoll, DirectoryWatcher};
use rigpanel_plugin_api::{AtomicUnit, BATTERY_STATUS, ExternalManifest, ReadbackRule, TargetRole};
use rigpanel_plugin_package::loader::{self, Package, PackageIndex};

const PARENT_CHECK_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectTrust {
    DirectHid,
}

struct CacheState {
    snapshot: Option<Arc<PackageIndex>>,
    watcher: Option<DirectoryWatcher>,
    next_parent_check: Instant,
    dirty: bool,
    #[cfg(test)]
    injected_poll: Option<DirectoryPoll>,
}

/// Scoped in-memory plugin index cache tied to one `DataDir` / `plugins/`
/// directory. Never shared as a process-wide mutable singleton.
pub(crate) struct PluginIndexCache {
    plugins_dir: PathBuf,
    state: Mutex<CacheState>,
    scan_count: AtomicU64,
}

impl PluginIndexCache {
    pub(crate) fn new(plugins_dir: PathBuf) -> Self {
        Self {
            plugins_dir,
            state: Mutex::new(CacheState {
                snapshot: None,
                watcher: None,
                next_parent_check: Instant::now(),
                dirty: true,
                #[cfg(test)]
                injected_poll: None,
            }),
            scan_count: AtomicU64::new(0),
        }
    }

    pub(crate) fn invalidate(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.dirty = true;
            state.snapshot = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn scan_count(&self) -> u64 {
        self.scan_count.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn inject_watch_event(&self, poll: DirectoryPoll) {
        if let Ok(mut state) = self.state.lock() {
            state.injected_poll = Some(poll);
        }
    }

    fn apply_poll(state: &mut CacheState, poll: DirectoryPoll) {
        match poll {
            DirectoryPoll::Unchanged => {}
            DirectoryPoll::Changed | DirectoryPoll::Overflow => {
                state.dirty = true;
                state.snapshot = None;
            }
            DirectoryPoll::Error | DirectoryPoll::ParentReplaced => {
                state.dirty = true;
                state.snapshot = None;
                state.watcher = None;
            }
        }
    }

    fn check_freshness(&self, state: &mut CacheState, force_parent_check: bool) {
        #[cfg(test)]
        if let Some(poll) = state.injected_poll.take() {
            Self::apply_poll(state, poll);
        }

        if state.watcher.is_some() {
            let poll = state
                .watcher
                .as_mut()
                .map_or(DirectoryPoll::Error, DirectoryWatcher::poll);
            Self::apply_poll(state, poll);
            if !state.dirty && (force_parent_check || Instant::now() >= state.next_parent_check) {
                state.next_parent_check = Instant::now() + PARENT_CHECK_INTERVAL;
                let parent_ok = state
                    .watcher
                    .as_ref()
                    .is_some_and(|watcher| watcher.verify_parent().is_ok());
                if !parent_ok {
                    Self::apply_poll(state, DirectoryPoll::ParentReplaced);
                }
            }
        } else if self.plugins_dir.is_dir() {
            // No active watch on an existing directory: never trust stale cache.
            state.dirty = true;
            state.snapshot = None;
        }
    }

    pub(crate) fn try_registry(
        &self,
        force_parent_check: bool,
    ) -> Result<Registry, loader::LoadError> {
        let mut state = self.state.lock().map_err(|_| loader::LoadError::Io)?;
        self.check_freshness(&mut state, force_parent_check);
        if !state.dirty
            && let Some(index) = state.snapshot.as_ref()
        {
            return Ok(Registry {
                index: Arc::clone(index),
            });
        }

        // Invalidate prior snapshot before scanning.
        state.snapshot = None;
        let dir_exists = self.plugins_dir.exists();
        if dir_exists && state.watcher.is_none() {
            // Arm the directory watch BEFORE reading directory contents so any
            // concurrent mutation during the scan marks the next access dirty.
            state.watcher = DirectoryWatcher::open(&self.plugins_dir).ok();
            state.next_parent_check = Instant::now() + PARENT_CHECK_INTERVAL;
        } else if !dir_exists {
            state.watcher = None;
        }

        let scan = loader::scan_control_plane(&self.plugins_dir)?;
        self.scan_count.fetch_add(1, Ordering::Release);
        let index = Arc::new(PackageIndex::from_scan(scan));

        // Cache only when either the directory does not exist (empty) or an
        // active OS watcher is guarding it against silent invalidation.
        if !dir_exists || state.watcher.is_some() {
            state.snapshot = Some(Arc::clone(&index));
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        Ok(Registry { index })
    }

    /// O(1) lookup by plugin ID over the cached snapshot. Never rescans on a
    /// clean cache hit.
    #[cfg(test)]
    pub(crate) fn for_id(&self, _id: &str) -> Registry {
        self.try_registry(false).unwrap_or_default()
    }

    /// Auth-critical lookup: checks parent directory identity and the target
    /// file's handle metadata (`FileIdentity`). Any mismatch or uncertainty
    /// invalidates the cache and forces a full rescan + cryptographic
    /// `content_sha256` reverify.
    pub(crate) fn for_id_verified(&self, id: &str) -> Registry {
        let initial = self.try_registry(true).unwrap_or_default();
        let identity_ok = match initial.find(id) {
            Some(package) => match (package.path(), package.file_identity()) {
                (Some(path), Some(expected)) => {
                    loader::file_identity(path).is_ok_and(|current| &current == expected)
                }
                _ => false,
            },
            None => true,
        };
        if identity_ok {
            return initial;
        }
        self.invalidate();
        self.try_registry(true).unwrap_or_default()
    }
}

#[derive(Clone, Default)]
pub(super) struct Registry {
    index: Arc<PackageIndex>,
}

impl Registry {
    pub(super) fn for_id(plugins: &Path, _id: &str) -> Self {
        Self::scan(plugins)
    }

    pub(super) fn scan(plugins: &Path) -> Self {
        Self::try_scan(plugins).unwrap_or_default()
    }

    pub(super) fn try_scan(plugins: &Path) -> Result<Self, loader::LoadError> {
        loader::scan_control_plane(plugins).map(|scan| Self {
            index: Arc::new(PackageIndex::from_scan(scan)),
        })
    }

    pub(super) fn detailed_scan(plugins: &Path) -> Result<loader::Scan, loader::LoadError> {
        loader::scan(plugins)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = &Package> {
        self.index.entries()
    }

    pub(super) fn external_models(&self) -> Vec<rigpanel_devices::UsbId> {
        self.index
            .external_models()
            .into_iter()
            .map(|(vid, pid)| rigpanel_devices::UsbId { vid, pid })
            .collect()
    }

    /// O(1) lookup by plugin ID.
    pub(super) fn find(&self, id: &str) -> Option<&Package> {
        self.index.find(id)
    }

    pub(super) fn verify(
        &self,
        target: host::ExternalTarget<'_>,
    ) -> Result<&Package, CapabilityError> {
        self.index
            .verify(target.plugin_id(), target.expected_sha256())
            .ok_or(CapabilityError::PermissionDenied)
    }
}

pub(super) fn declares_canonical_battery(manifest: &ExternalManifest) -> bool {
    let Ok(descriptor) = manifest.descriptor(CapabilityId::PowerBattery) else {
        return false;
    };
    manifest.power_source == PowerSource::Battery
        && descriptor.scope == TargetRole::PhysicalDevice
        && descriptor.atomic_unit == AtomicUnit::PhysicalDevice
        && descriptor.access == [(Operation::Read, GrantClass::Inspect)]
        && descriptor.readback == ReadbackRule::Exact
        && matches!(
            (descriptor.value, BATTERY_STATUS),
            (ValueSpecView::Record(actual), ValueSpec::Record(expected)) if actual == expected
        )
}

pub(super) fn expect_fingerprint<'a>(
    package: &'a Package,
    expected: Option<&str>,
) -> Result<&'a Package, CapabilityError> {
    if expected.is_some() && Some(package.content_sha256()) != expected {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy_candidate(dir: &Path, name: &str) -> PathBuf {
        let dest = dir.join(name);
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp"),
            &dest,
        )
        .unwrap();
        dest
    }

    #[test]
    fn external_packages_keep_expected_fingerprint_and_allow_formerly_bundled_ids() {
        let archive = loader::parse(
            loader::PackageFormat::SingleFile,
            include_bytes!("../../../plugins/examples/pureaural-demo.rgp.luau"),
        )
        .unwrap();
        assert!(expect_fingerprint(&archive, Some(archive.content_sha256())).is_ok());
        assert_eq!(
            expect_fingerprint(&archive, Some(&"0".repeat(64))).err(),
            Some(CapabilityError::PermissionDenied)
        );

        let dir = tempfile::tempdir().unwrap();
        copy_candidate(dir.path(), "nicehck.pureaural.rgp");
        let scan = Registry::detailed_scan(dir.path()).unwrap();
        assert!(scan.rejected.is_empty());
        assert_eq!(scan.packages.len(), 1);
        assert_eq!(scan.packages[0].manifest().plugin_id, "nicehck.pureaural");
    }

    #[cfg(windows)]
    #[test]
    fn cached_registry_for_id_hits_o1_without_rescanning_directory() {
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        copy_candidate(&plugins, "nicehck.pureaural.rgp");

        let cache = PluginIndexCache::new(plugins);
        let first = cache.for_id("nicehck.pureaural");
        assert!(first.find("nicehck.pureaural").is_some());
        assert_eq!(cache.scan_count(), 1);

        // Control-plane cache must not retain static asset bytes.
        assert!(!first.find("nicehck.pureaural").unwrap().assets_loaded());

        for _ in 0..32 {
            let hit = cache.for_id("nicehck.pureaural");
            assert!(hit.find("nicehck.pureaural").is_some());
        }
        assert_eq!(cache.scan_count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn watch_overflow_error_and_parent_replacement_force_full_rescan() {
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        copy_candidate(&plugins, "nicehck.pureaural.rgp");

        let cache = PluginIndexCache::new(plugins.clone());
        let first = cache.for_id("nicehck.pureaural");
        assert!(first.find("nicehck.pureaural").is_some());
        assert_eq!(cache.scan_count(), 1);

        // Overflow must invalidate and force a full rescan.
        cache.inject_watch_event(DirectoryPoll::Overflow);
        assert!(
            cache
                .for_id("nicehck.pureaural")
                .find("nicehck.pureaural")
                .is_some()
        );
        assert_eq!(cache.scan_count(), 2);

        // Error must invalidate and force a full rescan.
        cache.inject_watch_event(DirectoryPoll::Error);
        assert!(
            cache
                .for_id("nicehck.pureaural")
                .find("nicehck.pureaural")
                .is_some()
        );
        assert_eq!(cache.scan_count(), 3);

        // Injected parent-dir replacement must invalidate and force a full rescan.
        cache.inject_watch_event(DirectoryPoll::ParentReplaced);
        assert!(
            cache
                .for_id("nicehck.pureaural")
                .find("nicehck.pureaural")
                .is_some()
        );
        assert_eq!(cache.scan_count(), 4);

        // Real parent directory replacement (rename old out, create new empty dir).
        let backup = root.path().join("plugins-old");
        std::fs::rename(&plugins, &backup).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        let after_replace = cache.for_id_verified("nicehck.pureaural");
        assert!(after_replace.find("nicehck.pureaural").is_none());
        assert_eq!(cache.scan_count(), 5);
    }

    #[cfg(windows)]
    #[test]
    fn single_byte_zip_metadata_tamper_changes_content_sha256_and_blocks_old_grant() {
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        let grants = root.path().join("grants");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(&grants).unwrap();
        let pkg_path = copy_candidate(&plugins, "nicehck.pureaural.rgp");

        let cache = PluginIndexCache::new(plugins);
        let original = cache.for_id_verified("nicehck.pureaural");
        let original_pkg = original.find("nicehck.pureaural").unwrap();
        let old_content = original_pkg.content_sha256().to_owned();
        let old_code = original_pkg.code_sha256().to_owned();
        let old_asset = original_pkg.asset_sha256().to_owned();
        let old_target = host::ExternalTarget::new("nicehck.pureaural", &old_content).unwrap();
        assert!(original.verify(old_target).is_ok());

        // Mutate a single byte in the ZIP central directory timestamp (last mod time),
        // keeping exact archive length, code, and asset bytes unchanged.
        let mut raw = std::fs::read(&pkg_path).unwrap();
        let eocd = raw
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .expect("EOCD present");
        let cd_offset = u32::from_le_bytes(raw[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        assert_eq!(&raw[cd_offset..cd_offset + 4], b"PK\x01\x02");
        raw[cd_offset + 12] ^= 0x01;
        std::fs::write(&pkg_path, &raw).unwrap();

        let after = cache.for_id_verified("nicehck.pureaural");
        let tampered_pkg = after.find("nicehck.pureaural").unwrap();
        assert_ne!(tampered_pkg.content_sha256(), old_content);
        assert_eq!(tampered_pkg.code_sha256(), old_code);
        assert_eq!(tampered_pkg.asset_sha256(), old_asset);
        assert_eq!(
            after.verify(old_target).err(),
            Some(CapabilityError::PermissionDenied)
        );
    }

    #[test]
    fn parallel_platform_contexts_do_not_share_plugin_cache_state() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root_a.path().join("plugins")).unwrap();
        std::fs::create_dir_all(root_b.path().join("plugins")).unwrap();
        copy_candidate(&root_a.path().join("plugins"), "nicehck.pureaural.rgp");

        let ctx_a = PlatformContext::from_root(root_a.path()).unwrap();
        let ctx_b = PlatformContext::from_root(root_b.path()).unwrap();
        assert!(
            ctx_a
                .plugin_cache()
                .for_id("nicehck.pureaural")
                .find("nicehck.pureaural")
                .is_some()
        );
        assert!(
            ctx_b
                .plugin_cache()
                .for_id("nicehck.pureaural")
                .find("nicehck.pureaural")
                .is_none()
        );
    }
}
