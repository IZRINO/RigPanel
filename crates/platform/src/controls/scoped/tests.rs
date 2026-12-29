use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_host::protocol::scoped_wire::{
    BatchKey, ScopedBatch, ScopedReadback, WireValue,
};
use std::cell::Cell;

const SOURCE: &str = include_str!("../../../../../plugins/examples/pureaural-demo.rgp.luau");
const PLUGIN_ID: &str = "example.pureaural-demo";
const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];

const CUSTOM_PLUGIN_ID: &str = "example.scoped-settings";
const CUSTOM_SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.scoped-settings"
device = "Synthetic scoped settings"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"

[[settings]]
id = "beacon"
label = "Beacon"
group = "General"
type = "bool"
access = "read"
readback = "exact"

[match]
vid = 0x7777
pid = 0x4444
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b
]]
return { read = function() return true end }
"#;

const MORE_SETTINGS: &str = r#"
[[settings]]
id = "gain_steps"
label = "Gain steps"
group = "General"
type = "integer"
min = -5
max = 10
step = 3
access = "adjust"
readback = "exact"

[[settings]]
id = "mode"
label = "Output mode"
group = "Output"
type = "choice"
values = [{ id = "normal", label = "Normal mode" }, { id = "reduced", label = "Reduced mode" }]
access = "onboard"
readback = "exact"

"#;

fn custom_package(source: &str) -> (tempfile::TempDir, PathBuf, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    fs::write(plugins.join("custom.rgp.luau"), source).unwrap();
    let registry = Registry::scan(&plugins);
    (dir, root, registry)
}

fn custom_package_entry(registry: &Registry) -> &Package {
    registry
        .find(CUSTOM_PLUGIN_ID)
        .expect("a pure v3 package loads without standard capabilities")
}

fn enable_custom(root: &Path, package: &Package, settings: ControlPermissions) -> Generation {
    let (initial, _) = direct_grants::current(root, package).unwrap();
    direct_grants::save(
        root,
        package,
        initial,
        PluginPermissions {
            settings,
            ..Default::default()
        },
    )
    .unwrap();
    direct_grants::current(root, package).unwrap().0
}

fn reply_ok(
    keys: Vec<Key>,
    generation: Generation,
    outcome: Outcome,
) -> Result<String, CapabilityError> {
    encode(&Body::new(
        DirectTrust::DirectHid,
        keys,
        Ok::<_, CapabilityError>(outcome),
        Some(Stamp::DirectHid(generation)),
    ))
}

#[test]
fn a_custom_snapshot_expires_with_connection_fingerprint_or_consent_metadata() {
    let (_dir, root, registry) = custom_package(CUSTOM_SOURCE);
    let package = custom_package_entry(&registry);
    let permissions = ControlPermissions {
        read: true,
        ..Default::default()
    };
    enable_custom(&root, package, permissions);
    let platform = Platform::new(root.clone(), Windows);
    let dashboard = |arrival| {
        let mut devices = platform
            .dashboard(Discovery {
                version: DISCOVERY_VERSION,
                models: Vec::new(),
                connected_models: Vec::new(),
                external: vec![(
                    0x7777,
                    0x4444,
                    ConnectedModel {
                        count: 1,
                        epoch: Some(DiscoveryEvidence {
                            power: [BINDING[6], BINDING[7]],
                            arrivals: vec![(BINDING[0] as u32, arrival)],
                        }),
                    },
                )],
            })
            .unwrap()
            .devices;
        devices.remove(
            devices
                .iter()
                .position(|row| row.plugin_id == CUSTOM_PLUGIN_ID)
                .unwrap(),
        )
    };
    let read = || {
        let (generation, _) = direct_grants::current(&root, package).unwrap();
        let key = Key::Custom("beacon".into());
        read_direct_with(
            &root,
            package,
            package.manifest().primary_match().usb(),
            None,
            None,
            |_request| {
                reply_ok(
                    vec![key.clone()],
                    generation,
                    Outcome::Settings(ScopedBatch {
                        target: BINDING,
                        readings: vec![(
                            BatchKey::from(&key),
                            Ok(ScopedReadback {
                                value: WireValue::Custom(CustomValue::Bool(true)),
                                writable: false,
                                context: Some(0),
                            }),
                        )],
                        firmware: None,
                    }),
                )
            },
        )
        .unwrap()
        .binding
    };
    let binding = read();
    assert!(binding.matches_model(&dashboard(BINDING[1])));
    assert!(!binding.matches_model(&dashboard(BINDING[1] + 1)));
    let mut replaced = dashboard(BINDING[1]);
    replaced.content_sha256 = Some("0".repeat(64));
    assert!(!binding.matches_model(&replaced));
    enable_custom(&root, package, permissions);
    let current = dashboard(BINDING[1]);
    assert_eq!(current.direct_permissions.settings, permissions);
    assert!(!binding.matches_model(&current));
    assert!(read().matches_model(&current));
}

#[test]
fn host_binds_custom_reply_to_ordered_keys_grants_and_manifest_values() {
    let source = CUSTOM_SOURCE.replace("[match]", &format!("{MORE_SETTINGS}[match]"));
    let (_dir, root, registry) = custom_package(&source);
    let package = custom_package_entry(&registry);
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let keys = vec![
        Key::Custom("beacon".into()),
        Key::Custom("gain_steps".into()),
        Key::Custom("mode".into()),
    ];
    let reply = || {
        Body::new(
            DirectTrust::DirectHid,
            keys.clone(),
            Ok::<_, CapabilityError>(Outcome::Settings(ScopedBatch {
                target: BINDING,
                readings: [
                    (CustomValue::Bool(true), false),
                    (CustomValue::Integer(-2), true),
                    (CustomValue::Choice("normal".into()), false),
                ]
                .into_iter()
                .zip(&keys)
                .map(|((value, writable), key)| {
                    (
                        BatchKey::from(key),
                        Ok(ScopedReadback {
                            value: WireValue::Custom(value),
                            writable,
                            context: Some(42),
                        }),
                    )
                })
                .collect(),
                firmware: None,
            })),
            Some(Stamp::DirectHid(generation)),
        )
    };
    let receive = |reply: &Body<Result<Outcome, CapabilityError>>| {
        let epoch = DiscoveryEvidence {
            power: [20, 30],
            arrivals: vec![(253, 8732)],
        };
        read_direct_with(
            &root,
            package,
            package.manifest().primary_match().usb(),
            Some(epoch),
            None,
            |request| {
                let request = decode::<Body<Command>>(request).unwrap().body();
                assert!(matches!(request.outcome, Command::ReadAll { .. }));
                assert!(request.keys == keys);
                encode(reply)
            },
        )
    };
    let controls = receive(&reply()).unwrap();
    assert!(controls.readings.is_empty() && controls.firmware.is_none());
    assert_eq!(
        controls
            .custom_descriptors
            .iter()
            .map(|descriptor| descriptor.id.as_str())
            .collect::<Vec<_>>(),
        ["beacon", "gain_steps", "mode"]
    );
    let integer = CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: "gain_steps".into(),
    };
    assert_eq!(
        controls.custom_reading(&integer),
        Some(Ok(&CustomValue::Integer(-2)))
    );
    assert_eq!(controls.custom_writable.len(), 1);
    assert!(controls.can_write_custom(&integer));
    let foreign = CustomSettingKey {
        plugin_id: "example.another-package".into(),
        ..integer
    };
    assert!(controls.custom_reading(&foreign).is_none());

    let mut unsupported_version = reply();
    unsupported_version.body_mut().version = 2;
    assert!(matches!(
        receive(&unsupported_version),
        Err(CapabilityError::Unconfirmed)
    ));
    let mut incorrect_echo = reply();
    incorrect_echo.body_mut().keys.swap(1, 2);
    assert!(matches!(
        receive(&incorrect_echo),
        Err(CapabilityError::Unconfirmed)
    ));
    for corruption in [
        "reordered",
        "duplicate",
        "missing",
        "extra",
        "wrong_key",
        "wrong_kind",
        "off_step",
        "unknown_choice",
        "wrong_target",
        "illegal_write",
    ] {
        let mut invalid = reply();
        let Ok(Outcome::Settings(batch)) = &mut invalid.body_mut().outcome else {
            panic!("expected settings result");
        };
        match corruption {
            "reordered" => {
                batch.readings.swap(1, 2);
                batch.readings[0].1 = Err(CapabilityError::UnsupportedOperation);
            }
            "duplicate" => batch.readings[1].0 = BatchKey::from(&keys[0]),
            "missing" => {
                batch.readings.pop();
            }
            "extra" => batch
                .readings
                .push((BatchKey::from(&keys[0]), Err(CapabilityError::Busy))),
            "wrong_key" => batch.readings[1].0 = BatchKey::Standard(FIRMWARE),
            "wrong_kind" => {
                batch.readings[1].1.as_mut().unwrap().value =
                    WireValue::Custom(CustomValue::Bool(false));
            }
            "off_step" => {
                batch.readings[1].1.as_mut().unwrap().value =
                    WireValue::Custom(CustomValue::Integer(0));
            }
            "unknown_choice" => {
                batch.readings[2].1.as_mut().unwrap().value =
                    WireValue::Custom(CustomValue::Choice("Normal mode".into()));
            }
            "wrong_target" => batch.target[1] += 1,
            "illegal_write" => batch.readings[2].1.as_mut().unwrap().writable = true,
            _ => unreachable!(),
        }
        assert!(
            matches!(receive(&invalid), Err(CapabilityError::Unconfirmed)),
            "should reject {corruption}"
        );
    }
}

#[test]
fn direct_adjust_and_onboard_grants_do_not_cross_at_the_host() {
    let source = CUSTOM_SOURCE.replace("[match]", &format!("{MORE_SETTINGS}[match]"));
    let (_dir, root, registry) = custom_package(&source);
    let package = custom_package_entry(&registry);
    let key = |id: &str| CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: id.into(),
    };
    for (allowed, denied, before, desired) in [
        (
            "gain_steps",
            "mode",
            CustomValue::Choice("normal".into()),
            CustomValue::Choice("reduced".into()),
        ),
        (
            "mode",
            "gain_steps",
            CustomValue::Integer(-2),
            CustomValue::Integer(1),
        ),
    ] {
        let generation = enable_custom(
            &root,
            package,
            ControlPermissions {
                read: true,
                adjust: allowed == "gain_steps",
                onboard: allowed == "mode",
            },
        );
        let binding = SessionBinding {
            plugin_id: CUSTOM_PLUGIN_ID.into(),
            content_sha256: Some(package.content_sha256().into()),
            usb: package.manifest().primary_match().usb(),
            attachment: AttachmentProof::from_raw(BINDING),
            contexts: Vec::new(),
            direct: Some(DirectBinding {
                generation,
                settings: vec![
                    Key::Custom("beacon".into()),
                    Key::Custom("gain_steps".into()),
                    Key::Custom("mode".into()),
                ],
            }),
            active: Arc::new(AtomicBool::new(true)),
        };
        let value = |v| SettingValue::Custom {
            key: key(denied),
            value: v,
        };
        assert_eq!(
            apply_direct_rechecked(
                &root,
                package,
                &binding,
                value(before),
                value(desired),
                || Ok(()),
                |_| panic!("host must reject the other write scope before dispatch"),
            ),
            Err(CapabilityError::PermissionDenied)
        );
    }
}

#[test]
fn custom_commit_compares_context_checks_grant_and_never_replays_after_uncertain_readback() {
    let source = CUSTOM_SOURCE.replace(r#"access = "read""#, r#"access = "adjust""#);
    let (_dir, root, registry) = custom_package(&source);
    let package = custom_package_entry(&registry);
    let permissions = ControlPermissions {
        read: true,
        adjust: true,
        onboard: false,
    };
    let generation = enable_custom(&root, package, permissions);
    let key = CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: "beacon".into(),
    };
    let setting = |value| SettingValue::Custom {
        key: key.clone(),
        value,
    };
    let off = setting(CustomValue::Bool(false));
    let on = setting(CustomValue::Bool(true));
    let make_binding = |generation| SessionBinding {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        content_sha256: Some(package.content_sha256().into()),
        usb: package.manifest().primary_match().usb(),
        attachment: AttachmentProof::from_raw(BINDING),
        contexts: vec![(SettingKey::Custom(key.clone()), 42)],
        direct: Some(DirectBinding {
            generation,
            settings: vec![Key::Custom(key.id.clone())],
        }),
        active: Arc::new(AtomicBool::new(true)),
    };
    for (snap_ctx, commit_res, wanted, expected_calls) in [
        (42, Ok(ApplyResult::Applied), Ok(ApplyResult::Applied), 2),
        (
            42,
            Err(CapabilityError::Unconfirmed),
            Ok(ApplyResult::Unconfirmed),
            2,
        ),
        (
            43,
            Ok(ApplyResult::Applied),
            Err(CapabilityError::ExternalChange),
            1,
        ),
    ] {
        let binding = make_binding(generation);
        let calls = Cell::new(0);
        let result = apply_direct_rechecked(
            &root,
            package,
            &binding,
            off.clone(),
            on.clone(),
            || Ok(()),
            |request| {
                calls.set(calls.get() + 1);
                let command = decode::<Body<Command>>(request).unwrap().body().outcome;
                let outcome = match command {
                    Command::Snapshot { target: BINDING } => {
                        Ok(Outcome::Snapshot(ScopedReadback {
                            value: WireValue::Custom(CustomValue::Bool(false)),
                            writable: true,
                            context: Some(snap_ctx),
                        }))
                    }
                    Command::Commit {
                        target: BINDING,
                        context: Some(42),
                        ..
                    } if snap_ctx == 42 => commit_res.map(Outcome::Committed),
                    _ => panic!("unexpected dispatch after snapshot"),
                };
                encode(&Body::new(
                    DirectTrust::DirectHid,
                    vec![Key::Custom(key.id.clone())],
                    outcome,
                    Some(Stamp::DirectHid(generation)),
                ))
            },
        );
        assert_eq!(result, wanted);
        assert_eq!(calls.get(), expected_calls);
        if wanted != Ok(ApplyResult::Applied) {
            let copy = binding.clone();
            assert_eq!(
                apply_direct_rechecked(
                    &root,
                    package,
                    &copy,
                    off.clone(),
                    on.clone(),
                    || Ok(()),
                    |_| { panic!("invalidated binding must not dispatch") }
                ),
                Err(CapabilityError::TargetInvalid)
            );
        }
    }

    let binding = make_binding(generation);
    let foreign = CustomSettingKey {
        plugin_id: "example.other-owner".into(),
        ..key.clone()
    };
    assert_eq!(
        apply_custom_setting(
            &binding,
            &foreign,
            &CustomValue::Bool(false),
            CustomValue::Bool(true)
        ),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(
        apply_direct_rechecked(
            &root,
            package,
            &binding,
            off.clone(),
            setting(CustomValue::Integer(1)),
            || Ok(()),
            |_| panic!("wrong type must not reach the worker")
        ),
        Err(CapabilityError::ConstraintViolation)
    );
    enable_custom(&root, package, permissions);
    assert_eq!(
        apply_direct_rechecked(
            &root,
            package,
            &binding,
            off,
            on,
            || Ok(()),
            |_| { panic!("reauthorizing the same package must not reuse the old binding") }
        ),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn pureaural_direct_write_shares_legacy_model_locks_across_plugin_ids() {
    const OTHER_ID: &str = "example.other-pureaural";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    fs::write(plugins.join("demo.rgp.luau"), SOURCE).unwrap();
    fs::write(
        plugins.join("other.rgp.luau"),
        SOURCE.replace(PLUGIN_ID, OTHER_ID),
    )
    .unwrap();
    let registry = Registry::scan(&plugins);
    let package = registry.find(PLUGIN_ID).unwrap();
    let other = registry.find(OTHER_ID).unwrap();
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let binding = SessionBinding {
        plugin_id: PLUGIN_ID.into(),
        content_sha256: Some(package.content_sha256().into()),
        usb: package.manifest().primary_match().usb(),
        attachment: AttachmentProof::from_raw(BINDING),
        contexts: Vec::new(),
        direct: Some(DirectBinding {
            generation,
            settings: vec![Key::Standard(CapabilityId::AudioDeviceVolume)],
        }),
        active: Arc::new(AtomicBool::new(true)),
    };
    let dispatches = Cell::new(0);
    let apply = || {
        apply_direct_rechecked(
            &root,
            package,
            &binding,
            SettingValue::Standard(Setting::DeviceVolume(45)),
            SettingValue::Standard(Setting::DeviceVolume(46)),
            || Ok(()),
            |request| {
                dispatches.set(dispatches.get() + 1);
                assert!(matches!(
                    lock(&root, other, other.manifest().primary_match().usb(), false),
                    Err(CapabilityError::Busy)
                ));
                let cmd = decode::<Body<Command>>(request).unwrap().body().outcome;
                let outcome = match cmd {
                    Command::Snapshot { .. } => Outcome::Snapshot(ScopedReadback {
                        value: WireValue::Standard(Setting::DeviceVolume(45)),
                        writable: true,
                        context: None,
                    }),
                    Command::Commit { .. } => Outcome::Committed(ApplyResult::Applied),
                    _ => panic!("unexpected command"),
                };
                reply_ok(
                    vec![Key::Standard(CapabilityId::AudioDeviceVolume)],
                    generation,
                    outcome,
                )
            },
        )
    };
    let locks = dir.path().join("locks");
    fs::create_dir_all(&locks).unwrap();
    let legacy = fs::File::create(locks.join("nicehck.pureaural.host.lock")).unwrap();
    legacy.try_lock().unwrap();
    assert_eq!(apply(), Err(CapabilityError::Busy));
    assert_eq!(dispatches.get(), 0);
    drop(legacy);
    assert_eq!(apply(), Ok(ApplyResult::Applied));
    assert_eq!(dispatches.get(), 2);
}

#[test]
fn direct_ipc_preserves_proven_pre_dispatch_errors_and_requires_proof_after_dispatch() {
    assert_eq!(
        direct_host_error(HostError::BeforeDispatch(Box::new(HostError::TimedOut))),
        CapabilityError::TimedOut
    );
    assert_eq!(
        direct_host_error(HostError::TimedOut),
        CapabilityError::Unconfirmed
    );
    assert_eq!(
        direct_host_error(HostError::CleanupPending),
        CapabilityError::CleanupPending
    );
}

#[test]
fn uncertain_snapshot_or_commit_ipc_clears_every_clone_and_does_not_replay() {
    let source = CUSTOM_SOURCE.replace(r#"access = "read""#, r#"access = "adjust""#);
    let (_dir, root, registry) = custom_package(&source);
    let package = custom_package_entry(&registry);
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let key = CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: "beacon".into(),
    };
    let value = |flag| SettingValue::Custom {
        key: key.clone(),
        value: CustomValue::Bool(flag),
    };
    for (failure, after_snapshot) in [
        (CapabilityError::Unconfirmed, false),
        (CapabilityError::Unconfirmed, true),
        (CapabilityError::CleanupPending, true),
    ] {
        let binding = SessionBinding {
            plugin_id: CUSTOM_PLUGIN_ID.into(),
            content_sha256: Some(package.content_sha256().into()),
            usb: package.manifest().primary_match().usb(),
            attachment: AttachmentProof::from_raw(BINDING),
            contexts: vec![(SettingKey::Custom(key.clone()), 7001)],
            direct: Some(DirectBinding {
                generation,
                settings: vec![Key::Custom(key.id.clone())],
            }),
            active: Arc::new(AtomicBool::new(true)),
        };
        let clone = binding.clone();
        let calls = Cell::new(0);
        let result = apply_direct_rechecked(
            &root,
            package,
            &binding,
            value(false),
            value(true),
            || Ok(()),
            |request| {
                calls.set(calls.get() + 1);
                let command = decode::<Body<Command>>(request).unwrap().body().outcome;
                let response: Result<_, CapabilityError> = match command {
                    Command::Snapshot { .. } if after_snapshot => {
                        Ok(Outcome::Snapshot(ScopedReadback {
                            value: WireValue::Custom(CustomValue::Bool(false)),
                            writable: true,
                            context: Some(7001),
                        }))
                    }
                    _ => return Err(failure),
                };
                encode(&Body::new(
                    DirectTrust::DirectHid,
                    vec![Key::Custom(key.id.clone())],
                    response,
                    Some(Stamp::DirectHid(generation)),
                ))
            },
        );
        let expected = if failure == CapabilityError::Unconfirmed {
            Ok(ApplyResult::Unconfirmed)
        } else {
            Err(failure)
        };
        assert_eq!(result, expected);
        assert_eq!(calls.get(), 1 + usize::from(after_snapshot));
        assert_eq!(clone.check_active(), Err(CapabilityError::TargetInvalid));
    }
}

#[test]
fn issue_23_independent_direct_hid_denial_paths_cover_inspect_read_adjust_and_onboard() {
    let source = CUSTOM_SOURCE
        .replace(
            "[[settings]]",
            "[[capabilities]]\nid = \"device.firmware_version\"\ntype = \"firmware_version\"\naccess = \"read\"\nreadback = \"exact\"\n\n[[settings]]",
        )
        .replace("[match]", &format!("{MORE_SETTINGS}[match]"));
    let (_dir, root, registry) = custom_package(&source);
    fs::create_dir_all(&root).unwrap();
    let package = custom_package_entry(&registry);
    let hash = package.content_sha256();
    let grant_version = package.manifest().grant_version;
    for scope in ["inspect", "read", "adjust", "onboard", "control"] {
        fs::write(
            root.join(format!("{CUSTOM_PLUGIN_ID}.external.{scope}.grant")),
            format!(
                "RigPanel-Luau-Grant-1\n{CUSTOM_PLUGIN_ID}\n{grant_version}\n{hash}\n{scope}\n"
            ),
        )
        .unwrap();
    }
    let grant = |perms| {
        let (current, _) = direct_grants::current(&root, package).unwrap();
        direct_grants::save(&root, package, current, perms).unwrap();
        direct_grants::current(&root, package).unwrap().0
    };

    // 1. Deny inspect when only read + adjust + onboard granted.
    let _no_inspect = grant(PluginPermissions {
        inspect: false,
        settings: ControlPermissions {
            read: true,
            adjust: true,
            onboard: true,
        },
        background_battery: false,
    });
    assert_eq!(
        inspect_direct_rechecked(
            &root,
            package,
            package.manifest().primary_match().usb(),
            || Ok(()),
            |_| panic!("inspect host open denied")
        ),
        Err(CapabilityError::PermissionDenied)
    );

    // 2. Deny read when only inspect granted.
    let _only_inspect = grant(PluginPermissions {
        inspect: true,
        settings: ControlPermissions::default(),
        background_battery: false,
    });
    assert!(matches!(
        read_direct_with(
            &root,
            package,
            package.manifest().primary_match().usb(),
            None,
            None,
            |_| panic!("read host open denied"),
        ),
        Err(CapabilityError::PermissionDenied)
    ));

    let mut row = Platform::new(root.clone(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
            connected_models: Vec::new(),
            external: vec![(
                0x7777,
                0x4444,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [BINDING[6], BINDING[7]],
                        arrivals: vec![(BINDING[0] as u32, BINDING[1])],
                    }),
                },
            )],
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|r| r.plugin_id == CUSTOM_PLUGIN_ID)
        .unwrap();
    row.hid_topology = Some(HidTopologyEpoch::fixture(BINDING));
    let mut no_direct_row = row.clone();
    no_direct_row.direct_permissions.settings.read = false;
    assert_eq!(
        controls_for_settings(&no_direct_row).err(),
        Some(CapabilityError::PermissionDenied)
    );
    let mut battery_bypass_row = row.clone();
    battery_bypass_row.power_source = PowerSource::Battery;
    battery_bypass_row.direct_available.background_battery = false;
    assert_eq!(
        read_device_battery(&battery_bypass_row),
        Err(CapabilityError::UnsupportedCapability)
    );
    assert_eq!(
        row.direct_permissions,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: false,
        }
    );

    let key = |id: &str| CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: id.into(),
    };
    for (allowed_adjust, denied_id, denied_before, denied_desired) in [
        (
            false,
            "gain_steps",
            CustomValue::Integer(-2),
            CustomValue::Integer(1),
        ),
        (
            true,
            "mode",
            CustomValue::Choice("normal".into()),
            CustomValue::Choice("reduced".into()),
        ),
    ] {
        let perms = PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: allowed_adjust,
                onboard: !allowed_adjust,
            },
            background_battery: false,
        };
        let write_gen = grant(perms);
        let binding = SessionBinding {
            plugin_id: CUSTOM_PLUGIN_ID.into(),
            content_sha256: Some(hash.into()),
            usb: package.manifest().primary_match().usb(),
            attachment: AttachmentProof::from_raw(BINDING),
            contexts: Vec::new(),
            direct: Some(DirectBinding {
                generation: write_gen,
                settings: vec![Key::Custom(denied_id.into())],
            }),
            active: Arc::new(AtomicBool::new(true)),
        };
        let setting = |value| SettingValue::Custom {
            key: key(denied_id),
            value,
        };
        assert_eq!(
            apply_direct_rechecked(
                &root,
                package,
                &binding,
                setting(denied_before),
                setting(denied_desired),
                || Ok(()),
                |_| panic!("host write scope denial must not dispatch")
            ),
            Err(CapabilityError::PermissionDenied)
        );
    }
}

#[test]
fn dual_mode_foreground_read_locks_online_usb_and_rejects_switched_mode() {
    const DUAL_ID: &str = "atk.f1-extreme-2";
    const DUAL_SOURCE: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.f1-extreme-2"
device = "ATK F1 EXTREME 2.0"
short_name = "F1 Extreme 2.0"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"

[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "mouse.polling_rate"
type = "choice"
values = ["125", "250", "500", "1000", "2000", "4000", "8000"]
access = ["read", "onboard"]
readback = "exact"
]]
return { read = function() return nil end, encode = function() return {} end }
"#;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = dir.path().join("plugins");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join("atk.rgp.luau"), DUAL_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let package = registry.find(DUAL_ID).unwrap();
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: false,
            onboard: true,
        },
    );
    let wired = UsbId {
        vid: 0x373B,
        pid: 0x11E3,
    };
    let wired_target = [42_u64, 99, 1, 2, 3, 4, 10, 20];
    let epoch = DiscoveryEvidence {
        power: [10, 20],
        arrivals: vec![(42, 99)],
    };
    let mut row = Platform::new(root.clone(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
            external: vec![
                (
                    0x373B,
                    0x11D8,
                    ConnectedModel {
                        count: 0,
                        epoch: None,
                    },
                ),
                (
                    0x373B,
                    0x11E3,
                    ConnectedModel {
                        count: 1,
                        epoch: Some(epoch.clone()),
                    },
                ),
            ],
            connected_models: vec![(0x373B, 0x11E3)],
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|r| r.plugin_id == DUAL_ID)
        .unwrap();
    row.hid_topology = Some(HidTopologyEpoch::fixture(wired_target));

    let keys = vec![Key::Standard(CapabilityId::MousePollingRate)];
    let before = Setting::from_value(
        CapabilityId::MousePollingRate,
        &rigpanel_plugin_api::Value::Choice("1000".into()),
    )
    .unwrap();
    let desired = Setting::from_value(
        CapabilityId::MousePollingRate,
        &rigpanel_plugin_api::Value::Choice("4000".into()),
    )
    .unwrap();
    let controls = read_foreground_direct_with_registry(&root, &registry, &row, |_, usb, req| {
        assert_eq!(usb, wired);
        let parsed = decode::<Body<Command>>(req).unwrap().body();
        assert_eq!(parsed.usb, Some((0x373B, 0x11E3)));
        encode(&Body::with_usb(
            DirectTrust::DirectHid,
            keys.clone(),
            Ok::<_, CapabilityError>(Outcome::Settings(ScopedBatch {
                target: wired_target,
                readings: vec![(
                    BatchKey::from(&keys[0]),
                    Ok(ScopedReadback {
                        value: WireValue::Standard(before.clone()),
                        writable: true,
                        context: None,
                    }),
                )],
                firmware: None,
            })),
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11E3)),
        ))
    })
    .unwrap();
    assert_eq!(controls.binding.usb(), wired);
    assert!(controls.binding.matches_model(&row));

    let mut switched_row = row.clone();
    switched_row.product_id = 0x11D8;
    switched_row.connection = Connection::Wireless24g;
    assert!(!controls.binding.matches_model(&switched_row));

    let mut ambiguous_row = row;
    ambiguous_row.connected_count = 2;
    assert_eq!(
        read_foreground_direct_with_registry(&root, &registry, &ambiguous_row, |_, _, _| {
            panic!("ambiguous dual-mode target must not dispatch")
        })
        .err(),
        Some(CapabilityError::TargetAmbiguous)
    );

    let applied = apply_direct_rechecked(
        &root,
        package,
        &controls.binding,
        SettingValue::Standard(before.clone()),
        SettingValue::Standard(desired),
        || Ok(()),
        |req| {
            let parsed = decode::<Body<Command>>(req).unwrap().body();
            assert_eq!(parsed.usb, Some((0x373B, 0x11E3)));
            let outcome = match parsed.outcome {
                Command::Snapshot { .. } => Outcome::Snapshot(ScopedReadback {
                    value: WireValue::Standard(before.clone()),
                    writable: true,
                    context: None,
                }),
                Command::Commit { .. } => Outcome::Committed(ApplyResult::Applied),
                _ => panic!("unexpected command"),
            };
            encode(&Body::with_usb(
                DirectTrust::DirectHid,
                keys.clone(),
                Ok::<_, CapabilityError>(outcome),
                Some(Stamp::DirectHid(generation)),
                Some((0x373B, 0x11E3)),
            ))
        },
    );
    assert_eq!(applied, Ok(ApplyResult::Applied));
}

#[test]
fn exchange_apply_accepts_unexpanded_normalized_macro_expected_and_detects_already_set() {
    use rigpanel_plugin_api::{
        MACRO_IR_VERSION, MacroHidAction, MacroTriggerMode, OnboardMacroIr, Value,
    };
    const MACRO_ID: &str = "test.norm-apply";
    const MACRO_SOURCE: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.norm-apply"
device = "Norm Apply"
short_name = "NormApply"
category = "mouse"
power_source = "battery"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[onboard_macro]
supported_ops = ["key_down", "key_up", "key_tap", "delay"]
supported_triggers = ["once_on_press"]
max_slots = 12
max_events_per_slot = 70
delay_granularity_ms = 1
max_delay_ms = 65535
readback = "normalized"

[[capabilities]]
id = "macro.onboard"
type = "onboard_macro"
selector = "macro_slot"
access = ["read", "onboard"]
readback = "normalized"
]]
return { read = function() return nil end, encode = function() return {} end }
"#;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = dir.path().join("plugins");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join("norm.rgp.luau"), MACRO_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let package = registry.find(MACRO_ID).unwrap();
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: false,
            onboard: true,
        },
    );
    let slot0 = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };
    let wire_key = Key::Indexed {
        capability: CapabilityId::MacroOnboard,
        selector: slot0.clone(),
    };
    let binding = SessionBinding {
        plugin_id: MACRO_ID.into(),
        content_sha256: Some(package.content_sha256().into()),
        usb: package.manifest().primary_match().usb(),
        attachment: AttachmentProof::from_raw(BINDING),
        contexts: Vec::new(),
        direct: Some(DirectBinding {
            generation,
            settings: vec![wire_key.clone()],
        }),
        active: Arc::new(AtomicBool::new(true)),
    };
    let make_val = |events: Vec<MacroHidAction>| SettingValue::Indexed {
        selector: slot0.clone(),
        setting: Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(OnboardMacroIr {
                ir_version: MACRO_IR_VERSION,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                events,
            }),
        )
        .unwrap(),
    };
    let key_w_expanded = make_val(vec![
        MacroHidAction::KeyDown {
            input: "KeyW".parse().unwrap(),
        },
        MacroHidAction::Delay { ms: 15 },
        MacroHidAction::KeyUp {
            input: "KeyW".parse().unwrap(),
        },
    ]);
    let key_w_tap = make_val(vec![MacroHidAction::KeyTap {
        input: "KeyW".parse().unwrap(),
        hold_ms: Some(15),
    }]);
    let key_s_tap = make_val(vec![MacroHidAction::KeyTap {
        input: "KeyS".parse().unwrap(),
        hold_ms: Some(20),
    }]);
    let keys = vec![wire_key];
    let applied = apply_direct_rechecked(
        &root,
        package,
        &binding,
        key_w_tap.clone(),
        key_s_tap,
        || Ok(()),
        |req| {
            let parsed = decode::<Body<Command>>(req).unwrap().body();
            let outcome = match parsed.outcome {
                Command::Snapshot { .. } => Outcome::Snapshot(ScopedReadback {
                    value: key_w_expanded.clone().into(),
                    writable: true,
                    context: None,
                }),
                Command::Commit { .. } => Outcome::Committed(ApplyResult::Applied),
                _ => panic!("unexpected command"),
            };
            encode(&Body::with_usb(
                DirectTrust::DirectHid,
                keys.clone(),
                Ok::<_, CapabilityError>(outcome),
                Some(Stamp::DirectHid(generation)),
                Some((0x373B, 0x11E3)),
            ))
        },
    );
    assert_eq!(applied, Ok(ApplyResult::Applied));

    let already = apply_direct_rechecked(
        &root,
        package,
        &binding,
        key_w_tap,
        key_w_expanded.clone(),
        || Ok(()),
        |req| {
            let parsed = decode::<Body<Command>>(req).unwrap().body();
            assert!(matches!(parsed.outcome, Command::Snapshot { .. }));
            encode(&Body::with_usb(
                DirectTrust::DirectHid,
                keys.clone(),
                Ok::<_, CapabilityError>(Outcome::Snapshot(ScopedReadback {
                    value: key_w_expanded.clone().into(),
                    writable: true,
                    context: None,
                })),
                Some(Stamp::DirectHid(generation)),
                Some((0x373B, 0x11E3)),
            ))
        },
    );
    assert_eq!(already, Ok(ApplyResult::AlreadySet));
}

#[test]
fn v4_mouse_foreground_read_supplements_active_dpi_stage_and_reuses_binding_for_indexed_write() {
    use rigpanel_plugin_api::Value;
    use std::collections::BTreeMap;
    const MOUSE_ID: &str = "atk.f1-dpi-test";
    const MOUSE_SOURCE: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.f1-dpi-test"
device = "ATK F1 DPI Test"
short_name = "F1 DPI Test"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"

[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[input_surface]
triggers = [
  { input = "mouse_left", label = "左键", remappable = false, source = "standard_hid" },
  { input = "mouse_back", label = "后退", remappable = true, source = "standard_hid" },
]

[onboard_macro]
supported_ops = ["key_down", "key_up", "delay"]
supported_triggers = ["once_on_press"]
max_slots = 4
max_events_per_slot = 32
delay_granularity_ms = 1
max_delay_ms = 1000
readback = "normalized"

[[capabilities]]
id = "mouse.dpi.active"
type = "integer"
unit = "count"
min = 1
max = 8
step = 1
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "mouse.dpi.stage"
type = "dpi_stage"
selector = "stage"
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "mouse.polling_rate"
type = "choice"
values = ["125", "250", "500", "1000", "2000", "4000", "8000"]
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "mouse.remap"
type = "trigger_binding"
selector = "trigger"
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "macro.onboard"
type = "onboard_macro"
selector = "macro_slot"
access = ["read", "onboard"]
readback = "normalized"
]]
return { read = function() return nil end, encode = function() return {} end }
"#;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = dir.path().join("plugins");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join("mouse.rgp.luau"), MOUSE_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let package = registry.find(MOUSE_ID).unwrap();
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: false,
            onboard: true,
        },
    );
    let wired_target = [42_u64, 99, 1, 2, 3, 4, 10, 20];
    let epoch = DiscoveryEvidence {
        power: [10, 20],
        arrivals: vec![(42, 99)],
    };
    let mut row = Platform::new(root.clone(), Windows)
        .dashboard(Discovery {
            version: DISCOVERY_VERSION,
            models: Vec::new(),
            external: vec![
                (
                    0x373B,
                    0x11D8,
                    ConnectedModel {
                        count: 0,
                        epoch: None,
                    },
                ),
                (
                    0x373B,
                    0x11E3,
                    ConnectedModel {
                        count: 1,
                        epoch: Some(epoch),
                    },
                ),
            ],
            connected_models: vec![(0x373B, 0x11E3)],
        })
        .unwrap()
        .devices
        .into_iter()
        .find(|r| r.plugin_id == MOUSE_ID)
        .unwrap();
    row.hid_topology = Some(HidTopologyEpoch::fixture(wired_target));

    let dpi_active = Setting::from_value(CapabilityId::MouseDpiActive, &Value::Integer(2)).unwrap();
    let polling = Setting::from_value(
        CapabilityId::MousePollingRate,
        &Value::Choice("1000".into()),
    )
    .unwrap();
    let stage_setting = |x: i64, y: i64| {
        let mut map = BTreeMap::new();
        map.insert("x".into(), Value::Integer(x));
        map.insert("y".into(), Value::Integer(y));
        Setting::from_value(CapabilityId::MouseDpiStage, &Value::Record(map)).unwrap()
    };
    let stage1_val = stage_setting(1600, 1800);
    let call_count = std::cell::Cell::new(0usize);
    let controls = read_foreground_direct_with_registry(&root, &registry, &row, |_, usb, req| {
        assert_eq!(
            usb,
            UsbId {
                vid: 0x373B,
                pid: 0x11E3
            }
        );
        let parsed = decode::<Body<Command>>(req).unwrap().body();
        let idx = call_count.get();
        call_count.set(idx + 1);
        let readings = if idx == 0 {
            assert!(
                parsed.keys
                    == vec![
                        Key::Standard(CapabilityId::MouseDpiActive),
                        Key::Standard(CapabilityId::MousePollingRate),
                    ]
            );
            vec![
                (
                    BatchKey::from(&parsed.keys[0]),
                    Ok(ScopedReadback {
                        value: WireValue::Standard(dpi_active.clone()),
                        writable: true,
                        context: None,
                    }),
                ),
                (
                    BatchKey::from(&parsed.keys[1]),
                    Ok(ScopedReadback {
                        value: WireValue::Standard(polling.clone()),
                        writable: true,
                        context: None,
                    }),
                ),
            ]
        } else if idx == 1 {
            assert!(
                parsed.keys
                    == vec![Key::Indexed {
                        capability: CapabilityId::MouseDpiStage,
                        selector: PatchSelector::Stage { index: 1 },
                    }]
            );
            assert!(matches!(
                parsed.outcome,
                Command::ReadAll {
                    target: Some(t),
                    ..
                } if t == wired_target
            ));
            vec![(
                BatchKey::from(&parsed.keys[0]),
                Ok(ScopedReadback {
                    value: WireValue::Standard(stage1_val.clone()),
                    writable: true,
                    context: Some(77),
                }),
            )]
        } else {
            panic!("unexpected extra ReadAll call #{idx}");
        };
        encode(&Body::with_usb(
            DirectTrust::DirectHid,
            parsed.keys,
            Ok::<_, CapabilityError>(Outcome::Settings(ScopedBatch {
                target: wired_target,
                readings,
                firmware: None,
            })),
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11E3)),
        ))
    })
    .unwrap();
    assert_eq!(call_count.get(), 2);
    assert_eq!(
        controls.indexed_readings,
        vec![(
            CapabilityId::MouseDpiStage,
            PatchSelector::Stage { index: 1 },
            Ok(stage1_val.clone())
        )]
    );
    assert_eq!(
        controls.indexed_writable,
        vec![(
            CapabilityId::MouseDpiStage,
            PatchSelector::Stage { index: 1 }
        )]
    );

    // 1. Write stage 0 (not in initial non-indexed d.settings) using reused controls.binding.
    let stage0 = PatchSelector::Stage { index: 0 };
    let stage0_before = stage_setting(800, 800);
    let stage0_after = stage_setting(1200, 1200);
    let res = apply_direct_rechecked(
        &root,
        package,
        &controls.binding,
        SettingValue::Indexed {
            selector: stage0.clone(),
            setting: stage0_before.clone(),
        },
        SettingValue::Indexed {
            selector: stage0.clone(),
            setting: stage0_after,
        },
        || Ok(()),
        |req| {
            let parsed = decode::<Body<Command>>(req).unwrap().body();
            let outcome = match parsed.outcome {
                Command::Snapshot { .. } => Outcome::Snapshot(ScopedReadback {
                    value: WireValue::Standard(stage0_before.clone()),
                    writable: true,
                    context: None,
                }),
                Command::Commit { .. } => Outcome::Committed(ApplyResult::Applied),
                _ => panic!("unexpected command"),
            };
            encode(&Body::with_usb(
                DirectTrust::DirectHid,
                parsed.keys,
                Ok::<_, CapabilityError>(outcome),
                Some(Stamp::DirectHid(generation)),
                Some((0x373B, 0x11E3)),
            ))
        },
    );
    assert_eq!(res, Ok(ApplyResult::Applied));
    assert!(controls.binding.matches_model(&row));

    // 2. Write stage 1 with cached context 77 via production CompareAndCommit single-tx path.
    let stage1 = PatchSelector::Stage { index: 1 };
    let res_ctx = apply_direct_single_tx_with(
        &root,
        package,
        &controls.binding,
        SettingValue::Indexed {
            selector: stage1.clone(),
            setting: stage1_val.clone(),
        },
        SettingValue::Indexed {
            selector: stage1,
            setting: stage_setting(1600, 2000),
        },
        |req| {
            let parsed = decode::<Body<Command>>(req).unwrap().body();
            match parsed.outcome {
                Command::CompareAndCommit { context, .. } => {
                    assert_eq!(context, Some(77));
                }
                _ => panic!("expected CompareAndCommit"),
            }
            encode(&Body::with_usb(
                DirectTrust::DirectHid,
                parsed.keys,
                Ok::<_, CapabilityError>(Outcome::Committed(ApplyResult::Applied)),
                Some(Stamp::DirectHid(generation)),
                Some((0x373B, 0x11E3)),
            ))
        },
    );
    assert_eq!(res_ctx, Ok(ApplyResult::Applied));

    // 3. Invalid non-remappable trigger fails ConstraintViolation without invalidating binding.
    let bad_trigger = PatchSelector::Trigger {
        input: "mouse_left".parse().unwrap(),
        profile: None,
        layer: None,
    };
    let passthrough = Setting::from_value(
        CapabilityId::MouseRemap,
        &Value::TriggerBinding(rigpanel_plugin_api::TriggerBindingValue::Passthrough),
    )
    .unwrap();
    let bad = apply_direct_rechecked(
        &root,
        package,
        &controls.binding,
        SettingValue::Indexed {
            selector: bad_trigger.clone(),
            setting: passthrough.clone(),
        },
        SettingValue::Indexed {
            selector: bad_trigger,
            setting: passthrough,
        },
        || Ok(()),
        |_| panic!("must reject non-remappable trigger before dispatch"),
    );
    assert_eq!(bad, Err(CapabilityError::ConstraintViolation));
    assert!(controls.binding.matches_model(&row));

    // 4. Revoked onboard permission returns PermissionDenied and invalidates binding.
    let new_gen = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: false,
            onboard: false,
        },
    );
    assert_ne!(new_gen, generation);
    let denied = apply_direct_rechecked(
        &root,
        package,
        &controls.binding,
        SettingValue::Indexed {
            selector: stage0.clone(),
            setting: stage0_before.clone(),
        },
        SettingValue::Indexed {
            selector: stage0,
            setting: stage_setting(900, 900),
        },
        || Ok(()),
        |_| panic!("must reject revoked grant before dispatch"),
    );
    assert_eq!(denied, Err(CapabilityError::PermissionDenied));
    assert!(!controls.binding.matches_model(&row));
}
