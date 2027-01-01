//! Shared lifecycle for the native panel and diagnostics CLI.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub mod automation;
mod context;
mod controls;
mod direct_grants;
mod event_bus;
mod external;
pub mod foreground;
pub mod macros;
mod package_resources;
pub mod plugin_management;
pub mod plugin_sources;
mod presets;
pub mod profiles;
mod registry;
pub use automation::{AutomationHost, AutomationSnapshot, peripheral_push_to_raw_input};
pub use context::{DataDir, PlatformContext};
#[cfg(all(windows, feature = "test-fixtures"))]
pub use controls::PureAuralCandidateFixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use controls::set_test_worker_executable;
pub use controls::{
    ApplyResult, ControlPermissions, Controls, MouseProfile, MouseSummary, SessionBinding,
    SubDeviceGrantState, apply_custom_setting, apply_custom_setting_with,
    apply_indexed_setting_with, apply_setting, apply_setting_with, check_eq_band_encoding,
    controls_direct, controls_direct_with, controls_for_settings, controls_for_settings_with,
    inspect_direct, inspect_direct_for_model, inspect_direct_for_model_with,
    inspect_direct_with_context, probe_sub_devices_with, read_device_battery,
    read_device_battery_with, read_indexed_settings_with, revoke_sub_device_grant_with,
    save_sub_device_grant_with, sub_device_grant_state_with, subscribe_reports_with,
    unsubscribe_reports_with,
};
pub use direct_grants::{DirectCustomSetting, DirectSetting};
pub use event_bus::{
    EventBus, EventSubscription, GenerationSnapshot, KernelEvent, KernelEventKind, NextEvent,
    NextPushEvent, PeripheralPushEvent, PeripheralPushSubscription,
};
pub use foreground::{
    FOREGROUND_DEBOUNCE, ForegroundLinkageEngine, LinkageItemDiagnostic, LinkageRule,
    LinkageUpdate, RestoreStatus, TakeoverEntry, WindowsForegroundSource,
    convert_device_foreground_event, normalize_exe_name,
};
pub use macros::{
    BackendBadge, BindingPermissions, BindingResolver, BlockReason, CoreAudioBackend,
    CoreAudioEndpointController, DeviceControlDispatch, DevicePatchExecutor, DeviceTakeoverRecord,
    ExecutionPlanner, ExecutionRoute, ForegroundEvent, ForegroundSource, HostInputError,
    HostInputEvent, HostInputSink, IrRuntime, LayerState, MACRO_LIBRARY_SCHEMA_VERSION,
    MAX_MACRO_ENTRIES, MAX_MACRO_FILE_BYTES, MAX_MACRO_SOURCE_BYTES, MacroCompileBackend,
    MacroCompileError, MacroCompileStatus, MacroEntryKind, MacroLibrary, MacroLibraryEntry,
    MacroLibraryError, MacroReleaseReason, OnboardFailureAction, OnboardFlashResult,
    OnboardIncompatibility, OnlineDeviceSurface, PlannedOutcome, PlannerPolicy,
    PortCoreAudioBackend, RawDeviceKey, RawInputEvent, RawInputSource, ResolvedRule,
    ResolverContext, RuleActionKind, RuleBindingState, RuntimeEvents, SuspendReason,
    TrackedHostInputAdapter, WindowsCoreAudioBackend, WindowsHostInputSink, WindowsRawInputSource,
    WorkerMacroCompiler, apply_onboard_rules, canonical_input_to_hid_usage,
    canonical_input_to_mouse_button, classify_actions, compile_macro_with, convert_raw_input_event,
    flash_onboard_rule, hid_usage_to_canonical_input, is_standard_hid_input,
    mouse_button_to_canonical_input, to_onboard_macro_ir,
};
pub use package_resources::{
    LoadedPluginPresets, PluginDeviceImage, PluginDeviceModel, PluginImageFormat,
    PluginInputSurface, PluginSurfaceViewImage, delete_plugin_user_preset,
    delete_plugin_user_preset_with, load_plugin_device_images, load_plugin_device_images_with,
    load_plugin_device_model, load_plugin_device_model_with, load_plugin_input_surface,
    load_plugin_input_surface_with, load_plugin_presets, load_plugin_presets_with,
    load_plugin_presets_with_status, load_plugin_presets_with_status_for, save_plugin_user_preset,
    save_plugin_user_preset_with,
};
pub use presets::{
    EqPreset, PresetGroup, PresetSource, delete_user_preset, delete_user_preset_with, load_presets,
    load_presets_with, save_user_preset, save_user_preset_with, unique_matching_preset,
};
pub use profiles::{
    ApplyOutcome, ApplyState, GlobalProfile, LINKAGE_RULES_FILENAME, LINKAGE_RULES_SCHEMA_VERSION,
    LinkageRuleStore, MAX_LINKAGE_RULES, MAX_LINKAGE_RULES_BYTES, MAX_PROFILE_BYTES,
    MAX_PROFILE_DESC_CHARS, MAX_PROFILE_ENTRIES, MAX_PROFILE_NAME_CHARS, MAX_PROFILE_TARGETS,
    MAX_PROFILES, PROFILE_SCHEMA_VERSION, PlatformControlExecutor, ProfileApplyItemReport,
    ProfileApplyReport, ProfileError, ProfileStore, ProfileTarget, TargetAvailability,
    apply_profile, validate_profile_json,
};
use registry::{DirectTrust, Registry};
pub use rigpanel_devices::UsbId;
use rigpanel_devices::{DiscoveryError, HidTopologyRequest, UsbPresence};
pub use rigpanel_plugin_api::{
    AmplifierMode, AtomicUnit, AttachmentProof, BatteryReading, CanonicalInputId,
    CapabilityDescriptor, CapabilityError, CapabilityId, Connection, CustomSettingKey, CustomValue,
    DeviceCategory, DeviceModelSpec, DeviceTargetMatcher, DigitalFilter, EndpointCounts, EqBand,
    EqCurve, ExecutionPreference, ExtendedInputKind, ExternalMatch, ExternalSetting,
    FirmwareVersion, GrantClass, GrantIdentity, HidCollectionSpec, InputSurfaceSpec,
    InputSurfaceView, InputTriggerSpec, Inspection, LogicalDeviceId, MACRO_IR_VERSION, MacroAction,
    MacroControlValue, MacroDeviceControlAction, MacroHidAction, MacroLayerAction, MacroOpKind,
    MacroProgram, MacroRule, MacroTriggerMode, MatchRole, ModelCameraPreset, ModelHotspot,
    Observation, ObservedState, OnboardMacroIr, OnboardMacroSpec, Operation, OutputGain,
    OwnedCapabilityDescriptor, OwnedValueSpec, PatchSelector, PeripheralPushPayload,
    PhysicalDeviceKey, PowerSource, ReadbackRule, Reason, Setting, SettingKey, SettingValue,
    SubDeviceDescriptor, TargetRole, TelemetryEvent, TriggerBindingValue, TriggerSource, Unit,
    Value, ValueSpec, ValueSpecView, WorkerPoolKey, parse_physical_choice,
};
pub use rigpanel_plugin_host::worker_fence_flush_count;
use rigpanel_plugin_host::{self as host, HostError};
pub use rigpanel_transports::{
    AudioEndpointFlow, CoreAudioEndpoint, CoreAudioEndpointState, CoreAudioError, CoreAudioTarget,
};
use serde::{Deserialize, Serialize};

const TIMEOUT: Duration = Duration::from_secs(4);
const DISCOVERY_VERSION: u8 = 1;

#[derive(Clone)]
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

/// Optional multi-device telemetry, receiver role, and event-push metadata
/// derived from the package manifest and matched USB entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelTelemetryInfo {
    pub logical_device: Option<LogicalDeviceId>,
    pub subdevice_slot: Option<u16>,
    pub match_role: MatchRole,
    pub sub_device_probe: bool,
    pub push_report_aliases: Vec<String>,
    pub wireless_online: Option<bool>,
}

impl Default for ModelTelemetryInfo {
    fn default() -> Self {
        Self {
            logical_device: None,
            subdevice_slot: None,
            match_role: MatchRole::Direct,
            sub_device_probe: false,
            push_report_aliases: Vec::new(),
            wireless_online: None,
        }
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
    /// The exact package the user was offered, if this is a shareable plugin.
    pub content_sha256: Option<String>,
    pub declared_capabilities: Vec<CapabilityId>,
    pub custom_settings: Vec<ExternalSetting>,
    pub connected: bool,
    pub direct_permissions: plugin_management::PluginPermissions,
    /// Full generation for scoped workers and writes.
    pub direct_authorization: Option<DirectAuthorizationEpoch>,
    /// Independent epochs for fixed inspection and settings observations.
    pub direct_inspect_authorization: Option<DirectAuthorizationEpoch>,
    pub direct_read_authorization: Option<DirectAuthorizationEpoch>,
    pub direct_available: plugin_management::PluginPermissions,
    pub direct_settings: Vec<DirectSetting>,
    pub eq_sample_rate_hz: Option<u32>,
    pub telemetry: ModelTelemetryInfo,
}

impl ModelRow {
    /// Settings include local EQ previews and offline curves offered by the package.
    pub fn settings_available(&self) -> bool {
        self.package_presets_declared
            || self.declared_capabilities.contains(&CapabilityId::AudioPeq)
            || self.direct_available.settings.read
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

    /// Battery reading is supported only via declared external packages.
    pub fn supports_battery(&self) -> bool {
        self.direct_battery_available()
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

    pub fn matches_attachment(&self, target: [u64; 8]) -> bool {
        self.contains_target(target)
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

use rigpanel_plugin_host::protocol::DiscoveryEvidence;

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

#[cfg(test)]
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
    let models = presence.into_iter().map(|model| ConnectedModel {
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
        models: Vec::new(),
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
    let external = registry.external_models();
    let (presence, present_models) = scan(&external)?;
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
        .flat_map(|package| {
            let interface = package.manifest().hid.interface;
            package
                .manifest()
                .usb_matches()
                .map(move |item| (item.usb(), interface))
                .collect::<Vec<_>>()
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

#[cfg(test)]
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
    fn passive_discovery(&self, registry: &Registry) -> Result<PassiveDiscovery, PlatformError>;
}

struct Windows;

impl Backend for Windows {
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
    DataDir::from_env().map(|dir| dir.grants())
}

fn plugin_dir(grants: &Path) -> PathBuf {
    grants.with_file_name("plugins")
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

struct Platform<B> {
    grants: PathBuf,
    plugins: PathBuf,
    cache: Option<std::sync::Arc<registry::PluginIndexCache>>,
    #[cfg(windows)]
    supervisor: Option<std::sync::Arc<host::WorkerSupervisor>>,
    backend: B,
}

pub(crate) struct UsbMatchSelection<T> {
    pub(crate) selected: Option<(ExternalMatch, T)>,
    pub(crate) total_count: usize,
}

pub(crate) fn select_online_usb_match<T>(
    manifest: &rigpanel_plugin_api::ExternalManifest,
    mut lookup: impl FnMut(UsbId) -> (usize, T),
) -> UsbMatchSelection<T> {
    let mut selected = None;
    let mut total_count = 0usize;
    for item in manifest.usb_matches() {
        let (count, value) = lookup(item.usb());
        if count > 0 {
            total_count += count;
            if selected.is_none() {
                selected = Some((item, value));
            }
        }
    }
    UsbMatchSelection {
        selected,
        total_count,
    }
}

pub(crate) fn probe_unique_online_usb_match(
    manifest: &rigpanel_plugin_api::ExternalManifest,
) -> Result<Option<ExternalMatch>, CapabilityError> {
    let matches: Vec<ExternalMatch> = manifest.usb_matches().collect();
    match matches.as_slice() {
        [] => Err(CapabilityError::TargetInvalid),
        [only] => Ok(Some(*only)),
        many => {
            let usb_ids: Vec<UsbId> = many.iter().map(|item| item.usb()).collect();
            let (presence, _) = rigpanel_devices::usb_presence_and_models(&usb_ids)
                .map_err(|_| CapabilityError::EnumerationFailed)?;
            let selection = select_online_usb_match(manifest, |usb| {
                usb_ids
                    .iter()
                    .position(|other| *other == usb)
                    .map_or((0, ()), |idx| (presence[idx].count, ()))
            });
            match (selection.selected, selection.total_count) {
                (Some((item, ())), 1) => Ok(Some(item)),
                (None, _) => Ok(None),
                _ => Err(CapabilityError::TargetAmbiguous),
            }
        }
    }
}

impl<B: Backend> Platform<B> {
    #[cfg(test)]
    fn new(grants: PathBuf, backend: B) -> Self {
        let plugins = plugin_dir(&grants);
        Self {
            grants,
            plugins,
            cache: None,
            #[cfg(windows)]
            supervisor: None,
            backend,
        }
    }

    fn with_context(ctx: &PlatformContext, backend: B) -> Self {
        Self {
            grants: ctx.data_dir().grants(),
            plugins: ctx.data_dir().plugins(),
            cache: Some(std::sync::Arc::clone(ctx.plugin_cache())),
            #[cfg(windows)]
            supervisor: Some(std::sync::Arc::clone(ctx.supervisor())),
            backend,
        }
    }

    fn try_registry(&self) -> Result<Registry, rigpanel_plugin_package::loader::LoadError> {
        match &self.cache {
            Some(cache) => cache.try_registry(true),
            None => Registry::try_scan(&self.plugins),
        }
    }

    fn registry(&self) -> Registry {
        self.try_registry().unwrap_or_default()
    }

    fn refresh(&self) -> Result<Dashboard, PlatformError> {
        let registry = self
            .try_registry()
            .map_err(|_| PlatformError::PluginInventory)?;
        let discovery = self.backend.passive_discovery(&registry)?;
        self.dashboard_for_registry(discovery.models, &registry, &discovery.hid_topologies)
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    fn dashboard(&self, connected: Discovery) -> Result<Dashboard, PlatformError> {
        let registry = self.registry();
        self.dashboard_for_registry(connected, &registry, &HidTopologies::new())
    }

    fn dashboard_for_registry(
        &self,
        connected: Discovery,
        registry: &Registry,
        hid_topologies: &HidTopologies,
    ) -> Result<Dashboard, PlatformError> {
        let mut devices = Vec::new();
        for package in registry.entries() {
            let m = package.manifest();
            let selection = select_online_usb_match(m, |usb| {
                let presence = connected
                    .external
                    .iter()
                    .find(|(vid, pid, _)| (*vid, *pid) == (usb.vid, usb.pid))
                    .map(|(_, _, model)| model.clone())
                    .unwrap_or(ConnectedModel {
                        count: 0,
                        epoch: None,
                    });
                (presence.count, presence)
            });
            let (selected, count, epoch) = match (selection.selected, selection.total_count) {
                (Some((item, presence)), 1) if presence.count == 1 => (item, 1, presence.epoch),
                (Some((item, _)), count) => (item, count, None),
                (None, _) => (m.primary_match(), 0, None),
            };
            let usb = selected.usb();
            let direct = direct_grants::support(package);
            let direct_authorization = direct_grants::authorization(&self.grants, package).ok();
            let hid_interface = Some(m.hid.interface);
            let hid_topology = if count == 1 {
                hid_interface.and_then(|interface| hid_topologies.get(&(usb, interface)).cloned())
            } else {
                None
            };
            let push_report_aliases = m
                .hid_collections
                .iter()
                .filter(|collection| {
                    collection.role == rigpanel_plugin_api::HidCollectionRole::EventPush
                })
                .map(|collection| collection.alias.clone())
                .collect();
            devices.push(ModelRow {
                name: m.device.clone(),
                vendor_id: usb.vid,
                product_id: usb.pid,
                connection: selected.connection,
                category: m.category,
                power_source: m.power_source,
                package_image_declared: m.device_image.is_some(),
                package_presets_declared: m.eq_presets.is_some(),
                connected_count: count,
                connection_epoch: epoch.map(ConnectionEpoch),
                hid_interface,
                hid_topology,
                plugin_id: m.plugin_id.clone(),
                short_name: m.short_name.clone(),
                inspect_capability: CapabilityId::DeviceFirmwareVersion,
                content_sha256: Some(package.content_sha256().to_owned()),
                declared_capabilities: m.descriptors().map(|d| d.id).collect(),
                custom_settings: m.settings.clone(),
                connected: count != 0,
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
                eq_sample_rate_hz: m.eq_sample_rate_hz,
                telemetry: ModelTelemetryInfo {
                    logical_device: Some(LogicalDeviceId::new(m.plugin_id.clone())),
                    subdevice_slot: None,
                    match_role: selected.role,
                    sub_device_probe: selected.sub_device_probe,
                    push_report_aliases,
                    wireless_online: None,
                },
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

    fn set_installed(&self, id: &str, install: bool) -> Result<(), PlatformError> {
        self.set_installed_version(id, install, None)
    }

    fn set_installed_version(
        &self,
        id: &str,
        install: bool,
        _expected: Option<&str>,
    ) -> Result<(), PlatformError> {
        if install {
            return Err(PlatformError::Worker(CapabilityError::UnsupportedOperation));
        }
        let registry = self.registry();
        if !rigpanel_plugin_api::valid_plugin_id(id)
            || (registry.find(id).is_none() && !external::has_grant_record(&self.grants, id))
        {
            return Err(PlatformError::UnknownPlugin);
        }
        let _host = controls::lock_external_grants(&self.grants, id, false)
            .map_err(PlatformError::Worker)?;
        let _worker = controls::lock_external_grants(&self.grants, id, true)
            .map_err(PlatformError::Worker)?;
        #[cfg(windows)]
        if let Some(supervisor) = &self.supervisor {
            supervisor.evict_plugin(id);
        }
        external::revoke(&self.grants, id)
    }
}

/// Refresh using only local PnP, static packages and consent records.
/// Synchronous Windows enumeration must run off the GPUI thread.
pub fn refresh() -> Result<Dashboard, PlatformError> {
    refresh_with(&PlatformContext::from_env()?)
}

/// Refresh with an explicit [`PlatformContext`].
pub fn refresh_with(ctx: &PlatformContext) -> Result<Dashboard, PlatformError> {
    let dashboard = Platform::with_context(ctx, Windows).refresh()?;
    ctx.evict_disconnected_devices(&dashboard);
    Ok(dashboard)
}

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub fn offline_fixture_dashboard() -> Result<Dashboard, PlatformError> {
    offline_fixture_dashboard_with(&PlatformContext::from_env()?)
}

#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub fn offline_fixture_dashboard_with(ctx: &PlatformContext) -> Result<Dashboard, PlatformError> {
    Platform::with_context(ctx, Windows).dashboard(Discovery {
        version: DISCOVERY_VERSION,
        models: Vec::new(),
        external: Vec::new(),
        connected_models: Vec::new(),
    })
}

pub fn set_installed(plugin_id: &str, installed: bool) -> Result<(), PlatformError> {
    set_installed_with(&PlatformContext::from_env()?, plugin_id, installed)
}

pub fn set_installed_with(
    ctx: &PlatformContext,
    plugin_id: &str,
    installed: bool,
) -> Result<(), PlatformError> {
    Platform::with_context(ctx, Windows).set_installed(plugin_id, installed)
}

/// Revoke external grants for a known installed or previously authorized package.
pub fn set_installed_version(
    plugin_id: &str,
    installed: bool,
    expected_sha256: Option<&str>,
) -> Result<(), PlatformError> {
    set_installed_version_with(
        &PlatformContext::from_env()?,
        plugin_id,
        installed,
        expected_sha256,
    )
}

/// Revoke external grants with an explicit [`PlatformContext`].
pub fn set_installed_version_with(
    ctx: &PlatformContext,
    plugin_id: &str,
    installed: bool,
    expected_sha256: Option<&str>,
) -> Result<(), PlatformError> {
    Platform::with_context(ctx, Windows).set_installed_version(
        plugin_id,
        installed,
        expected_sha256,
    )
}

#[cfg(test)]
mod tests;
