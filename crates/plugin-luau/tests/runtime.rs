use rigpanel_plugin_api::{
    BatteryReading, CapabilityError, CapabilityId, CustomSettingKey, CustomValue, DeviceControl,
    Setting, SettingKey, SettingValue, Value,
};
use rigpanel_plugin_luau::{HidTransport, LuauControl, MockExchange, MockHidTransport};
use rigpanel_plugin_package::loader::load;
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

const CUSTOM_SWITCH: &str = r#"
[[settings]]
id = "crossfeed"
label = "串音混合"
group = "监听"
type = "bool"
access = "read"
readback = "exact"
"#;

fn v3_manifest(declarations: &str) -> String {
    let header = MANIFEST.split_once("[[capabilities]]").unwrap().0;
    let header = header.replace(
        "schema_version = 1",
        "schema_version = 3\nversion = \"1.2.3\"",
    );
    format!("{header}{declarations}\n]]\n")
}

#[test]
fn only_v3_read_only_modules_can_omit_encode() {
    let source = "return { read = function() return false end }";
    let writable = CUSTOM_SWITCH.replace("access = \"read\"", "access = \"adjust\"");
    let standard_writable = MANIFEST.split_once("[[capabilities]]").unwrap().1;
    let standard_writable = standard_writable.strip_suffix("]]\n").unwrap();
    let legacy_read_only = MANIFEST
        .split_once("id = \"audio.device.volume\"")
        .unwrap()
        .0;
    let legacy_read_only = legacy_read_only.strip_suffix("[[capabilities]]\n").unwrap();
    let v2 = legacy_read_only.replace(
        "schema_version = 1",
        "schema_version = 2\nversion = \"1.2.3\"",
    );
    for (manifest, expected) in [
        (v3_manifest(CUSTOM_SWITCH), true),
        (v3_manifest(&writable), false),
        (
            v3_manifest(&format!("[[capabilities]]{standard_writable}")),
            false,
        ),
        (format!("{legacy_read_only}]]\n"), false),
        (format!("{v2}]]\n"), false),
    ] {
        let script = Script::full(&format!("{manifest}{source}"));
        let package = load(&script.0).unwrap();
        let result = LuauControl::new(
            &package,
            MockHidTransport::new([42; 8], vec![]),
            Instant::now() + Duration::from_secs(2),
        );
        if expected {
            assert!(result.is_ok(), "v3 readonly package requires no encode");
        } else {
            assert!(matches!(result, Err(CapabilityError::InvalidDescriptor)));
        }
    }
}

#[test]
fn direct_custom_read_passes_only_the_local_key_and_checks_its_declared_type() {
    let key = CustomSettingKey {
        plugin_id: "rigpanel.test".into(),
        id: "crossfeed".into(),
    };
    let manifest = v3_manifest(CUSTOM_SWITCH);
    for (expression, expected) in [
        (
            "true",
            Ok(SettingValue::Custom {
                key: key.clone(),
                value: CustomValue::Bool(true),
            }),
        ),
        ("1", Err(CapabilityError::InvalidResponse)),
        ("'true'", Err(CapabilityError::InvalidResponse)),
    ] {
        let script = Script::full(&format!(
            "{manifest}
                return {{ read = function(hid, key)
                    assert(key == 'setting.crossfeed')
                    hid.query(buffer.fromstring(string.char(75)), function(_) return true end)
                    return {expression}, 7
                end }}"
        ));
        let package = load(&script.0).unwrap();
        let mut reply = vec![0; 64];
        reply[0] = 75;
        let mut adapter = LuauControl::new_direct_simulated(
            &package,
            MockHidTransport::new(
                [42; 8],
                vec![MockExchange::Query {
                    request: vec![75],
                    replies: vec![reply],
                }],
            ),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        let operation_key = SettingKey::Custom(key.clone());
        assert_eq!(adapter.read_setting(&operation_key), expected);
        assert_eq!(
            adapter.setting_context(&operation_key),
            expected.is_ok().then_some(7)
        );
        assert!(adapter.into_transport().into_inner().is_complete());
    }
}

#[test]
fn direct_mic_gain_decodes_only_in_range_integer_ticks_without_requiring_the_write_grid() {
    let manifest = v3_manifest(
        r#"
[[capabilities]]
id = "audio.mic.gain"
type = "integer"
unit = "half_decibel"
min = -24
max = 24
step = 3
access = "read"
readback = "exact"
"#,
    );
    let key = SettingKey::Standard(CapabilityId::AudioMicGain);
    let ticks = |value| Ok(SettingValue::Standard(Setting::MicGainHalfDb(value)));
    let invalid = Err(CapabilityError::InvalidResponse);
    for (expression, expected) in [
        ("-24", ticks(-24)),
        ("-2", ticks(-2)),
        ("24", ticks(24)),
        ("-25", invalid.clone()),
        ("25", invalid.clone()),
        ("256", invalid.clone()),
        ("-1.5", invalid.clone()),
        ("'0'", invalid.clone()),
        ("true", invalid),
    ] {
        let script = Script::full(&format!(
            "{manifest}
            return {{ read = function(hid, key)
                assert(key == 'audio.mic.gain')
                hid.query(buffer.fromstring(string.char(75)), function(_) return true end)
                return {expression}
            end }}"
        ));
        let package = load(&script.0).unwrap();
        let mut adapter = LuauControl::new_direct_simulated(
            &package,
            MockHidTransport::new(
                [42; 8],
                vec![MockExchange::Query {
                    request: vec![75],
                    replies: vec![reply(75, 0)],
                }],
            ),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(adapter.read_setting(&key), expected, "{expression}");
        assert!(!adapter.setting_may_have_submitted());
        assert!(adapter.into_transport().into_inner().is_complete());
    }
}

#[test]
fn a_custom_key_cannot_cross_a_package_or_enter_a_verified_transport() {
    let manifest = v3_manifest(CUSTOM_SWITCH);
    let script = Script::full(&format!(
        "{manifest}
            return {{ read = function(hid)
                hid.query(buffer.fromstring(string.char(75)), function(_) return true end)
                return true
            end }}"
    ));
    let package = load(&script.0).unwrap();
    let key = |plugin_id: &str| {
        SettingKey::Custom(CustomSettingKey {
            plugin_id: plugin_id.into(),
            id: "crossfeed".into(),
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let mock = || MockHidTransport::new([42; 8], vec![]);
    let mut direct = LuauControl::new_direct_simulated(&package, mock(), deadline).unwrap();
    assert_eq!(
        direct.read_setting(&key("other.plugin")),
        Err(CapabilityError::UnsupportedCapability)
    );
    assert!(!direct.output_may_have_submitted());
    assert!(direct.into_transport().into_inner().is_complete());

    let mut verified = LuauControl::new(&package, mock(), deadline).unwrap();
    assert_eq!(
        verified.read_setting(&key("rigpanel.test")),
        Err(CapabilityError::PermissionDenied)
    );
    assert!(verified.into_transport().is_complete());
}

#[test]
fn direct_custom_write_requires_the_current_snapshot_and_the_stable_choice_id() {
    let manifest = v3_manifest(
        r#"
[[settings]]
id = "mode"
label = "模式"
group = "监听"
type = "choice"
values = [{ id = "off", label = "关闭" }, { id = "studio", label = "主控室" }]
access = "onboard"
readback = "exact"
"#,
    );
    let script = Script::full(&format!(
        r"{manifest}
            local function frame(byte) return buffer.fromstring(string.char(75, byte)) end
            return {{
                read = function(hid, key)
                    assert(key == 'setting.mode')
                    local reply = hid.query(frame(1), function(_) return true end)
                    return buffer.readu8(reply, 1) == 0 and 'off' or 'studio', 2
                end,
                encode = function(key, value, context)
                    assert(key == 'setting.mode' and context == 2)
                    return {{ frame(value == 'off' and 10 or 11) }}
                end,
                write = function(hid, key, value, frames)
                    assert(key == 'setting.mode' and value == 'studio')
                    hid.send(frames[1])
                end,
            }}"
    ));
    let package = load(&script.0).unwrap();
    let query = |code| {
        let mut reply = vec![0; 64];
        reply[..2].copy_from_slice(&[75, code]);
        MockExchange::Query {
            request: vec![75, 1],
            replies: vec![reply],
        }
    };
    let mut adapter = LuauControl::new_direct_simulated(
        &package,
        MockHidTransport::new(
            [42; 8],
            vec![
                query(0),
                MockExchange::Send {
                    request: vec![75, 11],
                },
                query(1),
            ],
        ),
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    let key = CustomSettingKey {
        plugin_id: "rigpanel.test".into(),
        id: "mode".into(),
    };
    let setting = |id: &str| SettingValue::Custom {
        key: key.clone(),
        value: CustomValue::Choice(id.into()),
    };
    let mode = SettingKey::Custom(key.clone());
    let before = adapter.read_setting(&mode).unwrap();
    let desired = setting("studio");
    assert_eq!(before, setting("off"));
    assert_eq!(
        adapter.check_setting_encoding(&setting("主控室")),
        Err(CapabilityError::ConstraintViolation)
    );
    assert_eq!(
        adapter.prepare_direct_setting_write(&desired, &desired),
        Err(CapabilityError::UnsafeWrite)
    );
    assert!(!adapter.setting_may_have_submitted());
    adapter
        .prepare_direct_setting_write(&before, &desired)
        .unwrap();
    adapter
        .write_setting_with_preflight(&desired, &|| Ok(()))
        .unwrap();
    assert_eq!(adapter.read_setting_after_write(&mode), Ok(desired));
    assert!(adapter.into_transport().into_inner().is_complete());
}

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
fn direct_plan_waits_before_flash_readiness_and_before_the_final_setting() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};

    let script = Script::new(
        r"
        local function frame(n) return buffer.fromstring(string.char(75, n)) end
        local function any(_) return true end
        return {
            read = function(hid) return buffer.readu8(hid.query(frame(1), any), 1), 7 end,
            encode = function(_, value)
                return {
                    { report = frame(2), after_ms = 20 },
                    { report = frame(3), after_ms = 20 },
                    frame(value),
                }
            end,
            write = function(hid, _, _, frames)
                hid.send(frames[1])
                hid.query(frame(4), any)
                hid.send(frames[2])
                hid.send(frames[3])
            end,
        }
        ",
    );
    let package = load(&script.0).unwrap();
    let query = |code, value| {
        let mut reply = vec![0; 64];
        reply[..2].copy_from_slice(&[75, value]);
        MockExchange::Query {
            request: vec![75, code],
            replies: vec![reply],
        }
    };
    let mock = MockHidTransport::new(
        [42; 8],
        vec![
            query(1, 20),
            MockExchange::TimedSend {
                request: vec![75, 2],
                after_ms: 20,
            },
            query(4, 0),
            MockExchange::TimedSend {
                request: vec![75, 3],
                after_ms: 20,
            },
            MockExchange::TimedSend {
                request: vec![75, 22],
                after_ms: 0,
            },
            query(1, 22),
        ],
    );
    let mut control = LuauControl::new_direct_offline(
        &package,
        mock,
        Instant::now() + Duration::from_secs(1),
        DiagnosticCollector::new(LogLevel::Info, false),
    )
    .unwrap();
    let before = control.read(VOLUME).unwrap();
    let desired = Setting::DeviceVolume(22);
    control.prepare_direct_write(&before, &desired).unwrap();
    control.write(&desired).unwrap();
    assert_eq!(control.read_after_write(VOLUME), Ok(desired));
    assert!(control.into_transport().into_inner().is_complete());
}

type FakeDirectControl =
    LuauControl<rigpanel_plugin_luau::ScopedDirectHidTransport<MockHidTransport>>;

fn direct_control(
    source: &str,
    exchanges: Vec<MockExchange>,
    timeout_ms: u64,
) -> FakeDirectControl {
    let script = Script::new(source);
    let package = load(&script.0).unwrap();
    LuauControl::new_direct_simulated(
        &package,
        MockHidTransport::new([42; 8], exchanges),
        Instant::now() + Duration::from_millis(timeout_ms),
    )
    .unwrap()
}

fn reply(id: u8, value: u8) -> Vec<u8> {
    let mut frame = vec![0; 64];
    frame[..2].copy_from_slice(&[id, value]);
    frame
}

fn response(code: u8, value: u8) -> MockExchange {
    MockExchange::Query {
        request: vec![75, code],
        replies: vec![reply(75, value)],
    }
}

#[test]
fn direct_query_stops_after_thirty_two_rejected_candidates() {
    let mut control = direct_control(
        r"
        return {
            read = function(hid)
                hid.try_query(buffer.fromstring(string.char(75, 1)), function(_) return false end)
                return 20
            end,
            encode = function() end,
        }
        ",
        vec![MockExchange::Query {
            request: vec![75, 1],
            replies: vec![reply(75, 20); 32],
        }],
        3400,
    );
    assert_eq!(control.read(VOLUME), Err(CapabilityError::ResponseTooLarge));
    assert!(control.output_may_have_submitted());
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_compatibility_rejects_a_read_firmware_version_without_a_setting_report() {
    let mut control = direct_control(
        r"
        local function request(code) return buffer.fromstring(string.char(75, code)) end
        local function any(_) return true end
        return {
            read = function(hid) return buffer.readu8(hid.query(request(1), any), 1) end,
            check_write_support = function(hid)
                if buffer.readu8(hid.query(request(3), any), 1) ~= 5 then
                    rigpanel.err('unsupported_firmware')
                end
                return '0.5'
            end,
            encode = function(_, value) return {request(value)} end,
        }
        ",
        vec![response(1, 20), response(3, 6)],
        3400,
    );
    let before = control.read(VOLUME).unwrap();
    assert_eq!(
        control.prepare_direct_write(&before, &Setting::DeviceVolume(22)),
        Err(CapabilityError::UnsupportedFirmware)
    );
    assert!(control.output_may_have_submitted());
    assert!(!control.setting_may_have_submitted());
    assert_eq!(control.verify_direct_target(), Ok(()));
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_queries_never_replay_a_frozen_plan_after_zero_padding() {
    for attempt in [
        "hid.query(request(22, 64), any)",
        "hid.try_query(request(22, 64), any)",
    ] {
        for after_flash in [false, true] {
            let write = if after_flash {
                format!("hid.send(frames[1]); {attempt}")
            } else {
                format!("{attempt}; hid.send(frames[1])")
            };
            let script = format!(
                r"
                local function request(code, size)
                    local frame = buffer.create(size)
                    buffer.writeu8(frame, 0, 75)
                    buffer.writeu8(frame, 1, code)
                    return frame
                end
                local function any(_) return true end
                return {{
                    read = function(hid) return buffer.readu8(hid.query(request(1, 2), any), 1) end,
                    encode = function(_, value) return {{request(2, 2), request(value, 2)}} end,
                    write = function(hid, _, _, frames) {write}; hid.send(frames[2]) end,
                }}
                "
            );
            let mut outputs = vec![response(1, 20)];
            if after_flash {
                outputs.push(MockExchange::Send {
                    request: vec![75, 2],
                });
            }
            let mut control = direct_control(&script, outputs, 3400);
            let before = control.read(VOLUME).unwrap();
            let desired = Setting::DeviceVolume(22);
            control.prepare_direct_write(&before, &desired).unwrap();
            assert_eq!(control.write(&desired), Err(CapabilityError::UnsafeWrite));
            assert_eq!(control.setting_may_have_submitted(), after_flash);
            assert_eq!(
                control.read_after_write(VOLUME),
                Err(CapabilityError::UnsafeWrite)
            );
            assert!(control.into_transport().into_inner().is_complete());
        }
    }
}

#[test]
fn direct_try_query_retries_only_a_clean_timeout_and_only_for_the_same_request() {
    let script = |retry: u8| {
        format!(
            r"
            local function request(code) return buffer.fromstring(string.char(75, code)) end
            local function any(_) return true end
            return {{
                read = function(hid)
                    local result = hid.try_query(request(1), any)
                    if result == nil then
                        result = hid.try_query(request({retry}), any)
                    end
                    if result == nil then
                        result = hid.query(request({retry}), any)
                    end
                    return buffer.readu8(result, 1)
                end,
                encode = function() end,
            }}
            "
        )
    };
    let clean = || MockExchange::CleanInputTimeout {
        request: vec![75, 1],
    };
    for (retry, exchanges, expected) in [
        (
            1,
            vec![clean(), response(1, 20)],
            Ok(Setting::DeviceVolume(20)),
        ),
        (2, vec![clean()], Err(CapabilityError::InvalidResponse)),
        (1, vec![clean(), clean()], Err(CapabilityError::TimedOut)),
        (
            1,
            vec![MockExchange::Query {
                request: vec![75, 1],
                replies: vec![],
            }],
            Err(CapabilityError::TimedOut),
        ),
    ] {
        let mut control = direct_control(&script(retry), exchanges, 3400);
        assert_eq!(control.read(VOLUME), expected);
        assert!(control.output_may_have_submitted());
        assert!(control.into_transport().into_inner().is_complete());
    }
    let mut control = direct_control(&script(1), vec![clean()], 350);
    assert_eq!(control.read(VOLUME), Err(CapabilityError::TimedOut));
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_query_and_setting_budgets_are_separate_and_global() {
    const SCOPE: &str = r"
        local function any(_) return true end
        local function frame(code) return buffer.fromstring(string.char(75, code)) end
        return {
            read = function(hid)
                local response
                for i = 1, 32 do response = hid.query(frame(i), any) end
                return buffer.readu8(response, 1)
            end,
            encode = function(_, value)
                local reports = {}
                for i = 1, 32 do reports[i] = frame(value) end
                return reports
            end,
        }
        ";
    let mut outputs = (1..=32).map(|i| response(i, 66)).collect::<Vec<_>>();
    outputs.extend((0..32).map(|_| MockExchange::Send {
        request: vec![75, 88],
    }));
    outputs.extend((1..=32).map(|i| response(i, 88)));
    let mut control = direct_control(SCOPE, outputs, 3400);
    let before = control.read(VOLUME).unwrap();
    let desired = Setting::DeviceVolume(88);
    control.prepare_direct_write(&before, &desired).unwrap();
    control.write(&desired).unwrap();
    assert_eq!(control.read_after_write(VOLUME), Ok(desired));
    assert_eq!(control.read(VOLUME), Err(CapabilityError::ResponseTooLarge));
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_preflight_needs_budget_for_the_readback_before_any_setting_output() {
    let source = r"
        local function any(_) return true end
        local function frame(code) return buffer.fromstring(string.char(75, code)) end
        return {
            read = function(hid)
                local reply
                for i = 1, 64 do reply = hid.query(frame(i), any) end
                return buffer.readu8(reply, 1)
            end,
            encode = function(_, value) return {frame(value)} end,
        }
        ";
    let outputs = (1..=64).map(|i| response(i, 20)).collect();
    let mut control = direct_control(source, outputs, 3400);
    let before = control.read(VOLUME).unwrap();
    assert_eq!(
        control.prepare_direct_write(&before, &Setting::DeviceVolume(88)),
        Err(CapabilityError::ResponseTooLarge)
    );
    assert!(!control.setting_may_have_submitted());
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_retry_budget_is_shared_by_all_phases() {
    let script = r"
        local function request(code) return buffer.fromstring(string.char(75, code)) end
        local function any(_) return true end
        local function read_byte(hid, code)
            local frame = request(code)
            local reply = hid.try_query(frame, any)
            if reply == nil then reply = hid.query(frame, any) end
            return buffer.readu8(reply, 1)
        end
        return {
            read = function(hid) return read_byte(hid, 1) end,
            check_write_support = function(hid) return '0.' .. tostring(read_byte(hid, 2)) end,
            encode = function(_, value) return {request(value)} end,
            write = function(hid, _, _, frames)
                hid.send(frames[1])
                read_byte(hid, 3)
            end,
        }
        ";
    let timeout = |code| MockExchange::CleanInputTimeout {
        request: vec![75, code],
    };
    let mut control = direct_control(
        script,
        vec![
            timeout(1),
            response(1, 20),
            timeout(2),
            response(2, 5),
            MockExchange::Send {
                request: vec![75, 22],
            },
            timeout(3),
            response(3, 0),
            timeout(1),
        ],
        3400,
    );
    let before = control.read(VOLUME).unwrap();
    let desired = Setting::DeviceVolume(22);
    control.prepare_direct_write(&before, &desired).unwrap();
    control.write(&desired).unwrap();
    assert_eq!(
        control.read_after_write(VOLUME),
        Err(CapabilityError::TimedOut)
    );
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_query_drop_counts_foreign_ids_against_total_input() {
    let mut replies = vec![vec![74]; 31];
    replies.push(reply(75, 20));
    let outputs = vec![
        MockExchange::Query {
            request: vec![75, 1],
            replies,
        };
        16
    ];
    let script = r"
        return {
            read = function(hid)
                local result
                for _ = 1, 17 do
                    result = hid.query(buffer.fromstring(string.char(75, 1)), function(input)
                        assert(buffer.readu8(input, 0) == 75 and buffer.len(input) == 64)
                        return true
                    end)
                end
                return buffer.readu8(result, 1)
            end,
            encode = function() end,
        }
        ";
    let mut control = direct_control(script, outputs, 3400);
    assert_eq!(control.read(VOLUME), Err(CapabilityError::ResponseTooLarge));
    assert!(control.into_transport().into_inner().is_complete());
    let mut control = direct_control(
        script,
        vec![MockExchange::Query {
            request: vec![75, 1],
            replies: vec![vec![75, 20]],
        }],
        3400,
    );
    assert_eq!(control.read(VOLUME), Err(CapabilityError::InvalidResponse));
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_preflight_binds_the_snapshot_and_rejects_timings_before_setting_output() {
    let script = |number: usize, after: u8| {
        format!(
            r"
            local function frame(code) return buffer.fromstring(string.char(75, code)) end
            return {{
                read = function(hid)
                    return buffer.readu8(hid.query(frame(1), function(_) return true end), 1)
                end,
                encode = function(_, value)
                    local plan = {{}}
                    for i = 1, {number} do plan[i] = {{report = frame(value), after_ms = {after}}} end
                    return plan
                end,
            }}
            "
        )
    };
    for (number, after, budget, expected) in [
        (33, 0, 3400, CapabilityError::UnsafeWrite),
        (1, 51, 3400, CapabilityError::UnsafeWrite),
        (11, 50, 3400, CapabilityError::UnsafeWrite),
        (10, 50, 400, CapabilityError::TimedOut),
    ] {
        let mut control = direct_control(&script(number, after), vec![response(1, 20)], budget);
        let before = control.read(VOLUME).unwrap();
        let desired = Setting::DeviceVolume(22);
        assert_eq!(
            control.prepare_direct_write(&Setting::DeviceVolume(18), &desired),
            Err(CapabilityError::UnsafeWrite)
        );
        assert_eq!(
            control.prepare_direct_write(&before, &desired),
            Err(expected)
        );
        assert!(!control.setting_may_have_submitted());
        assert!(control.into_transport().into_inner().is_complete());
    }
    let mut control = direct_control(&script(1, 20), vec![response(1, 20)], 3400);
    let before = control.read(VOLUME).unwrap();
    let desired = Setting::DeviceVolume(22);
    control.prepare_direct_write(&before, &desired).unwrap();
    assert_eq!(
        control.write_with_preflight(&desired, &|| Err(CapabilityError::PermissionDenied)),
        Err(CapabilityError::PermissionDenied)
    );
    assert!(!control.setting_may_have_submitted());
    assert!(control.into_transport().into_inner().is_complete());
}

#[test]
fn direct_first_query_reproves_uniqueness_before_any_possible_output() {
    use rigpanel_plugin_luau::MockVerification;

    for query in ["query", "try_query"] {
        let script = Script::new(&format!(
            r"
            return {{
                read = function(hid)
                    local request = buffer.fromstring(string.char(75, 1))
                    return buffer.readu8(hid.{query}(request, function(_) return true end), 1)
                end,
                encode = function() end,
            }}
            "
        ));
        let package = load(&script.0).unwrap();
        let mock = MockHidTransport::new([42; 8], Vec::new())
            .with_verification_error(MockVerification::Unique, CapabilityError::TargetAmbiguous);
        let mut control = LuauControl::new_direct_simulated(
            &package,
            mock,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(control.read(VOLUME), Err(CapabilityError::TargetAmbiguous));
        assert!(!control.output_may_have_submitted());
        assert!(control.into_transport().into_inner().is_complete());
    }
}

#[test]
fn direct_reproof_rejects_ambiguity_before_setting_and_wake_during_pacing() {
    use rigpanel_plugin_luau::MockVerification;

    let script = Script::new(
        r"
        local function request(code) return buffer.fromstring(string.char(75, code)) end
        return {
            read = function(hid)
                return buffer.readu8(hid.query(request(1), function(_) return true end), 1)
            end,
            encode = function(_, value)
                return {{report = request(3), after_ms = 20}, request(value)}
            end,
        }
        ",
    );
    let package = load(&script.0).unwrap();
    for (verification, error, sent) in [
        (
            MockVerification::UniqueAfterOutput,
            CapabilityError::TargetAmbiguous,
            false,
        ),
        (
            MockVerification::AfterWait,
            CapabilityError::TargetInvalid,
            true,
        ),
    ] {
        let mut exchanges = vec![response(1, 20)];
        if sent {
            exchanges.push(MockExchange::TimedSend {
                request: vec![75, 3],
                after_ms: 20,
            });
        }
        let mock =
            MockHidTransport::new([42; 8], exchanges).with_verification_error(verification, error);
        let mut control = LuauControl::new_direct_simulated(
            &package,
            mock,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        let before = control.read(VOLUME).unwrap();
        let desired = Setting::DeviceVolume(22);
        control.prepare_direct_write(&before, &desired).unwrap();
        assert_eq!(control.write(&desired), Err(error));
        assert_eq!(control.setting_may_have_submitted(), sent);
        assert_eq!(control.read_after_write(VOLUME), Err(error));
        assert!(control.into_transport().into_inner().is_complete());
    }
}

#[test]
fn direct_cleanup_pending_never_returns_nil_and_output_risk_latches() {
    let script = r"
        local function frame(code) return buffer.fromstring(string.char(75, code)) end
        return {
            read = function(hid)
                local reply = hid.try_query(frame(1), function(_) return true end)
                if reply == nil then hid.query(frame(1), function(_) return true end) end
                return 20
            end,
            encode = function() end,
        }
        ";
    for submitted in [false, true] {
        let mut control = direct_control(
            script,
            vec![MockExchange::FailedQuery {
                request: vec![75, 1],
                error: CapabilityError::CleanupPending,
                submitted,
            }],
            3400,
        );
        assert_eq!(control.read(VOLUME), Err(CapabilityError::CleanupPending));
        assert_eq!(control.output_may_have_submitted(), submitted);
        assert_eq!(control.read(VOLUME), Err(CapabilityError::CleanupPending));
        assert!(control.into_transport().into_inner().is_complete());
    }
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
fn live_runtime_accepts_valid_logs_and_still_rejects_invalid_arguments() {
    let mut valid = control(
        r"
        rigpanel.log('trace', 'initializing')
        return {
            read = function()
                rigpanel.log('info', 'reading')
                return '0.10'
            end,
            encode = function() end,
        }
        ",
        vec![],
    );
    assert_eq!(
        valid.read_value(FIRMWARE),
        Ok(Value::FirmwareVersion("0.10".into()))
    );

    for log in [
        "rigpanel.log('DEBUG', 'case matters')",
        "rigpanel.log(0, 'level must be a string')",
        "rigpanel.log('debug', 42)",
    ] {
        let mut invalid = control(
            &format!(
                "return {{ read = function() {log}; return '0.10' end, encode = function() end }}"
            ),
            vec![],
        );
        assert_eq!(
            invalid.read_value(FIRMWARE),
            Err(CapabilityError::InvalidResponse)
        );
    }
}

#[test]
fn offline_logs_filter_by_level_and_escape_bounded_unicode_text() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};

    let script = Script::new(
        r"
        rigpanel.log('debug', 'filtered')
        rigpanel.log('info', string.char(27) .. '[31m' .. '带换行' .. string.char(10, 255))
        rigpanel.log('error', string.rep('a', 511) .. '音')
        return { read = function() return 24 end, encode = function() end }
        ",
    );
    let package = load(&script.0).unwrap();
    let diagnostics = DiagnosticCollector::new(LogLevel::Info, false);
    LuauControl::new_offline(
        &package,
        MockHidTransport::new([42; 8], vec![]),
        Instant::now() + Duration::from_secs(2),
        diagnostics.clone(),
    )
    .unwrap();
    let result = diagnostics.finish();
    assert_eq!(result.logs.entries.len(), 2);
    assert_eq!(result.logs.entries[0].level, LogLevel::Info);
    assert_eq!(result.logs.entries[0].message, "\\x1b[31m带换行\\n�");
    assert_eq!(result.logs.entries[1].message, "a".repeat(511));
    assert!(result.logs.truncated && result.truncated);
    assert!(result.errors.entries.is_empty());
    assert!(result.trace.entries.is_empty());
}

#[test]
fn offline_trace_preserves_candidate_order_without_calling_the_matcher_again() {
    use rigpanel_plugin_luau::diagnostics::{
        DiagnosticCollector, ExchangeKind, LogLevel, MatchOutcome, TraceKind,
    };

    let script = Script::new(
        r"
        local seen = 0
        return {
            read = function(hid)
                local reply = hid.query(buffer.fromstring('K'), function(candidate)
                    seen += 1
                    return buffer.readu8(candidate, 1) == 42
                end)
                assert(seen == 2)
                return buffer.readu8(reply, 1)
            end,
            encode = function() end,
        }
        ",
    );
    let package = load(&script.0).unwrap();
    let diagnostics = DiagnosticCollector::new(LogLevel::Info, true);
    diagnostics.set_context(Some(VOLUME), "read");
    let reply = |id, value| {
        let mut report = vec![0; 64];
        report[..2].copy_from_slice(&[id, value]);
        report
    };
    let mut control = LuauControl::new_offline(
        &package,
        MockHidTransport::new(
            [42; 8],
            vec![MockExchange::Query {
                request: vec![75],
                replies: vec![reply(76, 42), reply(75, 18), reply(75, 42), reply(75, 0)],
            }],
        ),
        Instant::now() + Duration::from_secs(2),
        diagnostics.clone(),
    )
    .unwrap();
    assert_eq!(control.read(VOLUME), Ok(Setting::DeviceVolume(42)));
    assert!(control.into_transport().is_complete());
    let result = diagnostics.finish();
    let events = &result.trace.entries;
    assert_eq!(events.len(), 4);
    assert!(matches!(
        &events[0].kind,
        TraceKind::Output {
            operation: ExchangeKind::Query,
            expected: Some(ExchangeKind::Query),
            submitted: true,
            frame,
        } if frame.hex == "4b"
    ));
    for (event, outcome) in events[1..].iter().zip([
        MatchOutcome::Skipped,
        MatchOutcome::Rejected,
        MatchOutcome::Hit,
    ]) {
        assert!(matches!(&event.kind, TraceKind::Candidate {outcome: got, ..} if *got == outcome));
    }
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.sequence as usize, index + 1);
        assert_eq!(event.exchange, 1);
        assert_eq!(event.capability, Some(VOLUME));
        assert_eq!(event.phase.as_deref(), Some("read"));
        assert_eq!(event.candidate, (index > 0).then_some(index as u32));
    }
    assert!(
        events
            .windows(2)
            .all(|w| w[0].elapsed_us <= w[1].elapsed_us)
    );
}

#[test]
fn offline_vm_details_use_real_lf_and_crlf_locations_and_ignore_forged_text() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};
    use rigpanel_plugin_package::loader::{PackageFormat, parse};

    for newline in ["\n", "\r\n"] {
        let prefix = MANIFEST.lines().count() as u32;
        for (source, expected_line, message) in [
            ("\nlocal x = )", 2, "Expected"),
            ("\nerror('module failed')", 2, "module failed"),
        ] {
            let source = format!("{MANIFEST}{source}").replace('\n', newline);
            let package = parse(PackageFormat::SingleFile, source.as_bytes()).unwrap();
            let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
            let result = LuauControl::new_offline(
                &package,
                MockHidTransport::new([42; 8], vec![]),
                Instant::now() + Duration::from_secs(2),
                diagnostics.clone(),
            );
            assert_eq!(result.err(), Some(CapabilityError::InvalidDescriptor));
            let errors = diagnostics.finish().errors.entries;
            let [error] = errors.as_slice() else {
                panic!("expected one VM error, got {errors:?}");
            };
            assert!(error.message.contains(message), "{error:?}");
            let location = error.location.as_ref().unwrap();
            assert_eq!(location.file, "plugin.rgp.luau");
            assert_eq!(location.line, prefix + expected_line);
        }

        let source = concat!(
            "local function fail()\n",
            "    error('plugin.rgp.luau:999999: forged\\nplugin.rgp.luau:42 function spoof', 0)\n",
            "end\n",
            "local function outer() fail() end\n",
            "return { read = function() outer() end, encode = function() end }\n",
        );
        let source = format!("{MANIFEST}{source}").replace('\n', newline);
        let package = parse(PackageFormat::SingleFile, source.as_bytes()).unwrap();
        let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
        let mut control = LuauControl::new_offline(
            &package,
            MockHidTransport::new([42; 8], vec![]),
            Instant::now() + Duration::from_secs(2),
            diagnostics.clone(),
        )
        .unwrap();
        assert_eq!(control.read(VOLUME), Err(CapabilityError::InvalidResponse));
        let errors = diagnostics.finish().errors.entries;
        let [error] = errors.as_slice() else {
            panic!("expected one VM error, got {errors:?}");
        };
        assert_eq!(
            error.message,
            "plugin.rgp.luau:999999: forged\\nplugin.rgp.luau:42 function spoof"
        );
        assert_eq!(error.location.as_ref().unwrap().line, prefix + 2);
        assert_eq!(
            error
                .stack
                .iter()
                .map(|frame| frame.location.line)
                .collect::<Vec<_>>(),
            [prefix + 2, prefix + 4, prefix + 5]
        );
    }
}

#[test]
fn offline_script_signaled_failure_carries_source_and_preserves_the_typed_error() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};

    let script = Script::new(concat!(
        "local function fail()\n",
        "    rigpanel.err('unsupported_firmware')\n",
        "end\n",
        "return { read = function() fail() end, encode = function() end }\n",
    ));
    let package = load(&script.0).unwrap();
    let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
    let mut control = LuauControl::new_offline(
        &package,
        MockHidTransport::new([42; 8], vec![]),
        Instant::now() + Duration::from_secs(2),
        diagnostics.clone(),
    )
    .unwrap();
    assert_eq!(
        control.read(VOLUME),
        Err(CapabilityError::UnsupportedFirmware)
    );
    let errors = diagnostics.finish().errors.entries;
    let [error] = errors.as_slice() else {
        panic!("expected one VM error, got {errors:?}");
    };
    assert!(error.message.contains("UnsupportedFirmware"), "{error:?}");
    let offset = MANIFEST.lines().count() as u32;
    assert_eq!(error.location.as_ref().unwrap().line, offset + 2);
    assert_eq!(
        error
            .stack
            .iter()
            .map(|frame| frame.location.line)
            .collect::<Vec<_>>(),
        [offset + 2, offset + 4]
    );
}

#[test]
fn offline_host_rejection_does_not_count_as_a_discarded_vm_error() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};

    let script = Script::new(
        r"
        local reads = 0
        return {
            read = function(hid)
                reads += 1
                if reads <= 4 then
                    error('fixture VM failure')
                end
                hid.send(buffer.fromstring('K'))
            end,
            encode = function() end,
        }
        ",
    );
    let package = load(&script.0).unwrap();
    let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
    let mut control = LuauControl::new_offline(
        &package,
        MockHidTransport::new([42; 8], vec![]),
        Instant::now() + Duration::from_secs(2),
        diagnostics.clone(),
    )
    .unwrap();
    for _ in 0..4 {
        assert_eq!(control.read(VOLUME), Err(CapabilityError::InvalidResponse));
    }
    assert_eq!(control.read(VOLUME), Err(CapabilityError::PermissionDenied));
    let result = diagnostics.finish();
    assert_eq!(result.errors.entries.len(), 4);
    assert!(
        result
            .errors
            .entries
            .iter()
            .all(|error| error.message == "fixture VM failure")
    );
    assert!(!result.errors.truncated && !result.truncated);
}

#[test]
fn offline_vm_memory_limit_keeps_the_typed_error_and_a_single_bounded_detail() {
    use rigpanel_plugin_luau::diagnostics::{DiagnosticCollector, LogLevel};

    let script = Script::new(
        r"
        return {
            read = function()
                local oversized = buffer.create(17 * 1024 * 1024)
                return buffer.tostring(oversized)
            end,
            encode = function() end,
        }
        ",
    );
    let package = load(&script.0).unwrap();
    let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
    let mut control = LuauControl::new_offline(
        &package,
        MockHidTransport::new([42; 8], vec![]),
        Instant::now() + Duration::from_secs(2),
        diagnostics.clone(),
    )
    .unwrap();
    assert_eq!(
        control.read_value(FIRMWARE),
        Err(CapabilityError::ResponseTooLarge)
    );
    let entries = diagnostics.finish().errors.entries;
    let [error] = entries.as_slice() else {
        panic!("expected one memory error, got {entries:?}");
    };
    assert!(error.message.contains("memory"), "{error:?}");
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
