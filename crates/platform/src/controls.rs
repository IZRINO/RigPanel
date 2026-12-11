use super::*;
use rigpanel_plugin_api::DeviceControl;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{File, OpenOptions, TryLockError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

mod scoped;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use scoped::PureAuralCandidateFixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub(crate) use scoped::worker_direct_fixture;
pub use scoped::{
    SettingsReadError, apply_custom_setting, controls_direct, controls_for_settings,
    inspect_direct, inspect_direct_for_model,
};

pub(super) use rigpanel_plugin_luau::DEVICE_BUDGET;

/// Checks the bundled model's PEQ encoding policy without touching the
/// device, grants or local storage. The worker checks again before writing.
pub fn check_eq_band_encoding(id: &str, band: &EqBand) -> Result<(), CapabilityError> {
    let (_, entry) = lookup(id).map_err(|_| CapabilityError::UnsupportedCapability)?;
    let rate = Entry::Bundled(entry)
        .eq_sample_rate()
        .ok_or(CapabilityError::UnsupportedCapability)?;
    band.peaking_biquad_q2_30(rate).map(|_| ())
}

#[derive(Clone)]
pub struct SessionBinding {
    plugin_id: String,
    content_sha256: Option<String>,
    grant_revision: Option<u64>,
    target: [u64; 8],
    contexts: Vec<(SettingKey, u64)>,
    direct: Option<scoped::DirectBinding>,
    active: Arc<AtomicBool>,
}

impl SessionBinding {
    pub fn trust_path(&self, capability: CapabilityId) -> TrustPath {
        if self.direct.as_ref().is_some_and(|d| d.contains(capability)) {
            TrustPath::DirectHid
        } else {
            TrustPath::Verified
        }
    }

    /// Reconcile an open device page with current discovery and consent metadata.
    pub fn matches_model(&self, row: &ModelRow) -> bool {
        self.matches_physical_model(row)
            && self.grant_revision.is_none_or(|revision| {
                row.control_permissions.read
                    && row.verified_authorization == Some(VerifiedAuthorizationEpoch(revision))
            })
            && self.direct.as_ref().is_none_or(|direct| {
                row.direct_permissions.settings.read
                    && row.direct_authorization == Some(DirectAuthorizationEpoch(direct.generation))
            })
    }

    fn matches_physical_model(&self, row: &ModelRow) -> bool {
        self.check_active().is_ok()
            && self.plugin_id == row.plugin_id
            && self.content_sha256 == row.content_sha256
            && row.connected
            && row.connected_count == 1
            && row
                .connection_epoch
                .as_ref()
                .is_some_and(|epoch| epoch.0.matches_hid_target(self.target))
    }

    /// Prove a desktop observation against the requesting snapshot. Checking
    /// only its route lets a mixed read retain the other independently authorized
    /// results. This does not renew the binding or grant write authority.
    pub fn matches_external_read(&self, row: &ModelRow, path: TrustPath) -> bool {
        self.matches_physical_model(row)
            && row.content_sha256.is_some()
            && row
                .hid_topology
                .as_ref()
                .is_some_and(|topology| topology.contains_target(self.target))
            && match path {
                TrustPath::Verified => self.grant_revision.is_some_and(|revision| {
                    row.control_permissions.read
                        && row.verified_authorization == Some(VerifiedAuthorizationEpoch(revision))
                }),
                TrustPath::DirectHid => self.direct.as_ref().is_some_and(|direct| {
                    row.direct_permissions.settings.read
                        && row.direct_authorization
                            == Some(DirectAuthorizationEpoch(direct.generation))
                }),
            }
    }

    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        self.setting_context(&SettingKey::Standard(capability))
    }

    fn setting_context(&self, key: &SettingKey) -> Option<u64> {
        self.contexts
            .iter()
            .find_map(|(other, context)| (other == key).then_some(*context))
    }

    fn check_active(&self) -> Result<(), CapabilityError> {
        if self.active.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(CapabilityError::TargetInvalid)
        }
    }

    fn invalidate(&self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPermissions {
    pub read: bool,
    pub adjust: bool,
    pub onboard: bool,
}

impl ControlPermissions {
    /// Do these grants cover every settings operation this device exposes?
    pub fn covers(self, adjust: bool, onboard: bool) -> bool {
        self.read && (!adjust || self.adjust) && (!onboard || self.onboard)
    }

    fn permits(self, scope: GrantClass) -> bool {
        match scope {
            GrantClass::Inspect => self.read,
            GrantClass::Adjust => self.read && self.adjust,
            GrantClass::Onboard => self.read && self.onboard,
            GrantClass::SampleMic => false,
        }
    }

    fn set(&mut self, class: GrantClass, allow: bool) -> Result<(), CapabilityError> {
        match class {
            GrantClass::Inspect => self.read = allow,
            GrantClass::Adjust => self.adjust = allow,
            GrantClass::Onboard => self.onboard = allow,
            GrantClass::SampleMic => return Err(CapabilityError::UnsupportedOperation),
        }
        Ok(())
    }
}

pub struct Controls {
    pub binding: SessionBinding,
    pub readings: Vec<(CapabilityId, Result<Setting, CapabilityError>)>,
    pub firmware: Option<FirmwareVersion>,
    pub permissions: ControlPermissions,
    pub direct_permissions: ControlPermissions,
    pub descriptors: Vec<OwnedCapabilityDescriptor>,
    pub writable: Vec<CapabilityId>,
    pub custom_descriptors: Vec<ExternalSetting>,
    pub custom_readings: Vec<(CustomSettingKey, Result<CustomValue, CapabilityError>)>,
    pub custom_writable: Vec<CustomSettingKey>,
    pub eq_sample_rate_hz: Option<u32>,
}

impl Controls {
    pub fn custom_descriptor(&self, key: &CustomSettingKey) -> Option<&ExternalSetting> {
        if key.plugin_id != self.binding.plugin_id {
            return None;
        }
        self.custom_descriptors
            .iter()
            .find(|desc| desc.id == key.id)
    }

    pub fn custom_reading(
        &self,
        key: &CustomSettingKey,
    ) -> Option<Result<&CustomValue, CapabilityError>> {
        self.custom_readings
            .iter()
            .find(|(other, _)| other == key)
            .map(|(_, value)| value.as_ref().map_err(|error| *error))
    }

    pub fn can_write_custom(&self, key: &CustomSettingKey) -> bool {
        self.custom_writable.contains(key)
    }
}

#[cfg(feature = "test-fixtures")]
impl Controls {
    /// Generates readings for native UI tests without I/O. Its binding cannot be dispatched.
    #[doc(hidden)]
    pub fn fixture(
        permissions: ControlPermissions,
        values: Vec<Setting>,
        firmware: Option<FirmwareVersion>,
    ) -> Self {
        let readings = values
            .into_iter()
            .map(|value| (value.capability(), Ok(value)))
            .collect::<Vec<_>>();
        let writable = readings.iter().map(|(id, _)| *id).collect();
        let entry = Entry::Bundled(
            CATALOG
                .iter()
                .find(|entry| entry.1.controls.is_some())
                .expect("bundled settings fixture has a schema"),
        );
        let descriptors = readings
            .iter()
            .map(|(id, _)| {
                entry
                    .manifest()
                    .descriptor(*id)
                    .expect("fixture capability")
                    .into()
            })
            .collect();
        Self {
            binding: SessionBinding {
                plugin_id: String::new(),
                content_sha256: None,
                grant_revision: None,
                target: [0; 8],
                contexts: Vec::new(),
                direct: None,
                active: Arc::new(AtomicBool::new(false)),
            },
            readings,
            firmware,
            permissions,
            direct_permissions: ControlPermissions::default(),
            descriptors,
            writable,
            custom_descriptors: Vec::new(),
            custom_readings: Vec::new(),
            custom_writable: Vec::new(),
            eq_sample_rate_hz: entry.eq_sample_rate(),
        }
    }

    #[doc(hidden)]
    pub fn with_fixture_direct(
        mut self,
        permissions: ControlPermissions,
        capabilities: &[CapabilityId],
    ) -> Self {
        self.direct_permissions = permissions;
        self.binding.direct = Some(scoped::DirectBinding::fixture(capabilities));
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyResult {
    Applied,
    AlreadySet,
    Unconfirmed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Bind,
    ReadAll,
    ReadBattery {
        epoch: DiscoveryEvidence,
    },
    Read {
        target: [u64; 8],
        capability: CapabilityId,
    },
    Commit {
        target: [u64; 8],
        before: Setting,
        desired: Setting,
        context: Option<u64>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Readback<V = Setting> {
    value: V,
    writable: bool,
    context: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchReadback<K = CapabilityId, V = Setting> {
    target: [u64; 8],
    readings: Vec<(K, Result<Readback<V>, CapabilityError>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firmware: Option<FirmwareVersion>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatteryReadback {
    target: [u64; 8],
    reading: BatteryReading,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Binding([u64; 8]),
    Read(Readback),
    ReadAll(BatchReadback),
    Battery(BatteryReadback),
    Committed(ApplyResult),
}

// The outer result covers IPC. A validated worker error on a Commit
// proves the operation ended before the first settings report.
type Exchange = Result<Result<Reply, CapabilityError>, CapabilityError>;

fn decode<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, CapabilityError> {
    let body = serde_json::from_str(text).map_err(|_| CapabilityError::InvalidResponse)?;
    if encode(&body)? != text {
        return Err(CapabilityError::InvalidResponse);
    }
    Ok(body)
}

fn encode<T: Serialize>(value: &T) -> Result<String, CapabilityError> {
    serde_json::to_string(value).map_err(|_| CapabilityError::InvalidResponse)
}

fn scope_suffix(class: GrantClass) -> Result<&'static str, CapabilityError> {
    match class {
        GrantClass::Inspect => Ok("read"),
        GrantClass::Adjust => Ok("adjust"),
        GrantClass::Onboard => Ok("onboard"),
        GrantClass::SampleMic => Err(CapabilityError::UnsupportedOperation),
    }
}

fn permission_path(
    root: &Path,
    plugin: &BundledPlugin,
    class: GrantClass,
) -> Result<PathBuf, CapabilityError> {
    bundled_permission_path(root, plugin, scope_suffix(class)?)
}

fn bundled_permission_path(
    root: &Path,
    plugin: &BundledPlugin,
    suffix: &str,
) -> Result<PathBuf, CapabilityError> {
    let version = plugin
        .controls
        .ok_or(CapabilityError::UnsupportedCapability)?
        .grant_version;
    Ok(root.join(format!(
        "{}.controls.v{version}.{suffix}.enabled",
        plugin.manifest.plugin_id,
    )))
}

fn is_permitted(
    root: &Path,
    plugin: &BundledPlugin,
    class: GrantClass,
) -> Result<bool, CapabilityError> {
    granted(&permission_path(root, plugin, class)?).map_err(|_| CapabilityError::GrantUnavailable)
}

const CONTROL_CLASSES: [GrantClass; 3] =
    [GrantClass::Inspect, GrantClass::Adjust, GrantClass::Onboard];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CombinedGrant {
    version: u8,
    plugin_id: String,
    grant_version: u16,
    content_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "revision_is_initial")]
    revision: u64,
    permissions: ControlPermissions,
}

fn revision_is_initial(revision: &u64) -> bool {
    *revision == 0
}

impl CombinedGrant {
    const VERSION: u8 = 1;
    const MAX_BYTES: usize = 512;

    fn path(root: &Path, entry: Entry<'_>) -> Result<PathBuf, CapabilityError> {
        match entry {
            Entry::Bundled((_, plugin)) => bundled_permission_path(root, plugin, "all"),
            Entry::External(package) => {
                external::combined_path(root, &package.manifest().plugin_id)
                    .map_err(|_| CapabilityError::GrantUnavailable)
            }
        }
    }

    fn grant_version(entry: Entry<'_>) -> Result<u16, CapabilityError> {
        match entry {
            Entry::Bundled((_, plugin)) => plugin
                .controls
                .map(|control| control.grant_version)
                .ok_or(CapabilityError::UnsupportedCapability),
            Entry::External(package) => Ok(package.manifest().grant_version),
        }
    }

    fn read(root: &Path, entry: Entry<'_>) -> Result<Option<ControlPermissions>, CapabilityError> {
        let path = Self::path(root, entry)?;
        let grant = match read_small_grant(&path, Self::MAX_BYTES) {
            Ok(None) => return Ok(None),
            Ok(Some(bytes)) => serde_json::from_slice::<Self>(&bytes).ok(),
            Err(_) => None,
        };
        let grant_version = Self::grant_version(entry)?;
        let revision = grant_revision(root, entry)?.map_or(0, |revision| revision.settings);
        // An existing but invalid record must not re-enable legacy grants.
        let permissions = grant
            .filter(|grant| {
                grant.version == Self::VERSION
                    && grant.plugin_id == entry.manifest().plugin_id()
                    && grant.grant_version == grant_version
                    && grant.content_sha256.as_deref() == entry.fingerprint()
                    && grant.revision == revision
            })
            .map_or_else(ControlPermissions::default, |grant| grant.permissions);
        Ok(Some(permissions))
    }

    fn save(
        root: &Path,
        entry: Entry<'_>,
        permissions: ControlPermissions,
    ) -> Result<(), CapabilityError> {
        let grant = Self {
            version: Self::VERSION,
            plugin_id: entry.manifest().plugin_id().into(),
            grant_version: Self::grant_version(entry)?,
            content_sha256: entry.fingerprint().map(str::to_owned),
            revision: grant_revision(root, entry)?.map_or(0, |revision| revision.settings),
            permissions,
        };
        let contents = serde_json::to_vec(&grant).map_err(|_| CapabilityError::GrantUnavailable)?;
        persist_small_grant(root, Self::path(root, entry)?, &contents)
            .map_err(|_| CapabilityError::GrantUnavailable)
    }

    fn remove(root: &Path, entry: Entry<'_>) -> Result<(), CapabilityError> {
        remove_permission(Self::path(root, entry)?)
    }
}

fn grant_revision(
    root: &Path,
    entry: Entry<'_>,
) -> Result<Option<external::Revision>, CapabilityError> {
    match entry {
        Entry::Bundled(_) => Ok(None),
        Entry::External(package) => external::revision(root, &package.manifest().plugin_id)
            .map(Some)
            .map_err(|_| CapabilityError::GrantUnavailable),
    }
}

pub(super) fn permissions(
    root: &Path,
    entry: Entry<'_>,
    installed: bool,
) -> Result<(bool, ControlPermissions), CapabilityError> {
    let supported = entry.controls_available();
    if !supported || !installed {
        return Ok((supported, ControlPermissions::default()));
    }
    if let Some(mut combined) = CombinedGrant::read(root, entry)? {
        combined.adjust &= supports_scope(entry, GrantClass::Adjust);
        combined.onboard &= supports_scope(entry, GrantClass::Onboard);
        return Ok((supported, combined));
    }
    let permits = |class| match entry {
        Entry::Bundled((_, plugin)) => is_permitted(root, plugin, class),
        Entry::External(package) => Ok(supports_scope(entry, class)
            && external::is_permitted(root, package, scope_suffix(class)?)),
    };
    Ok((
        supported,
        ControlPermissions {
            read: permits(GrantClass::Inspect)?,
            adjust: permits(GrantClass::Adjust)?,
            onboard: permits(GrantClass::Onboard)?,
        },
    ))
}

pub(super) fn supports_scope(entry: Entry<'_>, class: GrantClass) -> bool {
    entry.controls_available()
        && match class {
            GrantClass::Inspect => true,
            GrantClass::Adjust | GrantClass::Onboard => entry
                .setting_ids()
                .any(|id| write_scope(entry, id) == Ok(class)),
            GrantClass::SampleMic => false,
        }
}

fn lock_named(root: &Path, name: &str, from_worker: bool) -> Result<File, CapabilityError> {
    let directory = lock_directory(root)?;
    fs::create_dir_all(&directory).map_err(|_| CapabilityError::GrantUnavailable)?;
    let domain = if from_worker { "worker" } else { "host" };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{name}.{domain}.lock")))
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => CapabilityError::Busy,
        TryLockError::Error(_) => CapabilityError::GrantUnavailable,
    })?;
    Ok(file)
}

pub(super) fn lock_directory(root: &Path) -> Result<PathBuf, CapabilityError> {
    Ok(root
        .parent()
        .ok_or(CapabilityError::GrantUnavailable)?
        .join("locks"))
}

pub(super) fn lock_external_grants(
    root: &Path,
    id: &str,
    from_worker: bool,
) -> Result<File, CapabilityError> {
    if !rigpanel_plugin_api::valid_plugin_id(id) {
        return Err(CapabilityError::PermissionDenied);
    }
    lock_named(root, &format!("{id}.external-grant"), from_worker)
}

pub(super) fn lock_plugin_management(root: &Path) -> Result<File, CapabilityError> {
    lock_named(root, "plugin-directory", false)
}

pub(super) fn lock_plugin_sources(root: &Path) -> Result<File, CapabilityError> {
    lock_named(root, "plugin-sources", false)
}

fn model_lock_name(usb: rigpanel_devices::UsbId) -> Option<&'static str> {
    // Keep the on-disk name shared with 0.1.0 after the PureAural slot retires.
    if usb.vid == 0x3302 && usb.pid == 0x4322 {
        return Some("nicehck.pureaural");
    }
    CATALOG
        .iter()
        .find(|(_, plugin)| plugin.manifest.matches.usb == usb)
        .map(|(_, plugin)| plugin.manifest.plugin_id)
}

pub(super) fn lock(
    root: &Path,
    entry: Entry<'_>,
    from_worker: bool,
) -> Result<(File, Option<File>), CapabilityError> {
    let id = entry.manifest().plugin_id();
    let usb = entry.manifest().usb();
    let grant_lock = match entry {
        Entry::External(_) => Some(lock_external_grants(root, id, from_worker)?),
        Entry::Bundled(_) => None,
    };
    // All adapters for this USB model share the same physical-operation lock.
    // Use the bundled lock name when one already exists for that model.
    let device = match entry {
        Entry::Bundled(_) => lock_named(root, id, from_worker)?,
        Entry::External(_) => {
            if let Some(name) = model_lock_name(usb) {
                lock_named(root, name, from_worker)?
            } else {
                lock_named(
                    root,
                    &format!("usb-{:04x}-{:04x}", usb.vid, usb.pid),
                    from_worker,
                )?
            }
        }
    };
    Ok((device, grant_lock))
}

pub(super) fn lock_if_controlled(
    root: &Path,
    entry: Entry<'_>,
    from_worker: bool,
) -> Result<Option<(File, Option<File>)>, CapabilityError> {
    entry
        .controls_available()
        .then(|| lock(root, entry, from_worker))
        .transpose()
}

pub(super) fn revoke_all(root: &Path, entry: Entry<'_>) -> Result<(), PlatformError> {
    match entry {
        Entry::Bundled((_, plugin)) if plugin.controls.is_none() => Ok(()),
        Entry::Bundled(_) => {
            revoke_legacy(root, entry).map_err(|_| PlatformError::RemoveGrant)?;
            CombinedGrant::remove(root, entry).map_err(|_| PlatformError::RemoveGrant)
        }
        Entry::External(package) => external::revoke_control(root, &package.manifest().plugin_id),
    }
}

fn remove_permission(path: PathBuf) -> Result<(), CapabilityError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(CapabilityError::GrantUnavailable),
    }
}

fn revoke_legacy(root: &Path, entry: Entry<'_>) -> Result<(), CapabilityError> {
    match entry {
        Entry::Bundled((_, plugin)) => {
            let mut result = Ok(());
            for class in CONTROL_CLASSES {
                if let Err(error) = remove_permission(permission_path(root, plugin, class)?) {
                    result = Err(error);
                }
            }
            result
        }
        Entry::External(package) => {
            external::revoke_legacy_control(root, &package.manifest().plugin_id)
                .map_err(|_| CapabilityError::GrantUnavailable)
        }
    }
}

fn root() -> Result<PathBuf, CapabilityError> {
    grant_root().map_err(|_| CapabilityError::GrantUnavailable)
}

pub(super) fn control_entry<'a>(
    root: &Path,
    registry: &'a Registry,
    id: &str,
    expected: Option<&str>,
) -> Result<Entry<'a>, CapabilityError> {
    let Some(entry) = registry.find(id) else {
        return Err(
            if expected.is_some() || external::has_grant_record(root, id) {
                CapabilityError::PermissionDenied
            } else {
                CapabilityError::UnsupportedCapability
            },
        );
    };
    let entry = entry.expected(expected)?;
    if matches!(entry, Entry::Bundled(_)) && !entry.controls_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    Ok(entry)
}

pub fn set_control_permission(
    id: &str,
    class: GrantClass,
    allow: bool,
) -> Result<(), CapabilityError> {
    set_control_permission_version(id, None, class, allow)
}

pub fn set_control_permission_version(
    id: &str,
    expected: Option<&str>,
    class: GrantClass,
    allow: bool,
) -> Result<(), CapabilityError> {
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), id);
    let entry = control_entry(&root, &registry, id, expected)?;
    if !entry.controls_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    set_permission(&root, entry, class, allow)
}

fn set_permission(
    root: &Path,
    entry: Entry<'_>,
    class: GrantClass,
    allow: bool,
) -> Result<(), CapabilityError> {
    let suffix = scope_suffix(class)?;
    let _host = lock_permissions(root, entry, false)?;
    let _worker = lock_permissions(root, entry, true)?;
    if let Entry::External(package) = entry {
        external::recheck(root, package)?;
        if !allow {
            external::invalidate_session(root, &package.manifest().plugin_id)
                .map_err(|_| CapabilityError::GrantUnavailable)?;
        }
    }
    if allow {
        require_installed(root, entry)?;
    }
    if let Some(mut combined) = CombinedGrant::read(root, entry)? {
        if allow && !supports_scope(entry, class) {
            return Err(CapabilityError::UnsupportedOperation);
        }
        combined.set(class, allow)?;
        return CombinedGrant::save(root, entry, combined);
    }
    if let Entry::External(package) = entry {
        if allow && !supports_scope(entry, class) {
            return Err(CapabilityError::UnsupportedOperation);
        }
        return external::set_permission(root, package, suffix, allow)
            .map_err(|_| CapabilityError::GrantUnavailable);
    }
    let Entry::Bundled((_, plugin)) = entry else {
        unreachable!();
    };
    let path = permission_path(root, plugin, class)?;
    if !allow {
        return remove_permission(path);
    }
    if is_permitted(root, plugin, class)? {
        return Ok(());
    }
    File::create_new(path)
        .map(drop)
        .map_err(|_| CapabilityError::GrantUnavailable)
}

fn lock_permissions(
    root: &Path,
    entry: Entry<'_>,
    from_worker: bool,
) -> Result<File, CapabilityError> {
    let id = entry.manifest().plugin_id();
    match entry {
        Entry::Bundled(_) => lock_named(root, id, from_worker),
        Entry::External(_) => lock_external_grants(root, id, from_worker),
    }
}

pub(super) fn set_device_control_permission(
    root: &Path,
    entry: Entry<'_>,
    allow: bool,
    ensure_unique_target: impl FnOnce() -> Result<(), CapabilityError>,
) -> Result<(), CapabilityError> {
    if !entry.controls_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let _host = lock_permissions(root, entry, false)?;
    let _worker = lock_permissions(root, entry, true)?;
    if let Entry::External(package) = entry {
        external::recheck(root, package)?;
    }
    set_device_control_permission_locked(root, entry, allow, ensure_unique_target)
}

pub(super) fn set_device_control_permission_locked(
    root: &Path,
    entry: Entry<'_>,
    allow: bool,
    ensure_unique_target: impl FnOnce() -> Result<(), CapabilityError>,
) -> Result<(), CapabilityError> {
    if !allow {
        if let Entry::External(package) = entry {
            return external::revoke_control(root, &package.manifest().plugin_id)
                .map_err(|_| CapabilityError::GrantUnavailable);
        }
        // Deny every scope first; failure during legacy cleanup must not
        // leave a partial device grant active.
        CombinedGrant::save(root, entry, ControlPermissions::default())?;
        revoke_legacy(root, entry)?;
        return CombinedGrant::remove(root, entry);
    }

    let installed = is_installed(root, entry)?;
    let adjust = supports_scope(entry, GrantClass::Adjust);
    let onboard = supports_scope(entry, GrantClass::Onboard);
    if installed && permissions(root, entry, true)?.1.covers(adjust, onboard) {
        return Ok(());
    }
    ensure_unique_target()?;
    if !installed {
        revoke_all(root, entry).map_err(|_| CapabilityError::GrantUnavailable)?;
    }
    CombinedGrant::save(
        root,
        entry,
        ControlPermissions {
            read: true,
            adjust,
            onboard,
        },
    )?;
    if !installed {
        // Publish the separate inspection grant last so a failed first
        // activation cannot leave any usable settings authority.
        match entry {
            Entry::Bundled((_, plugin)) => save_bundled_install(root, &plugin.manifest),
            Entry::External(package) => external::enable_inspection(root, package),
        }
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    }
    Ok(())
}

fn is_installed(root: &Path, entry: Entry<'_>) -> Result<bool, CapabilityError> {
    match entry {
        Entry::Bundled((_, plugin)) => granted(&grant_path(root, &plugin.manifest))
            .map_err(|_| CapabilityError::GrantUnavailable),
        Entry::External(package) => Ok(external::installed(root, package)),
    }
}

fn require_installed(root: &Path, entry: Entry<'_>) -> Result<(), CapabilityError> {
    if is_installed(root, entry)? {
        Ok(())
    } else {
        Err(CapabilityError::PermissionDenied)
    }
}

fn authorize(root: &Path, entry: Entry<'_>, class: GrantClass) -> Result<(), CapabilityError> {
    require_installed(root, entry)?;
    if !permissions(root, entry, true)?.1.permits(class) {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

fn validate_setting(
    entry: Entry<'_>,
    capability: CapabilityId,
    setting: &Setting,
    operation: Operation,
) -> Result<(), CapabilityError> {
    if setting.capability() != capability {
        return Err(CapabilityError::InvalidResponse);
    }
    let spec = entry.manifest().descriptor(capability)?.value;
    if operation == Operation::Read {
        spec.validate_reading(&setting.to_value())
    } else {
        spec.validate(&setting.to_value())
    }
}

fn write_scope(entry: Entry<'_>, capability: CapabilityId) -> Result<GrantClass, CapabilityError> {
    read_scope(entry, capability)?;
    let class = entry
        .manifest()
        .required_grant(capability, Operation::Write)?;
    match entry {
        Entry::Bundled((_, plugin)) => {
            let controls = plugin
                .controls
                .ok_or(CapabilityError::UnsupportedCapability)?;
            if !controls.scopes.contains(&(capability, class)) {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        Entry::External(package)
            if !can_read_firmware(entry)
                || registry::external_route(package, capability)
                    != Ok((TrustPath::Verified, true)) =>
        {
            return Err(CapabilityError::UnsupportedOperation);
        }
        Entry::External(_) => {}
    }
    Ok(class)
}

fn read_scope(entry: Entry<'_>, capability: CapabilityId) -> Result<(), CapabilityError> {
    if !entry.setting_ids().any(|id| id == capability) {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if entry
        .manifest()
        .required_grant(capability, Operation::Read)?
        != GrantClass::Inspect
    {
        return Err(CapabilityError::InvalidDescriptor);
    }
    Ok(())
}

fn can_read_firmware(entry: Entry<'_>) -> bool {
    entry
        .manifest()
        .required_grant(CapabilityId::DeviceFirmwareVersion, Operation::Read)
        == Ok(GrantClass::Inspect)
}

fn exchange(root: &Path, entry: Entry<'_>, request: &Request) -> Exchange {
    exchange_with(request, |body| call_worker(root, entry, body, host_error))
}

fn call_worker(
    root: &Path,
    entry: Entry<'_>,
    body: &str,
    map_error: fn(HostError) -> CapabilityError,
) -> Result<String, CapabilityError> {
    let directory = lock_directory(root)?;
    let usb = entry.manifest().usb();
    let worker = host::DeviceWorkerKey::new(usb.vid, usb.pid, &directory);
    match entry {
        Entry::Bundled((slot, _)) => worker.control(*slot, body, TIMEOUT).map_err(map_error),
        Entry::External(package) => {
            let target =
                host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
                    .map_err(host_error)?;
            worker
                .control_external(target, body, TIMEOUT)
                .map_err(map_error)
        }
    }
}

fn exchange_with(
    request: &Request,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Exchange {
    let envelope = call(&encode(request)?)?;
    decode(&envelope)
}

pub fn controls(id: &str) -> Result<Controls, CapabilityError> {
    controls_version(id, None)
}

pub fn controls_version(
    id: &str,
    expected_sha256: Option<&str>,
) -> Result<Controls, CapabilityError> {
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), id);
    let entry = control_entry(&root, &registry, id, expected_sha256)?;
    controls_in(&root, entry, |body| {
        call_worker(&root, entry, body, host_error)
    })
}

/// Reads one connected, uniquely identified battery device in the control worker.
/// The discovery generation must still identify the returned HID target.
pub fn read_device_battery(row: &ModelRow) -> Result<BatteryReading, CapabilityError> {
    if !row.supports_battery() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if !(row.battery_available && row.installed && row.control_permissions.read)
        && row.direct_battery_available()
    {
        return scoped::read_battery_direct(row);
    }
    if !row.battery_available {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if !row.installed || !row.control_permissions.read {
        return Err(CapabilityError::PermissionDenied);
    }
    if !row.connected || row.connected_count == 0 {
        return Err(CapabilityError::TargetInvalid);
    }
    if row.connected_count != 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .ok_or(CapabilityError::TargetInvalid)?;
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), &row.plugin_id);
    let entry = control_entry(
        &root,
        &registry,
        &row.plugin_id,
        row.content_sha256.as_deref(),
    )?;
    if row.content_sha256.as_deref() != entry.fingerprint() {
        return Err(CapabilityError::PermissionDenied);
    }
    battery_in(&root, entry, &epoch.0, |body| {
        call_worker(&root, entry, body, host_error)
    })
}

fn battery_in(
    root: &Path,
    entry: Entry<'_>,
    epoch: &DiscoveryEvidence,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<BatteryReading, CapabilityError> {
    if !entry.battery_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if !epoch.valid_for(1) {
        return Err(CapabilityError::TargetInvalid);
    }
    authorize(root, entry, GrantClass::Inspect)?;
    let _lock = lock(root, entry, false)?;
    authorize(root, entry, GrantClass::Inspect)?;
    let request = Request::ReadBattery {
        epoch: epoch.clone(),
    };
    let Reply::Battery(sample) = exchange_with(&request, call)?? else {
        return Err(CapabilityError::InvalidResponse);
    };
    if !epoch.matches_hid_target(sample.target) {
        return Err(CapabilityError::TargetInvalid);
    }
    authorize(root, entry, GrantClass::Inspect)?;
    Ok(sample.reading)
}

fn controls_in(
    root: &Path,
    entry: Entry<'_>,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    authorize(root, entry, GrantClass::Inspect)?;
    let _lock = lock(root, entry, false)?;
    authorize(root, entry, GrantClass::Inspect)?;
    let Reply::ReadAll(batch) = exchange_with(&Request::ReadAll, call)?? else {
        return Err(CapabilityError::InvalidResponse);
    };
    controls_from_batch(root, entry, batch)
}

fn controls_from_batch(
    root: &Path,
    entry: Entry<'_>,
    batch: BatchReadback,
) -> Result<Controls, CapabilityError> {
    let ids: Vec<_> = entry.setting_ids().collect();
    if batch.readings.len() != ids.len() || (batch.firmware.is_some() && !can_read_firmware(entry))
    {
        return Err(CapabilityError::InvalidResponse);
    }
    let mut descriptors = Vec::with_capacity(ids.len());
    let mut readings = Vec::with_capacity(ids.len());
    let mut writable = Vec::new();
    let mut contexts = Vec::new();
    for (expected, (capability, reply)) in ids.into_iter().zip(batch.readings) {
        if capability != expected {
            return Err(CapabilityError::InvalidResponse);
        }
        descriptors.push(entry.manifest().descriptor(capability)?.into());
        if let Err(error @ (CapabilityError::CleanupPending | CapabilityError::TargetInvalid)) =
            reply
        {
            return Err(error);
        }
        let reading = reply.and_then(|readback| {
            validate_setting(entry, capability, &readback.value, Operation::Read)?;
            if readback.writable {
                write_scope(entry, capability)?;
                writable.push(capability);
            }
            if let Some(context) = readback.context {
                contexts.push((SettingKey::Standard(capability), context));
            }
            Ok(readback.value)
        });
        readings.push((capability, reading));
    }
    Ok(Controls {
        binding: SessionBinding {
            plugin_id: entry.manifest().plugin_id().into(),
            content_sha256: entry.fingerprint().map(str::to_owned),
            grant_revision: grant_revision(root, entry)?.map(|revision| revision.session),
            target: batch.target,
            contexts,
            direct: None,
            active: Arc::new(AtomicBool::new(true)),
        },
        readings,
        firmware: batch.firmware,
        permissions: permissions(root, entry, true)?.1,
        direct_permissions: ControlPermissions::default(),
        descriptors,
        writable,
        custom_descriptors: Vec::new(),
        custom_readings: Vec::new(),
        custom_writable: Vec::new(),
        eq_sample_rate_hz: entry.eq_sample_rate(),
    })
}

fn read(
    root: &Path,
    entry: Entry<'_>,
    target: [u64; 8],
    capability: CapabilityId,
) -> Result<Readback, CapabilityError> {
    let Reply::Read(readback) = exchange(root, entry, &Request::Read { target, capability })??
    else {
        return Err(CapabilityError::InvalidResponse);
    };
    validate_setting(entry, capability, &readback.value, Operation::Read)?;
    Ok(readback)
}

pub fn apply_setting(
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    if binding.content_sha256.is_none() && !is_bundled_plugin(&binding.plugin_id) {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let root = root()?;
    apply_setting_in(&root, &plugin_dir(&root), binding, expected, desired)
}

fn apply_setting_in(
    root: &Path,
    plugins: &Path,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    let registry = Registry::for_id(plugins, &binding.plugin_id);
    let entry = control_entry(
        root,
        &registry,
        &binding.plugin_id,
        binding.content_sha256.as_deref(),
    )?;
    if binding.trust_path(desired.capability()) == TrustPath::DirectHid {
        return scoped::apply(root, entry, binding, expected, desired);
    }
    if matches!(entry, Entry::External(_)) {
        require_installed(root, entry)?;
    }
    let capability = desired.capability();
    validate_setting(entry, capability, &expected, Operation::Read)?;
    validate_setting(entry, capability, &desired, Operation::Write)?;
    let scope = write_scope(entry, capability)?;
    authorize(root, entry, scope)?;
    let _lock = lock(root, entry, false)?;
    binding.check_active()?;
    if binding.grant_revision != grant_revision(root, entry)?.map(|revision| revision.session) {
        binding.invalidate();
        return Err(CapabilityError::PermissionDenied);
    }
    authorize(root, entry, scope)?;
    let result = read(root, entry, binding.target, capability).and_then(|fresh| {
        if fresh.context != binding.read_context(capability) {
            return Err(CapabilityError::ExternalChange);
        }
        let context = fresh.context;
        apply_from_snapshot(expected, desired, fresh, |before, desired| {
            exchange(
                root,
                entry,
                &Request::Commit {
                    target: binding.target,
                    before,
                    desired,
                    context,
                },
            )
        })
    });
    if matches!(
        result,
        Err(CapabilityError::CleanupPending | CapabilityError::TargetInvalid)
            | Ok(ApplyResult::Unconfirmed)
    ) {
        binding.invalidate();
    }
    result
}

fn apply_from_snapshot(
    expected: Setting,
    desired: Setting,
    fresh: Readback,
    dispatch: impl FnOnce(Setting, Setting) -> Exchange,
) -> Result<ApplyResult, CapabilityError> {
    if fresh.value != desired && fresh.value != expected {
        return Err(CapabilityError::ExternalChange);
    }
    if !fresh.writable {
        return Err(CapabilityError::UnsafeWrite);
    }
    if fresh.value == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    match dispatch(fresh.value, desired) {
        Ok(Ok(Reply::Committed(outcome))) => Ok(outcome),
        Ok(Err(error)) => Err(error),
        Err(CapabilityError::CleanupPending) => Err(CapabilityError::CleanupPending),
        _ => Ok(ApplyResult::Unconfirmed),
    }
}

pub(super) fn worker(root: &Path, entry: Entry<'_>, text: &str) -> Result<String, CapabilityError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let request = decode(text)?;
    encode(&handle(
        root,
        entry,
        request,
        |target| entry.open(target, deadline),
        |_| Ok(()),
    ))
}

pub(super) fn worker_external(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
) -> Result<String, CapabilityError> {
    if text.starts_with("{\"scoped\"") {
        return scoped::worker(root, plugins, target, text);
    }
    worker_external_with(root, plugins, target, text, |entry, target, deadline| {
        entry.open(target, deadline)
    })
}

fn worker_external_with(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
    open: impl FnOnce(
        Entry<'_>,
        Option<[u64; 8]>,
        Instant,
    ) -> Result<Box<dyn DeviceControl>, CapabilityError>,
) -> Result<String, CapabilityError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let handle_request = || {
        let registry = Registry::scan(plugins);
        let entry = Entry::External(registry.verify(target)?);
        authorize(root, entry, GrantClass::Inspect)?;
        let request = decode(text)?;
        handle(
            root,
            entry,
            request,
            |target| open(entry, target, deadline),
            |class| {
                let live_registry = Registry::scan(plugins);
                let entry = Entry::External(live_registry.verify(target)?);
                authorize(root, entry, class)?;
                if Instant::now() >= deadline {
                    return Err(CapabilityError::TimedOut);
                }
                Ok(())
            },
        )
    };
    encode(&handle_request())
}

fn handle<'a>(
    root: &Path,
    entry: Entry<'_>,
    request: Request,
    open: impl FnOnce(Option<[u64; 8]>) -> Result<Box<dyn DeviceControl + 'a>, CapabilityError>,
    preflight: impl FnOnce(GrantClass) -> Result<(), CapabilityError>,
) -> Result<Reply, CapabilityError> {
    authorize(root, entry, GrantClass::Inspect)?;
    let _lock = lock(root, entry, true)?;
    authorize(root, entry, GrantClass::Inspect)?;
    match request {
        Request::Bind => {
            let device = open(None)?;
            Ok(Reply::Binding(device.binding()))
        }
        Request::ReadAll => {
            let mut device = open(None)?;
            read_all(entry, &mut *device).map(Reply::ReadAll)
        }
        Request::ReadBattery { epoch } => {
            if !entry.battery_available() {
                return Err(CapabilityError::UnsupportedCapability);
            }
            if !epoch.valid_for(1) {
                return Err(CapabilityError::TargetInvalid);
            }
            let mut device = open(None)?;
            let target = device.binding();
            if !epoch.matches_hid_target(target) {
                return Err(CapabilityError::TargetInvalid);
            }
            let reading = device.read_battery()?;
            if device.binding() != target {
                return Err(CapabilityError::TargetInvalid);
            }
            preflight(GrantClass::Inspect)?;
            authorize(root, entry, GrantClass::Inspect)?;
            Ok(Reply::Battery(BatteryReadback { target, reading }))
        }
        Request::Read { target, capability } => {
            let class = write_scope(entry, capability)?;
            if matches!(entry, Entry::External(_)) {
                authorize(root, entry, class)?;
            }
            let mut device = open(Some(target))?;
            let value = device.read(capability)?;
            readback(entry, capability, &mut *device, value, |device, value| {
                device.prepare_write(value)
            })
            .map(Reply::Read)
        }
        Request::Commit {
            target,
            before,
            desired,
            context,
        } => {
            let capability = desired.capability();
            let class = write_scope(entry, capability)?;
            validate_setting(entry, capability, &before, Operation::Read)?;
            validate_setting(entry, capability, &desired, Operation::Write)?;
            authorize(root, entry, class)?;
            let mut device = open(Some(target))?;
            let result = commit(&mut *device, &before, &desired, context, || {
                preflight(class)?;
                authorize(root, entry, class)
            })?;
            Ok(Reply::Committed(result))
        }
    }
}

fn read_all(
    entry: Entry<'_>,
    device: &mut dyn DeviceControl,
) -> Result<BatchReadback, CapabilityError> {
    let target = device.binding();
    let mut readings = Vec::new();
    for capability in entry.setting_ids() {
        let reply = read_scope(entry, capability).and_then(|_| {
            let value = device.read_in_batch(capability)?;
            readback(entry, capability, device, value, |device, value| {
                device.check_write_encoding(value)
            })
        });
        if let Err(error @ (CapabilityError::CleanupPending | CapabilityError::TargetInvalid)) =
            reply
        {
            return Err(error);
        }
        readings.push((capability, reply));
    }
    // Let value reads use the session budget before probing write support.
    let needs_support = matches!(entry, Entry::Bundled(_))
        || readings
            .iter()
            .any(|(_, r)| r.as_ref().is_ok_and(|r| r.writable));
    match if needs_support {
        device.check_write_support()
    } else {
        Ok(())
    } {
        Ok(()) => (),
        Err(error @ (CapabilityError::CleanupPending | CapabilityError::TargetInvalid)) => {
            return Err(error);
        }
        Err(_) => {
            for readback in readings
                .iter_mut()
                .filter_map(|(_, reply)| reply.as_mut().ok())
            {
                readback.writable = false;
            }
        }
    }
    let firmware = if can_read_firmware(entry) {
        device.observed_firmware().cloned()
    } else {
        None
    };
    Ok(BatchReadback {
        target,
        readings,
        firmware,
    })
}

fn readback(
    entry: Entry<'_>,
    capability: CapabilityId,
    device: &mut dyn DeviceControl,
    value: Setting,
    check_encoding: impl FnOnce(&mut dyn DeviceControl, &Setting) -> Result<(), CapabilityError>,
) -> Result<Readback, CapabilityError> {
    validate_setting(entry, capability, &value, Operation::Read)?;
    let context = device.read_context(capability);
    let writable = write_scope(entry, capability).is_ok() && check_encoding(device, &value).is_ok();
    Ok(Readback {
        value,
        writable,
        context,
    })
}

fn commit(
    device: &mut dyn DeviceControl,
    before: &Setting,
    desired: &Setting,
    context: Option<u64>,
    authorize_write: impl FnOnce() -> Result<(), CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let capability = desired.capability();
    let current = device.read(capability)?;
    if &current != before || device.read_context(capability) != context {
        return Err(CapabilityError::ExternalChange);
    }
    device.prepare_write(before)?;
    if before == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    device.prepare_write(desired)?;
    authorize_write()?;
    if device.write(desired).is_ok()
        && device
            .read_after_write(capability)
            .as_ref()
            .is_ok_and(|value| value == desired)
        && device.read_context(capability) == context
    {
        return Ok(ApplyResult::Applied);
    }
    // TTGK replies do not identify the write that caused the state. A failed
    // batch may also leave pending changes that a read cannot reveal.
    Ok(ApplyResult::Unconfirmed)
}

#[cfg(test)]
mod tests;
