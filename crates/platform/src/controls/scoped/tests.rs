use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_luau::{
    MockExchange, MockHidTransport, MockVerification,
    diagnostics::{DiagnosticCollector, LogLevel, TraceKind},
};
use std::cell::{Cell, RefCell};

const SOURCE: &str = include_str!("../../../../../plugins/examples/pureaural-demo.rgp.luau");
const PLUGIN_ID: &str = "example.pureaural-demo";
const PILOT: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-peq-direct.rgp");
const FIXTURE: &str =
    include_str!("../../../../../plugins/examples/pureaural-peq-direct.fixture.json");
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
local function read(hid, key)
    if key ~= "setting.beacon" then
        rigpanel.err("unsupported_capability")
    end
    local reply = hid.query(buffer.fromstring(string.char(0x4b, 0x80)), function(candidate)
        return buffer.readu8(candidate, 1) == 0x80
    end)
    return buffer.readu8(reply, 2) == 1
end
return { read = read }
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
    let Entry::External(package) = registry
        .find(CUSTOM_PLUGIN_ID)
        .expect("a pure v3 package loads without standard capabilities")
    else {
        panic!("expected a v3 package");
    };
    package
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

fn beacon_read(value: bool, context: u8) -> MockExchange {
    MockExchange::Query {
        request: vec![0x4b, 0x80],
        replies: vec![vec![0x4b, 0x80, u8::from(value), context]],
    }
}

#[test]
fn pure_custom_package_reads_once_with_only_direct_read_grant() {
    let (_dir, root, registry) = custom_package(CUSTOM_SOURCE);
    let plugins = plugin_dir(&root);
    let package = custom_package_entry(&registry);
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            ..Default::default()
        },
    );
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap()
    .replace("\"keys\":[]", r#""keys":[{"custom":"beacon"}]"#);
    let wire = worker_using(
        &root,
        &plugins,
        target_for(package).unwrap(),
        &request,
        |package, binding, deadline| {
            assert!(matches!(binding, DirectHidTarget::Discover));
            LuauControl::new_direct_simulated(
                package,
                MockHidTransport::new(BINDING, vec![beacon_read(true, 0)]),
                deadline,
            )
        },
    )
    .unwrap();
    let decoded: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let batch = &decoded["scoped"]["outcome"]["Ok"]["settings"];
    let readings = batch["readings"].as_array().expect("scoped read batch");
    assert_eq!(readings.len(), 1);
    assert_eq!(readings[0][0]["custom"], "beacon");
    assert_eq!(readings[0][1]["Ok"]["value"]["bool"], true);
    assert_eq!(readings[0][1]["Ok"]["writable"], false);
    assert!(batch.get("firmware").is_none());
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
        read_direct_with(&root, package, None, None, |request| {
            worker_using(
                &root,
                &plugin_dir(&root),
                target_for(package).unwrap(),
                request,
                |package, _, deadline| {
                    LuauControl::new_direct_simulated(
                        package,
                        MockHidTransport::new(BINDING, vec![beacon_read(true, 0)]),
                        deadline,
                    )
                },
            )
        })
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
fn v3_batch_keeps_ordered_results_for_a_rejection_before_output() {
    for after_query in [false, true] {
        let body = if after_query {
            "if key == 'setting.gain_steps' then rigpanel.err('unsupported_capability') end"
        } else {
            ""
        };
        let early = if after_query {
            ""
        } else {
            "if key == 'setting.gain_steps' then rigpanel.err('unsupported_capability') end"
        };
        let source = CUSTOM_SOURCE
            .replace("[match]", &format!("{MORE_SETTINGS}[match]"))
            .replace(
                "if key ~= \"setting.beacon\" then\n        rigpanel.err(\"unsupported_capability\")\n    end",
                early,
            )
            .replace(
                "return buffer.readu8(reply, 2) == 1",
                &format!("{body}\n    if key == 'setting.mode' then return 'normal' end\n    return buffer.readu8(reply, 2) == 1"),
            )
            .replace("return { read = read }", "return { read = read, encode = function() end }");
        let (_dir, root, registry) = custom_package(&source);
        let package = custom_package_entry(&registry);
        enable_custom(
            &root,
            package,
            ControlPermissions {
                read: true,
                ..Default::default()
            },
        );
        let diagnostics = DiagnosticCollector::new(LogLevel::Error, true);
        let result = read_direct_with(&root, package, None, None, |request| {
            worker_using(
                &root,
                &plugin_dir(&root),
                target_for(package).unwrap(),
                request,
                |package, _, deadline| {
                    LuauControl::new_direct_offline(
                        package,
                        MockHidTransport::new(BINDING, vec![beacon_read(true, 0); 2]),
                        deadline,
                        diagnostics.clone(),
                    )
                },
            )
        });
        if after_query {
            assert!(matches!(result, Err(CapabilityError::Unconfirmed)));
        } else {
            let controls = result.unwrap();
            assert_eq!(
                controls
                    .custom_readings
                    .iter()
                    .map(|(key, value)| (key.id.as_str(), value.clone()))
                    .collect::<Vec<_>>(),
                [
                    ("beacon", Ok(CustomValue::Bool(true))),
                    ("gain_steps", Err(CapabilityError::UnsupportedCapability)),
                    ("mode", Ok(CustomValue::Choice("normal".into()))),
                ]
            );
            assert!(controls.custom_writable.is_empty());
        }
        assert_eq!(
            diagnostics
                .finish()
                .trace
                .entries
                .into_iter()
                .filter(|entry| matches!(entry.kind, TraceKind::Output { .. }))
                .count(),
            2
        );
    }
}

#[test]
fn v3_batch_keeps_confirmed_values_when_compatibility_rejects_before_output() {
    for after_query in [false, true] {
        let source = CUSTOM_SOURCE
            .replace(
                "[[settings]]",
                r#"[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[settings]]
id = "indicator"
label = "Indicator"
group = "General"
type = "bool"
access = "adjust"
readback = "exact"

[[settings]]"#,
            )
            .replace(
                r#"access = "read"
readback = "exact"

[match]"#,
                r#"access = "adjust"
readback = "exact"

[match]"#,
            )
            .replace(
                r#"if key ~= "setting.beacon" then"#,
                r#"if key ~= "setting.beacon" and key ~= "setting.indicator" then"#,
            )
            .replace(
                "return { read = read }",
                &format!(
                    r#"
local checks = 0
local function check_write_support(hid)
    checks += 1
    -- A safe rejection must make the remaining batch read-only without trying again.
    if {after_query} or checks > 1 then
        hid.query(buffer.fromstring(string.char(0x4b, 0x80)), function() return true end)
    end
    rigpanel.err("unsupported_operation")
end
return {{
    read = read,
    check_write_support = check_write_support,
    encode = function() return {{ buffer.fromstring(string.char(0x4b, 1)) }} end,
}}
"#,
                ),
            );
        let (_dir, root, registry) = custom_package(&source);
        let package = custom_package_entry(&registry);
        enable_custom(
            &root,
            package,
            ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
        );
        let result = read_direct_with(&root, package, None, None, |request| {
            worker_using(
                &root,
                &plugin_dir(&root),
                target_for(package).unwrap(),
                request,
                |package, _, deadline| {
                    LuauControl::new_direct_simulated(
                        package,
                        MockHidTransport::new(BINDING, vec![beacon_read(true, 0); 2]),
                        deadline,
                    )
                },
            )
        });
        if after_query {
            assert!(matches!(result, Err(CapabilityError::Unconfirmed)));
        } else {
            let controls = result.unwrap();
            assert_eq!(controls.custom_readings.len(), 2);
            assert!(
                controls
                    .custom_readings
                    .iter()
                    .all(|(_, value)| *value == Ok(CustomValue::Bool(true)))
            );
            assert!(controls.custom_writable.is_empty());
        }
    }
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
        read_direct_with(&root, package, Some(epoch), None, |request| {
            let request = decode::<Body<Command>>(request).unwrap().body();
            assert!(matches!(request.outcome, Command::ReadAll { .. }));
            assert!(request.keys == keys);
            encode(reply)
        })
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
                // Validation must not hide a malformed reply behind an early
                // per-item error.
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
fn direct_adjust_and_onboard_grants_do_not_cross_at_the_host_or_worker() {
    let source = CUSTOM_SOURCE
        .replace("[match]", &format!("{MORE_SETTINGS}[match]"))
        .replace(
            "    if key ~= \"setting.beacon\" then\n        rigpanel.err(\"unsupported_capability\")\n    end\n",
            "",
        )
        .replace(
            "return buffer.readu8(reply, 2) == 1",
            r#"if key == "setting.gain_steps" then return -2 end
    if key == "setting.mode" then return "normal" end
    return buffer.readu8(reply, 2) == 1"#,
        )
        .replace(
            "return { read = read }",
            r#"return {
    read = read,
    encode = function() return { buffer.fromstring(string.char(0x4b, 1)) } end,
}"#,
        );
    let (_dir, root, registry) = custom_package(&source);
    let package = custom_package_entry(&registry);
    let target = target_for(package).unwrap();
    let plugins = plugin_dir(&root);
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
        let controls = read_direct_with(&root, package, None, None, |request| {
            worker_using(&root, &plugins, target, request, |p, _, deadline| {
                LuauControl::new_direct_simulated(
                    p,
                    MockHidTransport::new(BINDING, vec![beacon_read(false, 0); 3]),
                    deadline,
                )
            })
        })
        .unwrap();
        assert_eq!(controls.custom_writable, [key(allowed)]);
        let value = |value| SettingValue::Custom {
            key: key(denied),
            value,
        };
        assert_eq!(
            apply_direct_with(
                &root,
                package,
                &controls.binding,
                value(before.clone()),
                value(desired.clone()),
                |_| panic!("host must reject the other write scope before dispatch"),
            ),
            Err(CapabilityError::PermissionDenied)
        );
        for command in [
            Command::Snapshot { target: BINDING },
            Command::Commit {
                target: BINDING,
                before: WireValue::Custom(before.clone()),
                desired: WireValue::Custom(desired.clone()),
                context: None,
            },
        ] {
            let request = encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Custom(denied.into())],
                command,
                Some(Stamp::DirectHid(generation)),
            ))
            .unwrap();
            let reply = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
                &root,
                &plugins,
                target,
                &request,
                |_, _, _| panic!("worker must reject the other write scope before opening HID"),
            )
            .unwrap();
            assert!(matches!(
                decode::<Body<Result<Outcome, CapabilityError>>>(&reply)
                    .unwrap()
                    .body()
                    .outcome,
                Err(CapabilityError::PermissionDenied)
            ));
        }
    }
}

#[test]
fn custom_commit_compares_context_checks_grant_and_never_replays_after_uncertain_readback() {
    let source = CUSTOM_SOURCE
        .replace(r#"access = "read""#, r#"access = "adjust""#)
        .replace(
            "return buffer.readu8(reply, 2) == 1",
            "return buffer.readu8(reply, 2) == 1, buffer.readu8(reply, 3)",
        )
        .replace(
            "return { read = read }",
            r#"
local function encode(key, value, context)
    if key ~= "setting.beacon" or type(value) ~= "boolean" or context ~= 42 then
        rigpanel.err("constraint_violation")
    end
    return {{ report = buffer.fromstring(string.char(0x4b, 1, if value then 1 else 0)), after_ms = 20 }}
end
return { read = read, encode = encode }
"#,
        );
    let (_dir, root, registry) = custom_package(&source);
    let plugins = plugin_dir(&root);
    let package = custom_package_entry(&registry);
    let permissions = ControlPermissions {
        read: true,
        adjust: true,
        onboard: false,
    };
    enable_custom(&root, package, permissions);
    let target = target_for(package).unwrap();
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
    let controls = || {
        read_direct_with(&root, package, None, None, |request| {
            worker_using(&root, &plugins, target, request, |package, _, deadline| {
                LuauControl::new_direct_simulated(
                    package,
                    MockHidTransport::new(BINDING, vec![beacon_read(false, 42)]),
                    deadline,
                )
            })
        })
        .unwrap()
    };
    for (context, after, target_lost, wanted, output) in [
        (
            42,
            true,
            false,
            Ok(ApplyResult::Applied),
            &["4b80", "4b80", "4b0101", "4b80"][..],
        ),
        (
            42,
            false,
            false,
            Ok(ApplyResult::Unconfirmed),
            &["4b80", "4b80", "4b0101", "4b80"],
        ),
        (
            42,
            true,
            true,
            Ok(ApplyResult::Unconfirmed),
            &["4b80", "4b80", "4b0101"],
        ),
        (
            43,
            false,
            false,
            Err(CapabilityError::ExternalChange),
            &["4b80"],
        ),
    ] {
        let controls = controls();
        assert!(controls.can_write_custom(&key));
        let calls = Cell::new(0);
        let traces = RefCell::new(Vec::new());
        let result =
            apply_direct_with(
                &root,
                package,
                &controls.binding,
                off.clone(),
                on.clone(),
                |request| {
                    calls.set(calls.get() + 1);
                    let request_body = decode::<Body<Command>>(request).unwrap().body();
                    let steps = match request_body.outcome {
                        Command::Snapshot { target: BINDING } => vec![beacon_read(false, context)],
                        Command::Commit {
                            target: BINDING,
                            context: Some(42),
                            ..
                        } if context == 42 => {
                            let mut steps = vec![
                                beacon_read(false, 42),
                                MockExchange::TimedSend {
                                    request: vec![0x4b, 1, 1],
                                    after_ms: 20,
                                },
                            ];
                            if !target_lost {
                                steps.push(beacon_read(after, 42));
                            }
                            steps
                        }
                        _ => panic!("unexpected dispatch after snapshot"),
                    };
                    let diagnostic = DiagnosticCollector::new(LogLevel::Debug, true);
                    let response =
                        worker_using(&root, &plugins, target, request, |p, bind, deadline| {
                            assert!(matches!(bind, DirectHidTarget::Bound(BINDING)));
                            let mut mock = MockHidTransport::new(BINDING, steps);
                            if target_lost {
                                // Lose the connection generation in the wait after the setting.
                                mock = mock.with_verification_error(
                                    MockVerification::AfterWait,
                                    CapabilityError::TargetInvalid,
                                );
                            }
                            LuauControl::new_direct_offline(p, mock, deadline, diagnostic.clone())
                        });
                    traces.borrow_mut().extend(
                        diagnostic.finish().trace.entries.into_iter().filter_map(
                            |event| match event.kind {
                                TraceKind::Output { frame, .. } => Some(frame.hex),
                                _ => None,
                            },
                        ),
                    );
                    response
                },
            );
        assert_eq!(result, wanted);
        assert_eq!(calls.get(), if context == 42 { 2 } else { 1 });
        assert_eq!(*traces.borrow(), output);
        if wanted != Ok(ApplyResult::Applied) {
            let copy = controls.binding.clone();
            assert_eq!(
                apply_direct_with(&root, package, &copy, off.clone(), on.clone(), |_| {
                    panic!("invalidated binding must not dispatch")
                }),
                Err(CapabilityError::TargetInvalid)
            );
        }
    }

    let controls = controls();
    let foreign = CustomSettingKey {
        plugin_id: "example.other-owner".into(),
        ..key.clone()
    };
    assert_eq!(
        apply_custom_setting(
            &controls.binding,
            &foreign,
            &CustomValue::Bool(false),
            CustomValue::Bool(true)
        ),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(
        apply_direct_with(
            &root,
            package,
            &controls.binding,
            off.clone(),
            setting(CustomValue::Integer(1)),
            |_| panic!("wrong type must not reach the worker")
        ),
        Err(CapabilityError::ConstraintViolation)
    );
    enable_custom(&root, package, permissions);
    assert_eq!(
        apply_direct_with(&root, package, &controls.binding, off, on, |_| {
            panic!("reauthorizing the same package must not reuse the old binding")
        }),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn new_model_needs_exact_direct_authority_before_worker_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    let path = plugins.join("test.rgp.luau");
    fs::write(&path, SOURCE.replace("0x3302", "0x7777")).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("test package");
    };
    let cap = CapabilityId::AudioDeviceVolume;
    let command = Command::ReadAll {
        epoch: None,
        target: None,
    };
    let mut request = Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(cap)],
        command,
        None,
    );
    let target = target_for(package).unwrap();
    let opened = Cell::new(false);
    let run = |req: &Body<Command>, steps| {
        let wire = worker_using(
            &root,
            &plugins,
            target,
            &encode(req).unwrap(),
            |p, _, deadline| {
                opened.set(true);
                LuauControl::new_direct_simulated(
                    p,
                    MockHidTransport::new(BINDING, steps),
                    deadline,
                )
            },
        )
        .unwrap();
        decode::<Body<Result<Outcome, CapabilityError>>>(&wire)
            .unwrap()
            .body()
            .outcome
    };
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join(format!("{PLUGIN_ID}.external.inspect.grant")),
        format!(
            "RigPanel-Luau-Grant-1\n{PLUGIN_ID}\n{}\n{}\ninspect\n",
            package.manifest().grant_version,
            package.content_sha256()
        ),
    )
    .unwrap();
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::PermissionDenied)
    ));
    assert!(!opened.get());
    let (initial, _) = direct_grants::current(&root, package).unwrap();
    let allow_read = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..Default::default()
        },
        ..Default::default()
    };
    direct_grants::save(&root, package, initial, allow_read).unwrap();
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    request.body_mut().generation = Some(Stamp::DirectHid(generation));
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    assert!(!opened.get(), "missing a declared batch key must not open");
    request
        .body_mut()
        .keys
        .push(Key::Standard(CapabilityId::AudioOutputGain));
    let verified_wire = encode(&request)
        .unwrap()
        .replace(r#""trust":"direct_hid""#, r#""trust":"verified""#);
    let verified_reply = worker_using(&root, &plugins, target, &verified_wire, |p, _, deadline| {
        opened.set(true);
        LuauControl::new_direct_simulated(p, MockHidTransport::new(BINDING, vec![]), deadline)
    })
    .unwrap();
    assert!(matches!(
        decode::<Body<Result<Outcome, CapabilityError>>>(&verified_reply)
            .unwrap()
            .body()
            .outcome,
        Err(CapabilityError::UnsupportedOperation)
    ));
    assert!(!opened.get(), "a different route must not reuse the grant");
    let mut volume = vec![0; 64];
    let mut gain = vec![0; 64];
    volume[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 2, 45]);
    gain[..5].copy_from_slice(&[0x4b, 0x80, 0x19, 0, 2]);
    let batch = run(
        &request,
        vec![
            MockExchange::Query {
                request: volume[..3].to_vec(),
                replies: vec![volume],
            },
            MockExchange::Query {
                request: gain[..3].to_vec(),
                replies: vec![gain],
            },
        ],
    )
    .unwrap();
    assert!(opened.get());
    let Outcome::Settings(batch) = batch else {
        panic!("expected normal read batch");
    };
    assert_eq!(batch.target, BINDING);
    assert!(batch.firmware.is_none());
    assert_eq!(batch.readings.len(), 2);
    assert_eq!(
        batch.readings[0].1.as_ref().unwrap().value,
        WireValue::Standard(Setting::DeviceVolume(45))
    );
    assert!(
        batch
            .readings
            .iter()
            .all(|(_, item)| !item.as_ref().unwrap().writable)
    );

    // Reject invalid versions, repeated or out-of-order keys, and stale
    // desktop evidence before permitting any report traffic.
    opened.set(false);
    request.body_mut().version = 2;
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedOperation)
    ));
    assert!(!opened.get());
    request.body_mut().version = VERSION;
    request.body_mut().keys.swap(0, 1);
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    request.body_mut().keys.swap(0, 1);
    request.body_mut().keys[1] = Key::Standard(cap);
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    assert!(!opened.get());
    request.body_mut().keys[1] = Key::Standard(CapabilityId::AudioOutputGain);
    let epoch = DiscoveryEvidence {
        arrivals: vec![(253, 8731)],
        power: [20, 30],
    };
    request.body_mut().outcome = Command::ReadAll {
        epoch: Some(epoch),
        target: None,
    };
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::TargetInvalid)
    ));
    assert!(
        opened.get(),
        "open proved current binding; reject it before any query"
    );

    opened.set(false);
    direct_grants::save(&root, package, generation, allow_read).unwrap();
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::PermissionDenied)
    ));
    assert!(
        !opened.get(),
        "re-authorizing the same hash expires the worker request"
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
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("test package");
    };
    let other = registry.find(OTHER_ID).unwrap();
    enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let target = target_for(package).unwrap();
    let query = |prefix: &[u8]| {
        let mut reply = vec![0; 64];
        reply[..prefix.len()].copy_from_slice(prefix);
        MockExchange::Query {
            request: prefix[..3].to_vec(),
            replies: vec![reply],
        }
    };
    let volume = |value| query(&[0x4b, 0x80, 0x85, 2, value]);
    let firmware = || query(&[0x4b, 0x80, 0x0c, 3, b'0', b'.', b'5']);
    let controls = read_direct_with(&root, package, None, None, |request| {
        worker_using(&root, &plugins, target, request, |package, _, deadline| {
            LuauControl::new_direct_simulated(
                package,
                MockHidTransport::new(
                    BINDING,
                    vec![volume(45), firmware(), query(&[0x4b, 0x80, 0x19, 0, 2])],
                ),
                deadline,
            )
        })
    })
    .unwrap();
    assert!(controls.writable.contains(&CapabilityId::AudioDeviceVolume));

    let dispatches = Cell::new(0);
    let opens = Cell::new(0);
    let apply = || {
        apply_direct_with(
            &root,
            package,
            &controls.binding,
            SettingValue::Standard(Setting::DeviceVolume(45)),
            SettingValue::Standard(Setting::DeviceVolume(46)),
            |request| {
                dispatches.set(dispatches.get() + 1);
                assert!(matches!(
                    lock(&root, other, false),
                    Err(CapabilityError::Busy)
                ));
                worker_using(&root, &plugins, target, request, |p, bound, deadline| {
                    opens.set(opens.get() + 1);
                    assert!(matches!(bound, DirectHidTarget::Bound(BINDING)));
                    assert!(matches!(
                        lock(&root, other, true),
                        Err(CapabilityError::Busy)
                    ));
                    let mut steps = vec![volume(45), firmware()];
                    if matches!(
                        decode::<Body<Command>>(request).unwrap().body().outcome,
                        Command::Commit { .. }
                    ) {
                        steps.extend([
                            MockExchange::Send {
                                request: vec![0x4b, 1, 0x85, 1, 46],
                            },
                            volume(46),
                        ]);
                    }
                    LuauControl::new_direct_simulated(
                        p,
                        MockHidTransport::new(BINDING, steps),
                        deadline,
                    )
                })
            },
        )
    };
    // The old host and worker know these on-disk names independently of the
    // current catalog or which external plugin has the user's authorization.
    for (name, dispatched) in [
        ("nicehck.pureaural.host.lock", 0),
        ("nicehck.pureaural.worker.lock", 1),
    ] {
        let legacy = fs::File::create(dir.path().join("locks").join(name)).unwrap();
        legacy.try_lock().unwrap();
        assert_eq!(apply(), Err(CapabilityError::Busy), "{name}");
        assert_eq!(dispatches.get(), dispatched);
        assert_eq!(opens.get(), 0, "busy model must produce no output");
    }
    assert_eq!(apply(), Ok(ApplyResult::Applied));
    assert_eq!(dispatches.get(), 3);
    assert_eq!(opens.get(), 2);
}

fn escaped_report(bytes: &str) -> Vec<u8> {
    let (pairs, remainder) = bytes.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[derive(Deserialize)]
struct PilotFixture {
    cases: Vec<PilotCase>,
}

#[derive(Deserialize)]
struct PilotCase {
    before: rigpanel_plugin_api::Value,
    write: Option<rigpanel_plugin_api::Value>,
    exchanges: Vec<PilotExchange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PilotExchange {
    Query {
        request: String,
        replies: Vec<String>,
    },
    Send {
        request: String,
        after_ms: u8,
    },
    CleanInputTimeout {
        request: String,
    },
}

impl From<PilotExchange> for MockExchange {
    fn from(exchange: PilotExchange) -> Self {
        match exchange {
            PilotExchange::Query { request, replies } => Self::Query {
                request: escaped_report(&request),
                replies: replies.iter().map(|reply| escaped_report(reply)).collect(),
            },
            PilotExchange::Send { request, after_ms } => Self::TimedSend {
                request: escaped_report(&request),
                after_ms,
            },
            PilotExchange::CleanInputTimeout { request } => Self::CleanInputTimeout {
                request: escaped_report(&request),
            },
        }
    }
}

#[test]
fn pureaural_peq_uses_timed_settings_and_confirms_before_dac_without_replay() {
    let package = rigpanel_plugin_luau::loader::parse(
        rigpanel_plugin_luau::loader::PackageFormat::Zip,
        PILOT,
    )
    .unwrap();
    let peq = CapabilityId::AudioPeq;
    let test = serde_json::from_str::<PilotFixture>(FIXTURE)
        .unwrap()
        .cases
        .remove(0);
    let before = Setting::from_value(peq, &test.before).unwrap();
    let desired = Setting::from_value(peq, &test.write.unwrap()).unwrap();
    let body = Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(peq)],
        Command::Commit {
            target: BINDING,
            before: WireValue::Standard(before.clone()),
            desired: WireValue::Standard(desired.clone()),
            context: Some(7),
        },
        None,
    )
    .body();
    let supported = ControlPermissions {
        read: true,
        adjust: false,
        onboard: true,
    };
    let steps = test
        .exchanges
        .into_iter()
        .map(MockExchange::from)
        .collect::<Vec<_>>();
    assert_eq!(steps.len(), 64);
    let timed = |index, expected: &[u8]| match &steps[index] {
        MockExchange::TimedSend { request, after_ms } => request == expected && *after_ms == 20,
        _ => false,
    };
    assert!(timed(35, &[0x4b, 1, 1]));
    assert!(
        matches!(&steps[36], MockExchange::CleanInputTimeout { request } if request == &[0x4b, 0x80, 3])
    );
    assert!(timed(39, &[0x4b, 1, 3, 2, 0, 0xfd]));
    let execute =
        |steps, command: &Scoped<Command>, guard: &dyn Fn() -> Result<(), CapabilityError>| {
            let mut device = LuauControl::new_direct_simulated(
                &package,
                MockHidTransport::new(BINDING, steps),
                Instant::now() + DEVICE_BUDGET,
            )
            .unwrap();
            let result = run_direct(&package, &mut device, command, supported, guard);
            let wrote = device.setting_may_have_submitted();
            assert!(
                device.into_transport().into_inner().is_complete(),
                "unexpected or unconsumed I/O"
            );
            (result, wrote)
        };
    let normal: Vec<_> = (1..12)
        .chain(23..36)
        .chain([37])
        .chain(39..41)
        .chain(42..53)
        .map(|i| steps[i].clone())
        .collect();
    assert_eq!(normal.len(), 38);
    for trace in [normal.clone(), steps.clone()] {
        assert!(matches!(
            execute(trace, &body, &|| Ok(())),
            (Ok(Outcome::Committed(ApplyResult::Applied)), true)
        ));
    }

    // Same curve uses just a snapshot plus compatibility, with zero settings.
    let same = Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(peq)],
        Command::Commit {
            target: BINDING,
            before: WireValue::Standard(before.clone()),
            desired: WireValue::Standard(before),
            context: Some(7),
        },
        None,
    )
    .body();
    assert!(matches!(
        execute(normal[..12].to_vec(), &same, &|| Ok(())),
        (Ok(Outcome::Committed(ApplyResult::AlreadySet)), false)
    ));

    let mut incompatible = normal[..12].to_vec();
    if let MockExchange::Query { replies, .. } = &mut incompatible[11] {
        replies[0][6] = b'6';
    }
    assert!(matches!(
        execute(incompatible, &body, &|| Ok(())),
        (Err(CapabilityError::UnsupportedFirmware), false)
    ));
    assert!(matches!(
        execute(normal[..12].to_vec(), &body, &|| Err(
            CapabilityError::PermissionDenied
        )),
        (Err(CapabilityError::Unconfirmed), false)
    ));

    // Lost response to the Flash readiness probe and unconfirmed read
    // cancellation stop before the DAC write. No setting or Flash is replayed.
    for (error, expected) in [
        (CapabilityError::TimedOut, CapabilityError::Unconfirmed),
        (
            CapabilityError::CleanupPending,
            CapabilityError::CleanupPending,
        ),
    ] {
        let mut interrupted = steps[..36].to_vec();
        interrupted.push(MockExchange::FailedQuery {
            request: vec![0x4b, 0x80, 3],
            error,
            submitted: true,
        });
        assert!(matches!(
            execute(interrupted, &body, &|| Ok(())),
            (Err(actual), true) if actual == expected
        ));
    }

    // A complete, individually valid second read differs by DAC gain
    // and its ten accompanying offsets after the write-side retry.
    let mut changed = steps[..53].to_vec();
    changed.extend(steps[1..12].iter().cloned());
    assert!(matches!(
        execute(changed, &body, &|| Ok(())),
        (Err(CapabilityError::Unconfirmed), true)
    ));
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
            target: BINDING,
            contexts: vec![(SettingKey::Custom(key.clone()), 7001)],
            direct: Some(DirectBinding {
                generation,
                settings: vec![Key::Custom(key.id.clone())],
            }),
            active: Arc::new(AtomicBool::new(true)),
        };
        let clone = binding.clone();
        let calls = Cell::new(0);
        let result = apply_direct_with(
            &root,
            package,
            &binding,
            value(false),
            value(true),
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
fn live_scoped_error_contains_no_script_report_or_device_identifier() {
    const MARKER: &str = "SECRET_FIXTURE_RAW_MARKER";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    let source = SOURCE.replace("0x3302", "0x7777").replace(
        "    return buffer.readu8(report, 4)",
        &format!("    rigpanel.log('info', '{MARKER}'); error(buffer.tostring(report))"),
    );
    fs::write(plugins.join(format!("{MARKER}.rgp.luau")), source).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("test package");
    };
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        generation,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    let body = Body::new(
        DirectTrust::DirectHid,
        vec![
            Key::Standard(CapabilityId::AudioDeviceVolume),
            Key::Standard(CapabilityId::AudioOutputGain),
        ],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    );
    let wire = worker_using(
        &root,
        &plugins,
        target_for(package).unwrap(),
        &encode(&body).unwrap(),
        |p, _, deadline| {
            let mut response = vec![0; 64];
            response[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 2, 45]);
            response[5..5 + MARKER.len()].copy_from_slice(MARKER.as_bytes());
            LuauControl::new_direct_simulated(
                p,
                MockHidTransport::new(
                    BINDING,
                    vec![MockExchange::Query {
                        request: vec![0x4b, 0x80, 0x85],
                        replies: vec![response],
                    }],
                ),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(!wire.contains(MARKER) && !wire.contains("8732"));
    assert!(!wire.contains("4b8085") && !wire.contains("rgp.luau"));
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&wire)
        .unwrap()
        .body();
    assert!(matches!(reply.outcome, Err(CapabilityError::Unconfirmed)));
}

#[test]
fn issue_23_scoped_worker_rejects_verified_trust_and_legacy_grants_before_opening_hid() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir_all(&plugins).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(plugins.join("demo.rgp.luau"), SOURCE).unwrap();

    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("expected external package");
    };
    let hash = package.content_sha256();
    let grant_version = package.manifest().grant_version;
    for scope in ["inspect", "read", "adjust", "onboard", "control"] {
        fs::write(
            root.join(format!("{PLUGIN_ID}.external.{scope}.grant")),
            format!("RigPanel-Luau-Grant-1\n{PLUGIN_ID}\n{grant_version}\n{hash}\n{scope}\n"),
        )
        .unwrap();
    }
    let generation = enable_custom(
        &root,
        package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let target = target_for(package).unwrap();
    let gen_json = serde_json::to_string(&Stamp::DirectHid(generation)).unwrap();

    let verified_trust = format!(
        r#"{{"scoped":{{"version":1,"trust":"verified","keys":[{{"standard":"audio.device.volume"}},{{"standard":"audio.output.gain"}}],"generation":{gen_json},"outcome":{{"read_all":{{"epoch":null,"target":null}}}}}}}}"#
    );
    let verified_stamp = r#"{"scoped":{"version":1,"trust":"verified","keys":[{"standard":"audio.device.volume"}],"generation":{"verified":1},"outcome":{"read_all":{"epoch":null,"target":null}}}}"#.to_owned();
    let read_after_verified = format!(
        r#"{{"scoped":{{"version":1,"trust":"direct_hid","keys":[{{"standard":"audio.device.volume"}},{{"standard":"audio.output.gain"}}],"generation":{gen_json},"outcome":{{"read_after_verified":{{"epoch":{{"power":[0,0],"arrivals":[]}},"target":[0,0,0,0,0,0,0,0]}}}}}}}}"#
    );

    for raw in [verified_trust, verified_stamp, read_after_verified] {
        let opened = Cell::new(false);
        let wire = worker_using(&root, &plugins, target, &raw, |p, _, deadline| {
            opened.set(true);
            LuauControl::new_direct_simulated(p, MockHidTransport::new(BINDING, vec![]), deadline)
        })
        .unwrap();
        assert!(
            !opened.get(),
            "legacy Verified scoped JSON opened HID: {raw}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(
            parsed["scoped"]["outcome"]["Err"],
            serde_json::json!("unsupported_operation"),
            "raw request: {raw}, reply: {wire}"
        );
    }

    assert!(matches!(
        controls_in(&root, Entry::External(package), |_| {
            panic!("legacy Verified controls_in must not open worker");
        }),
        Err(CapabilityError::UnsupportedOperation)
    ));
}

#[test]
fn issue_23_independent_direct_hid_denial_paths_cover_inspect_read_adjust_and_onboard() {
    let source = CUSTOM_SOURCE
        .replace(
            "[[settings]]",
            "[[capabilities]]\nid = \"device.firmware_version\"\ntype = \"firmware_version\"\naccess = \"read\"\nreadback = \"exact\"\n\n[[settings]]",
        )
        .replace("[match]", &format!("{MORE_SETTINGS}[match]"))
        .replace("if key ~= \"setting.beacon\" then\n        rigpanel.err(\"unsupported_capability\")\n    end\n", "")
        .replace(
            "return { read = read }",
            "return { inspect = function() return '0.5' end, read = read, encode = function() return { buffer.fromstring(string.char(0x4b, 1)) } end }",
        );
    let (_dir, root, registry) = custom_package(&source);
    fs::create_dir_all(&root).unwrap();
    let plugins = plugin_dir(&root);
    let package = custom_package_entry(&registry);
    let target = target_for(package).unwrap();
    let hash = package.content_sha256();
    let grant_version = package.manifest().grant_version;

    // Seed legacy Verified grants for all scopes; none may grant any DirectHid scope.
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
    let no_inspect = grant(PluginPermissions {
        inspect: false,
        settings: ControlPermissions {
            read: true,
            adjust: true,
            onboard: true,
        },
        background_battery: false,
    });
    assert_eq!(
        inspect_direct_with(&root, package, |_| panic!("inspect host open denied")),
        Err(CapabilityError::PermissionDenied)
    );
    let inspect_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::Inspect,
        Some(Stamp::DirectHid(no_inspect)),
    ))
    .unwrap();
    let wire =
        worker_using::<MockHidTransport>(&root, &plugins, target, &inspect_req, |_, _, _| {
            panic!("inspect worker open denied")
        })
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
        serde_json::json!("permission_denied")
    );

    // 2. Deny read when only inspect granted.
    let only_inspect = grant(PluginPermissions {
        inspect: true,
        settings: ControlPermissions::default(),
        background_battery: false,
    });
    assert!(matches!(
        read_direct_with(&root, package, None, None, |_| panic!(
            "read host open denied"
        )),
        Err(CapabilityError::PermissionDenied)
    ));
    let read_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Custom("beacon".into())],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(only_inspect)),
    ))
    .unwrap();
    let wire = worker_using::<MockHidTransport>(&root, &plugins, target, &read_req, |_, _, _| {
        panic!("read worker open denied")
    })
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
        serde_json::json!("permission_denied")
    );

    // 3. Deny adjust (gain_steps) when inspect + read + onboard granted, and
    // 4. Deny onboard (mode) when inspect + read + adjust granted.
    let key = |id: &str| CustomSettingKey {
        plugin_id: CUSTOM_PLUGIN_ID.into(),
        id: id.into(),
    };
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
    no_direct_row.installed = true;
    no_direct_row.control_permissions.read = true;
    no_direct_row.direct_permissions.settings.read = false;
    assert_eq!(
        controls_for_settings(&no_direct_row).err(),
        Some(SettingsReadError {
            path: TrustPath::DirectHid,
            error: CapabilityError::PermissionDenied,
        })
    );
    let mut battery_bypass_row = row.clone();
    battery_bypass_row.power_source = PowerSource::Battery;
    battery_bypass_row.battery_available = true;
    battery_bypass_row.installed = true;
    battery_bypass_row.control_permissions.read = true;
    battery_bypass_row.direct_available.background_battery = false;
    assert_eq!(
        read_device_battery(&battery_bypass_row),
        Err(CapabilityError::UnsupportedCapability)
    );

    assert!(!row.installed && !row.control_permissions.read);
    assert_eq!(
        row.direct_permissions,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: false,
        }
    );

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
            target: BINDING,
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
            apply_direct_with(
                &root,
                package,
                &binding,
                setting(denied_before.clone()),
                setting(denied_desired.clone()),
                |_| panic!("host write scope denial must not dispatch")
            ),
            Err(CapabilityError::PermissionDenied)
        );
        let commit_req = encode(&Body::new(
            DirectTrust::DirectHid,
            vec![Key::Custom(denied_id.into())],
            Command::Commit {
                target: BINDING,
                before: WireValue::Custom(denied_before),
                desired: WireValue::Custom(denied_desired),
                context: None,
            },
            Some(Stamp::DirectHid(write_gen)),
        ))
        .unwrap();
        let wire =
            worker_using::<MockHidTransport>(&root, &plugins, target, &commit_req, |_, _, _| {
                panic!("worker write scope denial must not open HID")
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
            serde_json::json!("permission_denied")
        );
    }
}
