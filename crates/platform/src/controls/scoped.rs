//! Host-side scoped v1 control protocol over the supervised `RGP3` / `RGP2`
//! worker boundary. All Luau evaluation runs in standalone `rigpanel-worker.exe`.
use super::*;
use crate::direct_grants::{self, Generation};
pub use rigpanel_plugin_host::protocol::scoped_wire::{
    ApplyResult, Body, Command, Key, MAX_INSPECTION_TARGETS, Outcome, Stamp, VERSION,
    direct_read_keys, direct_write_scope, request_target, validate_typed_value, validate_value,
};
use rigpanel_plugin_package::loader::Package;

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const BATTERY: CapabilityId = CapabilityId::PowerBattery;

#[cfg(all(windows, feature = "test-fixtures"))]
fn test_worker_exe() -> &'static std::sync::RwLock<Option<PathBuf>> {
    static EXE: std::sync::OnceLock<std::sync::RwLock<Option<PathBuf>>> =
        std::sync::OnceLock::new();
    EXE.get_or_init(|| std::sync::RwLock::new(None))
}

#[cfg(all(windows, feature = "test-fixtures"))]
#[doc(hidden)]
pub fn set_test_worker_executable(executable: Option<PathBuf>) {
    if let Ok(mut slot) = test_worker_exe().write() {
        *slot = executable;
    }
}

#[cfg(all(windows, feature = "test-fixtures"))]
fn current_test_worker_exe() -> Option<PathBuf> {
    test_worker_exe().read().ok().and_then(|s| s.clone())
}

fn call_scoped_worker(
    ctx: Option<&PlatformContext>,
    root: &Path,
    package: &Package,
    usb: UsbId,
    body: &str,
    map_error: fn(HostError) -> CapabilityError,
) -> Result<String, CapabilityError> {
    #[cfg(all(windows, feature = "test-fixtures"))]
    if let Some(exe) = current_test_worker_exe() {
        let directory = lock_directory(root)?;
        let worker = host::DeviceWorkerKey::new(usb.vid, usb.pid, &directory);
        let target =
            host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
                .map_err(host_error)?;
        return worker
            .control_external_with_worker(&exe, target, body, TIMEOUT)
            .map_err(map_error);
    }
    #[cfg(windows)]
    let sup = ctx.map(|c| c.supervisor().as_ref());
    #[cfg(not(windows))]
    let sup = None;
    call_worker_with_supervisor(sup, root, package, usb, body, map_error)
}

fn wire_usb(manifest: &rigpanel_plugin_api::ExternalManifest, usb: UsbId) -> Option<(u16, u16)> {
    (manifest.schema_version >= 4 || manifest.usb_matches().count() > 1)
        .then_some((usb.vid, usb.pid))
}

fn resolve_cli_usb(package: &Package) -> Result<UsbId, CapabilityError> {
    crate::probe_unique_online_usb_match(package.manifest())?
        .map(ExternalMatch::usb)
        .ok_or(CapabilityError::TargetInvalid)
}

#[derive(Clone)]
pub(super) struct DirectBinding {
    pub(super) generation: Generation,
    settings: Vec<Key>,
}

impl DirectBinding {
    #[cfg(feature = "test-fixtures")]
    pub(super) fn fixture(capabilities: &[CapabilityId]) -> Self {
        Self {
            generation: Generation::default(),
            settings: capabilities.iter().copied().map(Key::Standard).collect(),
        }
    }
}

fn direct_host_error(error: HostError) -> CapabilityError {
    match error {
        HostError::BeforeDispatch(_)
        | HostError::CleanupPending
        | HostError::UnsupportedPlatform
        | HostError::RequestTooLarge => host_error(error),
        _ => CapabilityError::Unconfirmed,
    }
}

/// An IPC failure after dispatch cannot establish whether queries or settings
/// reached a DirectHid target, even for a nominal read.
fn exchange_scoped_with(
    keys: Vec<Key>,
    generation: Stamp,
    usb: Option<(u16, u16)>,
    command: Command,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let body = encode(&Body::with_usb(
        DirectTrust::DirectHid,
        keys.clone(),
        command,
        Some(generation),
        usb,
    ))?;
    let uncertain = CapabilityError::Unconfirmed;
    let text = call(&body)?;
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&text)
        .map_err(|_| uncertain)?
        .body();
    if reply.version != VERSION
        || reply.trust != DirectTrust::DirectHid
        || reply.generation != Some(generation)
        || reply.usb != usb
        || reply.keys != keys
    {
        return Err(uncertain);
    }
    reply.outcome
}

fn direct_details(
    root: &Path,
    package: &Package,
) -> Result<(Generation, plugin_management::PluginPermissions), CapabilityError> {
    direct_grants::current(root, package).map_err(|_| CapabilityError::GrantUnavailable)
}

fn direct_package<'a>(
    root: &Path,
    registry: &'a Registry,
    id: &str,
    sha: &str,
) -> Result<&'a Package, CapabilityError> {
    let target =
        host::ExternalTarget::new(id, sha).map_err(|_| CapabilityError::PermissionDenied)?;
    control_package(
        root,
        registry,
        target.plugin_id(),
        Some(target.expected_sha256()),
    )
}

/// Only authorized DirectHid packages may be read on the device page.
pub fn controls_for_settings(row: &ModelRow) -> Result<Controls, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    controls_for_settings_with(&ctx, row)
}

pub fn controls_for_settings_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<Controls, CapabilityError> {
    if row.content_sha256.is_none() || !row.direct_permissions.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    read_foreground_direct_with_registry(&root, &registry, row, |package, usb, body| {
        call_scoped_worker(Some(ctx), &root, package, usb, body, direct_host_error)
    })
}

fn resolve_foreground_direct_target<'a>(
    root: &Path,
    registry: &'a Registry,
    row: &ModelRow,
) -> Result<(&'a Package, UsbId, DiscoveryEvidence), CapabilityError> {
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| row.connected_count == 1 && epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let package = direct_package(
        root,
        registry,
        &row.plugin_id,
        row.content_sha256
            .as_deref()
            .ok_or(CapabilityError::PermissionDenied)?,
    )?;
    let target_usb = UsbId {
        vid: row.vendor_id,
        pid: row.product_id,
    };
    if package.manifest().find_usb_match(target_usb).is_none() {
        return Err(CapabilityError::TargetInvalid);
    }
    Ok((package, target_usb, epoch.0.clone()))
}

fn lock_authorized_direct_read(
    root: &Path,
    package: &Package,
    target_usb: UsbId,
    row: &ModelRow,
) -> Result<(std::fs::File, Option<std::fs::File>), CapabilityError> {
    let guard = lock(root, package, target_usb, false)?;
    external::recheck(root, package)?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read
        || row.direct_authorization != Some(DirectAuthorizationEpoch(generation))
    {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(guard)
}

fn read_foreground_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl Fn(&Package, UsbId, &str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    let (package, target_usb, epoch) = resolve_foreground_direct_target(root, registry, row)?;
    let _lock = lock_authorized_direct_read(root, package, target_usb, row)?;
    read_direct_with(root, package, target_usb, Some(epoch), None, |body| {
        call(package, target_usb, body)
    })
}

pub fn controls_direct(id: &str, sha256: &str) -> Result<Controls, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    controls_direct_with(&ctx, id, sha256)
}

pub fn controls_direct_with(
    ctx: &PlatformContext,
    id: &str,
    sha256: &str,
) -> Result<Controls, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(id);
    let package = direct_package(&root, &registry, id, sha256)?;
    let target_usb = resolve_cli_usb(package)?;
    let _lock = lock(&root, package, target_usb, false)?;
    external::recheck(&root, package)?;
    read_direct_with(&root, package, target_usb, None, None, |body| {
        call_scoped_worker(
            Some(ctx),
            &root,
            package,
            target_usb,
            body,
            direct_host_error,
        )
    })
}

fn active_dpi_stage_key(
    manifest: &rigpanel_plugin_api::ExternalManifest,
    controls: &Controls,
) -> Option<Key> {
    if manifest.schema_version < 4 {
        return None;
    }
    let index = controls.active_dpi_stage_index()?;
    let selector = PatchSelector::Stage { index };
    if manifest
        .validate_selector(CapabilityId::MouseDpiStage, Some(&selector), false)
        .is_err()
        || rigpanel_plugin_host::protocol::scoped_wire::standard_write_class(
            manifest,
            CapabilityId::MouseDpiStage,
        )
        .is_err()
    {
        return None;
    }
    Some(Key::Indexed {
        capability: CapabilityId::MouseDpiStage,
        selector,
    })
}

fn read_direct_with(
    root: &Path,
    package: &Package,
    usb: UsbId,
    epoch: Option<DiscoveryEvidence>,
    target: Option<[u64; 8]>,
    call: impl Fn(&str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    let mut controls = read_direct_batch_with(
        root,
        package,
        usb,
        direct_read_keys(package.manifest()),
        Command::ReadAll {
            epoch: epoch.clone(),
            target,
        },
        &call,
    )?;
    if let Some(stage_key) = active_dpi_stage_key(package.manifest(), &controls) {
        let bound_target = controls.binding.attachment.as_raw();
        let followup_target = epoch.as_ref().map(|_| bound_target);
        let followup = read_direct_batch_with(
            root,
            package,
            usb,
            vec![stage_key.clone()],
            Command::ReadAll {
                epoch,
                target: followup_target,
            },
            &call,
        )?;
        let same_generation = match (&controls.binding.direct, &followup.binding.direct) {
            (Some(a), Some(b)) => a.generation == b.generation,
            _ => false,
        };
        if followup.binding.attachment.as_raw() != bound_target || !same_generation {
            return Err(CapabilityError::Unconfirmed);
        }
        controls.indexed_readings.extend(followup.indexed_readings);
        controls.indexed_writable.extend(followup.indexed_writable);
        controls.binding.contexts.extend(followup.binding.contexts);
        if let Some(direct) = controls.binding.direct.as_mut()
            && !direct.settings.contains(&stage_key)
        {
            direct.settings.push(stage_key);
        }
    }
    Ok(controls)
}

pub fn read_indexed_settings_with(
    ctx: &PlatformContext,
    row: &ModelRow,
    keys: Vec<(CapabilityId, PatchSelector)>,
) -> Result<Controls, CapabilityError> {
    if row.content_sha256.is_none() || !row.direct_permissions.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    let (package, target_usb, epoch) = resolve_foreground_direct_target(&root, &registry, row)?;
    let mut wire_keys = Vec::with_capacity(keys.len());
    for (capability, selector) in keys {
        package
            .manifest()
            .validate_selector(capability, Some(&selector), false)?;
        wire_keys.push(Key::Indexed {
            capability,
            selector,
        });
    }
    let _lock = lock_authorized_direct_read(&root, package, target_usb, row)?;
    read_direct_batch_with(
        &root,
        package,
        target_usb,
        wire_keys,
        Command::ReadAll {
            epoch: Some(epoch),
            target: None,
        },
        |body| {
            call_scoped_worker(
                Some(ctx),
                &root,
                package,
                target_usb,
                body,
                direct_host_error,
            )
        },
    )
}

fn read_direct_batch_with(
    root: &Path,
    package: &Package,
    usb: UsbId,
    keys: Vec<Key>,
    command: Command,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Controls, CapabilityError> {
    let manifest = package.manifest();
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    if keys.is_empty() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let epoch = command.discovery_evidence().cloned();
    let target = request_target(&command);
    let Outcome::Settings(batch) = exchange_scoped_with(
        keys.clone(),
        Stamp::DirectHid(generation),
        wire_usb(manifest, usb),
        command,
        call,
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if batch.firmware.is_some()
        || batch.readings.len() != keys.len()
        || !batch
            .readings
            .iter()
            .zip(&keys)
            .all(|((received, _), expected)| received.matches(expected))
        || epoch.is_some_and(|epoch| !epoch.matches_hid_target(batch.target))
        || target.is_some_and(|expected| batch.target != expected)
    {
        return Err(CapabilityError::Unconfirmed);
    }
    let mut descriptors = Vec::new();
    let mut readings = Vec::new();
    let mut writable = Vec::new();
    let mut indexed_readings = Vec::new();
    let mut indexed_writable = Vec::new();
    let mut custom_descriptors = Vec::new();
    let mut custom_readings = Vec::new();
    let mut custom_writable = Vec::new();
    let mut contexts = Vec::new();
    for (expected_key, (_, reading)) in keys.iter().zip(batch.readings) {
        let key = expected_key.attach(manifest);
        let reply = match reading {
            Ok(reply) => reply,
            Err(error) if manifest.schema_version >= 3 && error.is_item_read_rejection() => {
                match key {
                    SettingKey::Standard(id) => {
                        descriptors.push(manifest.descriptor(id)?.into());
                        readings.push((id, Err(error)));
                    }
                    SettingKey::Indexed {
                        capability,
                        selector,
                    } => {
                        indexed_readings.push((capability, selector, Err(error)));
                    }
                    SettingKey::Custom(key) => {
                        custom_descriptors.push(manifest.custom_setting(&key)?.clone());
                        custom_readings.push((key, Err(error)));
                    }
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let value = validate_value(manifest, &key, &reply.value, Operation::Read)
            .map_err(|_| CapabilityError::Unconfirmed)?;
        if reply.writable
            && !direct_write_scope(manifest, &key).is_ok_and(|class| grants.settings.permits(class))
        {
            return Err(CapabilityError::Unconfirmed);
        }
        if let Some(context) = reply.context {
            contexts.push((key.clone(), context));
        }
        match value {
            SettingValue::Standard(value) => {
                let id = value.capability();
                descriptors.push(manifest.descriptor(id)?.into());
                if reply.writable {
                    writable.push(id);
                }
                readings.push((id, Ok(value)));
            }
            SettingValue::Indexed { selector, setting } => {
                let id = setting.capability();
                if reply.writable {
                    indexed_writable.push((id, selector.clone()));
                }
                indexed_readings.push((id, selector, Ok(setting)));
            }
            SettingValue::Custom { key, value } => {
                custom_descriptors.push(manifest.custom_setting(&key)?.clone());
                if reply.writable {
                    custom_writable.push(key.clone());
                }
                custom_readings.push((key, Ok(value)));
            }
        }
    }
    Ok(Controls {
        binding: SessionBinding {
            plugin_id: manifest.plugin_id.clone(),
            content_sha256: Some(package.content_sha256().into()),
            usb,
            attachment: AttachmentProof::from_raw(batch.target),
            contexts,
            direct: Some(DirectBinding {
                generation,
                settings: keys,
            }),
            active: Arc::new(AtomicBool::new(true)),
        },
        readings,
        indexed_readings,
        firmware: None,
        direct_permissions: grants.settings,
        descriptors,
        writable,
        indexed_writable,
        custom_descriptors,
        custom_readings,
        custom_writable,
        eq_sample_rate_hz: manifest.eq_sample_rate_hz,
    })
}

pub(super) fn read_battery_direct(row: &ModelRow) -> Result<BatteryReading, CapabilityError> {
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), &row.plugin_id);
    read_battery_direct_with_registry(&root, &registry, row, |package, usb, body| {
        call_scoped_worker(None, &root, package, usb, body, direct_host_error)
    })
}

pub(super) fn read_battery_direct_for(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<BatteryReading, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    read_battery_direct_with_registry(&root, &registry, row, |package, usb, body| {
        call_scoped_worker(Some(ctx), &root, package, usb, body, direct_host_error)
    })
}

fn read_battery_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl FnOnce(&Package, UsbId, &str) -> Result<String, CapabilityError>,
) -> Result<BatteryReading, CapabilityError> {
    if !row.direct_battery_available() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    if !row.direct_battery_authorized() {
        return Err(CapabilityError::PermissionDenied);
    }
    let expected_authorization = row
        .direct_authorization
        .ok_or(CapabilityError::PermissionDenied)?;
    if !row.connected || row.connected_count == 0 {
        return Err(CapabilityError::TargetInvalid);
    }
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let topology = row
        .hid_topology
        .as_ref()
        .filter(|topology| !topology.0.is_empty() && topology.0.len() <= MAX_INSPECTION_TARGETS)
        .ok_or(CapabilityError::TargetInvalid)?;
    if topology
        .0
        .iter()
        .any(|&target| !epoch.0.matches_hid_target(target))
    {
        return Err(CapabilityError::TargetInvalid);
    }
    let sha = row
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::PermissionDenied)?;
    let package = direct_package(root, registry, &row.plugin_id, sha)?;
    let target_usb = UsbId {
        vid: row.vendor_id,
        pid: row.product_id,
    };
    if package.manifest().find_usb_match(target_usb).is_none() {
        return Err(CapabilityError::TargetInvalid);
    }
    if !direct_grants::support(package)
        .operations
        .background_battery
    {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let _lock = lock(root, package, target_usb, false)?;
    external::recheck(root, package)?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read
        || !grants.background_battery
        || expected_authorization != DirectAuthorizationEpoch(generation)
    {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Battery(sample) = exchange_scoped_with(
        vec![Key::Standard(BATTERY)],
        Stamp::DirectHid(generation),
        wire_usb(package.manifest(), target_usb),
        Command::ReadBattery {
            epoch: epoch.0.clone(),
            expected_targets: topology.0.clone(),
        },
        |body| call(package, target_usb, body),
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if !epoch.0.matches_hid_target(sample.target) || !topology.contains_target(sample.target) {
        return Err(CapabilityError::Unconfirmed);
    }
    external::recheck(root, package)?;
    let (after_generation, after_grants) = direct_details(root, package)?;
    if after_generation != generation
        || !after_grants.settings.read
        || !after_grants.background_battery
    {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(sample.reading)
}

pub fn inspect_direct(id: &str, sha256: &str) -> Result<Inspection, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    inspect_direct_with_context(&ctx, id, sha256)
}

pub fn inspect_direct_with_context(
    ctx: &PlatformContext,
    id: &str,
    sha256: &str,
) -> Result<Inspection, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(id);
    let package = direct_package(&root, &registry, id, sha256)?;
    let target_usb = resolve_cli_usb(package)?;
    inspect_direct_rechecked(
        &root,
        package,
        target_usb,
        || external::recheck(&root, package),
        |body| {
            call_scoped_worker(
                Some(ctx),
                &root,
                package,
                target_usb,
                body,
                direct_host_error,
            )
        },
    )
}

/// A device-page inspection whose reply is tied to the requesting model's
/// fixed inspection authorization and its current, uniquely connected target.
pub fn inspect_direct_for_model(row: &ModelRow) -> Result<Inspection, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    inspect_direct_for_model_with(&ctx, row)
}

pub fn inspect_direct_for_model_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<Inspection, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
    inspect_foreground_direct_with_registry(&root, &registry, row, |package, usb, body| {
        call_scoped_worker(Some(ctx), &root, package, usb, body, direct_host_error)
    })
}

fn inspect_foreground_direct_with_registry(
    root: &Path,
    registry: &Registry,
    row: &ModelRow,
    call: impl FnOnce(&Package, UsbId, &str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    if !row.direct_permissions.inspect {
        return Err(CapabilityError::PermissionDenied);
    }
    if row.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| row.connected_count == 1 && epoch.0.valid_for(1))
        .ok_or(CapabilityError::TargetInvalid)?;
    let topology = row
        .hid_topology
        .as_ref()
        .filter(|topology| !topology.0.is_empty() && topology.0.len() <= MAX_INSPECTION_TARGETS)
        .ok_or(CapabilityError::TargetInvalid)?;
    let sha = row
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::PermissionDenied)?;
    let package = direct_package(root, registry, &row.plugin_id, sha)?;
    let target_usb = UsbId {
        vid: row.vendor_id,
        pid: row.product_id,
    };
    if package.manifest().find_usb_match(target_usb).is_none() {
        return Err(CapabilityError::TargetInvalid);
    }
    let _lock = lock(root, package, target_usb, false)?;
    external::recheck(root, package)?;
    let authorization = direct_grants::authorization(root, package)
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    if !authorization.permissions.inspect
        || row.direct_inspect_authorization.is_none()
        || row.direct_inspect_authorization != authorization.inspect_epoch()
    {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Inspected { inspection, target } = exchange_scoped_with(
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(authorization.generation),
        wire_usb(package.manifest(), target_usb),
        Command::InspectForModel {
            epoch: epoch.0.clone(),
            expected_targets: topology.0.clone(),
        },
        |body| call(package, target_usb, body),
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if !epoch.0.matches_hid_target(target) || !topology.contains_target(target) {
        return Err(CapabilityError::Unconfirmed);
    }
    validate_inspection(package, &inspection).map_err(|_| CapabilityError::Unconfirmed)?;
    Ok(inspection)
}

fn inspect_direct_rechecked(
    root: &Path,
    package: &Package,
    usb: UsbId,
    recheck: impl FnOnce() -> Result<(), CapabilityError>,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<Inspection, CapabilityError> {
    let _lock = lock(root, package, usb, false)?;
    recheck()?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.inspect {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Inspection(inspection) = exchange_scoped_with(
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(generation),
        wire_usb(package.manifest(), usb),
        Command::Inspect,
        call,
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    validate_inspection(package, &inspection).map_err(|_| CapabilityError::Unconfirmed)?;
    Ok(inspection)
}

fn validate_inspection(package: &Package, inspection: &Inspection) -> Result<(), CapabilityError> {
    if inspection.total != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    inspection.validate(package.manifest(), FIRMWARE)
}

pub(super) fn apply(
    ctx: Option<&PlatformContext>,
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    apply_direct_single_tx(
        ctx,
        root,
        package,
        binding,
        SettingValue::Standard(expected),
        SettingValue::Standard(desired),
    )
}

pub fn apply_custom_setting(
    binding: &SessionBinding,
    key: &CustomSettingKey,
    expected: &CustomValue,
    desired: CustomValue,
) -> Result<ApplyResult, CapabilityError> {
    let ctx = PlatformContext::from_env().map_err(|_| CapabilityError::GrantUnavailable)?;
    apply_custom_setting_with(&ctx, binding, key, expected, desired)
}

pub fn apply_custom_setting_with(
    ctx: &PlatformContext,
    binding: &SessionBinding,
    key: &CustomSettingKey,
    expected: &CustomValue,
    desired: CustomValue,
) -> Result<ApplyResult, CapabilityError> {
    if key.plugin_id != binding.plugin_id {
        return Err(CapabilityError::PermissionDenied);
    }
    binding.check_active()?;
    let sha = binding
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::UnsupportedCapability)?;
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&binding.plugin_id);
    let package =
        direct_package(&root, &registry, &binding.plugin_id, sha).inspect_err(|error| {
            if *error == CapabilityError::PermissionDenied {
                binding.invalidate();
            }
        })?;
    apply_direct_single_tx(
        Some(ctx),
        &root,
        package,
        binding,
        SettingValue::Custom {
            key: key.clone(),
            value: expected.clone(),
        },
        SettingValue::Custom {
            key: key.clone(),
            value: desired,
        },
    )
}

pub fn apply_indexed_setting_with(
    ctx: &PlatformContext,
    binding: &SessionBinding,
    selector: PatchSelector,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    binding.check_active()?;
    let sha = binding
        .content_sha256
        .as_deref()
        .ok_or(CapabilityError::UnsupportedCapability)?;
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(&binding.plugin_id);
    let package =
        direct_package(&root, &registry, &binding.plugin_id, sha).inspect_err(|error| {
            if *error == CapabilityError::PermissionDenied {
                binding.invalidate();
            }
        })?;
    apply_direct_single_tx(
        Some(ctx),
        &root,
        package,
        binding,
        SettingValue::Indexed {
            selector: selector.clone(),
            setting: expected,
        },
        SettingValue::Indexed {
            selector,
            setting: desired,
        },
    )
}

/// Production single-transaction `CompareAndCommit` over persistent `RGP3`.
fn wire_key(key: &SettingKey) -> Key {
    match key {
        SettingKey::Standard(id) => Key::Standard(*id),
        SettingKey::Indexed {
            capability,
            selector,
        } => Key::Indexed {
            capability: *capability,
            selector: selector.clone(),
        },
        SettingKey::Custom(key) => Key::Custom(key.id.clone()),
    }
}

fn check_direct_write_binding(
    manifest: &rigpanel_plugin_api::ExternalManifest,
    binding: &SessionBinding,
    generation: Generation,
    grants: ControlPermissions,
    key: &SettingKey,
    wire_key: &Key,
) -> Result<(), CapabilityError> {
    let allowed = binding.direct.as_ref().is_some_and(|d| {
        d.generation == generation
            && (matches!(key, SettingKey::Indexed { .. }) || d.settings.contains(wire_key))
    });
    if !allowed {
        return Err(CapabilityError::PermissionDenied);
    }
    let class = direct_write_scope(manifest, key)?;
    if !grants.permits(class) {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

fn apply_direct_single_tx(
    ctx: Option<&PlatformContext>,
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
) -> Result<ApplyResult, CapabilityError> {
    apply_direct_single_tx_with(root, package, binding, expected, desired, |body| {
        call_scoped_worker(ctx, root, package, binding.usb, body, direct_host_error)
    })
}

fn apply_direct_single_tx_with(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
    call: impl FnOnce(&str) -> Result<String, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let manifest = package.manifest();
    let key = desired.key();
    let wire_key = wire_key(&key);
    if expected.key() != key {
        return Err(CapabilityError::InvalidResponse);
    }
    let result = (|| {
        let _lock = lock(root, package, binding.usb, false)?;
        binding.check_active()?;
        external::recheck(root, package)?;
        let (generation, grants) = direct_details(root, package)?;
        check_direct_write_binding(
            manifest,
            binding,
            generation,
            grants.settings,
            &key,
            &wire_key,
        )?;
        validate_typed_value(manifest, &expected, Operation::Read)?;
        validate_typed_value(manifest, &desired, Operation::Write)?;
        let context = binding.setting_context(&key);
        let Outcome::Committed(result) = exchange_scoped_with(
            vec![wire_key.clone()],
            Stamp::DirectHid(generation),
            wire_usb(manifest, binding.usb),
            Command::CompareAndCommit {
                target: binding.attachment.as_raw(),
                expected: expected.into(),
                desired: desired.into(),
                context,
            },
            call,
        )?
        else {
            return Err(CapabilityError::Unconfirmed);
        };
        Ok(result)
    })();
    invalidate_direct_binding(binding, &key, &result);
    match result {
        Err(CapabilityError::Unconfirmed) => Ok(ApplyResult::Unconfirmed),
        other => other,
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
fn apply_direct_rechecked(
    root: &Path,
    package: &Package,
    binding: &SessionBinding,
    expected: SettingValue,
    desired: SettingValue,
    recheck: impl FnOnce() -> Result<(), CapabilityError>,
    call: impl Fn(&str) -> Result<String, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let manifest = package.manifest();
    let key = desired.key();
    let wire_key = wire_key(&key);
    if expected.key() != key {
        return Err(CapabilityError::InvalidResponse);
    }
    let result = (|| {
        let _lock = lock(root, package, binding.usb, false)?;
        binding.check_active()?;
        recheck()?;
        let (generation, grants) = direct_details(root, package)?;
        check_direct_write_binding(
            manifest,
            binding,
            generation,
            grants.settings,
            &key,
            &wire_key,
        )?;
        validate_typed_value(manifest, &expected, Operation::Read)?;
        validate_typed_value(manifest, &desired, Operation::Write)?;
        exchange_apply(binding, package, expected, desired, |command| {
            exchange_scoped_with(
                vec![wire_key.clone()],
                Stamp::DirectHid(generation),
                wire_usb(manifest, binding.usb),
                command,
                &call,
            )
        })
    })();
    invalidate_direct_binding(binding, &key, &result);
    match result {
        Err(CapabilityError::Unconfirmed) => Ok(ApplyResult::Unconfirmed),
        other => other,
    }
}

fn invalidate_direct_binding(
    binding: &SessionBinding,
    key: &SettingKey,
    result: &Result<ApplyResult, CapabilityError>,
) {
    if matches!(
        result,
        Err(CapabilityError::Unconfirmed
            | CapabilityError::CleanupPending
            | CapabilityError::TargetInvalid
            | CapabilityError::TargetAmbiguous
            | CapabilityError::PermissionDenied
            | CapabilityError::GrantUnavailable)
            | Ok(ApplyResult::Unconfirmed)
    ) || (matches!(key, SettingKey::Custom(_))
        && *result == Err(CapabilityError::ExternalChange))
    {
        binding.invalidate();
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
fn exchange_apply(
    binding: &SessionBinding,
    package: &Package,
    expected: SettingValue,
    desired: SettingValue,
    exchange: impl Fn(Command) -> Result<Outcome, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let key = desired.key();
    let target = binding.attachment.as_raw();
    let Outcome::Snapshot(fresh) = exchange(Command::Snapshot { target })? else {
        return Err(CapabilityError::Unconfirmed);
    };
    let value = validate_value(package.manifest(), &key, &fresh.value, Operation::Read)
        .map_err(|_| CapabilityError::Unconfirmed)?;
    let rule = package.manifest().readback_rule(&key);
    if fresh.context != binding.setting_context(&key)
        || !rigpanel_plugin_api::readback_matches(rule, &expected, &value)
    {
        return Err(CapabilityError::ExternalChange);
    }
    if !fresh.writable {
        return Err(CapabilityError::UnsafeWrite);
    }
    if rigpanel_plugin_api::readback_matches(rule, &desired, &value) {
        return Ok(ApplyResult::AlreadySet);
    }
    let Outcome::Committed(result) = exchange(Command::Commit {
        target,
        before: fresh.value,
        desired: desired.into(),
        context: fresh.context,
    })?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    Ok(result)
}

/// Independent per-`LogicalDeviceId` grant state for a 1-to-N receiver sub-device.
#[derive(Clone, Eq, PartialEq)]
pub struct SubDeviceGrantState {
    pub identity: GrantIdentity,
    pub authorization: DirectAuthorizationEpoch,
    pub permissions: plugin_management::PluginPermissions,
}

impl std::fmt::Debug for SubDeviceGrantState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubDeviceGrantState")
            .field("identity", &self.identity)
            .field("permissions", &self.permissions)
            .finish_non_exhaustive()
    }
}

pub fn sub_device_grant_state_with(
    ctx: &PlatformContext,
    package_id: &str,
    content_sha256: &str,
    logical_device: &LogicalDeviceId,
) -> Result<SubDeviceGrantState, CapabilityError> {
    let root = ctx.data_dir().grants();
    let registry = ctx.plugin_cache().for_id_verified(package_id);
    let package = direct_package(&root, &registry, package_id, content_sha256)?;
    let _lock = lock_external_grants(&root, package_id, false)?;
    let auth = direct_grants::authorization_for_sub(&root, package, logical_device)
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    Ok(SubDeviceGrantState {
        identity: GrantIdentity::for_logical_device(
            package.manifest().plugin_id.clone(),
            package.content_sha256(),
            package.manifest().grant_version,
            logical_device.clone(),
        ),
        authorization: DirectAuthorizationEpoch(auth.generation),
        permissions: auth.permissions,
    })
}

pub fn save_sub_device_grant_with(
    ctx: &PlatformContext,
    package_id: &str,
    content_sha256: &str,
    logical_device: &LogicalDeviceId,
    previous: DirectAuthorizationEpoch,
    permissions: plugin_management::PluginPermissions,
) -> Result<GrantIdentity, CapabilityError> {
    let root = ctx.data_dir().grants();
    let _dir = lock_plugin_management(&root)?;
    let _id = lock_external_grants(&root, package_id, false)?;
    let _worker = lock_external_grants(&root, package_id, true)?;
    let registry = ctx.plugin_cache().for_id_verified(package_id);
    let package = direct_package(&root, &registry, package_id, content_sha256)?;
    external::recheck(&root, package)?;
    direct_grants::save_for_sub(&root, package, logical_device, previous.0, permissions)
        .map_err(|_| CapabilityError::GrantUnavailable)
}

pub fn revoke_sub_device_grant_with(
    ctx: &PlatformContext,
    package_id: &str,
    content_sha256: &str,
    logical_device: &LogicalDeviceId,
) -> Result<(), CapabilityError> {
    let root = ctx.data_dir().grants();
    let _dir = lock_plugin_management(&root)?;
    let _id = lock_external_grants(&root, package_id, false)?;
    let _worker = lock_external_grants(&root, package_id, true)?;
    let registry = ctx.plugin_cache().for_id_verified(package_id);
    let package = direct_package(&root, &registry, package_id, content_sha256)?;
    direct_grants::revoke_for_sub(&root, package, logical_device)
        .map_err(|_| CapabilityError::GrantUnavailable)
}

/// Subscribe the persistent `RGP3` worker's Interrupt-IN pump to `alias`
/// (zero polling; pushed frames arrive via `ctx.subscribe_peripheral_push()`).
pub fn subscribe_reports_with(
    ctx: &PlatformContext,
    row: &ModelRow,
    alias: &str,
) -> Result<(), CapabilityError> {
    #[cfg(not(windows))]
    {
        let _ = (ctx, row, alias);
        Err(CapabilityError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        if row.content_sha256.is_none() || !row.direct_permissions.settings.read {
            return Err(CapabilityError::PermissionDenied);
        }
        let root = ctx.data_dir().grants();
        let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
        let (package, target_usb, epoch) = resolve_foreground_direct_target(&root, &registry, row)?;
        let topology = row
            .hid_topology
            .as_ref()
            .filter(|topology| !topology.0.is_empty() && topology.0.len() <= MAX_INSPECTION_TARGETS)
            .ok_or(CapabilityError::TargetInvalid)?;
        if topology
            .0
            .iter()
            .any(|&target| !epoch.matches_hid_target(target))
        {
            return Err(CapabilityError::TargetInvalid);
        }
        let manifest = package.manifest();
        if manifest.schema_version < 4 || manifest.hid_collection(alias).is_none() {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let _lock = lock_authorized_direct_read(&root, package, target_usb, row)?;
        let (generation, grants) = direct_details(&root, package)?;
        if !grants.settings.read {
            return Err(CapabilityError::PermissionDenied);
        }
        let req = host::rgp3::SubscribeReportsRequest {
            alias: alias.to_owned(),
            usb: (target_usb.vid, target_usb.pid),
            generation,
            target: None,
            subdevice_slot: 0,
        };
        let body = serde_json::to_string(&req).map_err(|_| CapabilityError::InvalidResponse)?;
        let pool_key = WorkerPoolKey::new(
            manifest.plugin_id.clone(),
            package.content_sha256(),
            PhysicalDeviceKey::from_usb(target_usb),
        );
        let locks_dir = lock_directory(&root)?;
        ctx.supervisor()
            .subscribe_reports_rgp3(pool_key, &locks_dir, &body, TIMEOUT)
            .map_err(direct_host_error)?;
        Ok(())
    }
}

/// Stop and join the persistent `RGP3` worker's Interrupt-IN pump for `alias`.
pub fn unsubscribe_reports_with(
    ctx: &PlatformContext,
    row: &ModelRow,
    alias: &str,
) -> Result<(), CapabilityError> {
    #[cfg(not(windows))]
    {
        let _ = (ctx, row, alias);
        Err(CapabilityError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        let sha = row
            .content_sha256
            .as_deref()
            .ok_or(CapabilityError::PermissionDenied)?;
        let Some(active_device) = ctx
            .supervisor()
            .active_worker_device_for(&row.plugin_id, sha)
        else {
            // Fast path: no live persistent worker for this plugin/digest; never spawn one.
            return Ok(());
        };
        let root = ctx.data_dir().grants();
        let req = host::rgp3::UnsubscribeReportsRequest {
            alias: alias.to_owned(),
        };
        let body = serde_json::to_string(&req).map_err(|_| CapabilityError::InvalidResponse)?;
        let pool_key = WorkerPoolKey::new(row.plugin_id.clone(), sha, active_device);
        let locks_dir = lock_directory(&root)?;
        ctx.supervisor()
            .unsubscribe_reports_rgp3(pool_key, &locks_dir, &body, TIMEOUT)
            .map_err(direct_host_error)?;
        Ok(())
    }
}

/// Invoke read-only `sub_device_probe` on a `MatchRole::Receiver` match with
/// `sub_device_probe = true`, returning validated [`SubDeviceDescriptor`] entries.
pub fn probe_sub_devices_with(
    ctx: &PlatformContext,
    row: &ModelRow,
) -> Result<Vec<SubDeviceDescriptor>, CapabilityError> {
    #[cfg(not(windows))]
    {
        let _ = (ctx, row);
        Err(CapabilityError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        if row.content_sha256.is_none() || !row.direct_permissions.settings.read {
            return Err(CapabilityError::PermissionDenied);
        }
        let root = ctx.data_dir().grants();
        let registry = ctx.plugin_cache().for_id_verified(&row.plugin_id);
        let (package, target_usb, _) = resolve_foreground_direct_target(&root, &registry, row)?;
        let manifest = package.manifest();
        let Some(matched) = manifest.find_usb_match(target_usb) else {
            return Err(CapabilityError::TargetInvalid);
        };
        if manifest.schema_version < 4 || !matched.sub_device_probe {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let _lock = lock_authorized_direct_read(&root, package, target_usb, row)?;
        let (generation, grants) = direct_details(&root, package)?;
        if !grants.settings.read {
            return Err(CapabilityError::PermissionDenied);
        }
        let req = host::rgp3::ProbeSubDevicesRequest {
            usb: (target_usb.vid, target_usb.pid),
            generation,
            target: None,
        };
        let body = serde_json::to_string(&req).map_err(|_| CapabilityError::InvalidResponse)?;
        let pool_key = WorkerPoolKey::new(
            manifest.plugin_id.clone(),
            package.content_sha256(),
            PhysicalDeviceKey::from_usb(target_usb),
        );
        let locks_dir = lock_directory(&root)?;
        let reply = ctx
            .supervisor()
            .probe_sub_devices_rgp3(pool_key, &locks_dir, &body, TIMEOUT)
            .map_err(direct_host_error)?;
        let decoded: host::rgp3::ProbeSubDevicesResponse =
            serde_json::from_str(&reply).map_err(|_| CapabilityError::Unconfirmed)?;
        if decoded.usb != (target_usb.vid, target_usb.pid) {
            return Err(CapabilityError::Unconfirmed);
        }
        rigpanel_plugin_api::validate_sub_device_list(&decoded.sub_devices, &manifest.plugin_id)
            .map_err(|_| CapabilityError::Unconfirmed)?;
        Ok(decoded.sub_devices)
    }
}

#[cfg(all(windows, feature = "test-fixtures"))]
mod worker_fixture;
#[cfg(all(windows, feature = "test-fixtures"))]
pub use worker_fixture::PureAuralCandidateFixture;

#[cfg(test)]
mod expansion_tests;
#[cfg(test)]
mod tests;
