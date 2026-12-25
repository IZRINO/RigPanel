use super::regression_tests::{
    PILOT, PLUGIN_ID as DEMO_ID, SOURCE as DEMO_SOURCE, decode_outcome, install_source, save_grant,
    save_legacy_v1_grant, scan_package, target_for,
};
use super::*;
use rigpanel_plugin_api::{
    BatteryReading, CustomValue, Observation, OutputGain, Setting, Value, mock::MockExchange,
};
use rigpanel_plugin_host::protocol::{
    DiscoveryEvidence, PluginPermissions, scoped_wire::WireValue,
};
use rigpanel_plugin_luau::MockHidTransport;
use std::{cell::Cell, fs};

const PILOT_ID: &str = "example.pureaural-peq-direct";
const TARGET: [u64; 8] = [14, 20, 16, 40, 18, 60, 0, 0];

fn demo_firmware_session(
    package: &Package,
    bytecode: &[u8],
    target: [u64; 8],
    deadline: Instant,
) -> Result<LuauControl<ScopedDirectHidTransport<MockHidTransport>>, CapabilityError> {
    let mut reply = vec![0; 64];
    reply[..7].copy_from_slice(&[0x4b, 0x80, 0x0c, 3, b'0', b'.', b'5']);
    LuauControl::new_direct_simulated_with_bytecode(
        package,
        bytecode,
        MockHidTransport::new(
            target,
            vec![MockExchange::Query {
                request: vec![0x4b, 0x80, 0x0c],
                replies: vec![reply],
            }],
        ),
        deadline,
    )
}

#[test]
fn an_explicit_direct_inspection_grant_enables_the_existing_model_and_only_inspection() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", DEMO_SOURCE.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    );
    let mut cache = BytecodeCache::new();
    let inspect_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::Inspect,
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &inspect_req,
        &mut cache,
        |package, bytecode, binding, deadline| {
            assert!(matches!(binding, DirectHidTarget::Discover));
            demo_firmware_session(package, bytecode, TARGET, deadline)
        },
    )
    .unwrap();
    let Ok(Outcome::Inspection(inspection)) = decode_outcome(&wire) else {
        panic!("expected inspection outcome");
    };
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    let read_req = encode(&Body::new(
        DirectTrust::DirectHid,
        direct_read_keys(package.manifest()),
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let read_wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &read_req,
        &mut cache,
        |_, _, _, _| panic!("settings read must not open with inspect-only grant"),
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&read_wire).err(),
        Some(CapabilityError::PermissionDenied)
    );
}

#[test]
fn a_fixed_inspection_for_a_device_page_rejects_a_changed_physical_target() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", DEMO_SOURCE.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    );
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::InspectForModel {
            epoch: DiscoveryEvidence {
                power: [0, 0],
                arrivals: vec![(14, 19)],
            },
            expected_targets: vec![[14, 19, 16, 40, 18, 60, 0, 0]],
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let mut cache = BytecodeCache::new();
    let reply = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &request,
        &mut cache,
        |package, bytecode, _, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                package,
                bytecode,
                MockHidTransport::new(TARGET, Vec::new()),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&reply),
        Err(CapabilityError::TargetInvalid)
    ));
}

#[test]
fn foreground_firmware_inspection_requires_the_observed_hid_collection() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", DEMO_SOURCE.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    );
    let other_collection = [14, 20, 16, 40, 19, 70, 0, 0];
    let body = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::InspectForModel {
            epoch: DiscoveryEvidence {
                power: [0, 0],
                arrivals: vec![(14, 20)],
            },
            expected_targets: vec![TARGET, other_collection],
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let mut cache = BytecodeCache::new();
    let data_opens = Cell::new(0);
    let mut inspect = |binding| {
        worker_using(
            &root,
            &plugins,
            target_for(&package),
            &body,
            &mut cache,
            |package, bytecode, expected, deadline| {
                let DirectHidTarget::Topology(expected) = expected else {
                    panic!("fixed inspection must supply the complete topology to the opener");
                };
                assert_eq!(expected, [TARGET, other_collection]);
                if !expected.contains(&binding) {
                    return Err(CapabilityError::TargetInvalid);
                }
                data_opens.set(data_opens.get() + 1);
                if binding == TARGET {
                    demo_firmware_session(package, bytecode, binding, deadline)
                } else {
                    LuauControl::new_direct_simulated_with_bytecode(
                        package,
                        bytecode,
                        MockHidTransport::new(binding, Vec::new()),
                        deadline,
                    )
                }
            },
        )
    };
    let wire = inspect(TARGET).unwrap();
    let Ok(Outcome::Inspected { inspection, target }) = decode_outcome(&wire) else {
        panic!("expected inspected outcome");
    };
    assert_eq!(target, TARGET);
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    assert_eq!(data_opens.replace(0), 1);
    let mut reattached_collection = TARGET;
    reattached_collection[5] += 1;
    let wire = inspect(reattached_collection).unwrap();
    assert_eq!(
        decode_outcome(&wire).err(),
        Some(CapabilityError::TargetInvalid)
    );
    assert_eq!(
        data_opens.get(),
        0,
        "a reattached HID collection was opened before checking the requested topology"
    );
}

#[test]
fn old_pilot_setting_read_grant_never_authorizes_exported_firmware_inspection() {
    let (_dir, root, plugins) = install_source("pilot.rgp", PILOT);
    let package = scan_package(&plugins, PILOT_ID);
    fs::write(
        root.join(format!("{PILOT_ID}.external.inspect.grant")),
        format!(
            "RigPanel-Luau-Grant-1\n{PILOT_ID}\n{}\n{}\ninspect\n",
            package.manifest().grant_version,
            package.content_sha256()
        ),
    )
    .unwrap();
    let (legacy_path, bytes, generation) = save_legacy_v1_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
            background_battery: false,
        },
    );
    let (_, permits) =
        grant_reader::current_direct(&root, package.manifest(), package.content_sha256()).unwrap();
    assert!(permits.settings.read);
    assert!(!permits.inspect);
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::Inspect,
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let mut cache = BytecodeCache::new();
    let wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &request,
        &mut cache,
        |_, _, _, _| panic!("worker opened HID for an unauthorized fixed inspection"),
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&wire),
        Err(CapabilityError::PermissionDenied)
    ));
    assert_eq!(fs::read(&legacy_path).unwrap(), bytes);
}

#[test]
fn a_bound_direct_batch_can_read_the_same_keys_as_an_initial_batch() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", DEMO_SOURCE.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let epoch = DiscoveryEvidence {
        arrivals: vec![(14, 20)],
        power: [0, 0],
    };
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        direct_read_keys(package.manifest()),
        Command::ReadAll {
            epoch: Some(epoch),
            target: Some(TARGET),
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let mut cache = BytecodeCache::new();
    let wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &request,
        &mut cache,
        |package, bytecode, binding, deadline| {
            assert!(matches!(binding, DirectHidTarget::Bound(TARGET)));
            let query = |code, length, value| {
                let mut reply = vec![0; 64];
                reply[..5].copy_from_slice(&[0x4b, 0x80, code, length, value]);
                MockExchange::Query {
                    request: vec![0x4b, 0x80, code],
                    replies: vec![reply],
                }
            };
            LuauControl::new_direct_simulated_with_bytecode(
                package,
                bytecode,
                MockHidTransport::new(TARGET, vec![query(0x85, 2, 45), query(0x19, 0, 2)]),
                deadline,
            )
        },
    )
    .unwrap();
    let Ok(Outcome::Settings(batch)) = decode_outcome(&wire) else {
        panic!("expected settings batch");
    };
    assert_eq!(batch.readings.len(), 2);
    assert_eq!(
        batch.readings[0].1.as_ref().unwrap().value,
        WireValue::Standard(Setting::DeviceVolume(45))
    );
    assert!(batch.firmware.is_none());
}

#[test]
fn foreground_settings_query_standard_and_custom_keys_exclusively_via_direct_hid() {
    let source = DEMO_SOURCE
        .replace(
            "schema_version = 1",
            "schema_version = 3\nversion = \"1.0.0\"",
        )
        .replace(
            "[match]",
            r#"[[settings]]
id = "mode"
label = "Mode"
group = "General"
type = "bool"
access = "read"
readback = "exact"

[match]"#,
        )
        .replace(
            "elseif capability == GAIN_CAP then",
            r#"elseif capability == "setting.mode" then
        return scalar(hid, 0xa1, 1) == 1, nil
    elseif capability == GAIN_CAP then"#,
        );
    let (_dir, root, plugins) = install_source("demo.rgp.luau", source.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    for scope in ["inspect", "read", "adjust"] {
        fs::write(
            root.join(format!("{DEMO_ID}.external.{scope}.grant")),
            format!(
                "RigPanel-Luau-Grant-1\n{DEMO_ID}\n{}\n{}\n{scope}\n",
                package.manifest().grant_version,
                package.content_sha256()
            ),
        )
        .unwrap();
    }
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let epoch = DiscoveryEvidence {
        arrivals: vec![(14, 20)],
        power: [0, 0],
    };
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        direct_read_keys(package.manifest()),
        Command::ReadAll {
            epoch: Some(epoch),
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let query = |code, length, value| {
        let mut reply = vec![0; 64];
        reply[..5].copy_from_slice(&[0x4b, 0x80, code, length, value]);
        MockExchange::Query {
            request: vec![0x4b, 0x80, code],
            replies: vec![reply],
        }
    };
    let mut cache = BytecodeCache::new();
    let wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &request,
        &mut cache,
        |package, bytecode, binding, deadline| {
            assert!(matches!(binding, DirectHidTarget::Discover));
            LuauControl::new_direct_simulated_with_bytecode(
                package,
                bytecode,
                MockHidTransport::new(
                    TARGET,
                    vec![query(0x85, 2, 45), query(0x19, 0, 2), query(0xa1, 1, 1)],
                ),
                deadline,
            )
        },
    )
    .unwrap();
    let Ok(Outcome::Settings(batch)) = decode_outcome(&wire) else {
        panic!("expected settings batch");
    };
    assert_eq!(batch.readings.len(), 3);
    assert_eq!(
        batch.readings[0].1.as_ref().unwrap().value,
        WireValue::Standard(Setting::DeviceVolume(45))
    );
    assert_eq!(
        batch.readings[1].1.as_ref().unwrap().value,
        WireValue::Standard(Setting::OutputGain(OutputGain::High))
    );
    assert_eq!(
        batch.readings[2].1.as_ref().unwrap().value,
        WireValue::Custom(CustomValue::Bool(true))
    );
    assert!(
        batch
            .readings
            .iter()
            .all(|(_, item)| !item.as_ref().unwrap().writable)
    );
    assert!(batch.firmware.is_none());
}

#[test]
fn direct_adjustment_enforces_luau_firmware_compatibility_before_first_write_report() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", DEMO_SOURCE.as_bytes());
    let package = scan_package(&plugins, DEMO_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            ..Default::default()
        },
    );
    let query = |code, length, value| {
        let mut reply = vec![0; 64];
        reply[..5].copy_from_slice(&[0x4b, 0x80, code, length, value]);
        MockExchange::Query {
            request: vec![0x4b, 0x80, code],
            replies: vec![reply],
        }
    };
    let firmware_query = |version: &[u8]| {
        let mut reply = vec![0; 64];
        reply[..4].copy_from_slice(&[0x4b, 0x80, 0x0c, version.len() as u8]);
        reply[4..4 + version.len()].copy_from_slice(version);
        MockExchange::Query {
            request: vec![0x4b, 0x80, 0x0c],
            replies: vec![reply],
        }
    };
    let mut cache = BytecodeCache::new();
    let mut call = |req: &str, frames| {
        worker_using(
            &root,
            &plugins,
            target_for(&package),
            req,
            &mut cache,
            |package, bytecode, _, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    package,
                    bytecode,
                    MockHidTransport::new(TARGET, frames),
                    deadline,
                )
            },
        )
        .unwrap()
    };
    let read_req = encode(&Body::new(
        DirectTrust::DirectHid,
        direct_read_keys(package.manifest()),
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let incompatible = decode_outcome(&call(
        &read_req,
        vec![
            query(0x85, 2, 45),
            firmware_query(b"0.6"),
            query(0x19, 0, 2),
        ],
    ))
    .unwrap();
    let Outcome::Settings(batch) = incompatible else {
        panic!("expected settings batch");
    };
    assert_eq!(
        batch.readings[0].1.as_ref().unwrap().value,
        WireValue::Standard(Setting::DeviceVolume(45))
    );
    assert!(!batch.readings[0].1.as_ref().unwrap().writable);
    assert!(batch.firmware.is_none());

    let compatible = decode_outcome(&call(
        &read_req,
        vec![
            query(0x85, 2, 45),
            firmware_query(b"0.5"),
            query(0x19, 0, 2),
        ],
    ))
    .unwrap();
    let Outcome::Settings(batch) = compatible else {
        panic!("expected settings batch");
    };
    assert!(batch.readings[0].1.as_ref().unwrap().writable);

    let commit_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(CapabilityId::AudioDeviceVolume)],
        Command::CompareAndCommit {
            target: TARGET,
            expected: WireValue::Standard(Setting::DeviceVolume(45)),
            desired: WireValue::Standard(Setting::DeviceVolume(46)),
            context: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    assert_eq!(
        decode_outcome(&call(
            &commit_req,
            vec![query(0x85, 2, 45), firmware_query(b"0.6")]
        ))
        .err(),
        Some(CapabilityError::UnsupportedFirmware)
    );
}

const BATTERY_ONLY_SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.direct-battery-only"
device = "Synthetic Battery Mouse"
short_name = "Battery Mouse"
category = "mouse"
power_source = "battery"

capabilities = [
    { id = "power.battery", type = "battery_status", access = "read", readback = "exact" },
]

[match]
vid = 0x1234
pid = 0x5680
connection = "usb"

[hid]
interface = 0
usage_page = 0xff00
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x01
output_report_id = 0x01
]]
return {
    read = function(hid, id)
        assert(id == "power.battery")
        local reply = hid.query(buffer.fromstring("\x01\xa0"), function(candidate)
            return buffer.readu8(candidate, 1) == 0xa0
        end)
        return { percent = buffer.readu8(reply, 2), charging = buffer.readu8(reply, 3) ~= 0 }
    end,
}
"#;

fn battery_reply(percent: u8, charging: bool) -> MockExchange {
    let mut reply = vec![0; 64];
    reply[..4].copy_from_slice(&[0x01, 0xa0, percent, u8::from(charging)]);
    MockExchange::Query {
        request: vec![0x01, 0xa0],
        replies: vec![reply],
    }
}

#[test]
fn direct_battery_enforces_consent_generation_binding_and_worker_validation() {
    let (_dir, root, plugins) =
        install_source("battery-only.rgp.luau", BATTERY_ONLY_SOURCE.as_bytes());
    let package = scan_package(&plugins, "example.direct-battery-only");
    let read_only = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    let read_gen = save_grant(&root, &package, read_only);
    let mut cache = BytecodeCache::new();
    let forged = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(BATTERY)],
        Command::ReadBattery {
            epoch: DiscoveryEvidence {
                power: [0, 0],
                arrivals: vec![(14, 20)],
            },
            expected_targets: vec![TARGET],
        },
        Some(Stamp::DirectHid(read_gen)),
    ))
    .unwrap();
    let reply = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &forged,
        &mut cache,
        |_, _, _, _| panic!("worker must reject before opening HID without background_battery"),
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&reply),
        Err(CapabilityError::PermissionDenied)
    ));

    let auth_gen = save_grant(
        &root,
        &package,
        PluginPermissions {
            background_battery: true,
            ..read_only
        },
    );
    let valid_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(BATTERY)],
        Command::ReadBattery {
            epoch: DiscoveryEvidence {
                power: [0, 0],
                arrivals: vec![(14, 20)],
            },
            expected_targets: vec![TARGET],
        },
        Some(Stamp::DirectHid(auth_gen)),
    ))
    .unwrap();
    let wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &valid_req,
        &mut cache,
        |pkg, bytecode, binding, deadline| {
            assert!(matches!(binding, DirectHidTarget::Topology([t]) if *t == TARGET));
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, vec![battery_reply(73, true)]),
                deadline,
            )
        },
    )
    .unwrap();
    let Ok(Outcome::Battery(sample)) = decode_outcome(&wire) else {
        panic!("expected battery sample");
    };
    assert_eq!(sample.target, TARGET);
    assert_eq!(sample.reading, BatteryReading::new(73, true).unwrap());

    let bad_wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &valid_req,
        &mut cache,
        |pkg, bytecode, _, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, vec![battery_reply(101, false)]),
                deadline,
            )
        },
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&bad_wire).err(),
        Some(CapabilityError::Unconfirmed)
    );

    let empty_targets_wire = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(BATTERY)],
        Command::ReadBattery {
            epoch: DiscoveryEvidence {
                power: [0, 0],
                arrivals: vec![(14, 20)],
            },
            expected_targets: Vec::new(),
        },
        Some(Stamp::DirectHid(auth_gen)),
    ))
    .unwrap();
    let reply = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &empty_targets_wire,
        &mut cache,
        |_, _, _, _| panic!("worker must reject empty expected_targets before opening HID"),
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&reply),
        Err(CapabilityError::TargetInvalid)
    ));

    let mut foreign_collection = TARGET;
    foreign_collection[5] += 1;
    let mut changed = TARGET;
    changed[1] += 1;
    for unexpected in [changed, foreign_collection] {
        let reply = worker_using(
            &root,
            &plugins,
            target_for(&package),
            &valid_req,
            &mut cache,
            |pkg, bytecode, _, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    pkg,
                    bytecode,
                    MockHidTransport::new(unexpected, Vec::new()),
                    deadline,
                )
            },
        )
        .unwrap();
        assert_eq!(
            decode_outcome(&reply).err(),
            Some(CapabilityError::TargetInvalid)
        );
    }
}
