use rigpanel_devices::{HidCollectionMatcher, HidCollectionRole};
use rigpanel_plugin_api::{
    BatteryReading, CanonicalInputId, CapabilityError, LogicalDeviceId, PeripheralPushPayload,
    TelemetryEvent, UsbId, mock::MockExchange,
};
use rigpanel_plugin_luau::{
    BytecodeCache, LuauControl, MockHidTransport, ReportContext, ScopedDirectHidTransport,
    invoke_on_report, invoke_sub_device_probe,
};
use rigpanel_plugin_package::loader::{self, PackageFormat};
use std::time::{Duration, Instant};

const TX75_PUSH_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.tx75-push"
device = "ASUS TX75 Analog Test"
short_name = "TX75 Test"
category = "keyboard"
power_source = "battery"

[[matches]]
vid = 0x0B05
pid = 0x1D6A
connection = "wireless_24g"
role = "receiver"
sub_device_probe = false
control_report_id = 2

[[hid_collections]]
alias = "control"
role = "control"
interface = 2
usage_page = 0xFF00
usage = 0x0001
input_bytes = 64
output_bytes = 65
input_report_id = 2
output_report_id = 2

[[hid_collections]]
alias = "event"
role = "event_push"
interface = 3
usage_page = 0xFFC0
usage = 0x0001
input_bytes = 21
output_bytes = 0
input_report_id = 4

[input_surface]
triggers = [
    { input = "encoder_press:0", label = "Knob Press", remappable = true, source = "vendor_report" },
]

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
]]

local invocations = 0

return {
    read = function(hid, key)
        if key == "device.firmware_version" then
            -- Verify hid.open("event") exists and forbids query/send.
            local ev = hid.open("event")
            assert(ev.read_only == true and ev.role == "event_push")
            return "1.00.00.20", nil
        end
        rigpanel.err("unsupported_capability")
    end,
    on_report = function(ctx, report)
        invocations = invocations + 1
        assert(ctx.alias == "event" and ctx.role == "event_push")
        local b0 = buffer.readu8(report, 1)
        if b0 == 0x81 then
            local sub = buffer.readu8(report, 2) * 256 + buffer.readu8(report, 3)
            if sub == 0x0201 then
                return {
                    { type = "telemetry", kind = "battery_percent", percent = buffer.readu8(report, 4) },
                }
            elseif sub == 0x0200 then
                return {
                    { type = "telemetry", kind = "charging", charging = buffer.readu8(report, 4) == 1 },
                }
            elseif sub == 0x0300 then
                return {
                    { type = "telemetry", kind = "wireless_connected", connected = buffer.readu8(report, 4) ~= 0, mode = "2.4g" },
                }
            end
        elseif b0 == 0x91 then
            return {
                { type = "vendor_input", input = "encoder_press:0", pressed = buffer.readu8(report, 2) == 1 },
            }
        elseif b0 == 0x92 then
            -- Exposes module-local counter to verify single-transaction VM reset.
            return {
                { type = "telemetry", kind = "dpi_active", stage = invocations },
            }
        elseif b0 == 0x93 then
            return {
                { type = "vendor_input", input = "VK_F1", pressed = true },
            }
        elseif b0 == 0x94 then
            return {
                { type = "vendor_input", input = "KeyZ", pressed = true },
            }
        end
        return nil
    end,
}
"#;

const ATK_PROBE_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.atk-probe"
device = "ATK Receiver Test"
short_name = "ATK Test"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"
sub_device_probe = true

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

[[hid_collections]]
alias = "lcd"
role = "auxiliary"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 42
output_bytes = 42
input_report_id = 0x0D
output_report_id = 0x0D

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
]]

return {
    read = function(hid, key)
        if key == "device.firmware_version" then
            local lcd = hid.open("lcd")
            local req = buffer.create(42)
            buffer.writeu8(req, 0, 0x0D)
            buffer.writeu8(req, 1, 0x0E)
            local r = lcd.query(req, function(buf)
                return buffer.readu8(buf, 0) == 0x0D and buffer.readu8(buf, 1) == 0x0E
            end)
            return string.format("%d.%02d", buffer.readu8(r, 2), buffer.readu8(r, 3)), nil
        end
        rigpanel.err("unsupported_capability")
    end,
    sub_device_probe = function(hid, ctx)
        assert(ctx.plugin_id == "test.atk-probe" and ctx.connection == "wireless_24g")
        local req = buffer.create(17)
        buffer.writeu8(req, 0, 0x08)
        buffer.writeu8(req, 1, 0x10)
        local reply = hid.query(req, function(buf)
            return buffer.readu8(buf, 0) == 0x08 and buffer.readu8(buf, 1) == 0x10
        end)
        local cid = buffer.readu8(reply, 2)
        local mid = buffer.readu8(reply, 3)
        return {
            {
                slot = 0,
                logical_device = {
                    plugin_id = ctx.plugin_id,
                    discriminator = string.format("%d,%d", cid, mid),
                },
                display_name = "ATK F1 EXTREME 2.0",
                online = buffer.readu8(reply, 4) == 1,
            },
        }
    end,
}
"#;

#[test]
fn on_report_resets_luau_state_and_enforces_typed_push_and_declared_inputs() {
    let pkg = loader::parse(PackageFormat::SingleFile, TX75_PUSH_PLUGIN.as_bytes()).unwrap();
    let mut cache = BytecodeCache::new();
    let bytecode = cache
        .get_or_compile(pkg.code_sha256(), pkg.source())
        .unwrap()
        .to_vec();
    let ctx = ReportContext {
        alias: "event".into(),
        usb: UsbId {
            vid: 0x0B05,
            pid: 0x1D6A,
        },
        subdevice_slot: 0,
    };
    let deadline = || Instant::now() + Duration::from_secs(2);

    // 1. State reset proof: module-local counter is ALWAYS 1 across invocations.
    for _ in 0..3 {
        let mut r = vec![0u8; 21];
        r[0] = 4;
        r[1] = 0x92;
        let events = invoke_on_report(&pkg, &bytecode, &ctx, &r, deadline()).unwrap();
        assert_eq!(
            events,
            vec![PeripheralPushPayload::Telemetry(
                TelemetryEvent::DpiActive { stage: 1 }
            )]
        );
    }

    // 2. Battery percent, charging, wireless, and declared vendor input.
    let mut bat = vec![0u8; 21];
    bat[0..5].copy_from_slice(&[4, 0x81, 0x02, 0x01, 78]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &bat, deadline()).unwrap(),
        vec![PeripheralPushPayload::Telemetry(
            TelemetryEvent::BatteryPercent { percent: 78 }
        )]
    );

    let mut chg = vec![0u8; 21];
    chg[0..5].copy_from_slice(&[4, 0x81, 0x02, 0x00, 1]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &chg, deadline()).unwrap(),
        vec![PeripheralPushPayload::Telemetry(TelemetryEvent::Charging {
            charging: true
        })]
    );

    let mut wire = vec![0u8; 21];
    wire[0..5].copy_from_slice(&[4, 0x81, 0x03, 0x00, 1]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &wire, deadline()).unwrap(),
        vec![PeripheralPushPayload::Telemetry(
            TelemetryEvent::WirelessConnected {
                connected: true,
                mode: Some("2.4g".into())
            }
        )]
    );

    let mut vendor = vec![0u8; 21];
    vendor[0..3].copy_from_slice(&[4, 0x91, 1]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &vendor, deadline()).unwrap(),
        vec![PeripheralPushPayload::VendorInput {
            input: CanonicalInputId::parse("encoder_press:0").unwrap(),
            pressed: true,
        }]
    );

    // 3. Reject VK_* and undeclared trigger keys.
    let mut vk = vec![0u8; 21];
    vk[0..2].copy_from_slice(&[4, 0x93]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &vk, deadline()),
        Err(CapabilityError::ConstraintViolation)
    );

    let mut undeclared = vec![0u8; 21];
    undeclared[0..2].copy_from_slice(&[4, 0x94]);
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &undeclared, deadline()),
        Err(CapabilityError::ConstraintViolation)
    );

    // 4. Reject wrong report length / report ID / non-event_push alias.
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &[4u8; 20], deadline()),
        Err(CapabilityError::InvalidResponse)
    );
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctx, &[5u8; 21], deadline()),
        Err(CapabilityError::InvalidResponse)
    );
    let ctrl_ctx = ReportContext {
        alias: "control".into(),
        ..ctx
    };
    assert_eq!(
        invoke_on_report(&pkg, &bytecode, &ctrl_ctx, &bat, deadline()),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn hid_open_enforces_event_push_read_only_and_auxiliary_collection_isolation() {
    // 1. event_push handle rejects send/query with PermissionDenied.
    let deny_src = TX75_PUSH_PLUGIN.replace(
        "return \"1.00.00.20\", nil",
        "ev.send(buffer.create(21))\n            return \"1.00.00.20\", nil",
    );
    let pkg = loader::parse(PackageFormat::SingleFile, deny_src.as_bytes()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut ctrl =
        LuauControl::new_direct_simulated(&pkg, MockHidTransport::new([1; 8], vec![]), deadline)
            .unwrap();
    assert_eq!(
        ctrl.read_value(rigpanel_plugin_api::CapabilityId::DeviceFirmwareVersion),
        Err(CapabilityError::PermissionDenied)
    );

    // 2. auxiliary collection (`lcd` 42B / ID 0x0D) routes independently of control (17B / ID 0x08).
    let atk_pkg = loader::parse(PackageFormat::SingleFile, ATK_PROBE_PLUGIN.as_bytes()).unwrap();
    let mut cache = BytecodeCache::new();
    let bytecode = cache
        .get_or_compile(atk_pkg.code_sha256(), atk_pkg.source())
        .unwrap();
    let binding = [10, 20, 30, 40, 50, 60, 70, 80];
    let mut lcd_req = vec![0u8; 42];
    lcd_req[0] = 0x0D;
    lcd_req[1] = 0x0E;
    let mut lcd_reply = vec![0u8; 42];
    lcd_reply[0] = 0x0D;
    lcd_reply[1] = 0x0E;
    lcd_reply[2] = 2;
    lcd_reply[3] = 5;
    let ctrl_matcher = atk_pkg.manifest().hid_collections[0].to_hid_collection_matcher();
    let lcd_matcher = atk_pkg.manifest().hid_collections[1].to_hid_collection_matcher();
    let transport = ScopedDirectHidTransport::with_collections(
        MockHidTransport::new(binding, vec![]),
        ctrl_matcher,
        vec![(
            "lcd".into(),
            MockHidTransport::new(
                binding,
                vec![MockExchange::Query {
                    request: lcd_req,
                    replies: vec![lcd_reply],
                }],
            ),
            lcd_matcher,
        )],
        deadline,
    )
    .unwrap();
    let mut ctrl =
        LuauControl::new_with_bytecode(&atk_pkg, &bytecode, transport, deadline).unwrap();
    assert_eq!(
        ctrl.read_value(rigpanel_plugin_api::CapabilityId::DeviceFirmwareVersion),
        Ok(rigpanel_plugin_api::Value::FirmwareVersion("2.05".into()))
    );

    // 3. Reject mismatched owner/power generation in with_collections.
    let mismatch = ScopedDirectHidTransport::with_collections(
        MockHidTransport::new(binding, vec![]),
        atk_pkg.manifest().hid_collections[0].to_hid_collection_matcher(),
        vec![(
            "lcd".into(),
            MockHidTransport::new([99, 20, 30, 40, 50, 60, 70, 80], vec![]),
            atk_pkg.manifest().hid_collections[1].to_hid_collection_matcher(),
        )],
        deadline,
    );
    assert!(matches!(mismatch, Err(CapabilityError::TargetInvalid)));

    // 4. Reject EventPush inside with_collections extras.
    let bad_event = HidCollectionMatcher {
        role: HidCollectionRole::EventPush,
        output_report_bytes: 0,
        output_report_id: 0,
        ..atk_pkg.manifest().hid_collections[1].to_hid_collection_matcher()
    };
    let rejected_ev = ScopedDirectHidTransport::with_collections(
        MockHidTransport::new(binding, vec![]),
        atk_pkg.manifest().hid_collections[0].to_hid_collection_matcher(),
        vec![(
            "event".into(),
            MockHidTransport::new(binding, vec![]),
            bad_event,
        )],
        deadline,
    );
    assert!(matches!(
        rejected_ev,
        Err(CapabilityError::PermissionDenied)
    ));
}

#[test]
fn sub_device_probe_validates_descriptors_and_forbids_send() {
    let pkg = loader::parse(PackageFormat::SingleFile, ATK_PROBE_PLUGIN.as_bytes()).unwrap();
    let mut cache = BytecodeCache::new();
    let bytecode = cache
        .get_or_compile(pkg.code_sha256(), pkg.source())
        .unwrap()
        .to_vec();
    let usb = UsbId {
        vid: 0x373B,
        pid: 0x11D8,
    };
    let mut req = vec![0u8; 17];
    req[0] = 0x08;
    req[1] = 0x10;
    let mut reply = vec![0u8; 17];
    reply[0] = 0x08;
    reply[1] = 0x10;
    reply[2] = 1;
    reply[3] = 7;
    reply[4] = 1;
    let mut transport = MockHidTransport::new(
        [1; 8],
        vec![MockExchange::Query {
            request: req,
            replies: vec![reply],
        }],
    );
    let devices = invoke_sub_device_probe(
        &pkg,
        &bytecode,
        &mut transport,
        usb,
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].slot, 0);
    assert_eq!(
        devices[0].logical_device,
        LogicalDeviceId::with_discriminator("test.atk-probe", "1,7")
    );
    assert!(devices[0].online);
    assert!(transport.is_complete());

    // Attempting hid.send inside sub_device_probe is forbidden.
    let write_src = ATK_PROBE_PLUGIN.replace(
        "local reply = hid.query(",
        "hid.send(req)\n        local reply = hid.query(",
    );
    let bad_pkg = loader::parse(PackageFormat::SingleFile, write_src.as_bytes()).unwrap();
    let bad_bc = cache
        .get_or_compile(bad_pkg.code_sha256(), bad_pkg.source())
        .unwrap()
        .to_vec();
    let mut bad_tx = MockHidTransport::new([1; 8], vec![]);
    assert_eq!(
        invoke_sub_device_probe(
            &bad_pkg,
            &bad_bc,
            &mut bad_tx,
            usb,
            Instant::now() + Duration::from_secs(2),
        ),
        Err(CapabilityError::PermissionDenied)
    );

    // sub_device_probe rejected when manifest match lacks sub_device_probe = true.
    let tx75_pkg = loader::parse(PackageFormat::SingleFile, TX75_PUSH_PLUGIN.as_bytes()).unwrap();
    let tx75_bc = cache
        .get_or_compile(tx75_pkg.code_sha256(), tx75_pkg.source())
        .unwrap()
        .to_vec();
    let mut tx75_tx = MockHidTransport::new([1; 8], vec![]);
    assert_eq!(
        invoke_sub_device_probe(
            &tx75_pkg,
            &tx75_bc,
            &mut tx75_tx,
            UsbId {
                vid: 0x0B05,
                pid: 0x1D6A,
            },
            Instant::now() + Duration::from_secs(2),
        ),
        Err(CapabilityError::UnsupportedOperation)
    );
    let _ = BatteryReading::new(50, false).unwrap();
}

#[test]
fn on_report_enforces_sandbox_memory_and_deadline() {
    let mem_bomb = TX75_PUSH_PLUGIN.replace(
        "return nil",
        "local t = {}; for i = 1, 1000000 do t[i] = string.rep('x', 1024) end; return nil",
    );
    let pkg = loader::parse(PackageFormat::SingleFile, mem_bomb.as_bytes()).unwrap();
    let mut cache = BytecodeCache::new();
    let bc = cache
        .get_or_compile(pkg.code_sha256(), pkg.source())
        .unwrap()
        .to_vec();
    let ctx = ReportContext {
        alias: "event".into(),
        usb: UsbId {
            vid: 0x0B05,
            pid: 0x1D6A,
        },
        subdevice_slot: 0,
    };
    let mut r = vec![0u8; 21];
    r[0] = 4;
    r[1] = 0x01;
    let err =
        invoke_on_report(&pkg, &bc, &ctx, &r, Instant::now() + Duration::from_secs(2)).unwrap_err();
    assert!(matches!(
        err,
        CapabilityError::ResponseTooLarge | CapabilityError::TimedOut
    ));
}

#[test]
fn hid_open_aux_rejects_unplanned_send_and_halts_on_query_error() {
    // 1. Attempting lcd.send inside a write callback when no matching plan covers it fails and halts.
    let write_src = ATK_PROBE_PLUGIN
        .replace(
            "[[capabilities]]",
            "[[capabilities]]\nid = \"mouse.motion_sync\"\ntype = \"bool\"\naccess = [\"read\", \"onboard\"]\nreadback = \"exact\"\n\n[[capabilities]]",
        )
        .replace(
            "        rigpanel.err(\"unsupported_capability\")",
            "        if key == \"mouse.motion_sync\" then\n            local req = buffer.create(17)\n            buffer.writeu8(req, 0, 0x08)\n            buffer.writeu8(req, 1, 0x20)\n            local r = hid.query(req, function(buf)\n                return buffer.readu8(buf, 0) == 0x08 and buffer.readu8(buf, 1) == 0x20\n            end)\n            return buffer.readu8(r, 2) == 1, nil\n        end\n        rigpanel.err(\"unsupported_capability\")",
        )
        .replace(
            "    sub_device_probe =",
            "    encode = function()\n        local f = buffer.create(17)\n        buffer.writeu8(f, 0, 0x08)\n        buffer.writeu8(f, 1, 0x20)\n        return { f }\n    end,\n    write = function(hid)\n        local lcd = hid.open(\"lcd\")\n        local req = buffer.create(42)\n        buffer.writeu8(req, 0, 0x0D)\n        buffer.writeu8(req, 1, 0x0E)\n        lcd.send(req)\n    end,\n    sub_device_probe =",
        );
    let pkg = loader::parse(PackageFormat::SingleFile, write_src.as_bytes()).unwrap();
    let mut cache = BytecodeCache::new();
    let bc = cache
        .get_or_compile(pkg.code_sha256(), pkg.source())
        .unwrap();
    let binding = [10, 20, 30, 40, 50, 60, 70, 80];
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut read_req = vec![0u8; 17];
    read_req[0..2].copy_from_slice(&[0x08, 0x20]);
    let mut read_reply = vec![0u8; 17];
    read_reply[0..3].copy_from_slice(&[0x08, 0x20, 0]);
    let transport = ScopedDirectHidTransport::with_collections(
        MockHidTransport::new(
            binding,
            vec![MockExchange::Query {
                request: read_req,
                replies: vec![read_reply],
            }],
        ),
        pkg.manifest().hid_collections[0].to_hid_collection_matcher(),
        vec![(
            "lcd".into(),
            MockHidTransport::new(binding, vec![]),
            pkg.manifest().hid_collections[1].to_hid_collection_matcher(),
        )],
        deadline,
    )
    .unwrap();
    let mut ctrl = LuauControl::new_with_bytecode(&pkg, &bc, transport, deadline).unwrap();
    let before = rigpanel_plugin_api::Setting::from_value(
        rigpanel_plugin_api::CapabilityId::MouseMotionSync,
        &rigpanel_plugin_api::Value::Bool(false),
    )
    .unwrap();
    let desired = rigpanel_plugin_api::Setting::from_value(
        rigpanel_plugin_api::CapabilityId::MouseMotionSync,
        &rigpanel_plugin_api::Value::Bool(true),
    )
    .unwrap();
    assert_eq!(
        ctrl.read_value(rigpanel_plugin_api::CapabilityId::MouseMotionSync),
        Ok(rigpanel_plugin_api::Value::Bool(false))
    );
    ctrl.prepare_direct_write(&before, &desired).unwrap();
    let err = ctrl.write_with_preflight(&desired, &|| Ok(())).unwrap_err();
    assert_eq!(err, CapabilityError::UnsafeWrite);

    // 2. Aux query error halts transport so a follow-up read cannot issue more I/O.
    let pkg = loader::parse(PackageFormat::SingleFile, ATK_PROBE_PLUGIN.as_bytes()).unwrap();
    let bc = cache
        .get_or_compile(pkg.code_sha256(), pkg.source())
        .unwrap();
    let mut lcd_req = vec![0u8; 42];
    lcd_req[0] = 0x0D;
    lcd_req[1] = 0x0E;
    let transport = ScopedDirectHidTransport::with_collections(
        MockHidTransport::new(binding, vec![]),
        pkg.manifest().hid_collections[0].to_hid_collection_matcher(),
        vec![(
            "lcd".into(),
            MockHidTransport::new(
                binding,
                vec![MockExchange::FailedQuery {
                    request: lcd_req,
                    error: CapabilityError::WorkerIo,
                    submitted: true,
                }],
            ),
            pkg.manifest().hid_collections[1].to_hid_collection_matcher(),
        )],
        deadline,
    )
    .unwrap();
    let mut ctrl = LuauControl::new_with_bytecode(&pkg, &bc, transport, deadline).unwrap();
    assert_eq!(
        ctrl.read_value(rigpanel_plugin_api::CapabilityId::DeviceFirmwareVersion),
        Err(CapabilityError::WorkerIo)
    );
    assert_eq!(
        ctrl.read_value(rigpanel_plugin_api::CapabilityId::DeviceFirmwareVersion),
        Err(CapabilityError::WorkerIo)
    );
}
