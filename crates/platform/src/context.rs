//! Explicit storage root and platform context.
//!
//! Entry points resolve `LOCALAPPDATA` once and thread [`DataDir`] or
//! [`PlatformContext`] through platform calls and tests without mutating
//! process environment variables.

use std::{
    fmt, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{
    PlatformError,
    event_bus::{EventBus, LazyEventBus},
    registry::PluginIndexCache,
};
use rigpanel_plugin_api::PhysicalDeviceKey;
#[cfg(windows)]
use rigpanel_plugin_host as host;

/// Resolved `<LOCALAPPDATA>/RigPanel` (or isolated test root) deriving all
/// persistent subdirectories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// Derive `<local_app_data>/RigPanel`. Rejects relative paths.
    pub fn from_local_app_data(local_app_data: impl AsRef<Path>) -> Result<Self, PlatformError> {
        let base = local_app_data.as_ref();
        if !base.is_absolute() {
            return Err(PlatformError::MissingLocalData);
        }
        Ok(Self {
            root: base.join("RigPanel"),
        })
    }

    /// Construct directly from an absolute data root (for isolated tests).
    pub fn from_root(root: impl Into<PathBuf>) -> Result<Self, PlatformError> {
        let root = root.into();
        if !root.is_absolute() {
            return Err(PlatformError::MissingLocalData);
        }
        Ok(Self { root })
    }

    /// Read `LOCALAPPDATA` from the current process environment once.
    pub fn from_env() -> Result<Self, PlatformError> {
        let local = std::env::var_os("LOCALAPPDATA").ok_or(PlatformError::MissingLocalData)?;
        Self::from_local_app_data(local)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn grants(&self) -> PathBuf {
        self.root.join("grants")
    }

    pub fn plugins(&self) -> PathBuf {
        self.root.join("plugins")
    }

    /// Reserved directory for future source cache migration (Wave 3).
    /// Current state file remains [`Self::sources_file`].
    pub fn sources(&self) -> PathBuf {
        self.root.join("sources")
    }

    pub fn sources_file(&self) -> PathBuf {
        self.root.join("plugin-sources.json")
    }

    pub fn presets(&self) -> PathBuf {
        self.root.join("presets")
    }

    pub fn locks(&self) -> PathBuf {
        self.root.join("locks")
    }

    pub fn app_settings(&self) -> PathBuf {
        self.root.join("app-settings.json")
    }
}

/// Explicit execution context passed from CLI/desktop entry points into
/// platform operations. Each context owns an isolated plugin index cache and
/// lazy OS kernel event bus; clones share them.
#[derive(Clone)]
pub struct PlatformContext {
    data_dir: DataDir,
    plugin_cache: Arc<PluginIndexCache>,
    event_bus: Arc<LazyEventBus>,
    #[cfg(windows)]
    supervisor: Arc<host::WorkerSupervisor>,
}

impl fmt::Debug for PlatformContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformContext")
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PlatformContext {
    fn eq(&self, other: &Self) -> bool {
        self.data_dir == other.data_dir
    }
}

impl Eq for PlatformContext {}

impl PlatformContext {
    pub fn new(data_dir: DataDir) -> Self {
        let plugin_cache = Arc::new(PluginIndexCache::new(data_dir.plugins()));
        Self {
            data_dir,
            plugin_cache,
            event_bus: Arc::new(LazyEventBus::default()),
            #[cfg(windows)]
            supervisor: Arc::new(host::WorkerSupervisor::default()),
        }
    }

    #[cfg(all(windows, feature = "test-fixtures"))]
    #[doc(hidden)]
    pub fn with_worker_executable(mut self, executable: PathBuf) -> Self {
        self.supervisor = Arc::new(host::WorkerSupervisor::default().with_executable(executable));
        self
    }

    #[cfg(windows)]
    pub(crate) fn supervisor(&self) -> &Arc<host::WorkerSupervisor> {
        &self.supervisor
    }

    pub fn reclaim_idle_workers(&self) {
        #[cfg(windows)]
        self.supervisor.reclaim_idle();
    }

    pub fn evict_plugin_worker(&self, plugin_id: &str) {
        #[cfg(windows)]
        self.supervisor.evict_plugin(plugin_id);
    }

    pub fn evict_device_worker(&self, device: PhysicalDeviceKey) {
        #[cfg(windows)]
        self.supervisor.evict_device(device);
    }

    pub fn shutdown_workers(&self) {
        #[cfg(windows)]
        self.supervisor.shutdown_all();
    }

    pub fn from_local_app_data(local_app_data: impl AsRef<Path>) -> Result<Self, PlatformError> {
        Ok(Self::new(DataDir::from_local_app_data(local_app_data)?))
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Result<Self, PlatformError> {
        Ok(Self::new(DataDir::from_root(root)?))
    }

    pub fn from_env() -> Result<Self, PlatformError> {
        Ok(Self::new(DataDir::from_env()?))
    }

    pub fn data_dir(&self) -> &DataDir {
        &self.data_dir
    }

    pub(crate) fn plugin_cache(&self) -> &Arc<PluginIndexCache> {
        &self.plugin_cache
    }

    /// Force invalidation of this context's cached plugin index so the next
    /// access rescans `plugins/` and recomputes all `content_sha256` digests.
    pub fn invalidate_plugin_cache(&self) {
        self.plugin_cache.invalidate();
    }

    /// Lazily start and return the OS kernel event bus scoped to this context.
    pub fn event_bus(&self) -> io::Result<Arc<EventBus>> {
        self.event_bus.get_or_start(&self.data_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_derives_all_storage_paths_and_rejects_relative_roots() {
        assert_eq!(
            DataDir::from_local_app_data("relative/path").unwrap_err(),
            PlatformError::MissingLocalData
        );
        assert_eq!(
            DataDir::from_root("relative/rigpanel").unwrap_err(),
            PlatformError::MissingLocalData
        );
        let temp = tempfile::tempdir().unwrap();
        let dir = DataDir::from_local_app_data(temp.path()).unwrap();
        let expected = temp.path().join("RigPanel");
        assert_eq!(dir.root(), expected.as_path());
        assert_eq!(dir.grants(), expected.join("grants"));
        assert_eq!(dir.plugins(), expected.join("plugins"));
        assert_eq!(dir.sources(), expected.join("sources"));
        assert_eq!(dir.sources_file(), expected.join("plugin-sources.json"));
        assert_eq!(dir.presets(), expected.join("presets"));
        assert_eq!(dir.locks(), expected.join("locks"));
        assert_eq!(dir.app_settings(), expected.join("app-settings.json"));
        let ctx = PlatformContext::new(dir.clone());
        assert_eq!(ctx.data_dir(), &dir);
    }
}
