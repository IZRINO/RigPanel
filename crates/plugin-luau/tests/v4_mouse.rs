use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, DEVICE_BUDGET, MACRO_IR_VERSION, MacroHidAction,
    MacroTriggerMode, OnboardMacroIr, PatchSelector, ReadbackRule, Setting, SettingKey,
    SettingValue, TriggerBindingValue, Value, readback_matches,
};
use rigpanel_plugin_luau::{
    LuauControl, MockExchange, MockHidTransport,
    fault_inject::{FaultCase, run_cases},
};
use rigpanel_plugin_package::loader::{self, PackageFormat};
use std::collections::BTreeMap;
use std::time::Instant;

const V4_MOUSE_PLUGIN: &str = r#"--[[rigpanel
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
            local r = hid.query(frame17(0x21, selector.index), match_cmd(0x21))
            local x = buffer.readu16(r, 2)
            local y = buffer.readu16(r, 4)
            return { x = x, y = y }, nil
        elseif key == "mouse.polling_rate" then
            local r = hid.query(frame17(0x22), match_cmd(0x22))
            return rate_from_code(buffer.readu8(r, 2)), nil
        elseif key == "mouse.remap" then
            if selector == nil or selector.kind ~= "trigger" or selector.input ~= "mouse_back" then
                rigpanel.err("constraint_violation")
            end
            local r = hid.query(frame17(0x23, 3), match_cmd(0x23))
            local kind = buffer.readu8(r, 2)
            if kind == 0 then
                return { kind = "passthrough" }, nil
            elseif kind == 1 then
                return { kind = "input", input = "mouse_forward" }, nil
            elseif kind == 2 then
                return { kind = "macro_slot", slot = buffer.readu8(r, 3) }, nil
            end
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
            if selector == nil or selector.kind ~= "stage" then
                rigpanel.err("constraint_violation")
            end
            local b = frame17(0x31, selector.index)
            buffer.writeu16(b, 3, value.x)
            buffer.writeu16(b, 5, value.y)
            return { b }
        elseif key == "mouse.polling_rate" then
            local frames = {}
            local code = code_from_rate(value)
            -- Special sentinel "125" test checks 33-frame rejection on non-macro capability
            if value == "125" then
                for i = 1, 33 do
                    frames[i] = frame17(0x32, code, i)
                end
                return frames
            end
            return { frame17(0x32, code) }
        elseif key == "mouse.remap" then
            if selector == nil or selector.kind ~= "trigger" or selector.input ~= "mouse_back" then
                rigpanel.err("constraint_violation")
            end
            if value.kind == "passthrough" then
                return { frame17(0x33, 3, 0, 0) }
            elseif value.kind == "input" and value.input == "mouse_forward" then
                return { frame17(0x33, 3, 1, 0) }
            elseif value.kind == "macro_slot" then
                return { frame17(0x33, 3, 2, value.slot) }
            end
            rigpanel.err("constraint_violation")
        elseif key == "macro.onboard" then
            if selector == nil or selector.kind ~= "macro_slot" then
                rigpanel.err("constraint_violation")
            end
            local count = 0
            if value.trigger_mode == "repeat_count" then
                count = value.repeat_count
            end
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

fn frame17(cmd: u8, a: u8, b: u8, c: u8) -> Vec<u8> {
    let mut out = vec![0u8; 17];
    out[0] = 0x08;
    out[1] = cmd;
    out[2] = a;
    out[3] = b;
    out[4] = c;
    out
}

fn dpi_record(x: i64, y: i64) -> Value {
    let mut map = BTreeMap::new();
    map.insert("x".into(), Value::Integer(x));
    map.insert("y".into(), Value::Integer(y));
    Value::Record(map)
}

#[test]
fn v4_mouse_selectors_39_frame_macro_normalized_readback_and_fault_inject() {
    let pkg = loader::parse(PackageFormat::SingleFile, V4_MOUSE_PLUGIN.as_bytes()).unwrap();
    let deadline = Instant::now() + DEVICE_BUDGET;

    // 1. mouse.dpi.stage with Stage(0) selector
    let stage_sel = PatchSelector::Stage { index: 0 };
    let dpi_key =
        SettingKey::standard_with_selector(CapabilityId::MouseDpiStage, Some(stage_sel.clone()));
    let dpi_before = SettingValue::Indexed {
        selector: stage_sel.clone(),
        setting: Setting::from_value(CapabilityId::MouseDpiStage, &dpi_record(800, 800)).unwrap(),
    };
    let dpi_desired = SettingValue::Indexed {
        selector: stage_sel.clone(),
        setting: Setting::from_value(CapabilityId::MouseDpiStage, &dpi_record(1600, 1200)).unwrap(),
    };
    let mut dpi_reply_before = frame17(0x21, 0, 0, 0);
    dpi_reply_before[2..4].copy_from_slice(&800u16.to_le_bytes());
    dpi_reply_before[4..6].copy_from_slice(&800u16.to_le_bytes());
    let mut dpi_write = frame17(0x31, 0, 0, 0);
    dpi_write[3..5].copy_from_slice(&1600u16.to_le_bytes());
    dpi_write[5..7].copy_from_slice(&1200u16.to_le_bytes());
    let mut dpi_reply_after = frame17(0x21, 0, 0, 0);
    dpi_reply_after[2..4].copy_from_slice(&1600u16.to_le_bytes());
    dpi_reply_after[4..6].copy_from_slice(&1200u16.to_le_bytes());
    let dpi_exchanges = vec![
        MockExchange::Query {
            request: frame17(0x21, 0, 0, 0),
            replies: vec![dpi_reply_before],
        },
        MockExchange::TimedSend {
            request: dpi_write,
            after_ms: 0,
        },
        MockExchange::Query {
            request: frame17(0x21, 0, 0, 0),
            replies: vec![dpi_reply_after],
        },
    ];
    let mut ctrl = LuauControl::new_direct_simulated(
        &pkg,
        MockHidTransport::new([1; 8], dpi_exchanges.clone()),
        deadline,
    )
    .unwrap();
    assert_eq!(ctrl.read_setting(&dpi_key).unwrap(), dpi_before);
    ctrl.prepare_direct_setting_write(&dpi_before, &dpi_desired)
        .unwrap();
    ctrl.write_setting_with_preflight(&dpi_desired, &|| Ok(()))
        .unwrap();
    assert_eq!(
        ctrl.read_setting_after_write(&dpi_key).unwrap(),
        dpi_desired
    );
    assert!(ctrl.into_transport().into_inner().is_complete());

    // 2. Non-macro capability returning 33 frames MUST still be rejected with UnsafeWrite
    let rate_key = SettingKey::Standard(CapabilityId::MousePollingRate);
    let rate_before = SettingValue::Standard(
        Setting::from_value(
            CapabilityId::MousePollingRate,
            &Value::Choice("1000".into()),
        )
        .unwrap(),
    );
    let rate_33 = SettingValue::Standard(
        Setting::from_value(CapabilityId::MousePollingRate, &Value::Choice("125".into())).unwrap(),
    );
    let mut ctrl = LuauControl::new_direct_simulated(
        &pkg,
        MockHidTransport::new(
            [1; 8],
            vec![MockExchange::Query {
                request: frame17(0x22, 0, 0, 0),
                replies: vec![frame17(0x22, 4, 0, 0)],
            }],
        ),
        deadline,
    )
    .unwrap();
    assert_eq!(ctrl.read_setting(&rate_key).unwrap(), rate_before);
    assert_eq!(
        ctrl.prepare_direct_setting_write(&rate_before, &rate_33),
        Err(CapabilityError::UnsafeWrite)
    );

    // 3. mouse.remap with Trigger("mouse_back")
    let trig_sel = PatchSelector::Trigger {
        input: "mouse_back".parse().unwrap(),
        profile: None,
        layer: None,
    };
    let remap_key =
        SettingKey::standard_with_selector(CapabilityId::MouseRemap, Some(trig_sel.clone()));
    let remap_before = SettingValue::Indexed {
        selector: trig_sel.clone(),
        setting: Setting::from_value(
            CapabilityId::MouseRemap,
            &Value::TriggerBinding(TriggerBindingValue::Passthrough),
        )
        .unwrap(),
    };
    let remap_desired = SettingValue::Indexed {
        selector: trig_sel,
        setting: Setting::from_value(
            CapabilityId::MouseRemap,
            &Value::TriggerBinding(TriggerBindingValue::MacroSlot { slot: 0 }),
        )
        .unwrap(),
    };
    let remap_exchanges = vec![
        MockExchange::Query {
            request: frame17(0x23, 3, 0, 0),
            replies: vec![frame17(0x23, 0, 0, 0)],
        },
        MockExchange::TimedSend {
            request: frame17(0x33, 3, 2, 0),
            after_ms: 0,
        },
        MockExchange::Query {
            request: frame17(0x23, 3, 0, 0),
            replies: vec![frame17(0x23, 2, 0, 0)],
        },
    ];
    let mut ctrl = LuauControl::new_direct_simulated(
        &pkg,
        MockHidTransport::new([1; 8], remap_exchanges.clone()),
        deadline,
    )
    .unwrap();
    assert_eq!(ctrl.read_setting(&remap_key).unwrap(), remap_before);
    ctrl.prepare_direct_setting_write(&remap_before, &remap_desired)
        .unwrap();
    ctrl.write_setting_with_preflight(&remap_desired, &|| Ok(()))
        .unwrap();
    assert_eq!(
        ctrl.read_setting_after_write(&remap_key).unwrap(),
        remap_desired
    );
    assert!(ctrl.into_transport().into_inner().is_complete());

    // 4. macro.onboard 39-frame plan + ReadbackRule::Normalized
    let slot_sel = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };
    let macro_key =
        SettingKey::standard_with_selector(CapabilityId::MacroOnboard, Some(slot_sel.clone()));
    let macro_before_ir = OnboardMacroIr {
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
    };
    let macro_desired_ir = OnboardMacroIr {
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
    };
    let macro_readback_ir = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::RepeatCount,
        repeat_interval_ms: None,
        repeat_count: Some(2),
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyC".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 15 },
            MacroHidAction::KeyUp {
                input: "KeyC".parse().unwrap(),
            },
        ],
    };
    let macro_before = SettingValue::Indexed {
        selector: slot_sel.clone(),
        setting: Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(macro_before_ir.clone()),
        )
        .unwrap(),
    };
    let macro_desired = SettingValue::Indexed {
        selector: slot_sel.clone(),
        setting: Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(macro_desired_ir.clone()),
        )
        .unwrap(),
    };
    let macro_readback = SettingValue::Indexed {
        selector: slot_sel,
        setting: Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(macro_readback_ir.clone()),
        )
        .unwrap(),
    };
    let mut macro_exchanges = vec![MockExchange::Query {
        request: frame17(0x24, 0, 0, 0),
        replies: vec![frame17(0x24, 0, 10, 0)],
    }];
    for i in 1u8..=39 {
        let mut req = frame17(0x34, 0, 2, i);
        req[5] = 15;
        macro_exchanges.push(MockExchange::TimedSend {
            request: req,
            after_ms: 0,
        });
    }
    macro_exchanges.push(MockExchange::Query {
        request: frame17(0x24, 0, 0, 0),
        replies: vec![frame17(0x24, 2, 15, 0)],
    });

    let mut ctrl = LuauControl::new_direct_simulated(
        &pkg,
        MockHidTransport::new([1; 8], macro_exchanges.clone()),
        deadline,
    )
    .unwrap();
    assert_eq!(ctrl.read_setting(&macro_key).unwrap(), macro_before);
    ctrl.prepare_direct_setting_write(&macro_before, &macro_desired)
        .unwrap();
    ctrl.write_setting_with_preflight(&macro_desired, &|| Ok(()))
        .unwrap();
    let observed = ctrl.read_setting_after_write(&macro_key).unwrap();
    assert_eq!(observed, macro_readback);
    assert!(readback_matches(
        ReadbackRule::Normalized,
        &macro_desired,
        &observed
    ));
    assert!(ctrl.into_transport().into_inner().is_complete());

    // 5. Fault injection across all 4 cases (including 39-frame normalized macro)
    let report = run_cases(
        &pkg,
        true,
        vec![
            FaultCase {
                key: dpi_key,
                before: dpi_record(800, 800),
                write: Some(dpi_record(1600, 1200)),
                reject: Vec::new(),
                exchanges: dpi_exchanges,
                inspect_exchanges: None,
            },
            FaultCase {
                key: remap_key,
                before: Value::TriggerBinding(TriggerBindingValue::Passthrough),
                write: Some(Value::TriggerBinding(TriggerBindingValue::MacroSlot {
                    slot: 0,
                })),
                reject: Vec::new(),
                exchanges: remap_exchanges,
                inspect_exchanges: None,
            },
            FaultCase {
                key: macro_key,
                before: Value::OnboardMacro(macro_before_ir),
                write: Some(Value::OnboardMacro(macro_desired_ir)),
                reject: Vec::new(),
                exchanges: macro_exchanges,
                inspect_exchanges: None,
            },
        ],
    )
    .unwrap();
    assert!(
        report.passed(),
        "fault injection findings: {:?}",
        report.findings
    );
}

#[test]
fn v4_mouse_35_key_tap_delayed_macro_roundtrip() {
    const LONG_MACRO_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.v4-long-macro"
device = "Synthetic Long Macro Mouse"
short_name = "LongMacro"
category = "mouse"
power_source = "wired_only"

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

[onboard_macro]
supported_ops = ["key_down", "key_up", "key_tap", "delay"]
supported_triggers = ["once_on_press"]
max_slots = 4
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

local function frame17(cmd, arg1)
    local b = buffer.create(17)
    buffer.writeu8(b, 0, 0x08)
    buffer.writeu8(b, 1, cmd)
    if arg1 then buffer.writeu8(b, 2, arg1) end
    return b
end

local function match_cmd(cmd)
    return function(buf)
        return buffer.len(buf) == 17 and buffer.readu8(buf, 0) == 0x08 and buffer.readu8(buf, 1) == cmd
    end
end

return {
    read = function(hid, key, selector)
        if key ~= "macro.onboard" or selector == nil or selector.kind ~= "macro_slot" then
            rigpanel.err("constraint_violation")
        end
        local r = hid.query(frame17(0x24, selector.slot), match_cmd(0x24))
        local taps = buffer.readu8(r, 2)
        local events = {}
        local idx = 1
        for i = 1, taps do
            events[idx] = { op = "key_down", input = "KeyA" }
            idx = idx + 1
            events[idx] = { op = "delay", ms = 10 }
            idx = idx + 1
            events[idx] = { op = "key_up", input = "KeyA" }
            idx = idx + 1
            if i < taps then
                events[idx] = { op = "delay", ms = 10 }
                idx = idx + 1
            end
        end
        return {
            ir_version = 1,
            trigger_mode = "once_on_press",
            events = events,
        }, nil
    end,
    encode = function(key, value, _ctx, selector)
        if key ~= "macro.onboard" or selector == nil or selector.kind ~= "macro_slot" then
            rigpanel.err("constraint_violation")
        end
        return { frame17(0x34, #value.events) }
    end,
}
"#;

    let pkg = loader::parse(PackageFormat::SingleFile, LONG_MACRO_PLUGIN.as_bytes()).unwrap();
    let macro_spec = pkg.manifest().onboard_macro.as_ref().unwrap();
    let slot_sel = PatchSelector::MacroSlot {
        slot: 0,
        profile: None,
    };
    let macro_key =
        SettingKey::standard_with_selector(CapabilityId::MacroOnboard, Some(slot_sel.clone()));

    let before_ir = OnboardMacroIr {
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
    };
    let mut desired_events = Vec::with_capacity(69);
    for i in 0..35 {
        desired_events.push(MacroHidAction::KeyTap {
            input: "KeyA".parse().unwrap(),
            hold_ms: Some(10),
        });
        if i < 34 {
            desired_events.push(MacroHidAction::Delay { ms: 10 });
        }
    }
    let desired_ir = OnboardMacroIr {
        events: desired_events,
        ..before_ir.clone()
    };
    assert_eq!(desired_ir.events.len(), 69);
    assert_eq!(desired_ir.validate_against(macro_spec), Ok(()));

    let before = SettingValue::Indexed {
        selector: slot_sel.clone(),
        setting: Setting::from_value(CapabilityId::MacroOnboard, &Value::OnboardMacro(before_ir))
            .unwrap(),
    };
    let desired = SettingValue::Indexed {
        selector: slot_sel,
        setting: Setting::from_value(
            CapabilityId::MacroOnboard,
            &Value::OnboardMacro(desired_ir.clone()),
        )
        .unwrap(),
    };

    let exchanges = vec![
        MockExchange::Query {
            request: frame17(0x24, 0, 0, 0),
            replies: vec![frame17(0x24, 1, 0, 0)],
        },
        MockExchange::Send {
            request: frame17(0x34, 69, 0, 0),
        },
        MockExchange::Query {
            request: frame17(0x24, 0, 0, 0),
            replies: vec![frame17(0x24, 35, 0, 0)],
        },
    ];
    let mut ctrl = LuauControl::new_direct_simulated(
        &pkg,
        MockHidTransport::new([1; 8], exchanges),
        Instant::now() + DEVICE_BUDGET,
    )
    .unwrap();
    assert_eq!(ctrl.read_setting(&macro_key).unwrap(), before);
    ctrl.prepare_direct_setting_write(&before, &desired)
        .unwrap();
    ctrl.write_setting_with_preflight(&desired, &|| Ok(()))
        .unwrap();
    let observed = ctrl.read_setting_after_write(&macro_key).unwrap();
    let Value::OnboardMacro(observed_ir) = observed.to_value() else {
        panic!("expected onboard macro readback");
    };
    assert_eq!(observed_ir.events.len(), 139);
    assert_eq!(observed_ir, desired_ir.normalize());
    assert!(readback_matches(
        ReadbackRule::Normalized,
        &desired,
        &observed
    ));
    assert!(ctrl.into_transport().into_inner().is_complete());
}
