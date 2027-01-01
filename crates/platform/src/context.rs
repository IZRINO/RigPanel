//! Explicit storage root and platform context.
//!
//! Entry points resolve `LOCALAPPDATA` once and thread [`DataDir`] or
//! [`PlatformContext`] through platform calls and tests without mutating
//! process environment variables.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use super::{
    ConnectionEpoch, Dashboard, PlatformError,
    event_bus::{
        EventBus, LazyEventBus, PeripheralPushEvent, PeripheralPushHub, PeripheralPushSubscription,
    },
    macros::{MacroCompileError, WorkerMacroCompiler},
    registry::PluginIndexCache,
};
use rigpanel_plugin_api::{MacroProgram, PhysicalDeviceKey, UsbId};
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

    pub fn profiles(&self) -> PathBuf {
        self.root.join("profiles")
    }

    pub fn macros(&self) -> PathBuf {
        self.root.join("macros")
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
    push_hub: Arc<PeripheralPushHub>,
    #[cfg(windows)]
    supervisor: Arc<host::WorkerSupervisor>,
    #[cfg(windows)]
    last_epochs: Arc<Mutex<BTreeMap<PhysicalDeviceKey, Option<ConnectionEpoch>>>>,
    #[cfg(all(windows, feature = "test-fixtures"))]
    macro_worker_exe: Option<PathBuf>,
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
    #[cfg(windows)]
    fn make_push_handler(push_hub: &Arc<PeripheralPushHub>) -> host::ReportPushHandler {
        let hub = Arc::clone(push_hub);
        Arc::new(move |frame: host::rgp3::ReportPushFrame| {
            let usb = UsbId {
                vid: frame.usb.0,
                pid: frame.usb.1,
            };
            for payload in frame.events {
                hub.publish(PeripheralPushEvent {
                    plugin_id: frame.plugin_id.clone(),
                    collection_alias: frame.alias.clone(),
                    usb,
                    subdevice_slot: frame.subdevice_slot,
                    attachment: frame.attachment,
                    payload,
                });
            }
        })
    }

    pub fn new(data_dir: DataDir) -> Self {
        let plugin_cache = Arc::new(PluginIndexCache::new(data_dir.plugins()));
        let push_hub = Arc::new(PeripheralPushHub::default());
        #[cfg(windows)]
        let supervisor = Arc::new(
            host::WorkerSupervisor::default()
                .with_report_push_handler(Self::make_push_handler(&push_hub)),
        );
        Self {
            data_dir,
            plugin_cache,
            event_bus: Arc::new(LazyEventBus::default()),
            push_hub,
            #[cfg(windows)]
            supervisor,
            #[cfg(windows)]
            last_epochs: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(all(windows, feature = "test-fixtures"))]
            macro_worker_exe: None,
        }
    }

    #[cfg(all(windows, feature = "test-fixtures"))]
    #[doc(hidden)]
    pub fn with_worker_executable(mut self, executable: PathBuf) -> Self {
        self.supervisor = Arc::new(
            host::WorkerSupervisor::default()
                .with_executable(executable.clone())
                .with_report_push_handler(Self::make_push_handler(&self.push_hub)),
        );
        self.macro_worker_exe = Some(executable);
        self
    }

    pub(crate) fn macro_worker_executable(&self) -> Option<&Path> {
        #[cfg(all(windows, feature = "test-fixtures"))]
        {
            self.macro_worker_exe.as_deref()
        }
        #[cfg(not(all(windows, feature = "test-fixtures")))]
        {
            None
        }
    }

    /// Construct a [`WorkerMacroCompiler`] scoped to this context's worker executable.
    pub fn macro_compiler(&self) -> WorkerMacroCompiler {
        WorkerMacroCompiler::from_context(self)
    }

    /// Compile a `*.macro.luau` script inside an isolated Job-Object worker process.
    pub fn compile_macro(
        &self,
        source: &str,
        timeout: Duration,
    ) -> Result<MacroProgram, MacroCompileError> {
        crate::macros::compile_macro_with(self, source, timeout)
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

    pub(crate) fn evict_disconnected_devices(&self, dashboard: &Dashboard) {
        #[cfg(windows)]
        {
            let connected_now: BTreeMap<PhysicalDeviceKey, Option<ConnectionEpoch>> = dashboard
                .devices
                .iter()
                .filter(|row| row.connected && row.connected_count > 0)
                .map(|row| {
                    (
                        PhysicalDeviceKey::new(row.vendor_id, row.product_id),
                        row.connection_epoch.clone(),
                    )
                })
                .collect();
            let previous = {
                let mut guard = self.last_epochs.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *guard, connected_now.clone())
            };
            let active = self.supervisor.active_devices();
            for key in disconnected_device_keys(&previous, &connected_now, &active) {
                self.supervisor.evict_device(key);
            }
        }
        #[cfg(not(windows))]
        let _ = dashboard;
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
        self.event_bus.get_or_start(&self.data_dir, &self.push_hub)
    }

    /// Subscribe to zero-polling unsolicited `RGP3` peripheral push events
    /// without starting OS PnP/directory watcher threads.
    pub fn subscribe_peripheral_push(&self) -> PeripheralPushSubscription {
        self.push_hub.subscribe()
    }

    pub(crate) fn push_hub(&self) -> &Arc<PeripheralPushHub> {
        &self.push_hub
    }
}

#[cfg(any(windows, test))]
fn disconnected_device_keys(
    previous: &BTreeMap<PhysicalDeviceKey, Option<ConnectionEpoch>>,
    connected_now: &BTreeMap<PhysicalDeviceKey, Option<ConnectionEpoch>>,
    active_workers: &[PhysicalDeviceKey],
) -> BTreeSet<PhysicalDeviceKey> {
    let mut evict = BTreeSet::new();
    for &key in active_workers {
        if !connected_now.contains_key(&key) {
            evict.insert(key);
        }
    }
    for (key, prev_epoch) in previous {
        match connected_now.get(key) {
            None => {
                evict.insert(*key);
            }
            Some(now_epoch) if now_epoch != prev_epoch => {
                evict.insert(*key);
            }
            Some(_) => {}
        }
    }
    evict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_device_keys_evicts_unplugged_removed_and_replugged_devices() {
        let kept = PhysicalDeviceKey::new(0x1111, 0x0001);
        let unplugged = PhysicalDeviceKey::new(0x2222, 0x0002);
        let replugged = PhysicalDeviceKey::new(0x3333, 0x0003);
        let orphan_worker = PhysicalDeviceKey::new(0x4444, 0x0004);
        let previous = BTreeMap::from([
            (kept, Some(ConnectionEpoch::fixture(10))),
            (unplugged, Some(ConnectionEpoch::fixture(20))),
            (replugged, Some(ConnectionEpoch::fixture(30))),
        ]);
        let connected_now = BTreeMap::from([
            (kept, Some(ConnectionEpoch::fixture(10))),
            (replugged, Some(ConnectionEpoch::fixture(31))),
        ]);
        let active = [kept, unplugged, replugged, orphan_worker];
        assert_eq!(
            disconnected_device_keys(&previous, &connected_now, &active),
            BTreeSet::from([unplugged, replugged, orphan_worker])
        );
    }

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
        assert_eq!(dir.profiles(), expected.join("profiles"));
        assert_eq!(dir.macros(), expected.join("macros"));
        assert_eq!(dir.locks(), expected.join("locks"));
        assert_eq!(dir.app_settings(), expected.join("app-settings.json"));
        let ctx = PlatformContext::new(dir.clone());
        assert_eq!(ctx.data_dir(), &dir);
    }
}
