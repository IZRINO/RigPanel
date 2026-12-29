use super::*;
use rigpanel_plugin_api::{CustomValue, Setting, mock::MockExchange};
use rigpanel_plugin_host::protocol::{
    DiscoveryEvidence, Generation, PluginPermissions, scoped_wire::WireValue,
};
use rigpanel_plugin_luau::{
    MockHidTransport, MockVerification,
    diagnostics::{DiagnosticCollector, LogLevel, TraceKind},
};
use serde::Deserialize;
use std::{
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
};

pub(super) const SOURCE: &str =
    include_str!("../../../../plugins/examples/pureaural-demo.rgp.luau");
pub(super) const PLUGIN_ID: &str = "example.pureaural-demo";
pub(super) const PILOT: &[u8] =
    include_bytes!("../../../../plugins/examples/pureaural-peq-direct.rgp");
const FIXTURE: &str =
    include_str!("../../../../plugins/examples/pureaural-peq-direct.fixture.json");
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

pub(super) fn plugin_dir(grants: &Path) -> PathBuf {
    grants.with_file_name("plugins")
}

pub(super) fn install_source(
    filename: &str,
    bytes: &[u8],
) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir_all(&plugins).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(plugins.join(filename), bytes).unwrap();
    (dir, root, plugins)
}

pub(super) fn scan_package(plugins: &Path, plugin_id: &str) -> Package {
    loader::scan_control_plane(plugins)
        .unwrap()
        .packages
        .into_iter()
        .find(|pkg| pkg.manifest().plugin_id == plugin_id)
        .expect("expected fixture package")
}

/// Write a DirectHid v2 grant record and matching revision counter directly in
/// the temp grants root so worker tests stay independent of `rigpanel-platform`.
pub(super) fn save_grant(
    root: &Path,
    package: &Package,
    permissions: PluginPermissions,
) -> Generation {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let rev = grant_reader::revision(root, id).unwrap();
    let next_seq = rev.direct_sequence + 1;
    let next_rev = serde_json::json!({
        "prior": {
            "package": rev.package,
            "settings": rev.settings,
            "session": rev.session,
            "direct_sequence": next_seq,
        },
        "publishing": null,
    });
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join(format!("{id}.external-revision.json")),
        serde_json::to_vec(&next_rev).unwrap(),
    )
    .unwrap();
    let record = serde_json::json!({
        "version": 2,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": {
            "package": rev.package,
            "grant": next_seq,
            "observations": {
                "inspect": permissions.inspect.then_some(next_seq),
                "read": permissions.settings.read.then_some(next_seq),
            },
        },
        "permissions": permissions,
    });
    fs::write(
        root.join(format!("{id}.external.direct-hid.v2.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    grant_reader::current_direct(root, manifest, package.content_sha256())
        .unwrap()
        .0
}

pub(super) fn save_legacy_v1_grant(
    root: &Path,
    package: &Package,
    permissions: PluginPermissions,
) -> (PathBuf, Vec<u8>, Generation) {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let rev = grant_reader::revision(root, id).unwrap();
    let next_seq = rev.direct_sequence + 1;
    let next_rev = serde_json::json!({
        "prior": {
            "package": rev.package,
            "settings": rev.settings,
            "session": rev.session,
            "direct_sequence": next_seq,
        },
        "publishing": null,
    });
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join(format!("{id}.external-revision.json")),
        serde_json::to_vec(&next_rev).unwrap(),
    )
    .unwrap();
    let record = serde_json::json!({
        "version": 1,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": { "package": rev.package, "grant": next_seq },
        "permissions": permissions,
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    let path = root.join(format!("{id}.external.direct-hid.json"));
    fs::write(&path, &bytes).unwrap();
    let generation = grant_reader::current_direct(root, manifest, package.content_sha256())
        .unwrap()
        .0;
    (path, bytes, generation)
}

pub(super) fn target_for(package: &Package) -> ExternalTarget<'_> {
    ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256()).unwrap()
}

fn enable_custom(root: &Path, package: &Package, settings: ControlPermissions) -> Generation {
    save_grant(
        root,
        package,
        PluginPermissions {
            settings,
            ..Default::default()
        },
    )
}

fn beacon_read(value: bool, context: u8) -> MockExchange {
    MockExchange::Query {
        request: vec![0x4b, 0x80],
        replies: vec![vec![0x4b, 0x80, u8::from(value), context]],
    }
}

pub(super) fn decode_outcome(wire: &str) -> Result<Outcome, CapabilityError> {
    decode::<Body<Result<Outcome, CapabilityError>>>(wire)
        .unwrap()
        .body()
        .outcome
}

#[test]
fn pure_custom_package_reads_once_with_only_direct_read_grant() {
    let (_dir, root, plugins) = install_source("custom.rgp.luau", CUSTOM_SOURCE.as_bytes());
    let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
    let generation = enable_custom(
        &root,
        &package,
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
        let (_dir, root, plugins) = install_source("custom.rgp.luau", source.as_bytes());
        let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
        let generation = enable_custom(
            &root,
            &package,
            ControlPermissions {
                read: true,
                ..Default::default()
            },
        );
        let request = encode(&Body::new(
            DirectTrust::DirectHid,
            direct_read_keys(package.manifest()),
            Command::ReadAll {
                epoch: None,
                target: None,
            },
            Some(Stamp::DirectHid(generation)),
        ))
        .unwrap();
        let diagnostics = DiagnosticCollector::new(LogLevel::Error, true);
        let mut cache = BytecodeCache::new();
        let wire = worker_using(
            &root,
            &plugins,
            target_for(&package),
            &request,
            &mut cache,
            |package, _bytecode, _, deadline| {
                LuauControl::new_direct_offline(
                    package,
                    MockHidTransport::new(BINDING, vec![beacon_read(true, 0); 2]),
                    deadline,
                    diagnostics.clone(),
                )
            },
        )
        .unwrap();
        let outcome = decode_outcome(&wire);
        if after_query {
            assert!(matches!(outcome, Err(CapabilityError::Unconfirmed)));
        } else {
            let Ok(Outcome::Settings(batch)) = outcome else {
                panic!("expected settings batch, got {:?}", outcome.err());
            };
            assert_eq!(batch.readings.len(), 3);
            assert_eq!(
                batch.readings[0].1.as_ref().unwrap().value,
                WireValue::Custom(CustomValue::Bool(true))
            );
            assert_eq!(
                batch.readings[1].1.as_ref().err(),
                Some(&CapabilityError::UnsupportedCapability)
            );
            assert_eq!(
                batch.readings[2].1.as_ref().unwrap().value,
                WireValue::Custom(CustomValue::Choice("normal".into()))
            );
            assert!(
                batch
                    .readings
                    .iter()
                    .all(|(_, r)| { r.as_ref().map_or(true, |rb| !rb.writable) })
            );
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
        let (_dir, root, plugins) = install_source("custom.rgp.luau", source.as_bytes());
        let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
        let generation = enable_custom(
            &root,
            &package,
            ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
        );
        let request = encode(&Body::new(
            DirectTrust::DirectHid,
            direct_read_keys(package.manifest()),
            Command::ReadAll {
                epoch: None,
                target: None,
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
            |package, bytecode, _, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    package,
                    bytecode,
                    MockHidTransport::new(BINDING, vec![beacon_read(true, 0); 2]),
                    deadline,
                )
            },
        )
        .unwrap();
        let outcome = decode_outcome(&wire);
        if after_query {
            assert!(matches!(outcome, Err(CapabilityError::Unconfirmed)));
        } else {
            let Ok(Outcome::Settings(batch)) = outcome else {
                panic!("expected settings batch");
            };
            assert_eq!(batch.readings.len(), 2);
            assert!(batch.readings.iter().all(|(_, item)| {
                item.as_ref().is_ok_and(|rb| {
                    rb.value == WireValue::Custom(CustomValue::Bool(true)) && !rb.writable
                })
            }));
        }
    }
}

#[test]
fn direct_adjust_and_onboard_grants_do_not_cross_at_the_worker() {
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
    let (_dir, root, plugins) = install_source("custom.rgp.luau", source.as_bytes());
    let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
    let target = target_for(&package);
    let mut cache = BytecodeCache::new();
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
            &package,
            ControlPermissions {
                read: true,
                adjust: allowed == "gain_steps",
                onboard: allowed == "mode",
            },
        );
        for command in [
            Command::Snapshot { target: BINDING },
            Command::Commit {
                target: BINDING,
                before: WireValue::Custom(before.clone()),
                desired: WireValue::Custom(desired.clone()),
                context: None,
            },
            Command::CompareAndCommit {
                target: BINDING,
                expected: WireValue::Custom(before.clone()),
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
                &mut cache,
                |_, _, _, _| panic!("worker must reject the other write scope before opening HID"),
            )
            .unwrap();
            assert!(matches!(
                decode_outcome(&reply),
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
    let (_dir, root, plugins) = install_source("custom.rgp.luau", source.as_bytes());
    let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
    let generation = enable_custom(
        &root,
        &package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let target = target_for(&package);
    let mut cache = BytecodeCache::new();
    for use_compare_and_commit in [false, true] {
        for (context, after, target_lost, wanted, output) in [
            (
                42,
                true,
                false,
                Ok(Outcome::Committed(ApplyResult::Applied)),
                &["4b80", "4b0101", "4b80"][..],
            ),
            (
                42,
                false,
                false,
                Err(CapabilityError::Unconfirmed),
                &["4b80", "4b0101", "4b80"],
            ),
            (
                42,
                true,
                true,
                Err(CapabilityError::Unconfirmed),
                &["4b80", "4b0101"],
            ),
            (
                43,
                false,
                false,
                Err(CapabilityError::ExternalChange),
                &["4b80"],
            ),
        ] {
            let command = if use_compare_and_commit {
                Command::CompareAndCommit {
                    target: BINDING,
                    expected: WireValue::Custom(CustomValue::Bool(false)),
                    desired: WireValue::Custom(CustomValue::Bool(true)),
                    context: Some(42),
                }
            } else {
                Command::Commit {
                    target: BINDING,
                    before: WireValue::Custom(CustomValue::Bool(false)),
                    desired: WireValue::Custom(CustomValue::Bool(true)),
                    context: Some(42),
                }
            };
            let request = encode(&Body::new(
                DirectTrust::DirectHid,
                vec![Key::Custom("beacon".into())],
                command,
                Some(Stamp::DirectHid(generation)),
            ))
            .unwrap();
            let mut steps = vec![beacon_read(false, context)];
            if context == 42 {
                steps.push(MockExchange::TimedSend {
                    request: vec![0x4b, 1, 1],
                    after_ms: 20,
                });
                if !target_lost {
                    steps.push(beacon_read(after, 42));
                }
            }
            let diagnostic = DiagnosticCollector::new(LogLevel::Debug, true);
            let traces = RefCell::new(Vec::new());
            let wire = worker_using(
                &root,
                &plugins,
                target,
                &request,
                &mut cache,
                |p, _bytecode, bind, deadline| {
                    assert!(matches!(bind, DirectHidTarget::Bound(BINDING)));
                    let mut mock = MockHidTransport::new(BINDING, steps);
                    if target_lost {
                        mock = mock.with_verification_error(
                            MockVerification::AfterWait,
                            CapabilityError::TargetInvalid,
                        );
                    }
                    LuauControl::new_direct_offline(p, mock, deadline, diagnostic.clone())
                },
            )
            .unwrap();
            traces
                .borrow_mut()
                .extend(
                    diagnostic
                        .finish()
                        .trace
                        .entries
                        .into_iter()
                        .filter_map(|event| match event.kind {
                            TraceKind::Output { frame, .. } => Some(frame.hex),
                            _ => None,
                        }),
                );
            let actual = decode_outcome(&wire);
            match (&actual, &wanted) {
                (Ok(Outcome::Committed(a)), Ok(Outcome::Committed(b))) => assert_eq!(a, b),
                (Err(a), Err(b)) => assert_eq!(a, b),
                _ => panic!("unexpected commit outcome (compare={use_compare_and_commit})"),
            }
            assert_eq!(*traces.borrow(), output);
        }
    }
}

#[test]
fn new_model_needs_exact_direct_authority_before_worker_opens() {
    let (_dir, root, plugins) = install_source(
        "test.rgp.luau",
        SOURCE.replace("0x3302", "0x7777").as_bytes(),
    );
    let package = scan_package(&plugins, PLUGIN_ID);
    let cap = CapabilityId::AudioDeviceVolume;
    let mut request = Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(cap)],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        None,
    );
    let target = target_for(&package);
    let opened = Cell::new(false);
    let mut cache = BytecodeCache::new();
    let mut run = |req: &Body<Command>, steps| {
        let wire = worker_using(
            &root,
            &plugins,
            target,
            &encode(req).unwrap(),
            &mut cache,
            |p, bytecode, _, deadline| {
                opened.set(true);
                LuauControl::new_direct_simulated_with_bytecode(
                    p,
                    bytecode,
                    MockHidTransport::new(BINDING, steps),
                    deadline,
                )
            },
        )
        .unwrap();
        decode_outcome(&wire)
    };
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
    let generation = enable_custom(
        &root,
        &package,
        ControlPermissions {
            read: true,
            ..Default::default()
        },
    );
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
    let mut verified_cache = BytecodeCache::new();
    let verified_reply = worker_using(
        &root,
        &plugins,
        target,
        &verified_wire,
        &mut verified_cache,
        |p, bytecode, _, deadline| {
            opened.set(true);
            LuauControl::new_direct_simulated_with_bytecode(
                p,
                bytecode,
                MockHidTransport::new(BINDING, vec![]),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&verified_reply),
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
    let _ = enable_custom(
        &root,
        &package,
        ControlPermissions {
            read: true,
            ..Default::default()
        },
    );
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
    let (dir, root, plugins) = install_source("demo.rgp.luau", SOURCE.as_bytes());
    fs::write(
        plugins.join("other.rgp.luau"),
        SOURCE.replace(PLUGIN_ID, OTHER_ID),
    )
    .unwrap();
    let package = scan_package(&plugins, PLUGIN_ID);
    let other = scan_package(&plugins, OTHER_ID);
    let generation = enable_custom(
        &root,
        &package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let request = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(CapabilityId::AudioDeviceVolume)],
        Command::Commit {
            target: BINDING,
            before: WireValue::Standard(Setting::DeviceVolume(45)),
            desired: WireValue::Standard(Setting::DeviceVolume(46)),
            context: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let locks = dir.path().join("locks");
    fs::create_dir_all(&locks).unwrap();
    let legacy = fs::File::create(locks.join("nicehck.pureaural.worker.lock")).unwrap();
    legacy.try_lock().unwrap();
    assert_eq!(
        grant_reader::lock_worker_device(
            &root,
            &other.manifest().plugin_id,
            other.manifest().primary_match().usb()
        )
        .err(),
        Some(CapabilityError::Busy)
    );
    let mut cache = BytecodeCache::new();
    let wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &request,
        &mut cache,
        |_, _, _, _| panic!("busy legacy worker lock must reject before opening HID"),
    )
    .unwrap();
    assert!(matches!(decode_outcome(&wire), Err(CapabilityError::Busy)));
    drop(legacy);
    let _held = grant_reader::lock_worker_device(
        &root,
        &other.manifest().plugin_id,
        other.manifest().primary_match().usb(),
    )
    .unwrap();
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
    let package = rigpanel_plugin_package::loader::parse(
        rigpanel_plugin_package::loader::PackageFormat::Zip,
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

    let mut changed = steps[..53].to_vec();
    changed.extend(steps[1..12].iter().cloned());
    assert!(matches!(
        execute(changed, &body, &|| Ok(())),
        (Err(CapabilityError::Unconfirmed), true)
    ));
}

#[test]
fn live_scoped_error_contains_no_script_report_or_device_identifier() {
    const MARKER: &str = "SECRET_FIXTURE_RAW_MARKER";
    let source = SOURCE.replace("0x3302", "0x7777").replace(
        "    return buffer.readu8(report, 4)",
        &format!("    rigpanel.log('info', '{MARKER}'); error(buffer.tostring(report))"),
    );
    let (_dir, root, plugins) = install_source(&format!("{MARKER}.rgp.luau"), source.as_bytes());
    let package = scan_package(&plugins, PLUGIN_ID);
    let generation = enable_custom(
        &root,
        &package,
        ControlPermissions {
            read: true,
            ..Default::default()
        },
    );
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
    let mut cache = BytecodeCache::new();
    let wire = worker_using(
        &root,
        &plugins,
        target_for(&package),
        &encode(&body).unwrap(),
        &mut cache,
        |p, bytecode, _, deadline| {
            let mut response = vec![0; 64];
            response[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 2, 45]);
            response[5..5 + MARKER.len()].copy_from_slice(MARKER.as_bytes());
            LuauControl::new_direct_simulated_with_bytecode(
                p,
                bytecode,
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
    assert!(matches!(
        decode_outcome(&wire),
        Err(CapabilityError::Unconfirmed)
    ));
}

#[test]
fn issue_23_scoped_worker_rejects_verified_trust_and_legacy_grants_before_opening_hid() {
    let (_dir, root, plugins) = install_source("demo.rgp.luau", SOURCE.as_bytes());
    let package = scan_package(&plugins, PLUGIN_ID);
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
        &package,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        },
    );
    let target = target_for(&package);
    let gen_json = serde_json::to_string(&Stamp::DirectHid(generation)).unwrap();
    let verified_trust = format!(
        r#"{{"scoped":{{"version":1,"trust":"verified","keys":[{{"standard":"audio.device.volume"}},{{"standard":"audio.output.gain"}}],"generation":{gen_json},"outcome":{{"read_all":{{"epoch":null,"target":null}}}}}}}}"#
    );
    let verified_stamp = r#"{"scoped":{"version":1,"trust":"verified","keys":[{"standard":"audio.device.volume"}],"generation":{"verified":1},"outcome":{"read_all":{"epoch":null,"target":null}}}}"#.to_owned();
    let read_after_verified = format!(
        r#"{{"scoped":{{"version":1,"trust":"direct_hid","keys":[{{"standard":"audio.device.volume"}},{{"standard":"audio.output.gain"}}],"generation":{gen_json},"outcome":{{"read_after_verified":{{"epoch":{{"power":[0,0],"arrivals":[]}},"target":[0,0,0,0,0,0,0,0]}}}}}}}}"#
    );
    let mut cache = BytecodeCache::new();
    for raw in [verified_trust, verified_stamp, read_after_verified] {
        let opened = Cell::new(false);
        let wire = worker_using(
            &root,
            &plugins,
            target,
            &raw,
            &mut cache,
            |p, bytecode, _, deadline| {
                opened.set(true);
                LuauControl::new_direct_simulated_with_bytecode(
                    p,
                    bytecode,
                    MockHidTransport::new(BINDING, vec![]),
                    deadline,
                )
            },
        )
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
    let (_dir, root, plugins) = install_source("custom.rgp.luau", source.as_bytes());
    let package = scan_package(&plugins, CUSTOM_PLUGIN_ID);
    let target = target_for(&package);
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
    let mut cache = BytecodeCache::new();

    // 1. Deny inspect when only read + adjust + onboard granted.
    let no_inspect = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: true,
            },
            background_battery: false,
        },
    );
    let inspect_req = encode(&Body::new(
        DirectTrust::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Command::Inspect,
        Some(Stamp::DirectHid(no_inspect)),
    ))
    .unwrap();
    let wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target,
        &inspect_req,
        &mut cache,
        |_, _, _, _| panic!("inspect worker open denied"),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
        serde_json::json!("permission_denied")
    );

    // 2. Deny read when only inspect granted.
    let only_inspect = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: false,
        },
    );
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
    let wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target,
        &read_req,
        &mut cache,
        |_, _, _, _| panic!("read worker open denied"),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
        serde_json::json!("permission_denied")
    );

    // 3. Deny adjust and 4. Deny onboard independently at worker boundary.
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
        let write_gen = save_grant(
            &root,
            &package,
            PluginPermissions {
                inspect: true,
                settings: ControlPermissions {
                    read: true,
                    adjust: allowed_adjust,
                    onboard: !allowed_adjust,
                },
                background_battery: false,
            },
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
        let wire = worker_using::<ScopedDirectHidTransport<MockHidTransport>>(
            &root,
            &plugins,
            target,
            &commit_req,
            &mut cache,
            |_, _, _, _| panic!("worker write scope denial must not open HID"),
        )
        .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&wire).unwrap()["scoped"]["outcome"]["Err"],
            serde_json::json!("permission_denied")
        );
    }
}
