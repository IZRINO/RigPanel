use rigpanel_plugin_api::{
    BatteryReading, CapabilityError, CapabilityId, DeviceControl, Setting, Value,
};
use rigpanel_plugin_luau::{
    HidTransport, LuauControl, MockExchange, MockHidTransport, loader::load,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MANIFEST: &str = r#"--[[rigpanel
schema_version = 1
grant_version = 1
plugin_id = "rigpanel.test"
device = "Example DAC"
short_name = "Example"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 13058
pid = 17186
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 12
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 75
output_report_id = 75

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = ["read"]
readback = "exact"

[[capabilities]]
id = "audio.device.volume"
type = "integer"
unit = "percent"
min = 0
max = 98
step = 2
access = ["read", "adjust"]
readback = "exact"
]]
"#;

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const VOLUME: CapabilityId = CapabilityId::AudioDeviceVolume;

#[test]
fn battery_manifest_and_mock_readback_require_both_typed_fields() {
    let manifest = format!(
        "{}\n[[capabilities]]\nid = \"power.battery\"\ntype = \"battery_status\"\naccess = \"read\"\nreadback = \"exact\"\n]]\n",
        MANIFEST.strip_suffix("]]\n").unwrap().replace(
            "power_source = \"wired_only\"",
            "power_source = \"battery\""
        ),
    );
    for (fields, expected) in [
        (
            "{ percent = buffer.readu8(reply, 1), charging = buffer.readu8(reply, 2) == 1 }",
            Ok(BatteryReading::new(18, true).unwrap().into()),
        ),
        (
            "{ percent = 18, charging = 1 }",
            Err(CapabilityError::InvalidResponse),
        ),
        (
            "{ percent = 18, charging = false, extra = true }",
            Err(CapabilityError::InvalidResponse),
        ),
    ] {
        let script = Script::full(&format!(
            "{manifest}return {{ read = function(hid) \
             local reply = hid.query(buffer.fromstring(string.char(75)), function(_) return true end) \
             return {fields} end, encode = function() end }}"
        ));
        let package = load(&script.0).unwrap();
        let mut reply = vec![0; 64];
        reply[..3].copy_from_slice(&[75, 18, 1]);
        let mut adapter = LuauControl::new(
            &package,
            MockHidTransport::new(
                [42; 8],
                vec![MockExchange::Query {
                    request: vec![75],
                    replies: vec![reply],
                }],
            ),
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(adapter.read_value(CapabilityId::PowerBattery), expected);
        assert!(adapter.into_transport().is_complete());
    }
    let wired = Script::full(&manifest.replace(
        "power_source = \"battery\"",
        "power_source = \"wired_only\"",
    ));
    assert!(load(&wired.0).is_err());
    let writable = Script::full(&manifest.replace(
        "type = \"battery_status\"\naccess = \"read\"",
        "type = \"battery_status\"\naccess = \"adjust\"",
    ));
    assert!(load(&writable.0).is_err());
}

struct Script(PathBuf);

impl Script {
    fn new(source: &str) -> Self {
        Self::full(&format!("{MANIFEST}{source}"))
    }

    fn full(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "rigpanel-luau-runtime-{}-{}.rgp.luau",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, source).unwrap();
        Self(path)
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn control(source: &str, exchanges: Vec<MockExchange>) -> LuauControl<MockHidTransport> {
    let script = Script::new(source);
    let package = load(&script.0).unwrap();
    LuauControl::new(
        &package,
        MockHidTransport::new([42; 8], exchanges),
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap_or_else(|error| panic!("failed to initialize test module: {error}"))
}

#[test]
fn loading_scripts_is_static_but_executing_them_observes_the_deadline() {
    for source in ["while true do end", "return function!"] {
        let script = Script::new(source);
        let package = load(&script.0).expect("manifest loading doesn't compile or run Luau");
        let deadline = Instant::now() + Duration::from_millis(100);
        let result = LuauControl::new(&package, MockHidTransport::new([0; 8], vec![]), deadline);
        let expected = if source.starts_with("while") {
            CapabilityError::TimedOut
        } else {
            CapabilityError::InvalidDescriptor
        };
        assert_eq!(result.err(), Some(expected));
    }
}

#[test]
fn sandbox_removes_external_apis_and_keeps_globals_readonly() {
    let mut control = control(
        r"
        assert(io == nil and os == nil and debug == nil and package == nil)
        assert(require == nil and loadstring == nil and loadfile == nil and dofile == nil)
        assert(getfenv == nil and setfenv == nil and coroutine == nil)
        assert(pcall == nil and xpcall == nil and print == nil)
        assert(_G.require == nil and _G.os == nil)
        assert(table.isfrozen(rigpanel))
        assert(table.isfrozen(rigpanel.dsp))
        assert(table.isfrozen(rigpanel.hid))
        return {
            read = function(hid)
                assert(table.isfrozen(hid))
                return '0.10'
            end,
            encode = function() end,
        }
        ",
        vec![],
    );
    assert_eq!(
        control.read_value(FIRMWARE),
        Ok(Value::FirmwareVersion("0.10".into()))
    );
    assert!(control.into_transport().is_complete());
}

#[test]
fn oversized_vm_allocation_fails_safely() {
    let mut control = control(
        r"
        return {
            read = function()
                local oversized = buffer.create(17 * 1024 * 1024)
                return buffer.tostring(oversized)
            end,
            encode = function() end,
        }
        ",
        vec![],
    );
    assert_eq!(
        control.read_value(FIRMWARE),
        Err(CapabilityError::ResponseTooLarge)
    );
    assert!(control.into_transport().is_complete());
}

#[test]
fn initialization_inspect_read_and_encode_have_no_send_permission() {
    let script = Script::new(
        "rigpanel.hid.send(buffer.fromstring('K')); return {read=function() end, encode=function() end}",
    );
    let package = load(&script.0).unwrap();
    assert_eq!(
        LuauControl::new(
            &package,
            MockHidTransport::new([42; 8], vec![]),
            Instant::now() + Duration::from_secs(2),
        )
        .err(),
        Some(CapabilityError::PermissionDenied)
    );

    let mut denied = control(
        r"
        local denied = function(hid)
            hid.send(buffer.fromstring('K'))
            return '0.10'
        end
        return { inspect = denied, read = denied, encode = function() end }
        ",
        vec![],
    );
    assert_eq!(denied.inspect(), Err(CapabilityError::PermissionDenied));
    assert_eq!(
        denied.read_value(FIRMWARE),
        Err(CapabilityError::PermissionDenied)
    );
    assert!(denied.into_transport().is_complete());

    for action in ["rigpanel.hid.send", "retained.send"] {
        let mut denied = control(
            &format!(
                r"
                local retained
                return {{
                    read = function(hid)
                        retained = hid
                        return 24
                    end,
                    encode = function()
                        {action}(buffer.fromstring('K'))
                        return {{buffer.fromstring('K')}}
                    end,
                }}
                "
            ),
            vec![],
        );
        assert_eq!(denied.read(VOLUME), Ok(Setting::DeviceVolume(24)));
        assert!(matches!(
            denied.check_write_encoding(&Setting::DeviceVolume(42)),
            Err(CapabilityError::PermissionDenied | CapabilityError::UnsafeWrite)
        ));
        assert!(denied.into_transport().is_complete());
    }
}

#[test]
fn compatibility_callback_cannot_query_undeclared_firmware() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("volume-only.rgp.luau");
    let firmware_start = MANIFEST.find("[[capabilities]]").unwrap();
    let volume_start = firmware_start
        + MANIFEST[firmware_start..]
            .find("[[capabilities]]\nid = \"audio.device.volume\"")
            .unwrap();
    let manifest = format!(
        "{}{}",
        &MANIFEST[..firmware_start],
        &MANIFEST[volume_start..]
    );
    std::fs::write(
        &path,
        format!(
            "{manifest}
            return {{
                read = function() return 24 end,
                encode = function() return {{ buffer.fromstring('K') }} end,
                check_write_support = function(hid)
                    hid.query(buffer.fromstring('K'), function() return true end)
                end,
            }}
            "
        ),
    )
    .unwrap();
    let package = load(&path).unwrap();
    let mut control = LuauControl::new(
        &package,
        MockHidTransport::new([42; 8], vec![]),
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(control.read(VOLUME), Ok(Setting::DeviceVolume(24)));
    assert_eq!(
        control.prepare_write(&Setting::DeviceVolume(42)),
        Err(CapabilityError::UnsupportedCapability)
    );
    assert!(control.into_transport().is_complete());
}

#[test]
fn returned_context_requires_exact_luau_numbers_or_eight_bytes() {
    for invalid in [
        "'42'",
        "-1",
        "1.5",
        "9007199254740992",
        "buffer.create(7)",
        "{}",
    ] {
        let mut control = control(
            &format!(
                "return {{ read = function() return 24, {invalid} end, encode = function() end }}"
            ),
            vec![],
        );
        assert_eq!(
            control.read(VOLUME),
            Err(CapabilityError::InvalidResponse),
            "accepted invalid context {invalid}"
        );
        assert_eq!(control.read_context(VOLUME), None);
    }

    let mut wide = control(
        r"
        return {
            read = function()
                local context = buffer.create(8)
                buffer.fill(context, 0, 255, 8)
                return 24, context
            end,
            encode = function(_, value, context)
                assert(buffer.len(context) == 8 and buffer.readu8(context, 7) == 255)
                local req = buffer.fromstring('K_')
                buffer.writeu8(req, 1, value)
                return {req}
            end,
        }
        ",
        vec![MockExchange::Send {
            request: vec![75, 42],
        }],
    );
    assert_eq!(wide.read(VOLUME), Ok(Setting::DeviceVolume(24)));
    assert_eq!(wide.read_context(VOLUME), Some(u64::MAX));
    let desired = Setting::DeviceVolume(42);
    assert_eq!(wide.prepare_write(&desired), Ok(()));
    assert_eq!(wide.write(&desired), Ok(()));
    assert_eq!(wide.write(&desired), Err(CapabilityError::UnsafeWrite));
    assert_eq!(wide.read_context(VOLUME), None);
    assert!(wide.into_transport().is_complete());
}

#[test]
fn query_matcher_cannot_reenter_io_or_use_coerced_results() {
    for predicate in [
        "return 1",
        "return 'true'",
        "hid.query(req, function() return true end); return true",
        "rigpanel.hid.send(req); return true",
    ] {
        let mut reply = vec![0; 64];
        reply[0] = 75;
        let mut control = control(
            &format!(
                r"
                return {{
                    read = function(hid)
                        local req = buffer.fromstring('K')
                        rigpanel.hid.query(req, function(_) {predicate} end)
                        return 24
                    end,
                    encode = function() end,
                }}
                "
            ),
            vec![MockExchange::Query {
                request: vec![75],
                replies: vec![reply],
            }],
        );
        let error = if predicate.starts_with("return ") {
            CapabilityError::InvalidResponse
        } else {
            CapabilityError::PermissionDenied
        };
        assert_eq!(control.read(VOLUME), Err(error));
        assert!(control.into_transport().is_complete());
    }
}

#[test]
fn strict_frame_validation_rejects_bad_sequences_and_report_shapes() {
    for expression in [
        "{}",
        "{'K'}",
        "{buffer.create(0)}",
        "{buffer.create(65)}",
        "{buffer.fromstring('Z')}",
        "{[2] = buffer.fromstring('K')}",
        "{buffer.fromstring('K'), other=5}",
        "table.create(33, buffer.fromstring('K'))",
        "setmetatable({buffer.fromstring('K')}, {})",
    ] {
        let mut control = control(
            &format!(
                "return {{ read = function() return 24 end, encode = function() return {expression} end }}"
            ),
            vec![],
        );
        assert_eq!(control.read(VOLUME), Ok(Setting::DeviceVolume(24)));
        assert_eq!(
            control.prepare_write(&Setting::DeviceVolume(42)),
            Err(CapabilityError::UnsafeWrite),
            "accepted invalid frames: {expression}"
        );
        assert!(control.into_transport().is_complete());
    }
}

#[test]
fn write_callback_can_only_send_prepared_bytes_once_in_order() {
    let desired = Setting::DeviceVolume(42);
    for (action, expected, sent) in [
        ("hid.send(frames[1]); hid.send(frames[2])", Ok(()), 2),
        ("hid.send(frames[2])", Err(CapabilityError::UnsafeWrite), 0),
        ("hid.send(frames[1])", Err(CapabilityError::UnsafeWrite), 1),
        (
            "hid.send(frames[1]); hid.send(frames[1])",
            Err(CapabilityError::UnsafeWrite),
            1,
        ),
        (
            "buffer.writeu8(frames[1], 1, 255); hid.send(frames[1])",
            Err(CapabilityError::UnsafeWrite),
            0,
        ),
    ] {
        let mut control = control(
            &format!(
                r"
                return {{
                    read = function() return 24 end,
                    encode = function() return {{buffer.fromstring('Ka'), buffer.fromstring('Kb')}} end,
                    write = function(hid, _, _, frames) {action} end,
                }}
                "
            ),
            ["Ka", "Kb"]
                .into_iter()
                .take(sent)
                .map(|bytes| MockExchange::Send {
                    request: bytes.as_bytes().to_vec(),
                })
                .collect(),
        );
        assert_eq!(control.read(VOLUME), Ok(Setting::DeviceVolume(24)));
        assert_eq!(control.prepare_write(&desired), Ok(()));
        assert_eq!(control.write(&desired), expected);
        assert_eq!(control.write(&desired), Err(CapabilityError::UnsafeWrite));
        assert!(control.into_transport().is_complete());
    }
}

#[test]
fn runtime_maps_only_registered_script_errors_and_calls_the_standard_dsp_encoder() {
    for (action, expected) in [
        (
            "rigpanel.err('unsupported_firmware')",
            CapabilityError::UnsupportedFirmware,
        ),
        (
            "rigpanel.err('permission_denied')",
            CapabilityError::InvalidResponse,
        ),
        (
            "error('UnsupportedFirmware')",
            CapabilityError::InvalidResponse,
        ),
        (
            "rigpanel.dsp.peaking_biquad_q2_30({frequency_hz=6336,gain_cdb=1200,q_centi=20},96000)",
            CapabilityError::UnsafeWrite,
        ),
        (
            "rigpanel.dsp.peaking_biquad_q2_30({frequency_hz=6336,gain_cdb=1200,q_centi=20},8000)",
            CapabilityError::ConstraintViolation,
        ),
    ] {
        let mut control = control(
            &format!(
                "return {{ read = function() {action}; return '0.10' end, encode = function() end }}"
            ),
            vec![],
        );
        assert_eq!(control.read_value(FIRMWARE), Err(expected));
    }
}

#[test]
fn transport_is_fail_closed_without_a_trusted_read_and_write_policy() {
    struct NoPolicy;

    impl HidTransport for NoPolicy {
        fn binding(&self) -> [u64; 8] {
            [42; 8]
        }

        fn query(
            &mut self,
            _: &[u8],
            _: &dyn Fn(&[u8]) -> bool,
        ) -> Result<Vec<u8>, rigpanel_devices::HidQueryError> {
            panic!("unapproved query must never reach the transport")
        }

        fn send(&mut self, _: &[u8]) -> Result<(), rigpanel_devices::HidQueryError> {
            panic!("unapproved writes must never reach the transport")
        }
    }

    for read in [
        "hid.query(buffer.fromstring('K'), function() return true end); return 24",
        "return 24",
    ] {
        let script = Script::new(&format!(
            "return {{ read = function(hid) {read} end, encode = function() end }}"
        ));
        let package = load(&script.0).unwrap();
        let mut control =
            LuauControl::new(&package, NoPolicy, Instant::now() + Duration::from_secs(2)).unwrap();
        assert_eq!(control.read(VOLUME), Err(CapabilityError::PermissionDenied));
    }
}
