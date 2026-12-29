use super::regression_tests::{
    decode_outcome, install_source, save_grant, scan_package, target_for,
};
use super::*;
use crate::offline::{offline_fault_inject_worker, offline_worker};
use rigpanel_plugin_api::{
    MACRO_IR_VERSION, MacroHidAction, MacroTriggerMode, OnboardMacroIr, PatchSelector, Setting,
    Value, diagnostics::LogLevel, fault_report::FaultReport, mock::MockExchange,
};
use rigpanel_plugin_host::protocol::{
    PluginPermissions,
    offline_wire::{OfflineReport, OfflineResult, WIRE_VERSION},
    scoped_wire::WireValue,
};
use rigpanel_plugin_luau::MockHidTransport;
use std::collections::BTreeMap;

const V4_PLUGIN_ID: &str = "test.v4-mouse";
const TARGET: [u64; 8] = [14, 20, 16, 40, 18, 60, 0, 0];

const V4_MOUSE_SOURCE: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.v4-mouse"
device = "Synthetic Dual-Mode Mouse"
short_name = "SynthMouse"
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
supported_ops = ["key_down", "key_up", "key_tap", "delay"]
supported_triggers = ["once_on_press", "repeat_count"]
max_slots = 12
max_events_per_slot = 70
delay_granularity_ms = 1
max_delay_ms = 65535
readback = "normalized"

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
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

local function frame17(cmd, arg1, arg2, arg3, arg4)
    local b = buffer.create(17)
    buffer.writeu8(b, 0, 0x08)
    buffer.writeu8(b, 1, cmd)
    if arg1 then buffer.writeu8(b, 2, arg1) end
    if arg2 then buffer.writeu8(b, 3, arg2) end
    if arg3 then buffer.writeu8(b, 4, arg3) end
    if arg4 then buffer.writeu8(b, 5, arg4) end
    return b
end

local function match_cmd(cmd)
    return function(buf)
        return buffer.len(buf) == 17 and buffer.readu8(buf, 0) == 0x08 and buffer.readu8(buf, 1) == cmd
    end
end

local function rate_from_code(code)
    if code == 1 then return "125" end
    if code == 2 then return "250" end
    if code == 3 then return "500" end
    if code == 4 then return "1000" end
    if code == 5 then return "2000" end
    if code == 6 then return "4000" end
    if code == 7 then return "8000" end
    return rigpanel.err("invalid_response")
end

local function code_from_rate(rate)
    if rate == "125" then return 1 end
    if rate == "250" then return 2 end
    if rate == "500" then return 3 end
    if rate == "1000" then return 4 end
    if rate == "2000" then return 5 end
    if rate == "4000" then return 6 end
    if rate == "8000" then return 7 end
    return rigpanel.err("constraint_violation")
end

return {
    read = function(hid, key, selector)
        if key == "device.firmware_version" then
            local r = hid.query(frame17(0x12), match_cmd(0x12))
            return string.format("%d.%02d", buffer.readu8(r, 2), buffer.readu8(r, 3)), nil
        elseif key == "mouse.dpi.stage" then
            if selector == nil or selector.kind ~= "stage" then
                rigpanel.err("constraint_violation")
            end
            if selector.index == 7 then
                rigpanel.err("unsupported_capability")
            end
            local r = hid.query(frame17(0x21, selector.index), match_cmd(0x21))
            return { x = buffer.readu16(r, 2), y = buffer.readu16(r, 4) }, nil
        elseif key == "mouse.polling_rate" then
            local r = hid.query(frame17(0x22), match_cmd(0x22))
            return rate_from_code(buffer.readu8(r, 2)), nil
        elseif key == "mouse.remap" then
            if selector == nil or selector.kind ~= "trigger" or selector.input ~= "mouse_back" then
                rigpanel.err("constraint_violation")
            end
            local r = hid.query(frame17(0x23, 3), match_cmd(0x23))
            local kind = buffer.readu8(r, 2)
            if kind == 0 then return { kind = "passthrough" }, nil end
            if kind == 2 then return { kind = "macro_slot", slot = buffer.readu8(r, 3) }, nil end
            rigpanel.err("invalid_response")
        elseif key == "macro.onboard" then
            if selector == nil or selector.kind ~= "macro_slot" then
                rigpanel.err("constraint_violation")
            end
            local r = hid.query(frame17(0x24, selector.slot), match_cmd(0x24))
            local mode = buffer.readu8(r, 2)
            local delay_ms = buffer.readu8(r, 3)
            if mode == 0 then
                return {
                    ir_version = 1,
                    trigger_mode = "once_on_press",
                    events = {
                        { op = "key_down", input = "KeyA" },
                        { op = "delay", ms = delay_ms },
                        { op = "key_up", input = "KeyA" },
                    },
                }, nil
            end
            return {
                ir_version = 1,
                trigger_mode = "repeat_count",
                repeat_count = mode,
                events = {
                    { op = "key_down", input = "KeyC" },
                    { op = "delay", ms = delay_ms },
                    { op = "key_up", input = "KeyC" },
                },
            }, nil
        end
        rigpanel.err("unsupported_capability")
    end,
    encode = function(key, value, _ctx, selector)
        if key == "mouse.dpi.stage" then
            local b = frame17(0x31, selector.index)
            buffer.writeu16(b, 3, value.x)
            buffer.writeu16(b, 5, value.y)
            return { b }
        elseif key == "mouse.polling_rate" then
            return { frame17(0x32, code_from_rate(value)) }
        elseif key == "mouse.remap" then
            if value.kind == "passthrough" then
                return { frame17(0x33, 3, 0, 0) }
            elseif value.kind == "macro_slot" then
                return { frame17(0x33, 3, 2, value.slot) }
            end
            rigpanel.err("constraint_violation")
        elseif key == "macro.onboard" then
            local count = value.trigger_mode == "repeat_count" and value.repeat_count or 0
            local delay_ms = 0
            for _, ev in value.events do
                if ev.hold_ms then delay_ms = delay_ms + ev.hold_ms end
                if ev.op == "delay" then delay_ms = delay_ms + ev.ms end
            end
            local frames = {}
            for i = 1, 39 do
                frames[i] = { report = frame17(0x34, selector.slot, count, i, delay_ms), after_ms = 0 }
            end
            return frames
        end
        rigpanel.err("unsupported_capability")
    end,
}
"#;

fn frame17(cmd: u8, a: u8, b: u8, c: u8, d: u8) -> Vec<u8> {
    let mut out = vec![0u8; 17];
    out[0] = 0x08;
    out[1] = cmd;
    out[2] = a;
    out[3] = b;
    out[4] = c;
    out[5] = d;
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn offline_body(pkg: &[u8], fixture: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&[WIRE_VERSION, 1, 0, LogLevel::Error.wire_byte(), 0]);
    body.extend_from_slice(&(pkg.len() as u32).to_le_bytes());
    body.extend_from_slice(pkg);
    body.extend_from_slice(fixture);
    body
}

#[test]
fn dual_mode_worker_resolves_explicit_usb_rejects_ambiguous_and_supports_v4_batch_and_macro() {
    let (_dir, root, plugins) = install_source("v4-mouse.rgp.luau", V4_MOUSE_SOURCE.as_bytes());
    let package = scan_package(&plugins, V4_PLUGIN_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    );
    let mut cache = BytecodeCache::new();

    let stage0 = PatchSelector::Stage { index: 0 };
    let stage7 = PatchSelector::Stage { index: 7 };
    let trig_back = PatchSelector::Trigger {
        input: "mouse_back".parse().unwrap(),
        profile: None,
        layer: None,
    };
    let slot0 = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };

    let keys = vec![
        Key::Standard(CapabilityId::MousePollingRate),
        Key::Indexed {
            capability: CapabilityId::MouseDpiStage,
            selector: stage0.clone(),
        },
        Key::Indexed {
            capability: CapabilityId::MouseDpiStage,
            selector: stage7,
        },
        Key::Indexed {
            capability: CapabilityId::MouseRemap,
            selector: trig_back,
        },
        Key::Indexed {
            capability: CapabilityId::MacroOnboard,
            selector: slot0.clone(),
        },
    ];

    // 1. Omitting Scoped.usb on multi-match v4 manifest MUST fail TargetAmbiguous.
    let ambiguous_req = encode(&Body::new(
        DirectTrust::DirectHid,
        keys.clone(),
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    ))
    .unwrap();
    let reply = worker_using_usb::<ScopedDirectHidTransport<MockHidTransport>>(
        &root,
        &plugins,
        target_for(&package),
        &ambiguous_req,
        &mut cache,
        |_, _, _, _, _| panic!("multi-match manifest must not fall back to matches[0]"),
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&reply).err(),
        Some(CapabilityError::TargetAmbiguous)
    );

    // 2. Explicit second match 373B:11E3 + ReadAll with indexed keys & v4 per-item rejection.
    let mut dpi_reply = frame17(0x21, 0, 0, 0, 0);
    dpi_reply[2..4].copy_from_slice(&800u16.to_le_bytes());
    dpi_reply[4..6].copy_from_slice(&800u16.to_le_bytes());
    let read_req = encode(&Body::with_usb(
        DirectTrust::DirectHid,
        keys,
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
        Some((0x373B, 0x11E3)),
    ))
    .unwrap();
    let wire = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &read_req,
        &mut cache,
        |pkg, usb, bytecode, _spec, deadline| {
            assert_eq!(
                usb,
                UsbId {
                    vid: 0x373B,
                    pid: 0x11E3
                }
            );
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(
                    TARGET,
                    vec![
                        MockExchange::Query {
                            request: frame17(0x22, 0, 0, 0, 0),
                            replies: vec![frame17(0x22, 4, 0, 0, 0)],
                        },
                        MockExchange::Query {
                            request: frame17(0x21, 0, 0, 0, 0),
                            replies: vec![dpi_reply],
                        },
                        MockExchange::Query {
                            request: frame17(0x23, 3, 0, 0, 0),
                            replies: vec![frame17(0x23, 0, 0, 0, 0)],
                        },
                        MockExchange::Query {
                            request: frame17(0x24, 0, 0, 0, 0),
                            replies: vec![frame17(0x24, 0, 10, 0, 0)],
                        },
                    ],
                ),
                deadline,
            )
        },
    )
    .unwrap();
    let decoded = decode::<Body<Result<Outcome, CapabilityError>>>(&wire)
        .unwrap()
        .body();
    assert_eq!(decoded.usb, Some((0x373B, 0x11E3)));
    let Outcome::Settings(batch) = decoded.outcome.unwrap() else {
        panic!("expected settings batch");
    };
    assert!(batch.readings[0].1.is_ok());
    assert!(batch.readings[1].1.is_ok());
    assert_eq!(
        batch.readings[2].1.as_ref().err().copied(),
        Some(CapabilityError::UnsupportedCapability)
    );
    assert!(batch.readings[3].1.is_ok());
    assert!(batch.readings[4].1.is_ok());

    // 3. CompareAndCommit 39-frame onboard macro with ReadbackRule::Normalized + mismatch rejection.
    let before_macro = Setting::from_value(
        CapabilityId::MacroOnboard,
        &Value::OnboardMacro(OnboardMacroIr {
            ir_version: MACRO_IR_VERSION,
            trigger_mode: MacroTriggerMode::OnceOnPress,
            repeat_interval_ms: None,
            repeat_count: None,
            events: vec![
                MacroHidAction::KeyDown {
                    input: "KeyA".parse().unwrap(),
                },
                MacroHidAction::Delay { ms: 10 },
                MacroHidAction::KeyUp {
                    input: "KeyA".parse().unwrap(),
                },
            ],
        }),
    )
    .unwrap();
    let desired_macro = Setting::from_value(
        CapabilityId::MacroOnboard,
        &Value::OnboardMacro(OnboardMacroIr {
            ir_version: MACRO_IR_VERSION,
            trigger_mode: MacroTriggerMode::RepeatCount,
            repeat_interval_ms: None,
            repeat_count: Some(2),
            events: vec![
                MacroHidAction::KeyTap {
                    input: "KeyC".parse().unwrap(),
                    hold_ms: Some(15),
                },
                MacroHidAction::Delay { ms: 0 },
            ],
        }),
    )
    .unwrap();
    let macro_key = vec![Key::Indexed {
        capability: CapabilityId::MacroOnboard,
        selector: slot0,
    }];
    let commit_req = encode(&Body::with_usb(
        DirectTrust::DirectHid,
        macro_key,
        Command::CompareAndCommit {
            target: TARGET,
            expected: WireValue::Standard(before_macro),
            desired: WireValue::Standard(desired_macro),
            context: None,
        },
        Some(Stamp::DirectHid(generation)),
        Some((0x373B, 0x11E3)),
    ))
    .unwrap();
    let mut commit_exchanges = vec![MockExchange::Query {
        request: frame17(0x24, 0, 0, 0, 0),
        replies: vec![frame17(0x24, 0, 10, 0, 0)],
    }];
    for i in 1u8..=39 {
        commit_exchanges.push(MockExchange::TimedSend {
            request: frame17(0x34, 0, 2, i, 15),
            after_ms: 0,
        });
    }
    let mut bad_exchanges = commit_exchanges.clone();
    commit_exchanges.push(MockExchange::Query {
        request: frame17(0x24, 0, 0, 0, 0),
        replies: vec![frame17(0x24, 2, 15, 0, 0)],
    });
    bad_exchanges.push(MockExchange::Query {
        request: frame17(0x24, 0, 0, 0, 0),
        replies: vec![frame17(0x24, 2, 16, 0, 0)],
    });

    let ok_wire = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &commit_req,
        &mut cache,
        |pkg, usb, bytecode, _spec, deadline| {
            assert_eq!(
                usb,
                UsbId {
                    vid: 0x373B,
                    pid: 0x11E3
                }
            );
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, commit_exchanges),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&ok_wire),
        Ok(Outcome::Committed(ApplyResult::Applied))
    ));

    let mismatch_wire = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &commit_req,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, bad_exchanges),
                deadline,
            )
        },
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&mismatch_wire).err(),
        Some(CapabilityError::Unconfirmed)
    );

    // 4. RGP0 offline worker + fault injection on version-2 v4 mouse fixture.
    let mut dpi_before_b = frame17(0x21, 0, 0, 0, 0);
    dpi_before_b[2..4].copy_from_slice(&800u16.to_le_bytes());
    dpi_before_b[4..6].copy_from_slice(&800u16.to_le_bytes());
    let mut dpi_write_b = frame17(0x31, 0, 0, 0, 0);
    dpi_write_b[3..5].copy_from_slice(&1600u16.to_le_bytes());
    dpi_write_b[5..7].copy_from_slice(&1200u16.to_le_bytes());
    let mut dpi_after_b = frame17(0x21, 0, 0, 0, 0);
    dpi_after_b[2..4].copy_from_slice(&1600u16.to_le_bytes());
    dpi_after_b[4..6].copy_from_slice(&1200u16.to_le_bytes());
    let mut macro_steps = vec![serde_json::json!({
        "query": { "request": hex(&frame17(0x24, 0, 0, 0, 0)), "replies": [hex(&frame17(0x24, 0, 10, 0, 0))] }
    })];
    for i in 1u8..=39 {
        macro_steps.push(serde_json::json!({
            "send": { "request": hex(&frame17(0x34, 0, 2, i, 15)), "after_ms": 0 }
        }));
    }
    macro_steps.push(serde_json::json!({
        "query": { "request": hex(&frame17(0x24, 0, 0, 0, 0)), "replies": [hex(&frame17(0x24, 2, 15, 0, 0))] }
    }));
    let fixture = serde_json::json!({
        "version": 2,
        "cases": [
            {
                "target": { "standard": "device.firmware_version" },
                "before": { "firmware_version": "3.00" },
                "exchanges": [{ "query": { "request": hex(&frame17(0x12, 0, 0, 0, 0)), "replies": [hex(&frame17(0x12, 3, 0, 0, 0))] } }]
            },
            {
                "target": { "standard": "mouse.dpi.stage" },
                "selector": { "kind": "stage", "index": 0 },
                "before": { "record": BTreeMap::from([("x", Value::Integer(800)), ("y", Value::Integer(800))]) },
                "write": { "record": BTreeMap::from([("x", Value::Integer(1600)), ("y", Value::Integer(1200))]) },
                "reject": [{ "record": BTreeMap::from([("x", Value::Integer(0)), ("y", Value::Integer(800))]) }],
                "exchanges": [
                    { "query": { "request": hex(&frame17(0x21, 0, 0, 0, 0)), "replies": [hex(&dpi_before_b)] } },
                    { "send": { "request": hex(&dpi_write_b), "after_ms": 0 } },
                    { "query": { "request": hex(&frame17(0x21, 0, 0, 0, 0)), "replies": [hex(&dpi_after_b)] } }
                ]
            },
            {
                "target": { "standard": "mouse.polling_rate" },
                "before": { "choice": "1000" },
                "write": { "choice": "4000" },
                "reject": [{ "choice": "9000" }],
                "exchanges": [
                    { "query": { "request": hex(&frame17(0x22, 0, 0, 0, 0)), "replies": [hex(&frame17(0x22, 4, 0, 0, 0))] } },
                    { "send": { "request": hex(&frame17(0x32, 6, 0, 0, 0)), "after_ms": 0 } },
                    { "query": { "request": hex(&frame17(0x22, 0, 0, 0, 0)), "replies": [hex(&frame17(0x22, 6, 0, 0, 0))] } }
                ]
            },
            {
                "target": { "standard": "mouse.remap" },
                "selector": { "kind": "trigger", "input": "mouse_back" },
                "before": { "trigger_binding": { "kind": "passthrough" } },
                "write": { "trigger_binding": { "kind": "macro_slot", "slot": 0 } },
                "reject": [{ "trigger_binding": { "kind": "input", "input": "mouse_aux:1" } }],
                "exchanges": [
                    { "query": { "request": hex(&frame17(0x23, 3, 0, 0, 0)), "replies": [hex(&frame17(0x23, 0, 0, 0, 0))] } },
                    { "send": { "request": hex(&frame17(0x33, 3, 2, 0, 0)), "after_ms": 0 } },
                    { "query": { "request": hex(&frame17(0x23, 3, 0, 0, 0)), "replies": [hex(&frame17(0x23, 2, 0, 0, 0))] } }
                ]
            },
            {
                "target": { "standard": "macro.onboard" },
                "selector": { "kind": "macro_slot", "slot": 0 },
                "before": {
                    "onboard_macro": {
                        "ir_version": 1,
                        "trigger_mode": "once_on_press",
                        "events": [
                            { "op": "key_down", "input": "KeyA" },
                            { "op": "delay", "ms": 10 },
                            { "op": "key_up", "input": "KeyA" }
                        ]
                    }
                },
                "write": {
                    "onboard_macro": {
                        "ir_version": 1,
                        "trigger_mode": "repeat_count",
                        "repeat_count": 2,
                        "events": [
                            { "op": "key_tap", "input": "KeyC", "hold_ms": 15 },
                            { "op": "delay", "ms": 0 }
                        ]
                    }
                },
                "reject": [{
                    "onboard_macro": {
                        "ir_version": 1,
                        "trigger_mode": "once_on_press",
                        "events": [{ "op": "key_down", "input": "KeyA" }]
                    }
                }],
                "exchanges": macro_steps
            }
        ]
    });
    let fixture_bytes = serde_json::to_vec(&fixture).unwrap();
    let req = offline_body(V4_MOUSE_SOURCE.as_bytes(), &fixture_bytes);
    let offline_json = offline_worker(&req).unwrap();
    let offline_report: OfflineReport = serde_json::from_str(&offline_json).unwrap();
    let OfflineResult::Tested(tested) = offline_report.result else {
        panic!("expected tested report, got {:?}", offline_report.result);
    };
    assert_eq!(tested.cases.len(), 5);
    for case in &tested.cases {
        assert!(case.outcome().is_ok(), "case failed: {:?}", case);
    }

    let fault_json = offline_fault_inject_worker(&req).unwrap();
    let fault_report: FaultReport = serde_json::from_str(&fault_json).unwrap();
    assert!(
        fault_report.passed(),
        "fault inject findings: {:?}",
        fault_report.findings
    );
}

#[test]
fn consecutive_normalized_macro_compare_and_commit_accepts_unexpanded_expected_after_expanded_readback()
 {
    let source = V4_MOUSE_SOURCE
        .replace(
            concat!(
                "            if mode == 0 then\n",
                "                return {\n",
                "                    ir_version = 1,\n",
                "                    trigger_mode = \"once_on_press\",\n",
                "                    events = {\n",
                "                        { op = \"key_down\", input = \"KeyA\" },\n",
                "                        { op = \"delay\", ms = delay_ms },\n",
                "                        { op = \"key_up\", input = \"KeyA\" },\n",
                "                    },\n",
                "                }, nil\n",
                "            end\n",
                "            return {\n",
                "                ir_version = 1,\n",
                "                trigger_mode = \"repeat_count\",\n",
                "                repeat_count = mode,\n",
                "                events = {\n",
                "                    { op = \"key_down\", input = \"KeyC\" },\n",
                "                    { op = \"delay\", ms = delay_ms },\n",
                "                    { op = \"key_up\", input = \"KeyC\" },\n",
                "                },\n",
                "            }, nil",
            ),
            concat!(
                "            local key_name = \"KeyA\"\n",
                "            if mode == 1 then key_name = \"KeyW\" elseif mode == 2 then key_name = \"KeyS\" end\n",
                "            return {\n",
                "                ir_version = 1,\n",
                "                trigger_mode = \"once_on_press\",\n",
                "                events = {\n",
                "                    { op = \"key_down\", input = key_name },\n",
                "                    { op = \"delay\", ms = delay_ms },\n",
                "                    { op = \"key_up\", input = key_name },\n",
                "                },\n",
                "            }, nil",
            ),
        )
        .replace(
            "local count = value.trigger_mode == \"repeat_count\" and value.repeat_count or 0",
            "local count = 0\n            for _, ev in value.events do\n                if ev.input == \"KeyW\" then count = 1 elseif ev.input == \"KeyS\" then count = 2 end\n            end",
        );
    let (_dir, root, plugins) = install_source("v4-macro-consecutive.rgp.luau", source.as_bytes());
    let package = scan_package(&plugins, V4_PLUGIN_ID);
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    );
    let mut cache = BytecodeCache::new();
    let slot0 = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };
    let macro_key = vec![Key::Indexed {
        capability: CapabilityId::MacroOnboard,
        selector: slot0,
    }];
    let make_setting = |events: Vec<MacroHidAction>| {
        Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(OnboardMacroIr {
                ir_version: MACRO_IR_VERSION,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                events,
            }),
        )
        .unwrap()
    };
    let expanded = |input: &str, ms: u32| {
        make_setting(vec![
            MacroHidAction::KeyDown {
                input: input.parse().unwrap(),
            },
            MacroHidAction::Delay { ms },
            MacroHidAction::KeyUp {
                input: input.parse().unwrap(),
            },
        ])
    };
    let tap = |input: &str, hold_ms: u32| {
        make_setting(vec![MacroHidAction::KeyTap {
            input: input.parse().unwrap(),
            hold_ms: Some(hold_ms),
        }])
    };
    let make_commit_req = |expected: Setting, desired: Setting| {
        encode(&Body::with_usb(
            DirectTrust::DirectHid,
            macro_key.clone(),
            Command::CompareAndCommit {
                target: TARGET,
                expected: WireValue::Standard(expected),
                desired: WireValue::Standard(desired),
                context: None,
            },
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11E3)),
        ))
        .unwrap()
    };
    let make_exchanges = |old_code: u8, old_ms: u8, new_code: u8, new_ms: u8| {
        let mut exchanges = vec![MockExchange::Query {
            request: frame17(0x24, 0, 0, 0, 0),
            replies: vec![frame17(0x24, old_code, old_ms, 0, 0)],
        }];
        for i in 1u8..=39 {
            exchanges.push(MockExchange::TimedSend {
                request: frame17(0x34, 0, new_code, i, new_ms),
                after_ms: 0,
            });
        }
        exchanges.push(MockExchange::Query {
            request: frame17(0x24, 0, 0, 0, 0),
            replies: vec![frame17(0x24, new_code, new_ms, 0, 0)],
        });
        exchanges
    };

    // 1. KeyA(10) expanded -> KeyW(15) unexpanded KeyTap
    let req1 = make_commit_req(expanded("KeyA", 10), tap("KeyW", 15));
    let wire1 = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &req1,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, make_exchanges(0, 10, 1, 15)),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(matches!(
        decode_outcome(&wire1),
        Ok(Outcome::Committed(ApplyResult::Applied))
    ));

    // 2. Unexpanded KeyW(15) as expected against expanded readback -> KeyS(20) KeyTap
    let req2 = make_commit_req(tap("KeyW", 15), tap("KeyS", 20));
    let wire2 = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &req2,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, make_exchanges(1, 15, 2, 20)),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(
        matches!(
            decode_outcome(&wire2),
            Ok(Outcome::Committed(ApplyResult::Applied))
        ),
        "second CompareAndCommit failed: {wire2}"
    );

    // 3. Unexpanded KeyS(20) expected + expanded KeyS(20) desired -> AlreadySet with zero writes
    let req3 = make_commit_req(tap("KeyS", 20), expanded("KeyS", 20));
    let wire3 = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &req3,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(
                    TARGET,
                    vec![MockExchange::Query {
                        request: frame17(0x24, 0, 0, 0, 0),
                        replies: vec![frame17(0x24, 2, 20, 0, 0)],
                    }],
                ),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(
        matches!(
            decode_outcome(&wire3),
            Ok(Outcome::Committed(ApplyResult::AlreadySet))
        ),
        "AlreadySet check failed: {wire3}"
    );
}

#[test]
fn readonly_atk_demo_rejects_mismatched_cid_mid_before_reading_eeprom() {
    let demo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples/atk-f1-extreme-demo.rgp");
    let demo_bytes = std::fs::read(&demo_path).expect("atk-f1-extreme-demo.rgp exists");
    let (_dir, root, plugins) = install_source("atk-f1-extreme-demo.rgp", &demo_bytes);
    let package = scan_package(&plugins, "example.atk-f1-extreme-demo");
    let generation = save_grant(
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
    let mut cache = BytecodeCache::new();
    let checksum85 = |bytes: &[u8]| -> u8 {
        let sum: u32 = bytes.iter().map(|&b| u32::from(b)).sum();
        ((0x55_u32.wrapping_sub(sum)) & 0xFF) as u8
    };
    let atk_frame = |cmd: u8, addr: u16, data: &[u8]| -> Vec<u8> {
        let mut frame = vec![0u8; 17];
        frame[0] = 0x08;
        frame[1] = cmd;
        frame[2] = 0;
        frame[3] = (addr >> 8) as u8;
        frame[4] = (addr & 0xFF) as u8;
        frame[5] = data.len() as u8;
        frame[6..6 + data.len()].copy_from_slice(data);
        frame[16] = checksum85(&frame[..16]);
        frame
    };
    let req = encode(&Body::with_usb(
        DirectTrust::DirectHid,
        vec![
            Key::Standard(CapabilityId::MouseDpiActive),
            Key::Indexed {
                capability: CapabilityId::MouseDpiStage,
                selector: PatchSelector::Stage { index: 0 },
            },
        ],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
        Some((0x373B, 0x11D8)),
    ))
    .unwrap();
    let mismatched_exchanges = vec![
        MockExchange::Query {
            request: atk_frame(0x03, 0, &[]),
            replies: vec![atk_frame(0x03, 0, &[1, 0, 0, 0])],
        },
        MockExchange::Query {
            request: atk_frame(0x10, 0, &[]),
            // Simulate paired PAW3955MASTER (1, 58) instead of (1, 7).
            replies: vec![atk_frame(0x10, 0, &[1, 58])],
        },
    ];
    let wire = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &req,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            let mock = MockHidTransport::new(TARGET, mismatched_exchanges.clone());
            LuauControl::new_direct_simulated_with_bytecode(pkg, bytecode, mock, deadline)
        },
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&wire).err(),
        Some(CapabilityError::UnsupportedFirmware),
        "mismatched (cid, mid) must be rejected before reading EEPROM; wire={wire}"
    );

    // Strictly verify the mock transport consumed only 0x03 and 0x10 with zero EEPROM reads.
    let mut direct_ctrl = LuauControl::new_direct_simulated(
        &package,
        MockHidTransport::new(TARGET, mismatched_exchanges),
        Instant::now() + rigpanel_plugin_api::DEVICE_BUDGET,
    )
    .unwrap();
    assert_eq!(
        direct_ctrl.read_setting(&SettingKey::Indexed {
            capability: CapabilityId::MouseDpiStage,
            selector: PatchSelector::Stage { index: 0 },
        }),
        Err(CapabilityError::UnsupportedFirmware)
    );
    assert_eq!(direct_ctrl.verify_direct_target(), Ok(()));
    assert!(direct_ctrl.into_transport().into_inner().is_complete());
}

fn atk_checksum85(bytes: &[u8]) -> u8 {
    let sum: u32 = bytes.iter().map(|&b| u32::from(b)).sum();
    ((0x55_u32.wrapping_sub(sum)) & 0xFF) as u8
}

fn atk_frame(cmd: u8, addr: u16, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; 17];
    frame[0] = 0x08;
    frame[1] = cmd;
    frame[2] = 0;
    frame[3] = (addr >> 8) as u8;
    frame[4] = (addr & 0xFF) as u8;
    frame[5] = data.len() as u8;
    frame[6..6 + data.len()].copy_from_slice(data);
    frame[16] = atk_checksum85(&frame[..16]);
    frame
}

fn atk_with_record_crc(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.push(atk_checksum85(bytes));
    out
}

fn atk_handshake_exchanges() -> Vec<MockExchange> {
    vec![
        MockExchange::Query {
            request: atk_frame(0x03, 0, &[]),
            replies: vec![atk_frame(0x03, 0, &[1, 0, 0, 0])],
        },
        MockExchange::Query {
            request: atk_frame(0x10, 0, &[]),
            replies: vec![atk_frame(0x10, 0, &[1, 7])],
        },
    ]
}

fn atk_macro_payload(taps: usize) -> Vec<u8> {
    let mut payload = vec![0u8; 383];
    payload[0] = 8;
    for byte in &mut payload[1..9] {
        *byte = 2;
    }
    for byte in &mut payload[9..31] {
        *byte = 255;
    }
    let count = taps * 2;
    payload[31] = count as u8;
    let mut sum = count as u32;
    for i in 0..taps {
        let down_delay = 10_u16;
        let up_delay = if i + 1 < taps { 10_u16 } else { 0_u16 };
        let entries = [
            [0x81_u8, 0x04, 0, 0, down_delay as u8],
            [0x41_u8, 0x04, 0, 0, up_delay as u8],
        ];
        for (j, entry) in entries.iter().enumerate() {
            let pos = 32 + (i * 2 + j) * 5;
            payload[pos..pos + 5].copy_from_slice(entry);
            sum += entry.iter().map(|&b| u32::from(b)).sum::<u32>();
        }
    }
    payload[32 + count * 5] = ((0x55_u32.wrapping_sub(sum)) & 0xFF) as u8;
    payload
}

fn atk_macro_read_exchanges(base: u16, payload: &[u8]) -> Vec<MockExchange> {
    let mut exchanges = Vec::new();
    let mut offset = 0usize;
    while offset < 32 {
        let chunk = (32 - offset).min(10);
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x08, base + offset as u16, &[chunk as u8]),
            replies: vec![atk_frame(
                0x08,
                base + offset as u16,
                &payload[offset..offset + chunk],
            )],
        });
        offset += chunk;
    }
    let tail_len = usize::from(payload[31]) * 5 + 1;
    let mut tail_offset = 0usize;
    while tail_offset < tail_len {
        let chunk = (tail_len - tail_offset).min(10);
        let start = 32 + tail_offset;
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x08, base + start as u16, &[chunk as u8]),
            replies: vec![atk_frame(
                0x08,
                base + start as u16,
                &payload[start..start + chunk],
            )],
        });
        tail_offset += chunk;
    }
    exchanges
}

fn atk_macro_write_exchanges(base: u16, payload: &[u8]) -> Vec<MockExchange> {
    let mut exchanges = Vec::new();
    let mut offset = 0usize;
    while offset < payload.len() {
        let chunk = (payload.len() - offset).min(10);
        exchanges.push(MockExchange::TimedSend {
            request: atk_frame(0x07, base + offset as u16, &payload[offset..offset + chunk]),
            after_ms: 0,
        });
        offset += chunk;
    }
    assert_eq!(exchanges.len(), 39);
    exchanges
}

fn delayed_tap_ir(taps: usize) -> OnboardMacroIr {
    let mut events = Vec::with_capacity(taps * 2 - 1);
    for i in 0..taps {
        events.push(MacroHidAction::KeyTap {
            input: "KeyA".parse().unwrap(),
            hold_ms: Some(10),
        });
        if i + 1 < taps {
            events.push(MacroHidAction::Delay { ms: 10 });
        }
    }
    OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        events,
    }
}

#[test]
fn real_atk_demo_delayed_macros_48_and_70_steps_roundtrip_normalized() {
    let demo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples/atk-f1-extreme-demo.rgp");
    let demo_bytes = std::fs::read(&demo_path).expect("atk-f1-extreme-demo.rgp exists");
    let (_dir, root, plugins) = install_source("atk-f1-extreme-demo.rgp", &demo_bytes);
    let package = scan_package(&plugins, "example.atk-f1-extreme-demo");
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    );
    let mut cache = BytecodeCache::new();
    let base = 0x0300_u16;
    let slot0 = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };
    let key = vec![Key::Indexed {
        capability: CapabilityId::MacroOnboard,
        selector: slot0,
    }];
    let before_payload = atk_macro_payload(1);
    let before_ir = delayed_tap_ir(1).normalize();
    assert_eq!(before_ir.events.len(), 3);
    let before_setting =
        Setting::from_value(CapabilityId::MacroOnboard, &Value::OnboardMacro(before_ir)).unwrap();

    for (taps, expected_ir_events) in [(24_usize, 95_usize), (35_usize, 139_usize)] {
        let desired_ir = delayed_tap_ir(taps);
        let desired_norm = desired_ir.normalize();
        assert_eq!(desired_norm.events.len(), expected_ir_events);
        let desired_payload = atk_macro_payload(taps);
        let desired_crc_pos = 32 + taps * 2 * 5;
        let expected_sum: u32 = desired_payload[31..desired_crc_pos]
            .iter()
            .map(|&b| u32::from(b))
            .sum();
        assert_eq!(
            desired_payload[desired_crc_pos],
            ((0x55_u32.wrapping_sub(expected_sum)) & 0xFF) as u8
        );

        let desired_setting = Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(desired_ir.clone()),
        )
        .unwrap();
        let commit_req = encode(&Body::with_usb(
            DirectTrust::DirectHid,
            key.clone(),
            Command::CompareAndCommit {
                target: TARGET,
                expected: WireValue::Standard(before_setting.clone()),
                desired: WireValue::Standard(desired_setting.clone()),
                context: None,
            },
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11D8)),
        ))
        .unwrap();

        let mut exchanges = atk_handshake_exchanges();
        exchanges.extend(atk_macro_read_exchanges(base, &before_payload));
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x12, 0, &[]),
            replies: vec![atk_frame(0x12, 0, &[3, 0])],
        });
        let write_exchanges = atk_macro_write_exchanges(base, &desired_payload);
        assert_eq!(write_exchanges.len(), 39);
        exchanges.extend(write_exchanges);
        exchanges.extend(atk_macro_read_exchanges(base, &desired_payload));

        let wire = worker_using_usb(
            &root,
            &plugins,
            target_for(&package),
            &commit_req,
            &mut cache,
            |pkg, _usb, bytecode, _spec, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    pkg,
                    bytecode,
                    MockHidTransport::new(TARGET, exchanges),
                    deadline,
                )
            },
        )
        .unwrap();
        assert!(
            matches!(
                decode_outcome(&wire),
                Ok(Outcome::Committed(ApplyResult::Applied))
            ),
            "taps={taps} CompareAndCommit failed: {wire}"
        );

        // Verify readback event count directly and AlreadySet idempotency with normalized form.
        let mut read_exchanges = atk_handshake_exchanges();
        read_exchanges.extend(atk_macro_read_exchanges(base, &desired_payload));
        let mut ctrl = LuauControl::new_direct_simulated(
            &package,
            MockHidTransport::new(TARGET, read_exchanges.clone()),
            Instant::now() + rigpanel_plugin_api::DEVICE_BUDGET,
        )
        .unwrap();
        let observed = ctrl
            .read_setting(&SettingKey::Indexed {
                capability: CapabilityId::MacroOnboard,
                selector: PatchSelector::MacroSlot {
                    slot: 0,
                    profile: None,
                },
            })
            .unwrap();
        let Value::OnboardMacro(observed_ir) = observed.to_value() else {
            panic!("expected onboard macro");
        };
        assert_eq!(observed_ir.events.len(), expected_ir_events);
        assert_eq!(observed_ir, desired_norm);
        assert!(ctrl.into_transport().into_inner().is_complete());

        let already_setting = Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(desired_norm),
        )
        .unwrap();
        let idempotent_req = encode(&Body::with_usb(
            DirectTrust::DirectHid,
            key.clone(),
            Command::CompareAndCommit {
                target: TARGET,
                expected: WireValue::Standard(desired_setting),
                desired: WireValue::Standard(already_setting),
                context: None,
            },
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11D8)),
        ))
        .unwrap();
        let mut idempotent_exchanges = atk_handshake_exchanges();
        idempotent_exchanges.extend(atk_macro_read_exchanges(base, &desired_payload));
        idempotent_exchanges.push(MockExchange::Query {
            request: atk_frame(0x12, 0, &[]),
            replies: vec![atk_frame(0x12, 0, &[3, 0])],
        });
        let idempotent_wire = worker_using_usb(
            &root,
            &plugins,
            target_for(&package),
            &idempotent_req,
            &mut cache,
            |pkg, _usb, bytecode, _spec, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    pkg,
                    bytecode,
                    MockHidTransport::new(TARGET, idempotent_exchanges),
                    deadline,
                )
            },
        )
        .unwrap();
        assert!(
            matches!(
                decode_outcome(&idempotent_wire),
                Ok(Outcome::Committed(ApplyResult::AlreadySet))
            ),
            "taps={taps} AlreadySet check failed: {idempotent_wire}"
        );
    }
}

#[test]
fn real_atk_demo_dpi_stage_4_and_7_stay_strictly_below_led_eeprom() {
    let demo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples/atk-f1-extreme-demo.rgp");
    let demo_bytes = std::fs::read(&demo_path).expect("atk-f1-extreme-demo.rgp exists");
    let (_dir, root, plugins) = install_source("atk-f1-extreme-demo.rgp", &demo_bytes);
    let package = scan_package(&plugins, "example.atk-f1-extreme-demo");
    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    );
    let mut cache = BytecodeCache::new();
    let dpi_value = |x: i64, y: i64| {
        Setting::from_value(
            CapabilityId::MouseDpiStage,
            &Value::Record(BTreeMap::from([
                ("x".into(), Value::Integer(x)),
                ("y".into(), Value::Integer(y)),
            ])),
        )
        .unwrap()
    };

    for (stage_index, expected_addr, before_xy, before_raw, desired_xy, desired_raw) in [
        (
            4_u16,
            28_u16,
            (800_i64, 800_i64),
            [79_u8, 79, 0],
            (1600_i64, 1200_i64),
            [159_u8, 119, 0],
        ),
        (
            7_u16,
            40_u16,
            (1000_i64, 1000_i64),
            [99_u8, 99, 0],
            (3200_i64, 3200_i64),
            [0x3F_u8, 0x3F, 0x44],
        ),
    ] {
        assert!(expected_addr + 4 <= 44, "DPI stage must never enter 44..75");
        let before_rec = atk_with_record_crc(&before_raw);
        let desired_rec = atk_with_record_crc(&desired_raw);
        let mut exchanges = atk_handshake_exchanges();
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x08, expected_addr, &[4]),
            replies: vec![atk_frame(0x08, expected_addr, &before_rec)],
        });
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x12, 0, &[]),
            replies: vec![atk_frame(0x12, 0, &[3, 0])],
        });
        exchanges.push(MockExchange::TimedSend {
            request: atk_frame(0x07, expected_addr, &desired_rec),
            after_ms: 0,
        });
        exchanges.push(MockExchange::Query {
            request: atk_frame(0x08, expected_addr, &[4]),
            replies: vec![atk_frame(0x08, expected_addr, &desired_rec)],
        });

        // Assert every EEPROM command in the mock exchange sequence stays strictly < 44.
        for exchange in &exchanges {
            let req = match exchange {
                MockExchange::Query { request, .. }
                | MockExchange::Send { request }
                | MockExchange::TimedSend { request, .. }
                | MockExchange::CleanInputTimeout { request }
                | MockExchange::FailedQuery { request, .. } => request,
            };
            if matches!(req[1], 0x07 | 0x08) {
                let addr = u16::from_be_bytes([req[3], req[4]]);
                let len = u16::from(req[5]);
                assert!(
                    addr + len <= 44,
                    "EEPROM access [{addr}..{}) touched LED area",
                    addr + len
                );
            }
        }

        let commit_req = encode(&Body::with_usb(
            DirectTrust::DirectHid,
            vec![Key::Indexed {
                capability: CapabilityId::MouseDpiStage,
                selector: PatchSelector::Stage { index: stage_index },
            }],
            Command::CompareAndCommit {
                target: TARGET,
                expected: WireValue::Standard(dpi_value(before_xy.0, before_xy.1)),
                desired: WireValue::Standard(dpi_value(desired_xy.0, desired_xy.1)),
                context: None,
            },
            Some(Stamp::DirectHid(generation)),
            Some((0x373B, 0x11D8)),
        ))
        .unwrap();
        let wire = worker_using_usb(
            &root,
            &plugins,
            target_for(&package),
            &commit_req,
            &mut cache,
            |pkg, _usb, bytecode, _spec, deadline| {
                LuauControl::new_direct_simulated_with_bytecode(
                    pkg,
                    bytecode,
                    MockHidTransport::new(TARGET, exchanges),
                    deadline,
                )
            },
        )
        .unwrap();
        assert!(
            matches!(
                decode_outcome(&wire),
                Ok(Outcome::Committed(ApplyResult::Applied))
            ),
            "stage {stage_index} CompareAndCommit failed: {wire}"
        );
    }
}

#[test]
fn real_asus_tx75_demo_manifest_and_error_frame_rejection() {
    let demo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples/asus-tx75-analog-demo.rgp");
    let demo_bytes = std::fs::read(&demo_path).expect("asus-tx75-analog-demo.rgp exists");
    let (_dir, root, plugins) = install_source("asus-tx75-analog-demo.rgp", &demo_bytes);
    let package = scan_package(&plugins, "example.asus-tx75-analog-demo");
    let manifest = package.manifest();

    assert_eq!(manifest.schema_version, 4);
    let matches: Vec<(u16, u16)> = manifest
        .all_matches()
        .iter()
        .map(|m| (m.vid, m.pid))
        .collect();
    assert_eq!(matches, vec![(0x0B05, 0x1D6A), (0x0B05, 0x1D68)]);
    assert_eq!(manifest.hid.interface, 2);
    assert_eq!(manifest.hid.usage_page, 0xFF00);
    assert_eq!(manifest.hid.usage, 0x0001);
    assert_eq!(manifest.hid.input_bytes, 64);
    assert_eq!(manifest.hid.output_bytes, 65);
    assert_eq!(manifest.hid.input_report_id, 2);
    assert_eq!(manifest.hid.output_report_id, 2);

    let event_col = manifest
        .hid_collection("event")
        .expect("event_push collection");
    assert_eq!(
        event_col.role,
        rigpanel_plugin_api::HidCollectionRole::EventPush
    );
    assert_eq!(event_col.interface, 3);
    assert_eq!(event_col.usage_page, 0xFFC0);
    assert_eq!(event_col.usage, 0x0001);
    assert_eq!(event_col.input_bytes, 21);
    assert_eq!(event_col.output_bytes, 0);
    assert_eq!(event_col.input_report_id, 4);

    let surface = manifest.input_surface.as_ref().expect("input_surface");
    assert_eq!(surface.views.len(), 2);
    assert_eq!(surface.views[0].id, "top");
    assert_eq!(surface.views[1].id, "side");
    assert_eq!(surface.triggers.len(), 6);
    assert!(manifest.onboard_macro.is_none());

    let generation = save_grant(
        &root,
        &package,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
            background_battery: false,
        },
    );
    let mut cache = BytecodeCache::new();
    let mut req_frame = vec![0u8; 65];
    req_frame[0] = 0x02;
    req_frame[1] = 0x25;
    req_frame[2] = 0xA5;
    let mut err_reply = vec![0u8; 64];
    err_reply[0] = 0x02;
    err_reply[1] = 0xFF;
    err_reply[2] = 0xAA;
    let err_exchanges = vec![MockExchange::Query {
        request: req_frame,
        replies: vec![err_reply],
    }];

    // Direct read rejects 0xFF 0xAA with CapabilityError::InvalidResponse.
    let mut ctrl = LuauControl::new_direct_simulated(
        &package,
        MockHidTransport::new(TARGET, err_exchanges.clone()),
        Instant::now() + rigpanel_plugin_api::DEVICE_BUDGET,
    )
    .unwrap();
    assert_eq!(
        ctrl.read_setting(&SettingKey::Standard(CapabilityId::KeyboardActuation)),
        Err(CapabilityError::InvalidResponse)
    );
    assert!(ctrl.into_transport().into_inner().is_complete());

    // Scoped worker batch escalates post-I/O InvalidResponse to Unconfirmed (after_output).
    let batch_req = encode(&Body::with_usb(
        DirectTrust::DirectHid,
        vec![Key::Standard(CapabilityId::KeyboardActuation)],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
        Some((0x0B05, 0x1D68)),
    ))
    .unwrap();
    let wire = worker_using_usb(
        &root,
        &plugins,
        target_for(&package),
        &batch_req,
        &mut cache,
        |pkg, _usb, bytecode, _spec, deadline| {
            LuauControl::new_direct_simulated_with_bytecode(
                pkg,
                bytecode,
                MockHidTransport::new(TARGET, err_exchanges),
                deadline,
            )
        },
    )
    .unwrap();
    assert_eq!(
        decode_outcome(&wire).err(),
        Some(CapabilityError::Unconfirmed)
    );
}
