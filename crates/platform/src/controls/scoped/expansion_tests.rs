use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_api::{CustomValue, OutputGain, Value};
use rigpanel_plugin_luau::{MockExchange, MockHidTransport};
use std::cell::Cell;

const DEMO: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-demo.rgp.luau");
const DEMO_ID: &str = "example.pureaural-demo";
const PILOT: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-peq-direct.rgp");
const PILOT_ID: &str = "example.pureaural-peq-direct";
const TARGET: [u64; 8] = [14, 20, 16, 40, 18, 60, 0, 0];

fn installed_fixture(
    filename: &str,
    bytes: &[u8],
) -> (tempfile::TempDir, PathBuf, PathBuf, Registry) {
    let local_app_data = tempfile::tempdir().unwrap();
    let root = local_app_data.path().join("RigPanel/grants");
    let plugins = plugin_dir(&root);
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join(filename), bytes).unwrap();
    let registry = Registry::scan(&plugins);
    (local_app_data, root, plugins, registry)
}

#[test]
fn an_explicit_direct_inspection_grant_enables_the_existing_model_and_only_inspection() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let (initial, selected) = direct_details(&root, package).unwrap();
    assert_eq!(selected, PluginPermissions::default());
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    )
    .unwrap();

    let target = target_for(package).unwrap();
    let result = read_direct_with(&root, package, None, None, |_| {
        panic!("the host must not dispatch settings reads with only inspect");
    });
    assert!(matches!(result, Err(CapabilityError::PermissionDenied)));
    let inspection = inspect_direct_with(&root, package, |body| {
        worker_using(&root, &plugins, target, body, |package, binding, d| {
            assert!(matches!(binding, DirectHidTarget::Discover));
            demo_firmware_session(package, TARGET, d)
        })
    })
    .unwrap();
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    assert_eq!(
        Platform::new(root.clone(), Windows)
            .inspect_version(DEMO_ID, Some(package.content_sha256())),
        Err(CapabilityError::UnsupportedOperation)
    );
}

#[test]
fn a_fixed_inspection_for_a_device_page_rejects_a_changed_physical_target() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    )
    .unwrap();
    let (generation, _) = direct_details(&root, package).unwrap();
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
    let reply = worker_using(
        &root,
        &plugins,
        target_for(package).unwrap(),
        &request,
        |package, _, deadline| {
            LuauControl::new_direct_simulated(
                package,
                MockHidTransport::new(TARGET, Vec::new()),
                deadline,
            )
        },
    )
    .unwrap();
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&reply)
        .unwrap()
        .body()
        .outcome;
    assert!(matches!(reply, Err(CapabilityError::TargetInvalid)));
}

#[test]
fn foreground_inspection_rejects_an_old_grant_even_when_inspect_is_allowed_again() {
    let (_local_app_data, root, _, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let allow = PluginPermissions {
        inspect: true,
        ..Default::default()
    };
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, initial, allow).unwrap();
    let row = demo_model_row(&root);
    let (enabled, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, enabled, PluginPermissions::default()).unwrap();
    let (revoked, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, revoked, allow).unwrap();
    assert_eq!(
        inspect_foreground_direct(&root, &row, |_, _| {
            panic!("an expired inspection grant must not dispatch a worker")
        }),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn foreground_firmware_inspection_requires_the_observed_hid_collection() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut row = demo_model_row(&root);
    let other_collection = [14, 20, 16, 40, 19, 70, 0, 0];
    row.hid_topology = Some(HidTopologyEpoch(vec![TARGET, other_collection]));
    let data_opens = Cell::new(0);
    let inspect = |binding| {
        inspect_foreground_direct(&root, &row, |package, body| {
            worker_using(
                &root,
                &plugins,
                target_for(package).unwrap(),
                body,
                |package, expected, deadline| {
                    let DirectHidTarget::Topology(expected) = expected else {
                        panic!("fixed inspection must supply the complete topology to the opener");
                    };
                    assert_eq!(expected, [TARGET, other_collection]);
                    if !expected.contains(&binding) {
                        return Err(CapabilityError::TargetInvalid);
                    }
                    data_opens.set(data_opens.get() + 1);
                    if binding == TARGET {
                        demo_firmware_session(package, binding, deadline)
                    } else {
                        LuauControl::new_direct_simulated(
                            package,
                            MockHidTransport::new(binding, Vec::new()),
                            deadline,
                        )
                    }
                },
            )
        })
    };
    let inspection = inspect(TARGET).unwrap();
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    assert_eq!(data_opens.replace(0), 1);
    let mut reattached_collection = TARGET;
    reattached_collection[5] += 1;
    assert_eq!(
        inspect(reattached_collection),
        Err(CapabilityError::TargetInvalid)
    );
    assert_eq!(
        data_opens.get(),
        0,
        "a reattached HID collection was opened before checking the requested topology"
    );
}

fn demo_firmware_session(
    package: &Package,
    target: [u64; 8],
    deadline: Instant,
) -> Result<LuauControl<ScopedDirectHidTransport<MockHidTransport>>, CapabilityError> {
    let mut reply = vec![0; 64];
    reply[..7].copy_from_slice(&[0x4b, 0x80, 0x0c, 3, b'0', b'.', b'5']);
    LuauControl::new_direct_simulated(
        package,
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

fn demo_model_row(root: &Path) -> ModelRow {
    let mut row = Platform::new(root.to_path_buf(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
            connected_models: Vec::new(),
            external: vec![(
                0x3302,
                0x4322,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [0, 0],
                        arrivals: vec![(14, 20)],
                    }),
                },
            )],
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|row| row.plugin_id == DEMO_ID)
        .unwrap();
    row.hid_topology = Some(HidTopologyEpoch::fixture(TARGET));
    row
}

#[test]
fn old_pilot_setting_read_grant_never_authorizes_exported_firmware_inspection() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("pilot.rgp", PILOT);
    let Some(Entry::External(package)) = registry.find(PILOT_ID) else {
        panic!("expected the published pilot package");
    };
    // Fixed check through the legacy Verified route is gone; even stale markers on disk confer nothing.
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join(format!("{PILOT_ID}.external.inspect.grant")),
        format!(
            "RigPanel-Luau-Grant-1\n{PILOT_ID}\n{}\n{}\ninspect\n",
            package.manifest().grant_version,
            package.content_sha256()
        ),
    )
    .unwrap();
    let legacy_path = root.join(format!("{PILOT_ID}.external.direct-hid.json"));
    let sequence = external::reserve_direct_grant(&root, PILOT_ID).unwrap();
    let legacy = serde_json::json!({
        "version": 1,
        "plugin_id": PILOT_ID,
        "grant_version": package.manifest().grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": {"package": 0, "grant": sequence},
        "permissions": {"inspect": false, "settings": {"read": true, "adjust": false, "onboard": false}}
    });
    let bytes = legacy.to_string().into_bytes();
    fs::write(&legacy_path, &bytes).unwrap();

    let (generation, permits) = direct_details(&root, package).unwrap();
    assert!(permits.settings.read);
    assert!(!permits.inspect);
    assert!(!Entry::External(package).controls_available());
    assert_eq!(
        inspect_direct_with(&root, package, |_| {
            panic!("host dispatched fixed inspection using settings read authority");
        }),
        Err(CapabilityError::PermissionDenied)
    );
    let reply = exchange_scoped_with(
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(generation),
        Command::Inspect,
        |body| {
            worker_using::<MockHidTransport>(
                &root,
                &plugins,
                target_for(package).unwrap(),
                body,
                |_, _, _| panic!("worker opened HID for an unauthorized fixed inspection"),
            )
        },
    );
    assert!(matches!(reply, Err(CapabilityError::PermissionDenied)));
    assert_eq!(fs::read(&legacy_path).unwrap(), bytes);
}

#[test]
fn a_bound_direct_batch_can_read_the_same_keys_as_an_initial_batch() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();

    let epoch = DiscoveryEvidence {
        arrivals: vec![(14, 20)],
        power: [0, 0],
    };
    let controls = read_direct_with(&root, package, Some(epoch), Some(TARGET), |body| {
        worker_using(
            &root,
            &plugins,
            target_for(package).unwrap(),
            body,
            |package, binding, deadline| {
                assert!(matches!(binding, DirectHidTarget::Bound(TARGET)));
                let query = |code, length, value| {
                    let mut reply = vec![0; 64];
                    reply[..5].copy_from_slice(&[0x4b, 0x80, code, length, value]);
                    MockExchange::Query {
                        request: vec![0x4b, 0x80, code],
                        replies: vec![reply],
                    }
                };
                LuauControl::new_direct_simulated(
                    package,
                    MockHidTransport::new(TARGET, vec![query(0x85, 2, 45), query(0x19, 0, 2)]),
                    deadline,
                )
            },
        )
    })
    .unwrap();
    assert_eq!(controls.readings.len(), 2);
    assert_eq!(
        controls.readings[0],
        (
            CapabilityId::AudioDeviceVolume,
            Ok(Setting::DeviceVolume(45))
        )
    );
    assert!(controls.firmware.is_none());
}

#[test]
fn foreground_settings_query_standard_and_custom_keys_exclusively_via_direct_hid() {
    let source = std::str::from_utf8(DEMO)
        .unwrap()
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
    let (_local_app_data, root, plugins, registry) =
        installed_fixture("demo.rgp.luau", source.as_bytes());
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the external sample with one custom key");
    };
    fs::create_dir_all(&root).unwrap();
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
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let epoch = DiscoveryEvidence {
        arrivals: vec![(14, 20)],
        power: [0, 0],
    };
    let row = Platform::new(root.clone(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
            connected_models: Vec::new(),
            external: vec![(
                0x3302,
                0x4322,
                ConnectedModel {
                    count: 1,
                    epoch: Some(epoch),
                },
            )],
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|row| row.plugin_id == DEMO_ID)
        .unwrap();
    assert!(!row.installed && !row.control_permissions.read);
    let query = |code, length, value| {
        let mut reply = vec![0; 64];
        reply[..5].copy_from_slice(&[0x4b, 0x80, code, length, value]);
        MockExchange::Query {
            request: vec![0x4b, 0x80, code],
            replies: vec![reply],
        }
    };
    let dispatches = Cell::new(0);
    let controls = read_foreground_direct(&root, &row, |package, body| {
        dispatches.set(dispatches.get() + 1);
        worker_using(
            &root,
            &plugins,
            target_for(package).unwrap(),
            body,
            |package, binding, deadline| {
                assert!(matches!(binding, DirectHidTarget::Discover));
                LuauControl::new_direct_simulated(
                    package,
                    MockHidTransport::new(
                        TARGET,
                        vec![query(0x85, 2, 45), query(0x19, 0, 2), query(0xa1, 1, 1)],
                    ),
                    deadline,
                )
            },
        )
    })
    .unwrap();
    assert_eq!(dispatches.get(), 1);
    assert_eq!(controls.readings.len(), 2);
    assert_eq!(
        controls.readings[0],
        (
            CapabilityId::AudioDeviceVolume,
            Ok(Setting::DeviceVolume(45))
        )
    );
    assert_eq!(
        controls.readings[1],
        (
            CapabilityId::AudioOutputGain,
            Ok(Setting::OutputGain(OutputGain::High))
        )
    );
    assert_eq!(
        controls.binding.trust_path(CapabilityId::AudioDeviceVolume),
        TrustPath::DirectHid
    );
    assert_eq!(
        controls.binding.trust_path(CapabilityId::AudioOutputGain),
        TrustPath::DirectHid
    );
    assert!(controls.writable.is_empty());
    assert!(controls.custom_writable.is_empty());
    assert_eq!(controls.custom_readings.len(), 1);
    assert_eq!(controls.custom_readings[0].1, Ok(CustomValue::Bool(true)));
    assert!(controls.firmware.is_none());
}

#[test]
fn direct_adjustment_enforces_luau_firmware_compatibility_before_first_write_report() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the external sample");
    };
    let (initial, _) = direct_details(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            ..Default::default()
        },
    )
    .unwrap();

    let volume = CapabilityId::AudioDeviceVolume;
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
    let call = |body: &str, frames| {
        worker_using(
            &root,
            &plugins,
            target_for(package).unwrap(),
            body,
            |package, _, deadline| {
                LuauControl::new_direct_simulated(
                    package,
                    MockHidTransport::new(TARGET, frames),
                    deadline,
                )
            },
        )
    };
    let controls = read_direct_with(&root, package, None, None, |body| {
        call(
            body,
            vec![
                query(0x85, 2, 45),
                firmware_query(b"0.6"),
                query(0x19, 0, 2),
            ],
        )
    })
    .unwrap();
    assert_eq!(
        controls.readings[0],
        (volume, Ok(Setting::DeviceVolume(45)))
    );
    assert!(controls.writable.is_empty());
    assert!(controls.firmware.is_none());

    let compatible = read_direct_with(&root, package, None, None, |body| {
        call(
            body,
            vec![
                query(0x85, 2, 45),
                firmware_query(b"0.5"),
                query(0x19, 0, 2),
            ],
        )
    })
    .unwrap();
    assert!(compatible.writable.contains(&volume));
    assert_eq!(
        apply_direct_with(
            &root,
            package,
            &compatible.binding,
            SettingValue::Standard(Setting::DeviceVolume(45)),
            SettingValue::Standard(Setting::DeviceVolume(46)),
            |body| call(body, vec![query(0x85, 2, 45), firmware_query(b"0.6")]),
        ),
        Err(CapabilityError::UnsupportedFirmware)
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

fn battery_model_row(root: &Path, id: &str) -> ModelRow {
    let mut row = Platform::new(root.to_path_buf(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: CATALOG
                .iter()
                .map(|_| ConnectedModel {
                    count: 0,
                    epoch: None,
                })
                .collect(),
            external: vec![(
                0x1234,
                0x5680,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [0, 0],
                        arrivals: vec![(14, 20)],
                    }),
                },
            )],
            connected_models: Vec::new(),
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|row| row.plugin_id == id)
        .unwrap();
    row.hid_topology = Some(HidTopologyEpoch(vec![TARGET]));
    row
}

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
    let (_local_app_data, root, plugins, registry) =
        installed_fixture("battery-only.rgp.luau", BATTERY_ONLY_SOURCE.as_bytes());
    let id = "example.direct-battery-only";
    let Some(Entry::External(package)) = registry.find(id) else {
        panic!("expected battery-only package");
    };

    // Without grants, host refuses before dispatching any worker.
    let no_grant_row = battery_model_row(&root, id);
    assert!(no_grant_row.direct_battery_available());
    assert!(!no_grant_row.direct_battery_authorized());
    assert_eq!(
        read_battery_direct_with(&root, &no_grant_row, |_, _| {
            panic!("must not dispatch without consent")
        }),
        Err(CapabilityError::PermissionDenied)
    );

    // DirectHid/read alone does not authorize background battery.
    let (initial, _) = direct_details(&root, package).unwrap();
    let read_only = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    direct_grants::save(&root, package, initial, read_only).unwrap();
    let read_only_row = battery_model_row(&root, id);
    assert!(!read_only_row.direct_battery_authorized());
    assert_eq!(
        read_battery_direct_with(&root, &read_only_row, |_, _| {
            panic!("must not dispatch with read-only grant")
        }),
        Err(CapabilityError::PermissionDenied)
    );

    // Worker also independently rejects a forged ReadBattery request without background_battery.
    let (read_gen, _) = direct_details(&root, package).unwrap();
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
        target_for(package).unwrap(),
        &forged,
        |_, _, _| panic!("worker must reject before opening HID without background_battery"),
    )
    .unwrap();
    assert!(matches!(
        decode::<Body<Result<Outcome, CapabilityError>>>(&reply)
            .unwrap()
            .body()
            .outcome,
        Err(CapabilityError::PermissionDenied)
    ));

    // Grant both DirectHid/read and background_battery.
    let with_battery = PluginPermissions {
        background_battery: true,
        ..read_only
    };
    direct_grants::save(&root, package, read_gen, with_battery).unwrap();
    let authorized_row = battery_model_row(&root, id);
    assert!(authorized_row.direct_battery_authorized());

    let reading = read_battery_direct_with(&root, &authorized_row, |pkg, body| {
        worker_using(
            &root,
            &plugins,
            target_for(pkg).unwrap(),
            body,
            |pkg, binding, deadline| {
                assert!(matches!(binding, DirectHidTarget::Topology([t]) if *t == TARGET));
                LuauControl::new_direct_simulated(
                    pkg,
                    MockHidTransport::new(TARGET, vec![battery_reply(73, true)]),
                    deadline,
                )
            },
        )
    })
    .unwrap();
    assert_eq!(reading, BatteryReading::new(73, true).unwrap());

    // Invalid percent (> 100) from device is rejected and never yields a reading.
    assert_eq!(
        read_battery_direct_with(&root, &authorized_row, |pkg, body| {
            worker_using(
                &root,
                &plugins,
                target_for(pkg).unwrap(),
                body,
                |pkg, _, deadline| {
                    LuauControl::new_direct_simulated(
                        pkg,
                        MockHidTransport::new(TARGET, vec![battery_reply(101, false)]),
                        deadline,
                    )
                },
            )
        }),
        Err(CapabilityError::Unconfirmed)
    );

    // Ambiguous target count is rejected before spawning a worker.
    let mut ambiguous = authorized_row.clone();
    ambiguous.connected_count = 2;
    assert_eq!(
        read_battery_direct_with(&root, &ambiguous, |_, _| {
            panic!("ambiguous target must not dispatch")
        }),
        Err(CapabilityError::TargetAmbiguous)
    );

    // Missing or empty hid_topology is rejected at the host before dispatching any worker.
    let mut missing_topology = authorized_row.clone();
    missing_topology.hid_topology = None;
    assert_eq!(
        read_battery_direct_with(&root, &missing_topology, |_, _| {
            panic!("missing hid_topology must not dispatch")
        }),
        Err(CapabilityError::TargetInvalid)
    );
    let mut empty_topology = authorized_row.clone();
    empty_topology.hid_topology = Some(HidTopologyEpoch(Vec::new()));
    assert_eq!(
        read_battery_direct_with(&root, &empty_topology, |_, _| {
            panic!("empty hid_topology must not dispatch")
        }),
        Err(CapabilityError::TargetInvalid)
    );

    // Worker rejects empty expected_targets before opening HID.
    let (auth_gen, _) = direct_details(&root, package).unwrap();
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
        target_for(package).unwrap(),
        &empty_targets_wire,
        |_, _, _| panic!("worker must reject empty expected_targets before opening HID"),
    )
    .unwrap();
    assert!(matches!(
        decode::<Body<Result<Outcome, CapabilityError>>>(&reply)
            .unwrap()
            .body()
            .outcome,
        Err(CapabilityError::TargetInvalid)
    ));

    // Replugged/changed target binding or foreign HID collection is rejected before Luau runs.
    let mut foreign_collection = TARGET;
    foreign_collection[5] += 1;
    for unexpected in [
        {
            let mut changed = TARGET;
            changed[1] += 1;
            changed
        },
        foreign_collection,
    ] {
        assert_eq!(
            read_battery_direct_with(&root, &authorized_row, |pkg, body| {
                worker_using(
                    &root,
                    &plugins,
                    target_for(pkg).unwrap(),
                    body,
                    |pkg, _, deadline| {
                        LuauControl::new_direct_simulated(
                            pkg,
                            MockHidTransport::new(unexpected, Vec::new()),
                            deadline,
                        )
                    },
                )
            }),
            Err(CapabilityError::TargetInvalid)
        );
    }

    // Revoking and re-granting invalidates the older ModelRow's grant_generation.
    let (before_revoke, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, before_revoke, read_only).unwrap();
    let (after_revoke, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, after_revoke, with_battery).unwrap();
    assert_eq!(
        read_battery_direct_with(&root, &authorized_row, |_, _| {
            panic!("stale grant generation must not dispatch")
        }),
        Err(CapabilityError::PermissionDenied)
    );
}
