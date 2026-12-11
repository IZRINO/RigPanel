//! Shared lifecycle for the native panel and diagnostics CLI.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

mod controls;
mod direct_grants;
mod external;
mod inspect_wire;
mod package_resources;
pub mod plugin_management;
pub mod plugin_sources;
mod presets;
mod registry;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use controls::PureAuralCandidateFixture;
pub use controls::{
    ApplyResult, ControlPermissions, Controls, SessionBinding, SettingsReadError,
    apply_custom_setting, apply_setting, check_eq_band_encoding, controls, controls_direct,
    controls_for_settings, controls_version, inspect_direct, inspect_direct_for_model,
    read_device_battery, set_control_permission, set_control_permission_version,
};
pub use direct_grants::{DirectCustomSetting, DirectSetting};
pub use package_resources::{
    PluginDeviceImage, PluginImageFormat, delete_plugin_user_preset, load_plugin_device_images,
    load_plugin_presets, save_plugin_user_preset,
};
pub use presets::{
    EqPreset, PresetGroup, PresetSource, delete_user_preset, load_presets,
    refresh_official_presets, save_user_preset,
};
pub use registry::TrustPath;
use registry::{Entry, Registry};
use rigpanel_devices::{DiscoveryError, HidTopologyRequest, UsbId, UsbPresence};
pub use rigpanel_plugin_api::{
    AmplifierMode, BatteryReading, CapabilityDescriptor, CapabilityError, CapabilityId, Connection,
    CustomSettingKey, CustomValue, DeviceCategory, DigitalFilter, EndpointCounts, EqBand, EqCurve,
    ExternalSetting, FirmwareVersion, GrantClass, Inspection, Observation, ObservedState,
    Operation, OutputGain, OwnedCapabilityDescriptor, PowerSource, Reason, Setting, SettingKey,
    SettingValue, Unit, ValueSpec, ValueSpecView,
};
use rigpanel_plugin_api::{BundledPlugin, CapabilityManifest};
use rigpanel_plugin_host::{self as host, BuiltinPlugin, HostError};
use serde::{Deserialize, Serialize};

type CatalogEntry = (BuiltinPlugin, BundledPlugin);

// Wire slots are permanent. Discovery rows follow catalog order.
const CATALOG: &[CatalogEntry] = &[
    (
        BuiltinPlugin::new(1).unwrap(),
        rigpanel_inzone_h6_air::PLUGIN,
    ),
    (
        BuiltinPlugin::new(2).unwrap(),
        rigpanel_nicehck_pureaural::PLUGIN,
    ),
];
const TIMEOUT: Duration = Duration::from_secs(4);
const DISCOVERY_VERSION: u8 = 1;

pub struct Dashboard {
    pub devices: Vec<ModelRow>,
    /// Only physical model IDs; used locally for uninstalled source candidates.
    pub connected_models: Vec<(u16, u16)>,
}

impl Dashboard {
    /// Physical devices matched by at least one valid imported package.
    pub fn connected_device_count(&self) -> usize {
        // PnP assigns each physical USB node to a single model. Several
        // imported packages can repeat that model's complete count.
        let mut counted = BTreeSet::new();
        self.devices
            .iter()
            .filter(|row| {
                row.content_sha256.is_some() && counted.insert((row.vendor_id, row.product_id))
            })
            .map(|row| row.connected_count)
            .sum()
    }
}

/// One candidate per plugin. Presence and grants are scoped to the plugin's model.
#[derive(Clone)]
pub struct ModelRow {
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub connection: Connection,
    pub category: DeviceCategory,
    pub power_source: PowerSource,
    pub image_asset: Option<&'static str>,
    pub package_image_declared: bool,
    pub package_presets_declared: bool,
    pub connected_count: usize,
    /// Evidence for keeping cached information across scans in this session.
    pub connection_epoch: Option<ConnectionEpoch>,
    /// The interface declared by an external package, even when PnP evidence is missing.
    pub hid_interface: Option<u8>,
    /// The current composite interface's complete candidate collection bindings.
    pub hid_topology: Option<HidTopologyEpoch>,
    pub plugin_id: String,
    pub short_name: String,
    pub inspect_capability: CapabilityId,
    pub inspect_available: bool,
    /// A battery adapter and any required trusted report policy are available.
    pub battery_available: bool,
    /// The exact package the user was offered, if this is a shareable plugin.
    pub content_sha256: Option<String>,
    pub declared_capabilities: Vec<CapabilityId>,
    pub custom_settings: Vec<ExternalSetting>,
    pub installed: bool,
    pub connected: bool,
    pub controls_available: bool,
    pub adjust_available: bool,
    pub onboard_available: bool,
    pub control_permissions: ControlPermissions,
    /// Standard settings recognized by the transitional Verified route.
    pub verified_settings: Vec<CapabilityId>,
    pub verified_authorization: Option<VerifiedAuthorizationEpoch>,
    pub verified_inspect_authorization: Option<VerifiedAuthorizationEpoch>,
    pub direct_permissions: plugin_management::PluginPermissions,
    /// Full generation for scoped workers and writes.
    pub direct_authorization: Option<DirectAuthorizationEpoch>,
    /// Independent epochs for fixed inspection and settings observations.
    pub direct_inspect_authorization: Option<DirectAuthorizationEpoch>,
    pub direct_read_authorization: Option<DirectAuthorizationEpoch>,
    pub direct_available: plugin_management::PluginPermissions,
    pub direct_settings: Vec<DirectSetting>,
    pub eq_sample_rate_hz: Option<u32>,
}

impl ModelRow {
    /// Settings include local EQ previews and offline curves offered by the package.
    pub fn settings_available(&self) -> bool {
        self.controls_available
            || self.package_presets_declared
            || self.declared_capabilities.contains(&CapabilityId::AudioPeq)
            || self.direct_available.inspect
            || self.direct_available.settings.read
    }

    /// Predicts the foreground route until a read supplies a session binding.
    pub fn setting_trust_path(&self, capability: CapabilityId) -> TrustPath {
        if self.control_permissions.read && self.verified_settings.contains(&capability) {
            return TrustPath::Verified;
        }
        if self
            .direct_settings
            .iter()
            .any(|setting| setting.capability == capability)
        {
            TrustPath::DirectHid
        } else {
            TrustPath::Verified
        }
    }

    /// Declares canonical `power.battery` on a battery-powered external package.
    pub fn direct_battery_available(&self) -> bool {
        self.power_source == PowerSource::Battery
            && self.content_sha256.is_some()
            && self.direct_available.background_battery
    }

    /// Current package holds both `DirectHid/read` and per-package background battery consent.
    pub fn direct_battery_authorized(&self) -> bool {
        self.direct_battery_available()
            && self.direct_permissions.settings.read
            && self.direct_permissions.background_battery
            && self.direct_authorization.is_some()
    }

    /// Battery reading is supported on either the Verified/Bundled or DirectHid route.
    pub fn supports_battery(&self) -> bool {
        self.power_source == PowerSource::Battery
            && (self.battery_available || self.direct_battery_available())
    }
}

/// Equality-only evidence for one complete set of present physical USB nodes.
/// The private contents are confined to memory and the local discovery pipe.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionEpoch(DiscoveryEvidence);

/// Equality-only, process-local evidence for an external package's composite interface.
#[derive(Clone, PartialEq, Eq)]
pub struct HidTopologyEpoch(Vec<[u64; 8]>);

impl HidTopologyEpoch {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains_target(&self, target: [u64; 8]) -> bool {
        self.0.binary_search(&target).is_ok()
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl HidTopologyEpoch {
    #[doc(hidden)]
    pub fn fixture(target: [u64; 8]) -> Self {
        Self(vec![target])
    }
}

/// Equality-only, process-local evidence for a product's current authorization.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DirectAuthorizationEpoch(direct_grants::Generation);

#[cfg(any(test, feature = "test-fixtures"))]
impl DirectAuthorizationEpoch {
    #[doc(hidden)]
    pub fn fixture(sequence: u64) -> Self {
        Self(direct_grants::Generation::active(0, sequence))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VerifiedAuthorizationEpoch(u64);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryEvidence {
    power: [u64; 2],
    arrivals: Vec<(u32, u64)>,
}

impl DiscoveryEvidence {
    fn matches_hid_target(&self, target: [u64; 8]) -> bool {
        let Ok(owner) = u32::try_from(target[0]) else {
            return false;
        };
        self.valid_for(1)
            && self.arrivals.as_slice() == [(owner, target[1])]
            && self.power == [target[6], target[7]]
    }

    fn valid_for(&self, count: usize) -> bool {
        (1..=rigpanel_devices::MAX_CONNECTION_EVIDENCE_DEVICES).contains(&count)
            && self.arrivals.len() == count
            && self
                .arrivals
                .iter()
                .all(|&(node, stamp)| node != 0 && stamp != 0)
            && self.arrivals.windows(2).all(|pair| pair[0].0 < pair[1].0)
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl ConnectionEpoch {
    #[doc(hidden)]
    pub fn fixture(stamp: u64) -> Self {
        Self(DiscoveryEvidence {
            power: [0, 0],
            arrivals: vec![(1, stamp)],
        })
    }

    #[doc(hidden)]
    pub fn fixture_for_target(target: [u64; 8]) -> Self {
        Self(DiscoveryEvidence {
            power: [target[6], target[7]],
            arrivals: vec![(u32::try_from(target[0]).unwrap_or(1), target[1])],
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
struct ConnectedModel {
    count: usize,
    #[serde(deserialize_with = "Option::deserialize")]
    epoch: Option<DiscoveryEvidence>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Discovery {
    version: u8,
    models: Vec<ConnectedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    external: Vec<(u16, u16, ConnectedModel)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    connected_models: Vec<(u16, u16)>,
}

type HidTopologies = BTreeMap<(UsbId, u8), HidTopologyEpoch>;

struct PassiveDiscovery {
    models: Discovery,
    hid_topologies: HidTopologies,
}

fn decode_discovery(wire: &str) -> Result<Discovery, PlatformError> {
    if wire.len() > host::MAX_REPLY_BYTES {
        return Err(PlatformError::DiscoveryFormat);
    }
    let value: Discovery =
        serde_json::from_str(wire).map_err(|_| PlatformError::DiscoveryFormat)?;
    if value.version != DISCOVERY_VERSION
        || value.connected_models.iter().any(|&(vid, _)| vid == 0)
        || value.connected_models.windows(2).any(|p| p[0] >= p[1])
        || value
            .external
            .windows(2)
            .any(|pair| (pair[0].0, pair[0].1) >= (pair[1].0, pair[1].1))
        || value
            .models
            .iter()
            .chain(value.external.iter().map(|(_, _, m)| m))
            .any(|model| {
                model
                    .epoch
                    .as_ref()
                    .is_some_and(|epoch| !epoch.valid_for(model.count))
            })
    {
        return Err(PlatformError::DiscoveryFormat);
    }
    Ok(value)
}

fn discovery_from_presence(
    presence: Vec<rigpanel_devices::UsbPresence>,
    external_models: &[rigpanel_devices::UsbId],
    present_models: &[rigpanel_devices::UsbId],
) -> Discovery {
    let mut models = presence.into_iter().map(|model| ConnectedModel {
        count: model.count,
        epoch: model
            .evidence
            .map(|evidence| DiscoveryEvidence {
                power: evidence.power,
                arrivals: evidence.arrivals,
            })
            .filter(|epoch| epoch.valid_for(model.count)),
    });
    Discovery {
        version: DISCOVERY_VERSION,
        models: models.by_ref().take(CATALOG.len()).collect(),
        external: external_models
            .iter()
            .zip(models)
            .map(|(id, result)| (id.vid, id.pid, result))
            .collect(),
        connected_models: present_models
            .iter()
            .take(256)
            .map(|id| (id.vid, id.pid))
            .collect(),
    }
}

fn collect_discovery(
    registry: &Registry,
    scan: impl FnOnce(&[UsbId]) -> Result<(Vec<UsbPresence>, Vec<UsbId>), DiscoveryError>,
) -> Result<Discovery, DiscoveryError> {
    let mut ids: Vec<_> = CATALOG
        .iter()
        .map(|(_, p)| p.manifest.matches.usb)
        .collect();
    let external = registry.external_models();
    ids.extend(&external);
    let (presence, present_models) = scan(&ids)?;
    Ok(discovery_from_presence(
        presence,
        &external,
        &present_models,
    ))
}

fn collect_hid_topologies(
    models: &Discovery,
    registry: &Registry,
    scan: impl FnOnce(&[HidTopologyRequest]) -> Vec<Option<Vec<[u64; 8]>>>,
) -> HidTopologies {
    let interfaces = registry
        .entries()
        .filter_map(|entry| match entry {
            Entry::External(package) => Some((
                package.manifest().matches.usb(),
                package.manifest().hid.interface,
            )),
            Entry::Bundled(_) => None,
        })
        .collect::<BTreeSet<_>>();
    let requests = interfaces
        .into_iter()
        .filter_map(|(model, interface_number)| {
            let key = (model.vid, model.pid);
            let index = models
                .external
                .binary_search_by_key(&key, |(vid, pid, _)| (*vid, *pid))
                .ok()?;
            let presence = &models.external[index].2;
            let epoch = presence.epoch.as_ref()?;
            let &[owner] = epoch.arrivals.as_slice() else {
                return None;
            };
            (presence.count == 1).then_some(HidTopologyRequest {
                model,
                interface_number,
                owner,
                power: epoch.power,
            })
        })
        .collect::<Vec<_>>();
    let bindings = scan(&requests);
    requests
        .into_iter()
        .zip(bindings)
        .filter_map(|(request, bindings)| {
            Some((
                (request.model, request.interface_number),
                HidTopologyEpoch(bindings?),
            ))
        })
        .collect()
}

fn encode_discovery(mut discovery: Discovery) -> Result<String, String> {
    let recommendations = std::mem::take(&mut discovery.connected_models);
    let encode = |value: &Discovery| serde_json::to_string(value).map_err(|_| String::new());
    let mut wire = encode(&discovery)?;
    if wire.len() > host::MAX_REPLY_BYTES {
        // Avoid claiming partial physical evidence if the catalog grows.
        for model in discovery
            .models
            .iter_mut()
            .chain(discovery.external.iter_mut().map(|(_, _, model)| model))
        {
            model.epoch = None;
        }
        wire = encode(&discovery)?;
    }
    // Recommendations must never displace evidence for an active session.
    discovery.connected_models = recommendations;
    let with_recommendations = encode(&discovery)?;
    if with_recommendations.len() <= host::MAX_REPLY_BYTES {
        Ok(with_recommendations)
    } else {
        Ok(wire)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Worker(CapabilityError),
    DiscoveryFormat,
    CatalogMismatch,
    PluginInventory,
    UnknownPlugin,
    NoConnectedMatch,
    MissingLocalData,
    InvalidGrant,
    ReadGrant,
    RemoveGrant,
    CreateGrantDir,
    SaveGrant,
}

trait Backend {
    fn connected(&self) -> Result<Discovery, PlatformError>;
    fn passive_discovery(&self, registry: &Registry) -> Result<PassiveDiscovery, PlatformError>;
    fn inspect(
        &self,
        worker: host::DeviceWorkerKey<'_>,
        plugin: BuiltinPlugin,
    ) -> Result<String, CapabilityError>;

    fn inspect_external(
        &self,
        worker: host::DeviceWorkerKey<'_>,
        target: host::ExternalTarget<'_>,
    ) -> Result<String, CapabilityError> {
        worker.inspect_external(target, TIMEOUT).map_err(host_error)
    }
}

struct Windows;

impl Backend for Windows {
    fn connected(&self) -> Result<Discovery, PlatformError> {
        let wire = host::discover(TIMEOUT).map_err(|e| PlatformError::Worker(host_error(e)))?;
        decode_discovery(&wire)
    }

    fn passive_discovery(&self, registry: &Registry) -> Result<PassiveDiscovery, PlatformError> {
        let models =
            collect_discovery(registry, rigpanel_devices::complete_usb_presence_and_models)
                .map_err(|error| {
                    PlatformError::Worker(match error {
                        DiscoveryError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
                        DiscoveryError::Windows { .. } => CapabilityError::EnumerationFailed,
                    })
                })?;
        let hid_topologies = collect_hid_topologies(
            &models,
            registry,
            rigpanel_devices::hid_collection_topologies,
        );
        Ok(PassiveDiscovery {
            models,
            hid_topologies,
        })
    }

    fn inspect(
        &self,
        worker: host::DeviceWorkerKey<'_>,
        plugin: BuiltinPlugin,
    ) -> Result<String, CapabilityError> {
        worker.inspect(plugin, TIMEOUT).map_err(host_error)
    }
}

fn host_error(err: HostError) -> CapabilityError {
    match err {
        HostError::BeforeDispatch(error) => host_error(*error),
        HostError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
        HostError::TimedOut => CapabilityError::TimedOut,
        HostError::CleanupPending => CapabilityError::CleanupPending,
        HostError::OperationFailed | HostError::Cancelled => CapabilityError::WorkerFailed,
        HostError::InvalidResponse => CapabilityError::InvalidResponse,
        HostError::RequestTooLarge | HostError::ResponseTooLarge => {
            CapabilityError::ResponseTooLarge
        }
        HostError::Exited(_) => CapabilityError::WorkerExited,
        HostError::Io(_) => CapabilityError::WorkerIo,
    }
}

fn grant_root() -> Result<PathBuf, PlatformError> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("RigPanel").join("grants"))
        .ok_or(PlatformError::MissingLocalData)
}

fn plugin_dir(grants: &Path) -> PathBuf {
    grants.with_file_name("plugins")
}

fn grant_path(root: &Path, manifest: &CapabilityManifest) -> PathBuf {
    // The filename comes only from the bundled catalog, never a caller-supplied ID.
    root.join(format!(
        "{}.v{}.enabled",
        manifest.plugin_id, manifest.grant_version
    ))
}

fn granted(path: &Path) -> Result<bool, PlatformError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
        Ok(_) => Err(PlatformError::InvalidGrant),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(PlatformError::ReadGrant),
    }
}

fn read_small_grant(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>, PlatformError> {
    let regular = |metadata: &fs::Metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            metadata.is_file() && metadata.file_attributes() & 0x0400 == 0
        }
        #[cfg(not(windows))]
        metadata.is_file()
    };
    match fs::symlink_metadata(path) {
        Ok(metadata) if regular(&metadata) => {}
        Ok(_) => return Err(PlatformError::InvalidGrant),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(PlatformError::ReadGrant),
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(|_| PlatformError::ReadGrant)?;
    if !file.metadata().is_ok_and(|metadata| regular(&metadata)) {
        return Err(PlatformError::InvalidGrant);
    }
    let mut actual = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut actual)
        .map_err(|_| PlatformError::ReadGrant)?;
    if actual.len() > max_bytes {
        return Err(PlatformError::InvalidGrant);
    }
    Ok(Some(actual))
}

fn persist_small_grant(root: &Path, path: PathBuf, contents: &[u8]) -> Result<(), PlatformError> {
    fs::create_dir_all(root).map_err(|_| PlatformError::CreateGrantDir)?;
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| PlatformError::SaveGrant)?;
    file.write_all(contents)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| PlatformError::SaveGrant)?;
    file.persist(path).map_err(|_| PlatformError::SaveGrant)?;
    Ok(())
}

fn save_bundled_install(root: &Path, manifest: &CapabilityManifest) -> Result<(), PlatformError> {
    let path = grant_path(root, manifest);
    fs::create_dir_all(root).map_err(|_| PlatformError::CreateGrantDir)?;
    // The bundled RGP1 grant remains an empty, versioned file.
    match fs::File::create_new(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && granted(&path)? => Ok(()),
        Err(_) => Err(PlatformError::SaveGrant),
    }
}

fn lookup(id: &str) -> Result<(usize, &'static CatalogEntry), PlatformError> {
    CATALOG
        .iter()
        .enumerate()
        .find(|(_, (_, plugin))| plugin.manifest.plugin_id == id)
        .ok_or(PlatformError::UnknownPlugin)
}

pub fn is_bundled_plugin(id: &str) -> bool {
    lookup(id).is_ok()
}

/// Both sides of RGP1 enforce this before activating the adapter.
/// Each v1 file authorizes one fixed inspection scope.
fn authorize_v1(
    root: &Path,
    (key, plugin): &CatalogEntry,
    capability: CapabilityId,
    op: Operation,
    class: GrantClass,
) -> Result<(), CapabilityError> {
    if (op, class) != (Operation::Read, GrantClass::Inspect) || plugin.manifest.grant_version != 1 {
        return Err(CapabilityError::PermissionDenied);
    }
    if plugin.manifest.required_grant(capability, op)? != class
        || capability != plugin.inspect_capability
    {
        return Err(CapabilityError::UnsupportedCapability);
    }
    // Bind existing consent to these scopes independently of the adapter's current declaration.
    if !matches!(
        (key.get(), plugin.manifest.plugin_id, capability),
        (
            1,
            "sony.inzone-h6-air",
            CapabilityId::AudioEndpointInventory
        ) | (2, "nicehck.pureaural", CapabilityId::DeviceFirmwareVersion)
    ) {
        return Err(CapabilityError::PermissionDenied);
    }
    match granted(&grant_path(root, &plugin.manifest)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CapabilityError::PermissionDenied),
        Err(_) => Err(CapabilityError::GrantUnavailable),
    }
}

struct Platform<B> {
    grants: PathBuf,
    plugins: PathBuf,
    backend: B,
}

impl<B: Backend> Platform<B> {
    fn new(grants: PathBuf, backend: B) -> Self {
        let plugins = plugin_dir(&grants);
        Self {
            grants,
            plugins,
            backend,
        }
    }

    fn connected_models(&self) -> Result<Discovery, PlatformError> {
        let models = self.backend.connected()?;
        if models.models.len() == CATALOG.len() {
            Ok(models)
        } else {
            Err(PlatformError::CatalogMismatch)
        }
    }

    fn refresh(&self) -> Result<Dashboard, PlatformError> {
        let registry =
            Registry::try_scan(&self.plugins).map_err(|_| PlatformError::PluginInventory)?;
        let discovery = self.backend.passive_discovery(&registry)?;
        self.dashboard_for_registry(discovery.models, &registry, &discovery.hid_topologies)
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    fn dashboard(&self, connected: Discovery) -> Result<Dashboard, PlatformError> {
        let registry = Registry::scan(&self.plugins);
        self.dashboard_for_registry(connected, &registry, &HidTopologies::new())
    }

    fn dashboard_for_registry(
        &self,
        connected: Discovery,
        registry: &Registry,
        hid_topologies: &HidTopologies,
    ) -> Result<Dashboard, PlatformError> {
        let mut devices = Vec::new();
        let mut bundled = connected.models.into_iter();
        for entry in registry.entries() {
            let m = entry.manifest();
            let (presence, image_asset, inspect_capability, inspect_available, installed) =
                match entry {
                    Entry::Bundled((_, plugin)) => (
                        bundled.next(),
                        plugin.manifest.image_asset,
                        plugin.inspect_capability,
                        true,
                        granted(&grant_path(&self.grants, &plugin.manifest))?,
                    ),
                    Entry::External(package) => (
                        connected
                            .external
                            .iter()
                            .find(|(vid, pid, _)| (*vid, *pid) == (m.usb().vid, m.usb().pid))
                            .map(|(_, _, model)| model.clone()),
                        None,
                        CapabilityId::DeviceFirmwareVersion,
                        external::can_inspect(package),
                        external::installed(&self.grants, package),
                    ),
                };
            let ConnectedModel { count, epoch } = presence.unwrap_or(ConnectedModel {
                count: 0,
                epoch: None,
            });
            if matches!(entry, Entry::Bundled(_)) && count == 0 && !installed {
                continue;
            }
            let (controls_available, control_permissions) =
                controls::permissions(&self.grants, entry, installed)
                    .map_err(PlatformError::Worker)?;
            let (direct, direct_authorization, verified_revision) = match entry {
                Entry::External(package) => (
                    direct_grants::support(package),
                    direct_grants::authorization(&self.grants, package).ok(),
                    external::revision(&self.grants, &package.manifest().plugin_id).ok(),
                ),
                Entry::Bundled(_) => Default::default(),
            };
            let hid_interface = match entry {
                Entry::External(package) => Some(package.manifest().hid.interface),
                Entry::Bundled(_) => None,
            };
            let hid_topology = hid_interface
                .and_then(|interface| hid_topologies.get(&(m.usb(), interface)).cloned());
            devices.push(ModelRow {
                name: m.device().into(),
                vendor_id: m.usb().vid,
                product_id: m.usb().pid,
                connection: m.connection(),
                category: m.category(),
                power_source: m.power_source(),
                image_asset,
                package_image_declared: matches!(entry, Entry::External(package) if package.manifest().device_image.is_some()),
                package_presets_declared: matches!(entry, Entry::External(package) if package.manifest().eq_presets.is_some()),
                connected_count: count,
                connection_epoch: epoch.map(ConnectionEpoch),
                hid_interface,
                hid_topology,
                plugin_id: m.plugin_id().into(),
                short_name: m.short_name().into(),
                inspect_capability,
                inspect_available,
                battery_available: entry.battery_available(),
                content_sha256: entry.fingerprint().map(str::to_owned),
                declared_capabilities: m.descriptors().map(|d| d.id).collect(),
                custom_settings: match entry {
                    Entry::External(package) => package.manifest().settings.clone(),
                    Entry::Bundled(_) => Vec::new(),
                },
                installed,
                connected: count != 0,
                controls_available,
                adjust_available: controls::supports_scope(entry, GrantClass::Adjust),
                onboard_available: controls::supports_scope(entry, GrantClass::Onboard),
                control_permissions,
                verified_settings: entry.setting_ids().collect(),
                verified_authorization: verified_revision
                    .map(|revision| VerifiedAuthorizationEpoch(revision.session)),
                verified_inspect_authorization: verified_revision
                    .map(|revision| VerifiedAuthorizationEpoch(revision.package)),
                direct_permissions: direct_authorization
                    .map(|authorization| authorization.permissions)
                    .unwrap_or_default(),
                direct_authorization: direct_authorization
                    .map(|authorization| DirectAuthorizationEpoch(authorization.generation)),
                direct_inspect_authorization: direct_authorization
                    .and_then(direct_grants::Authorization::inspect_epoch),
                direct_read_authorization: direct_authorization
                    .and_then(direct_grants::Authorization::read_epoch),
                direct_available: direct.operations,
                direct_settings: direct.settings,
                eq_sample_rate_hz: entry.eq_sample_rate(),
            });
        }
        let mut connected_models = connected.connected_models;
        connected_models.extend(
            devices
                .iter()
                .filter(|device| device.connected)
                .map(|device| (device.vendor_id, device.product_id)),
        );
        connected_models.sort_unstable();
        connected_models.dedup();
        Ok(Dashboard {
            devices,
            connected_models,
        })
    }

    fn inspect(&self, id: &str) -> Result<Inspection, CapabilityError> {
        self.inspect_version(id, None)
    }

    fn inspect_version(
        &self,
        id: &str,
        expected: Option<&str>,
    ) -> Result<Inspection, CapabilityError> {
        if let Ok((_, entry)) = lookup(id) {
            Entry::Bundled(entry).expected(expected)?;
            return self.inspect_requested(
                entry,
                entry.1.inspect_capability,
                Operation::Read,
                GrantClass::Inspect,
            );
        }
        let registry = Registry::scan(&self.plugins);
        let Some(entry @ Entry::External(package)) = registry.find(id) else {
            return Err(
                if expected.is_some() || external::has_grant_record(&self.grants, id) {
                    CapabilityError::PermissionDenied
                } else {
                    CapabilityError::UnsupportedCapability
                },
            );
        };
        entry.expected(expected)?;
        let _lock = controls::lock(&self.grants, entry, false)?;
        external::recheck(&self.grants, package)?;
        if !external::installed(&self.grants, package) {
            return Err(CapabilityError::PermissionDenied);
        }
        if !external::can_inspect(package) {
            return Err(CapabilityError::UnsupportedCapability);
        }
        let target = host::ExternalTarget::new(id, package.content_sha256()).map_err(host_error)?;
        let directory = controls::lock_directory(&self.grants)?;
        let usb = entry.manifest().usb();
        let worker = host::DeviceWorkerKey::new(usb.vid, usb.pid, &directory);
        let wire = self.backend.inspect_external(worker, target)?;
        inspect_wire::decode_external(package.manifest().view(), &wire)
    }

    fn inspect_requested(
        &self,
        entry: &CatalogEntry,
        capability: CapabilityId,
        op: Operation,
        class: GrantClass,
    ) -> Result<Inspection, CapabilityError> {
        authorize_v1(&self.grants, entry, capability, op, class)?;
        let (key, plugin) = entry;
        let _lock = controls::lock_if_controlled(&self.grants, Entry::Bundled(entry), false)?;
        let directory = controls::lock_directory(&self.grants)?;
        let usb = plugin.manifest.matches.usb;
        let worker = host::DeviceWorkerKey::new(usb.vid, usb.pid, &directory);
        let text = self.backend.inspect(worker, *key)?;
        inspect_wire::decode(plugin, text.as_bytes())
    }

    fn set_installed(&self, id: &str, install: bool) -> Result<(), PlatformError> {
        self.set_installed_version(id, install, None)
    }

    fn set_device_control_permission(
        &self,
        id: &str,
        expected_sha256: Option<&str>,
        allow: bool,
    ) -> Result<(), CapabilityError> {
        let registry = Registry::for_id(&self.plugins, id);
        let entry = controls::control_entry(&self.grants, &registry, id, expected_sha256)?;
        if allow && matches!(entry, Entry::External(_)) && expected_sha256.is_none() {
            return Err(CapabilityError::PermissionDenied);
        }
        controls::set_device_control_permission(&self.grants, entry, allow, || {
            self.ensure_unique_target(entry)
        })
    }

    fn ensure_unique_target(&self, entry: Entry<'_>) -> Result<(), CapabilityError> {
        let models = self.connected_models().map_err(|error| match error {
            PlatformError::Worker(error) => error,
            _ => CapabilityError::EnumerationFailed,
        })?;
        let count = match entry {
            Entry::Bundled((slot, _)) => CATALOG
                .iter()
                .position(|(key, _)| key == slot)
                .map_or(0, |index| models.models[index].count),
            Entry::External(_) => {
                let usb = entry.manifest().usb();
                models
                    .external
                    .iter()
                    .find(|(vid, pid, _)| (*vid, *pid) == (usb.vid, usb.pid))
                    .map_or(0, |(_, _, model)| model.count)
            }
        };
        match count {
            0 => Err(CapabilityError::TargetInvalid),
            1 => Ok(()),
            _ => Err(CapabilityError::TargetAmbiguous),
        }
    }

    fn set_installed_version(
        &self,
        id: &str,
        install: bool,
        expected: Option<&str>,
    ) -> Result<(), PlatformError> {
        let Ok((index, entry)) = lookup(id) else {
            let registry = Registry::scan(&self.plugins);
            if !install {
                if !rigpanel_plugin_api::valid_plugin_id(id)
                    || (registry.find(id).is_none()
                        && !external::has_grant_record(&self.grants, id))
                {
                    return Err(PlatformError::UnknownPlugin);
                }
                let _host = controls::lock_external_grants(&self.grants, id, false)
                    .map_err(PlatformError::Worker)?;
                let _worker = controls::lock_external_grants(&self.grants, id, true)
                    .map_err(PlatformError::Worker)?;
                return external::revoke(&self.grants, id);
            }
            let Some(entry @ Entry::External(package)) = registry.find(id) else {
                return Err(PlatformError::UnknownPlugin);
            };
            let Some(expected) = expected else {
                return Err(PlatformError::Worker(CapabilityError::PermissionDenied));
            };
            entry
                .expected(Some(expected))
                .map_err(PlatformError::Worker)?;
            if !entry.controls_available() && !external::can_inspect(package) {
                return Err(PlatformError::Worker(
                    CapabilityError::UnsupportedCapability,
                ));
            }
            let _host = controls::lock_external_grants(&self.grants, id, false)
                .map_err(PlatformError::Worker)?;
            let _worker = controls::lock_external_grants(&self.grants, id, true)
                .map_err(PlatformError::Worker)?;
            external::recheck(&self.grants, package).map_err(PlatformError::Worker)?;
            if !external::installed(&self.grants, package)
                && !self
                    .connected_models()?
                    .external
                    .iter()
                    .any(|(vid, pid, model)| {
                        (*vid, *pid) == (entry.manifest().usb().vid, entry.manifest().usb().pid)
                            && model.count > 0
                    })
            {
                return Err(PlatformError::NoConnectedMatch);
            }
            return external::install(&self.grants, package);
        };
        let entry_ref = Entry::Bundled(entry)
            .expected(expected)
            .map_err(PlatformError::Worker)?;
        let plugin = &entry.1;
        let _lock = controls::lock_if_controlled(&self.grants, entry_ref, false)
            .map_err(PlatformError::Worker)?;
        let _worker_lock = controls::lock_if_controlled(&self.grants, entry_ref, true)
            .map_err(PlatformError::Worker)?;
        let path = grant_path(&self.grants, &plugin.manifest);
        if !install {
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(PlatformError::RemoveGrant),
            }?;
            return controls::revoke_all(&self.grants, entry_ref);
        }
        if granted(&path)? {
            return Ok(());
        }
        if self.connected_models()?.models[index].count == 0 {
            return Err(PlatformError::NoConnectedMatch);
        }
        controls::revoke_all(&self.grants, entry_ref)?;
        save_bundled_install(&self.grants, &plugin.manifest)
    }
}

/// Refresh using only local PnP, static packages and consent records.
/// Synchronous Windows enumeration must run off the GPUI thread.
pub fn refresh() -> Result<Dashboard, PlatformError> {
    Platform::new(grant_root()?, Windows).refresh()
}

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub fn offline_fixture_dashboard() -> Result<Dashboard, PlatformError> {
    let models = CATALOG
        .iter()
        .map(|_| ConnectedModel {
            count: 0,
            epoch: None,
        })
        .collect();
    Platform::new(grant_root()?, Windows).dashboard(Discovery {
        version: DISCOVERY_VERSION,
        models,
        external: Vec::new(),
        connected_models: Vec::new(),
    })
}

pub fn inspect(plugin_id: &str) -> Result<Inspection, CapabilityError> {
    Platform::new(
        grant_root().map_err(|_| CapabilityError::GrantUnavailable)?,
        Windows,
    )
    .inspect(plugin_id)
}

pub fn inspect_version(
    plugin_id: &str,
    expected_sha256: Option<&str>,
) -> Result<Inspection, CapabilityError> {
    Platform::new(
        grant_root().map_err(|_| CapabilityError::GrantUnavailable)?,
        Windows,
    )
    .inspect_version(plugin_id, expected_sha256)
}

pub fn set_installed(plugin_id: &str, installed: bool) -> Result<(), PlatformError> {
    Platform::new(grant_root()?, Windows).set_installed(plugin_id, installed)
}

/// Use the exact contents previously displayed when authorizing a package.
pub fn set_installed_version(
    plugin_id: &str,
    installed: bool,
    expected_sha256: Option<&str>,
) -> Result<(), PlatformError> {
    Platform::new(grant_root()?, Windows).set_installed_version(
        plugin_id,
        installed,
        expected_sha256,
    )
}

/// Explicitly allow or revoke all supported settings operations as one decision.
/// New settings permissions require exactly one connected model match.
/// A first authorization also enables inspection.
/// External packages require the exact displayed fingerprint before authorization.
pub fn set_device_control_permission(
    plugin_id: &str,
    expected_sha256: Option<&str>,
    allow: bool,
) -> Result<(), CapabilityError> {
    let root = grant_root().map_err(|_| CapabilityError::GrantUnavailable)?;
    Platform::new(root, Windows).set_device_control_permission(plugin_id, expected_sha256, allow)
}

/// Embed first in each executable's `main`. No UI or logging before dispatch.
pub fn worker_entry() -> Option<ExitCode> {
    host::worker_entry_with_routes(
        || {
            let registry = grant_root()
                .ok()
                .map(|root| Registry::scan(&plugin_dir(&root)))
                .unwrap_or_default();
            encode_discovery(
                collect_discovery(&registry, rigpanel_devices::usb_presence_and_models)
                    .map_err(|_| String::new())?,
            )
        },
        |key| {
            let entry = CATALOG
                .iter()
                .find(|(k, _)| *k == key)
                .ok_or_else(String::new)?;
            inspect_in_worker(&grant_root().map_err(|_| String::new())?, entry)
                // IPC v1 errors have no body or private device identifiers.
                .map_err(|_| String::new())
        },
        |key, body| {
            let entry = CATALOG
                .iter()
                .find(|(k, _)| *k == key)
                .ok_or_else(String::new)?;
            controls::worker(
                &grant_root().map_err(|_| String::new())?,
                Entry::Bundled(entry),
                body,
            )
            .map_err(|_| String::new())
        },
        |target| {
            let result = grant_root()
                .map_err(|_| CapabilityError::PermissionDenied)
                .and_then(|root| external::inspect_in_worker(&root, &plugin_dir(&root), target));
            inspect_wire::encode_external(result).map_err(|_| String::new())
        },
        |target, body| {
            let Ok(root) = grant_root() else {
                return serde_json::to_string(&Err::<(), _>(CapabilityError::PermissionDenied))
                    .map_err(|_| String::new());
            };
            controls::worker_external(&root, &plugin_dir(&root), target, body)
                .map_err(|_| String::new())
        },
        Some(plugin_management::offline::worker),
    )
}

/// Embed in the scoped-worker fixture executable to exercise supervised RGP2.
#[cfg(all(windows, feature = "test-fixtures"))]
#[doc(hidden)]
pub fn worker_entry_with_direct_fixture(
    open: impl FnOnce(
        Option<[u64; 8]>,
    ) -> Result<rigpanel_plugin_luau::MockHidTransport, CapabilityError>,
) -> Option<ExitCode> {
    host::worker_entry_with_routes(
        || Err(String::new()),
        |_| Err(String::new()),
        |_, _| Err(String::new()),
        |_| Err(String::new()),
        |target, body| {
            let root = grant_root().map_err(|_| String::new())?;
            controls::worker_direct_fixture(&root, &plugin_dir(&root), target, body, open)
                .map_err(|_| String::new())
        },
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

fn inspect_in_worker(root: &Path, entry: &CatalogEntry) -> Result<String, CapabilityError> {
    let plugin = &entry.1;
    let _lock = controls::lock_if_controlled(root, Entry::Bundled(entry), true)?;
    authorize_v1(
        root,
        entry,
        plugin.inspect_capability,
        Operation::Read,
        GrantClass::Inspect,
    )?;
    inspect_wire::encode(plugin, &plugin.inspect()?)
}

#[cfg(test)]
mod tests;
