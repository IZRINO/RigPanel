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
    use rigpanel_plugin_luau::loader::{PackageFormat, parse};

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
