//! Worker-side scoped v1 execution engine with cached Luau bytecode and
//! strict per-transaction VM reset.

use rigpanel_devices::DirectHidTarget;
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, DEVICE_BUDGET, DeviceControl, Inspection, Operation, SettingKey,
    SettingValue, UsbId, readback_matches,
};
use rigpanel_plugin_host::{
    ExternalTarget,
    protocol::{
        BatteryReadback, ControlPermissions, DirectTrust, grant_reader,
        scoped_wire::{
            ApplyResult, BatchKey, Body, Command, Key, MAX_INSPECTION_TARGETS, Outcome, Scoped,
            ScopedBatch, ScopedReadback, Stamp, VERSION, direct_read_keys, direct_write_scope,
            request_target, validate_typed_value, validate_value,
        },
    },
};
use rigpanel_plugin_luau::{
    BytecodeCache, HidTransport, LuauControl, ScopedDirectHidTransport, direct_hid_error,
};
use rigpanel_plugin_package::loader::{self, Package};
use serde::{Serialize, de::DeserializeOwned};
use std::{path::Path, time::Instant};

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const BATTERY: CapabilityId = CapabilityId::PowerBattery;

fn encode<T: Serialize>(value: &T) -> Result<String, CapabilityError> {
    serde_json::to_string(value).map_err(|_| CapabilityError::InvalidResponse)
}

fn decode<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, CapabilityError> {
    let body = serde_json::from_str(text).map_err(|_| CapabilityError::InvalidResponse)?;
    if encode(&body)? != text {
        return Err(CapabilityError::InvalidResponse);
    }
    Ok(body)
}

pub(crate) fn reject_inspect_wire() -> Result<String, String> {
    encode(&Err::<(), _>(CapabilityError::UnsupportedOperation)).map_err(|_| String::new())
}

pub(crate) fn worker_external(
    grants_root: &Path,
    plugins_dir: &Path,
    target: ExternalTarget<'_>,
    text: &str,
    bytecode_cache: &mut BytecodeCache,
) -> Result<String, CapabilityError> {
    if !text.starts_with("{\"scoped\"") {
        return encode(&Err::<(), _>(CapabilityError::UnsupportedOperation));
    }
    worker_using_usb(
        grants_root,
        plugins_dir,
        target,
        text,
        bytecode_cache,
        |package, usb, bytecode, binding, deadline| {
            let m = package.manifest();
            if m.schema_version >= 4 && !m.hid_collections.is_empty() {
                let control = m
                    .hid_collections
                    .iter()
                    .find(|c| c.role == rigpanel_plugin_api::HidCollectionRole::Control)
                    .ok_or(CapabilityError::InvalidDescriptor)?;
                let aux: Vec<_> = m
                    .hid_collections
                    .iter()
                    .filter(|c| c.role == rigpanel_plugin_api::HidCollectionRole::Auxiliary)
                    .collect();
                if aux.is_empty() {
                    let matcher = control.to_hid_collection_matcher();
                    let session =
                        rigpanel_devices::open_direct_hid_matcher(usb, &matcher, binding, deadline)
                            .map_err(direct_hid_error)?;
                    LuauControl::new_with_bytecode(
                        package,
                        bytecode,
                        ScopedDirectHidTransport::new(session, m.hid, deadline),
                        deadline,
                    )
                } else {
                    let mut matchers =
                        vec![(control.alias.clone(), control.to_hid_collection_matcher())];
                    for col in &aux {
                        matchers.push((col.alias.clone(), col.to_hid_collection_matcher()));
                    }
                    let mut set =
                        rigpanel_devices::open_direct_hid_set(usb, &matchers, binding, deadline)
                            .map_err(direct_hid_error)?;
                    let control_session = set
                        .take_session(&control.alias)
                        .ok_or(CapabilityError::TargetInvalid)?;
                    let mut extras = Vec::with_capacity(aux.len());
                    for col in aux {
                        let extra = set
                            .take_session(&col.alias)
                            .ok_or(CapabilityError::TargetInvalid)?;
                        extras.push((col.alias.clone(), extra, col.to_hid_collection_matcher()));
                    }
                    let transport = ScopedDirectHidTransport::with_collections(
                        control_session,
                        control.to_hid_collection_matcher(),
                        extras,
                        deadline,
                    )?;
                    LuauControl::new_with_bytecode(package, bytecode, transport, deadline)
                }
            } else {
                let session =
                    rigpanel_devices::open_direct_hid(usb, m.hid.into(), binding, deadline)
                        .map_err(direct_hid_error)?;
                LuauControl::new_with_bytecode(
                    package,
                    bytecode,
                    ScopedDirectHidTransport::new(session, m.hid, deadline),
                    deadline,
                )
            }
        },
    )
}

fn scan_and_verify<'a>(
    packages: &'a [Package],
    target: ExternalTarget<'_>,
) -> Result<&'a Package, CapabilityError> {
    let matching: Vec<&Package> = packages
        .iter()
        .filter(|pkg| pkg.manifest().plugin_id == target.plugin_id())
        .collect();
    let [package] = matching.as_slice() else {
        return Err(CapabilityError::PermissionDenied);
    };
    if package.content_sha256() != target.expected_sha256() {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(*package)
}

fn resolve_target_usb(
    manifest: &rigpanel_plugin_api::ExternalManifest,
    requested: Option<(u16, u16)>,
) -> Result<UsbId, CapabilityError> {
    if let Some((vid, pid)) = requested {
        let usb = UsbId { vid, pid };
        manifest
            .find_usb_match(usb)
            .map(|item| item.usb())
            .ok_or(CapabilityError::TargetInvalid)
    } else {
        let mut iter = manifest.usb_matches();
        let Some(first) = iter.next() else {
            return Err(CapabilityError::TargetInvalid);
        };
        if iter.next().is_some() {
            return Err(CapabilityError::TargetAmbiguous);
        }
        Ok(first.usb())
    }
}

#[allow(dead_code)]
pub(crate) fn worker_using<T: HidTransport>(
    grants_root: &Path,
    plugins_dir: &Path,
    target: ExternalTarget<'_>,
    text: &str,
    bytecode_cache: &mut BytecodeCache,
    open: impl FnOnce(
        &Package,
        &[u8],
        DirectHidTarget<'_>,
        Instant,
    ) -> Result<LuauControl<T>, CapabilityError>,
) -> Result<String, CapabilityError> {
    worker_using_usb(
        grants_root,
        plugins_dir,
        target,
        text,
        bytecode_cache,
        |package, _usb, bytecode, target_spec, deadline| {
            open(package, bytecode, target_spec, deadline)
        },
    )
}

pub(crate) fn worker_using_usb<T: HidTransport>(
    grants_root: &Path,
    plugins_dir: &Path,
    target: ExternalTarget<'_>,
    text: &str,
    bytecode_cache: &mut BytecodeCache,
    open: impl FnOnce(
        &Package,
        UsbId,
        &[u8],
        DirectHidTarget<'_>,
        Instant,
    ) -> Result<LuauControl<T>, CapabilityError>,
) -> Result<String, CapabilityError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let Ok(body) = decode::<Body<Command>>(text).map(Body::body) else {
        return encode(&Body::new(
            DirectTrust::DirectHid,
            Vec::new(),
            Err::<Outcome, _>(CapabilityError::UnsupportedOperation),
            None,
        ));
    };
    let reply = (|| {
        if body.version != VERSION {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let scan = loader::scan_control_plane(plugins_dir)
            .map_err(|_| CapabilityError::PermissionDenied)?;
        let package = scan_and_verify(&scan.packages, target)?;
        let target_usb = resolve_target_usb(package.manifest(), body.usb)?;
        let _locks = grant_reader::lock_worker_device(
            grants_root,
            &package.manifest().plugin_id,
            target_usb,
        )?;
        let guard = || {
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            let live = loader::scan_control_plane(plugins_dir)
                .map_err(|_| CapabilityError::PermissionDenied)?;
            let current = scan_and_verify(&live.packages, target)?;
            if current.path() != package.path() {
                return Err(CapabilityError::PermissionDenied);
            }
            authorize_command(grants_root, current, &body)?;
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            Ok(())
        };
        guard()?;
        let bytecode = bytecode_cache.get_or_compile(package.code_sha256(), package.source())?;
        let target_spec = match &body.outcome {
            Command::InspectForModel {
                expected_targets, ..
            }
            | Command::ReadBattery {
                expected_targets, ..
            } => DirectHidTarget::Topology(expected_targets),
            command => {
                request_target(command).map_or(DirectHidTarget::Discover, DirectHidTarget::Bound)
            }
        };
        let mut device = open(package, target_usb, &bytecode, target_spec, deadline)?;
        guard()?;
        prove_request_target(&body.outcome, &device)?;
        let (_, grants) = grant_reader::current_direct(
            grants_root,
            package.manifest(),
            package.content_sha256(),
        )?;
        run_direct(package, &mut device, &body, grants.settings, &guard)
    })();
    encode(&Body::Scoped(Scoped {
        version: body.version,
        trust: body.trust,
        keys: body.keys,
        generation: body.generation,
        usb: body.usb,
        outcome: reply,
    }))
}

fn authorize_command(
    grants_root: &Path,
    package: &Package,
    body: &Scoped<Command>,
) -> Result<(), CapabilityError> {
    let manifest = package.manifest();
    let (generation, grants) =
        grant_reader::current_direct(grants_root, manifest, package.content_sha256())?;
    if body.generation != Some(Stamp::DirectHid(generation)) {
        return Err(CapabilityError::PermissionDenied);
    }
    let available = rigpanel_plugin_host::protocol::scoped_wire::canonical_permissions(manifest);
    match &body.outcome {
        Command::Inspect | Command::InspectForModel { .. } => {
            if !grants.inspect {
                return Err(CapabilityError::PermissionDenied);
            }
            if let Command::InspectForModel {
                epoch,
                expected_targets,
            } = &body.outcome
                && (!epoch.valid_for(1)
                    || expected_targets.is_empty()
                    || expected_targets.len() > MAX_INSPECTION_TARGETS
                    || expected_targets
                        .iter()
                        .any(|&target| !epoch.matches_hid_target(target)))
            {
                return Err(CapabilityError::TargetInvalid);
            }
            if !available.inspect || body.keys.as_slice() != [Key::Standard(FIRMWARE)] {
                return Err(CapabilityError::UnsupportedCapability);
            }
        }
        command @ Command::ReadAll { .. } => {
            if !grants.settings.read {
                return Err(CapabilityError::PermissionDenied);
            }
            if manifest.schema_version < 4 {
                let expected = direct_read_keys(manifest);
                if expected.is_empty() || body.keys != expected {
                    return Err(CapabilityError::UnsupportedCapability);
                }
            } else {
                if body.keys.is_empty() {
                    return Err(CapabilityError::UnsupportedCapability);
                }
                for (index, wire_key) in body.keys.iter().enumerate() {
                    if body.keys[..index].contains(wire_key) {
                        return Err(CapabilityError::UnsupportedCapability);
                    }
                    match wire_key.attach(manifest) {
                        SettingKey::Standard(id) => {
                            manifest.validate_selector(id, None, false)?;
                            rigpanel_plugin_host::protocol::scoped_wire::standard_write_class(
                                manifest, id,
                            )?;
                        }
                        SettingKey::Indexed {
                            capability,
                            selector,
                        } => {
                            manifest.validate_selector(capability, Some(&selector), false)?;
                            rigpanel_plugin_host::protocol::scoped_wire::standard_write_class(
                                manifest, capability,
                            )?;
                        }
                        SettingKey::Custom(key) => {
                            manifest.custom_setting(&key)?;
                        }
                    }
                }
            }
            let epoch = command.discovery_evidence();
            if epoch.is_some_and(|epoch| !epoch.valid_for(1)) {
                return Err(CapabilityError::TargetInvalid);
            }
            if let Some(target) = request_target(command)
                && !epoch.is_some_and(|epoch| epoch.matches_hid_target(target))
            {
                return Err(CapabilityError::TargetInvalid);
            }
        }
        Command::ReadBattery {
            epoch,
            expected_targets,
        } => {
            if !grants.settings.read || !grants.background_battery {
                return Err(CapabilityError::PermissionDenied);
            }
            if !available.background_battery || body.keys.as_slice() != [Key::Standard(BATTERY)] {
                return Err(CapabilityError::UnsupportedCapability);
            }
            if !epoch.valid_for(1)
                || expected_targets.is_empty()
                || expected_targets.len() > MAX_INSPECTION_TARGETS
                || expected_targets
                    .iter()
                    .any(|&target| !epoch.matches_hid_target(target))
            {
                return Err(CapabilityError::TargetInvalid);
            }
        }
        Command::Snapshot { .. } | Command::Commit { .. } | Command::CompareAndCommit { .. } => {
            let [key] = body.keys.as_slice() else {
                return Err(CapabilityError::UnsupportedCapability);
            };
            let key = key.attach(manifest);
            let class = direct_write_scope(manifest, &key)?;
            if !grants.settings.permits(class) {
                return Err(CapabilityError::PermissionDenied);
            }
            match &body.outcome {
                Command::Commit {
                    before, desired, ..
                } => {
                    validate_value(manifest, &key, before, Operation::Read)?;
                    validate_value(manifest, &key, desired, Operation::Write)?;
                }
                Command::CompareAndCommit {
                    expected, desired, ..
                } => {
                    validate_value(manifest, &key, expected, Operation::Read)?;
                    validate_value(manifest, &key, desired, Operation::Write)?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn validate_inspection(package: &Package, inspection: &Inspection) -> Result<(), CapabilityError> {
    if inspection.total != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    inspection.validate(package.manifest(), FIRMWARE)
}

fn prove_request_target(
    command: &Command,
    device: &dyn DeviceControl,
) -> Result<(), CapabilityError> {
    let binding = device.binding();
    if request_target(command).is_some_and(|expected| expected != binding)
        || command
            .discovery_evidence()
            .is_some_and(|epoch| !epoch.matches_hid_target(binding))
        || matches!(
            command,
            Command::InspectForModel {
                expected_targets, ..
            } | Command::ReadBattery {
                expected_targets, ..
            } if !expected_targets.contains(&binding)
        )
    {
        return Err(CapabilityError::TargetInvalid);
    }
    Ok(())
}

fn run_direct<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    body: &Scoped<Command>,
    permissions: ControlPermissions,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let manifest = package.manifest();
    let mut current_unwritable = false;
    let result = match &body.outcome {
        command @ (Command::Inspect | Command::InspectForModel { .. }) => {
            device.inspect().and_then(|inspection| {
                validate_inspection(package, &inspection)?;
                match command {
                    Command::InspectForModel { .. } => Ok(Outcome::Inspected {
                        inspection,
                        target: device.binding(),
                    }),
                    _ => Ok(Outcome::Inspection(inspection)),
                }
            })
        }
        Command::ReadAll { .. } => direct_batch(package, device, &body.keys, permissions),
        Command::ReadBattery { .. } => device.read_battery().map(|reading| {
            Outcome::Battery(BatteryReadback {
                target: device.binding(),
                reading,
            })
        }),
        Command::Snapshot { .. } => {
            let key = body.keys[0].attach(manifest);
            direct_snapshot(package, device, &key).map(Outcome::Snapshot)
        }
        Command::Commit {
            before,
            desired,
            context,
            ..
        } => {
            let key = body.keys[0].attach(manifest);
            let before = validate_value(manifest, &key, before, Operation::Read)?;
            let desired = validate_value(manifest, &key, desired, Operation::Write)?;
            direct_commit(
                package, device, &key, &before, &desired, *context, guard, None,
            )
            .map(Outcome::Committed)
        }
        Command::CompareAndCommit {
            expected,
            desired,
            context,
            ..
        } => {
            let key = body.keys[0].attach(manifest);
            let expected = validate_value(manifest, &key, expected, Operation::Read)?;
            let desired = validate_value(manifest, &key, desired, Operation::Write)?;
            direct_commit(
                package,
                device,
                &key,
                &expected,
                &desired,
                *context,
                guard,
                Some(&mut current_unwritable),
            )
            .map(Outcome::Committed)
        }
    };
    match result {
        Ok(value) => {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Ok(value)
        }
        Err(error @ (CapabilityError::UnsupportedFirmware | CapabilityError::ExternalChange))
            if !device.setting_may_have_submitted() =>
        {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Err(error)
        }
        Err(error @ CapabilityError::UnsafeWrite)
            if current_unwritable && !device.setting_may_have_submitted() =>
        {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Err(error)
        }
        Err(error) => Err(after_output(error, device.output_may_have_submitted())),
    }
}

fn after_output(error: CapabilityError, possible: bool) -> CapabilityError {
    if possible && error != CapabilityError::CleanupPending {
        CapabilityError::Unconfirmed
    } else {
        error
    }
}

/// Preserves per-key sequential `read_batch_setting` on ONE `LuauControl`
/// instance per `ReadAll` transaction so two-pass cross-read drift detection
/// (e.g. `batchCurveIndex` in PureAural `peq.rs:405-418`) remains intact while
/// never leaking `batchCurveIndex` across transactions.
fn direct_batch<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    keys: &[Key],
    permissions: ControlPermissions,
) -> Result<Outcome, CapabilityError> {
    let manifest = package.manifest();
    let mut readings = Vec::with_capacity(keys.len());
    for wire_key in keys {
        let key = wire_key.attach(manifest);
        let reading = if manifest.schema_version >= 3 {
            device.read_batch_setting(&key)?
        } else {
            Ok(device.read_setting(&key)?)
        };
        let value = match reading {
            Ok(value) => value,
            Err(error) => {
                readings.push((BatchKey::from(wire_key), Err(error)));
                continue;
            }
        };
        validate_typed_value(manifest, &value, Operation::Read)?;
        let context = device.setting_context(&key);
        let writable = direct_write_scope(manifest, &key)
            .is_ok_and(|class| permissions.permits(class))
            && device.check_setting_encoding(&value).is_ok()
            && device.check_batch_setting_write_support(&key)?;
        readings.push((
            BatchKey::from(wire_key),
            Ok(ScopedReadback {
                value: value.into(),
                writable,
                context,
            }),
        ));
    }
    Ok(Outcome::Settings(ScopedBatch {
        target: device.binding(),
        readings,
        firmware: None,
    }))
}

fn direct_snapshot<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    key: &SettingKey,
) -> Result<ScopedReadback, CapabilityError> {
    let value = device.read_setting(key)?;
    validate_typed_value(package.manifest(), &value, Operation::Read)?;
    let context = device.setting_context(key);
    device.check_setting_write_support(key)?;
    let writable = device.check_setting_encoding(&value).is_ok();
    Ok(ScopedReadback {
        value: value.into(),
        writable,
        context,
    })
}

#[allow(clippy::too_many_arguments)]
fn direct_commit<T: HidTransport>(
    package: &Package,
    device: &mut LuauControl<T>,
    key: &SettingKey,
    before: &SettingValue,
    desired: &SettingValue,
    context: Option<u64>,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
    current_unwritable: Option<&mut bool>,
) -> Result<ApplyResult, CapabilityError> {
    let manifest = package.manifest();
    let rule = manifest.readback_rule(key);
    let current = device.read_setting(key)?;
    validate_typed_value(manifest, &current, Operation::Read)?;
    if !readback_matches(rule, before, &current) || device.setting_context(key) != context {
        return Err(CapabilityError::ExternalChange);
    }
    device.check_setting_write_support(key)?;
    if let Some(flag) = current_unwritable
        && device.check_setting_encoding(&current).is_err()
    {
        *flag = true;
        return Err(CapabilityError::UnsafeWrite);
    }
    device.prepare_direct_setting_write(before, desired)?;
    if readback_matches(rule, desired, &current) {
        return Ok(ApplyResult::AlreadySet);
    }
    device.write_setting_with_preflight(desired, guard)?;
    let verified = device.read_setting_after_write(key)?;
    validate_typed_value(manifest, &verified, Operation::Read)?;
    if !readback_matches(rule, desired, &verified) || device.setting_context(key) != context {
        return Err(CapabilityError::ReadbackMismatch);
    }
    Ok(ApplyResult::Applied)
}

#[cfg(test)]
mod expansion_tests;
#[cfg(test)]
mod v4_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_inspect_wire_is_unconditionally_unsupported() {
        let wire = reject_inspect_wire().unwrap();
        let decoded: Result<(), CapabilityError> = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded, Err(CapabilityError::UnsupportedOperation));
    }

    #[test]
    fn legacy_unscoped_external_bodies_are_rejected_before_device_access() {
        let mut cache = BytecodeCache::new();
        let tmp =
            std::env::temp_dir().join(format!("rigpanel-worker-legacy-{}", std::process::id()));
        let sha = "0".repeat(64);
        let target = ExternalTarget::new("example.legacy", &sha).unwrap();
        for body in [
            r#""bind""#,
            r#""read_all""#,
            r#"{"commit":{"target":[1,1,1,1,1,1,1,1],"before":{"device_volume":100},"desired":{"device_volume":50},"context":null}}"#,
        ] {
            let wire = worker_external(&tmp, &tmp, target, body, &mut cache).unwrap();
            let decoded: Result<(), CapabilityError> = serde_json::from_str(&wire).unwrap();
            assert_eq!(decoded, Err(CapabilityError::UnsupportedOperation));
        }
    }
}
#[cfg(test)]
#[path = "scoped/regression_tests.rs"]
mod regression_tests;
