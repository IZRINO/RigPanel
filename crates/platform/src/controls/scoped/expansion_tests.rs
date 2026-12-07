use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_api::{CustomValue, OutputGain, Value};
use rigpanel_plugin_luau::{MockExchange, MockHidTransport};
use std::cell::{Cell, RefCell};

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
    assert!(!external::installed(&root, package));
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
        TrustPath::DirectHid,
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
    // Fixed check through the old route was independently authorized.
    external::enable_inspection(&root, package).unwrap();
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
    assert!(external::installed(&root, package));
    assert!(external::can_inspect(package));
    assert_eq!(
        inspect_direct_with(&root, package, |_| {
            panic!("host dispatched fixed inspection using settings read authority");
        }),
        Err(CapabilityError::PermissionDenied)
    );
    let reply = exchange_scoped_with(
        TrustPath::DirectHid,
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
fn foreground_settings_keep_verified_bindings_and_query_only_the_remaining_direct_keys() {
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
    let Some(entry @ Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the external sample with one custom key");
    };
    external::enable_inspection(&root, package).unwrap();
    set_device_control_permission_locked(&root, entry, true, || Ok(())).unwrap();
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
    let calls = RefCell::new(Vec::new());
    let controls = read_foreground_direct(&root, &row, |package, path, body| {
        calls.borrow_mut().push(path);
        match path {
            TrustPath::Verified => {
                let request = decode::<Body<Command>>(body)?.body();
                assert_eq!(request.trust, TrustPath::Verified);
                authorize_command(&root, package, &request)?;
                let readings = [
                    Setting::DeviceVolume(45),
                    Setting::OutputGain(OutputGain::High),
                ]
                .into_iter()
                .map(|value| {
                    (
                        value.capability(),
                        Ok(Readback {
                            value,
                            writable: true,
                            context: None,
                        }),
                    )
                })
                .collect();
                let batch = BatchReadback {
                    target: TARGET,
                    readings,
                    firmware: None,
                };
                encode(&Body::new(
                    request.trust,
                    request.keys,
                    Ok::<_, CapabilityError>(Outcome::Settings(batch.into())),
                    request.generation,
                ))
            }
            TrustPath::DirectHid => worker_using(
                &root,
                &plugins,
                target_for(package).unwrap(),
                body,
                |package, binding, deadline| {
                    assert!(matches!(binding, DirectHidTarget::Bound(TARGET)));
                    let mut reply = vec![0; 64];
                    reply[..5].copy_from_slice(&[0x4b, 0x80, 0xa1, 1, 1]);
                    LuauControl::new_direct_simulated(
                        package,
                        MockHidTransport::new(
                            TARGET,
                            vec![MockExchange::Query {
                                request: vec![0x4b, 0x80, 0xa1],
                                replies: vec![reply],
                            }],
                        ),
                        deadline,
                    )
                },
            ),
        }
    })
    .unwrap();
    assert_eq!(*calls.borrow(), [TrustPath::Verified, TrustPath::DirectHid]);
    assert_eq!(
        controls.writable,
        [
            CapabilityId::AudioDeviceVolume,
            CapabilityId::AudioOutputGain
        ]
    );
    for id in controls.writable {
        assert_eq!(controls.binding.trust_path(id), TrustPath::Verified);
    }
    assert!(controls.custom_writable.is_empty());
    assert_eq!(controls.custom_readings.len(), 1);
    assert_eq!(controls.custom_readings[0].1, Ok(CustomValue::Bool(true)));
    assert!(controls.firmware.is_none());
}

#[test]
fn newly_exposed_adjustment_cannot_skip_same_handle_firmware_compatibility() {
    let without_check = std::str::from_utf8(DEMO)
        .unwrap()
        .replace("    check_write_support = checked_firmware,", "");
    let (_local_app_data, root, plugins, registry) =
        installed_fixture("demo.rgp.luau", without_check.as_bytes());
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the external sample without the optional callback");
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
        call(body, vec![query(0x85, 2, 45), query(0x19, 0, 2)])
    })
    .unwrap();
    assert_eq!(
        controls.readings[0],
        (volume, Ok(Setting::DeviceVolume(45)))
    );
    assert!(controls.writable.is_empty());
    assert!(controls.firmware.is_none());
    assert_eq!(
        apply_direct_with(
            &root,
            package,
            &controls.binding,
            SettingValue::Standard(Setting::DeviceVolume(45)),
            SettingValue::Standard(Setting::DeviceVolume(46)),
            |body| call(body, vec![query(0x85, 2, 45)])
        ),
        Err(CapabilityError::UnsupportedFirmware)
    );
}
