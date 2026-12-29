use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_api::{CustomValue, OutputGain, Value};
use rigpanel_plugin_host::protocol::{
    BatteryReadback,
    scoped_wire::{BatchKey, ScopedBatch, ScopedReadback, WireValue},
};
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

fn demo_firmware_inspection() -> Inspection {
    Inspection {
        observations: vec![rigpanel_plugin_api::ObservedState {
            capability: FIRMWARE,
            selector: None,
            result: Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap())),
        }],
        total: 1,
    }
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
fn an_explicit_direct_inspection_grant_enables_the_existing_model_and_only_inspection() {
    let (_local_app_data, root, _plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let package = registry.find(DEMO_ID).unwrap();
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
    let (generation, _) = direct_details(&root, package).unwrap();
    let result = read_direct_with(
        &root,
        package,
        package.manifest().primary_match().usb(),
        None,
        None,
        |_| {
            panic!("the host must not dispatch settings reads with only inspect");
        },
    );
    assert!(matches!(result, Err(CapabilityError::PermissionDenied)));
    let inspection = inspect_direct_rechecked(
        &root,
        package,
        package.manifest().primary_match().usb(),
        || Ok(()),
        |_| {
            encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Standard(FIRMWARE)],
                Ok::<_, CapabilityError>(Outcome::Inspection(demo_firmware_inspection())),
                Some(Stamp::DirectHid(generation)),
            ))
        },
    )
    .unwrap();
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    assert_eq!(
        Platform::new(root, Windows).set_installed_version(
            DEMO_ID,
            true,
            Some(package.content_sha256()),
        ),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    );
}

#[test]
fn foreground_inspection_rejects_an_old_grant_even_when_inspect_is_allowed_again() {
    let (_local_app_data, root, _plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let package = registry.find(DEMO_ID).unwrap();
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
        inspect_foreground_direct_with_registry(&root, &registry, &row, |_, _, _| {
            panic!("an expired inspection grant must not dispatch a worker")
        }),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn foreground_firmware_inspection_requires_the_observed_hid_collection() {
    let (_local_app_data, root, _plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let package = registry.find(DEMO_ID).unwrap();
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
    let mut row = demo_model_row(&root);
    let other_collection = [14, 20, 16, 40, 19, 70, 0, 0];
    row.hid_topology = Some(HidTopologyEpoch(vec![TARGET, other_collection]));

    let inspection = inspect_foreground_direct_with_registry(&root, &registry, &row, |_, _, _| {
        encode(&Body::new(
            DirectTrust::DirectHid,
            vec![Key::Standard(FIRMWARE)],
            Ok::<_, CapabilityError>(Outcome::Inspected {
                inspection: demo_firmware_inspection(),
                target: TARGET,
            }),
            Some(Stamp::DirectHid(generation)),
        ))
    })
    .unwrap();
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );

    let mut reattached_collection = TARGET;
    reattached_collection[5] += 1;
    assert_eq!(
        inspect_foreground_direct_with_registry(&root, &registry, &row, |_, _, _| {
            encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Standard(FIRMWARE)],
                Ok::<_, CapabilityError>(Outcome::Inspected {
                    inspection: demo_firmware_inspection(),
                    target: reattached_collection,
                }),
                Some(Stamp::DirectHid(generation)),
            ))
        }),
        Err(CapabilityError::Unconfirmed)
    );
}

#[test]
fn old_pilot_setting_read_grant_never_authorizes_exported_firmware_inspection() {
    let (_local_app_data, root, _plugins, registry) = installed_fixture("pilot.rgp", PILOT);
    let package = registry.find(PILOT_ID).unwrap();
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
    let (_, permits) = direct_details(&root, package).unwrap();
    assert!(permits.settings.read);
    assert!(!permits.inspect);
    assert_eq!(
        inspect_direct_rechecked(
            &root,
            package,
            package.manifest().primary_match().usb(),
            || Ok(()),
            |_| {
                panic!("host dispatched fixed inspection using settings read authority");
            }
        ),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(fs::read(&legacy_path).unwrap(), bytes);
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
        );
    let (_local_app_data, root, _plugins, registry) =
        installed_fixture("demo.rgp.luau", source.as_bytes());
    let package = registry.find(DEMO_ID).unwrap();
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
    let (generation, _) = direct_details(&root, package).unwrap();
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
    let keys = direct_read_keys(package.manifest());
    let dispatches = Cell::new(0);
    let controls = read_foreground_direct_with_registry(&root, &registry, &row, |_, _, _| {
        dispatches.set(dispatches.get() + 1);
        encode(&Body::new(
            DirectTrust::DirectHid,
            keys.clone(),
            Ok::<_, CapabilityError>(Outcome::Settings(ScopedBatch {
                target: TARGET,
                readings: vec![
                    (
                        BatchKey::from(&keys[0]),
                        Ok(ScopedReadback {
                            value: WireValue::Standard(Setting::DeviceVolume(45)),
                            writable: false,
                            context: None,
                        }),
                    ),
                    (
                        BatchKey::from(&keys[1]),
                        Ok(ScopedReadback {
                            value: WireValue::Standard(Setting::OutputGain(OutputGain::High)),
                            writable: false,
                            context: None,
                        }),
                    ),
                    (
                        BatchKey::from(&keys[2]),
                        Ok(ScopedReadback {
                            value: WireValue::Custom(CustomValue::Bool(true)),
                            writable: false,
                            context: None,
                        }),
                    ),
                ],
                firmware: None,
            })),
            Some(Stamp::DirectHid(generation)),
        ))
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
    assert!(controls.writable.is_empty());
    assert!(controls.custom_writable.is_empty());
    assert_eq!(controls.custom_readings.len(), 1);
    assert_eq!(controls.custom_readings[0].1, Ok(CustomValue::Bool(true)));
    assert!(controls.firmware.is_none());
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
return { read = function() return { percent = 50, charging = false } end }
"#;

fn battery_model_row(root: &Path, id: &str) -> ModelRow {
    let mut row = Platform::new(root.to_path_buf(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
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

#[test]
fn direct_battery_enforces_consent_generation_binding_and_worker_validation() {
    let (_local_app_data, root, _plugins, registry) =
        installed_fixture("battery-only.rgp.luau", BATTERY_ONLY_SOURCE.as_bytes());
    let id = "example.direct-battery-only";
    let package = registry.find(id).unwrap();

    let no_grant_row = battery_model_row(&root, id);
    assert!(no_grant_row.direct_battery_available());
    assert!(!no_grant_row.direct_battery_authorized());
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &no_grant_row, |_, _, _| {
            panic!("must not dispatch without consent")
        }),
        Err(CapabilityError::PermissionDenied)
    );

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
        read_battery_direct_with_registry(&root, &registry, &read_only_row, |_, _, _| {
            panic!("must not dispatch with read-only grant")
        }),
        Err(CapabilityError::PermissionDenied)
    );

    let (read_gen, _) = direct_details(&root, package).unwrap();
    let with_battery = PluginPermissions {
        background_battery: true,
        ..read_only
    };
    direct_grants::save(&root, package, read_gen, with_battery).unwrap();
    let authorized_row = battery_model_row(&root, id);
    assert!(authorized_row.direct_battery_authorized());
    let (auth_gen, _) = direct_details(&root, package).unwrap();

    let reading =
        read_battery_direct_with_registry(&root, &registry, &authorized_row, |_, _, _| {
            encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Standard(BATTERY)],
                Ok::<_, CapabilityError>(Outcome::Battery(BatteryReadback {
                    target: TARGET,
                    reading: BatteryReading::new(73, true).unwrap(),
                })),
                Some(Stamp::DirectHid(auth_gen)),
            ))
        })
        .unwrap();
    assert_eq!(reading, BatteryReading::new(73, true).unwrap());

    let mut ambiguous = authorized_row.clone();
    ambiguous.connected_count = 2;
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &ambiguous, |_, _, _| {
            panic!("ambiguous target must not dispatch")
        }),
        Err(CapabilityError::TargetAmbiguous)
    );

    let mut missing_topology = authorized_row.clone();
    missing_topology.hid_topology = None;
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &missing_topology, |_, _, _| {
            panic!("missing hid_topology must not dispatch")
        }),
        Err(CapabilityError::TargetInvalid)
    );
    let mut empty_topology = authorized_row.clone();
    empty_topology.hid_topology = Some(HidTopologyEpoch(Vec::new()));
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &empty_topology, |_, _, _| {
            panic!("empty hid_topology must not dispatch")
        }),
        Err(CapabilityError::TargetInvalid)
    );

    let mut foreign_collection = TARGET;
    foreign_collection[5] += 1;
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &authorized_row, |_, _, _| {
            encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Standard(BATTERY)],
                Ok::<_, CapabilityError>(Outcome::Battery(BatteryReadback {
                    target: foreign_collection,
                    reading: BatteryReading::new(73, true).unwrap(),
                })),
                Some(Stamp::DirectHid(auth_gen)),
            ))
        }),
        Err(CapabilityError::Unconfirmed)
    );

    let (before_revoke, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, before_revoke, read_only).unwrap();
    let (after_revoke, _) = direct_details(&root, package).unwrap();
    direct_grants::save(&root, package, after_revoke, with_battery).unwrap();
    assert_eq!(
        read_battery_direct_with_registry(&root, &registry, &authorized_row, |_, _, _| {
            panic!("stale grant generation must not dispatch")
        }),
        Err(CapabilityError::PermissionDenied)
    );
}
