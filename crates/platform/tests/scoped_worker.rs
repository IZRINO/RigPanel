//! Exercise host controls through a short-lived Windows worker and a fake HID session.
#[cfg(windows)]
#[path = "scoped_worker/pureaural.rs"]
mod pureaural;

#[cfg(windows)]
mod suite {
    use rigpanel_platform::plugin_management::{
        PluginPermissions, commit_import, preview_direct_grant, preview_import,
        set_direct_permissions,
    };
    use rigpanel_platform::{
        ApplyResult, ControlPermissions, apply_custom_setting, apply_setting, controls_direct,
        inspect_direct, worker_entry_with_direct_fixture,
    };
    use rigpanel_plugin_api::{
        CapabilityError, CapabilityId, CustomSettingKey, CustomValue, Observation, Setting, Value,
    };
    use rigpanel_plugin_luau::{
        MockExchange, MockHidTransport,
        diagnostics::{DiagnosticCollector, ExchangeKind, LogLevel, TraceKind},
    };
    use serde::{Deserialize, Serialize};
    use std::{
        cell::Cell,
        fs,
        io::Write,
        path::{Path, PathBuf},
        process::{Command, ExitCode},
    };

    const SCRATCH: &str = "scoped-worker-fixture";
    const SCRIPT: &str = "sessions.json";
    const TIMELINE: &str = "timeline.jsonl";
    const ID: &str = "example.supervised-direct-hid";
    const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];
    const VOLUME: CapabilityId = CapabilityId::AudioDeviceVolume;
    const GAIN: CapabilityId = CapabilityId::AudioMicGain;
    const GAIN_ID: &str = "example.supervised-half-decibel";

    // Exact collection selector of the legacy Verified route, with synthetic reports.
    const SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.supervised-direct-hid"
device = "Synthetic supervised device"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"

capabilities = [
    { id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" },
    { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = "adjust", readback = "exact" },
]

[match]
vid = 0x3302
pid = 0x4322
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b

[[settings]]
id = "mode"
label = "Mode"
group = "General"
type = "bool"
access = "onboard"
readback = "exact"
]]
local function frame(...) return buffer.fromstring(string.char(0x4b, ...)) end
local function query(hid, opcode)
    local reply = hid.query(frame(opcode), function(candidate)
        return buffer.readu8(candidate, 1) == opcode
    end)
    return buffer.readu8(reply, 2)
end
local function firmware(hid) return "0." .. tostring(query(hid, 0xa0)) end
return {
    inspect = firmware,
    read = function(hid, id)
        if id == "audio.device.volume" then return query(hid, 0xa1) end
        if id == "setting.mode" then return query(hid, 0xa2) ~= 0 end
        rigpanel.err("unsupported_capability")
    end,
    check_write_support = function(hid)
        local version = firmware(hid)
        if version ~= "0.5" then rigpanel.err("unsupported_firmware") end
        return version
    end,
    encode = function(id, value)
        if id == "audio.device.volume" then return { frame(0xb1, value) } end
        if id == "setting.mode" then return { frame(0xb2, value and 1 or 0) } end
        rigpanel.err("unsupported_capability")
    end,
}
"#;

    const GAIN_SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.supervised-half-decibel"
device = "Synthetic microphone"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"

capabilities = [
    { id = "audio.mic.gain", type = "integer", unit = "half_decibel", min = -24, max = 24, step = 3, access = "adjust", readback = "exact" },
]

[match]
vid = 0x1234
pid = 0x5678
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
local function frame(...) return buffer.fromstring(string.char(0x4b, ...)) end
return {
    read = function(hid, id)
        assert(id == "audio.mic.gain")
        local reply = hid.query(frame(0xa3), function(candidate)
            return buffer.readu8(candidate, 1) == 0xa3
        end)
        return buffer.readi8(reply, 2)
    end,
    encode = function(id, value)
        assert(id == "audio.mic.gain")
        -- This synthetic protocol can report six ticks but cannot restore it.
        if value == 6 then rigpanel.err("unsafe_write") end
        return { frame(0xb3, value % 256) }
    end,
}
"#;

    #[derive(Serialize, Deserialize)]
    pub(super) enum Target {
        Either,
        Discover,
        Bound,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct Session {
        pub(super) target: Target,
        pub(super) exchanges: Vec<MockExchange>,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct Timeline {
        pid: u32,
        reports: Vec<(ExchangeKind, String)>,
        problems: Vec<TraceKind>,
    }

    type Step = (&'static str, Option<u8>);
    const FIRMWARE: Step = ("4ba0", Some(5));
    const INITIAL_VOLUME: Step = ("4ba1", Some(20));
    const UPDATED_VOLUME: Step = ("4ba1", Some(25));
    const RECOVERED_VOLUME: Step = ("4ba1", Some(27));
    const FINAL_VOLUME: Step = ("4ba1", Some(28));
    const MODE_OFF: Step = ("4ba2", Some(0));
    const MODE_ON: Step = ("4ba2", Some(1));
    const GAIN_ZERO: Step = ("4ba3", Some(0));
    const GAIN_NEGATIVE_THREE: Step = ("4ba3", Some(0xfd));
    const GAIN_OFF_GRID: Step = ("4ba3", Some(0xff));
    const GAIN_PROTOCOL_READ_ONLY: Step = ("4ba3", Some(6));
    const SET_GAIN_ZERO: Step = ("4bb300", None);
    const SET_GAIN_NEGATIVE_THREE: Step = ("4bb3fd", None);
    const READ: ControlPermissions = ControlPermissions {
        read: true,
        adjust: false,
        onboard: false,
    };

    fn test_data() -> PathBuf {
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        assert!(path.is_absolute() && path.join(SCRATCH).is_file());
        path
    }

    fn timeline(data: &Path) -> Vec<Timeline> {
        fs::read_to_string(data.join(TIMELINE))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub(super) fn sent_setting_reports(data: &Path) -> impl Iterator<Item = Vec<u8>> {
        timeline(data)
            .into_iter()
            .flat_map(|session| session.reports)
            .filter(|(kind, _)| *kind == ExchangeKind::Send)
            .map(|(_, frame)| hex::decode(frame).unwrap())
    }

    fn exercise<T>(data: &Path, planned: &[&[Step]], run: impl FnOnce() -> T) -> T {
        let sessions: Vec<_> = planned
            .iter()
            .map(|&steps| Session {
                target: Target::Either,
                exchanges: steps
                    .iter()
                    .map(|&(request, response)| {
                        let request = hex::decode(request).unwrap();
                        match response {
                            Some(response) => {
                                let mut reply = request.clone();
                                reply.push(response);
                                reply.resize(64, 0);
                                MockExchange::Query {
                                    request,
                                    replies: vec![reply],
                                }
                            }
                            None => MockExchange::Send { request },
                        }
                    })
                    .collect(),
            })
            .collect();
        exercise_hid(data, &sessions, run)
    }

    pub(super) fn exercise_hid<T>(data: &Path, planned: &[Session], run: impl FnOnce() -> T) -> T {
        fs::write(data.join(SCRIPT), serde_json::to_vec(planned).unwrap()).unwrap();
        fs::write(data.join(TIMELINE), []).unwrap();
        let result = run();
        verify_timeline(data, planned);
        result
    }

    fn verify_timeline(data: &Path, planned: &[Session]) {
        let actual = timeline(data);
        assert_eq!(actual.len(), planned.len(), "{actual:?}");
        for (timeline, session) in actual.into_iter().zip(planned) {
            assert_ne!(timeline.pid, std::process::id());
            assert!(timeline.problems.is_empty(), "{timeline:?}");
            let expected: Vec<_> = session
                .exchanges
                .iter()
                .map(|step| {
                    let (kind, request) = match step {
                        MockExchange::Query { request, .. }
                        | MockExchange::CleanInputTimeout { request }
                        | MockExchange::FailedQuery { request, .. } => {
                            (ExchangeKind::Query, request)
                        }
                        MockExchange::Send { request }
                        | MockExchange::TimedSend { request, .. } => (ExchangeKind::Send, request),
                    };
                    (kind, hex::encode(request))
                })
                .collect();
            assert_eq!(timeline.reports, expected);
        }
    }

    fn worker() -> Option<ExitCode> {
        let opened = Cell::new(false);
        let diagnostics = DiagnosticCollector::new(LogLevel::Error, true);
        let code = worker_entry_with_direct_fixture(|binding| {
            let data = test_data();
            let script: Vec<Session> =
                serde_json::from_slice(&fs::read(data.join(SCRIPT)).unwrap()).unwrap();
            let session = script.into_iter().nth(timeline(&data).len()).unwrap();
            match session.target {
                Target::Either => assert!(binding.is_none() || binding == Some(BINDING)),
                Target::Discover => assert_eq!(binding, None),
                Target::Bound => assert_eq!(binding, Some(BINDING)),
            }
            opened.set(true);
            Ok(MockHidTransport::new(BINDING, session.exchanges)
                .with_diagnostics(diagnostics.clone()))
        });
        if opened.get() {
            let mut output = fs::OpenOptions::new()
                .append(true)
                .open(test_data().join(TIMELINE))
                .unwrap();
            let mut reports = Vec::new();
            let mut problems = Vec::new();
            for event in diagnostics.finish().trace.entries {
                match event.kind {
                    TraceKind::Output {
                        operation,
                        frame,
                        submitted: true,
                        ..
                    } => reports.push((operation, frame.hex)),
                    problem @ (TraceKind::Difference { .. }
                    | TraceKind::ExchangeTypeMismatch { .. }
                    | TraceKind::ExtraCall { .. }
                    | TraceKind::Unconsumed { .. }) => problems.push(problem),
                    _ => {}
                }
            }
            serde_json::to_writer(
                &mut output,
                &Timeline {
                    pid: std::process::id(),
                    reports,
                    problems,
                },
            )
            .unwrap();
            writeln!(output).unwrap();
        }
        code
    }

    fn grant(sha: &str, inspect: bool, settings: ControlPermissions) {
        let preview = preview_direct_grant(ID, sha).unwrap();
        assert_eq!(
            preview.available,
            PluginPermissions {
                inspect: true,
                settings: ControlPermissions {
                    read: true,
                    adjust: true,
                    onboard: true,
                },
            }
        );
        set_direct_permissions(&preview, PluginPermissions { inspect, settings }).unwrap();
    }

    fn volume(value: u8) -> Setting {
        Setting::DeviceVolume(value)
    }

    fn uncertain_write_requires_new_read(data: &Path, sha: &str) {
        grant(
            sha,
            false,
            ControlPermissions {
                adjust: true,
                ..READ
            },
        );
        let binding = exercise(data, &[&[UPDATED_VOLUME, FIRMWARE, MODE_ON]], || {
            controls_direct(ID, sha).unwrap().binding
        });
        let pending_edit = binding.clone();
        assert_eq!(
            exercise(
                data,
                &[
                    &[UPDATED_VOLUME, FIRMWARE],
                    &[UPDATED_VOLUME, FIRMWARE, ("4bb11a", None), RECOVERED_VOLUME],
                ],
                || apply_setting(&binding, volume(25), volume(26)),
            ),
            Ok(ApplyResult::Unconfirmed)
        );
        assert_eq!(
            exercise(data, &[], || apply_setting(
                &pending_edit,
                volume(25),
                volume(26)
            )),
            Err(CapabilityError::TargetInvalid)
        );
        exercise(
            data,
            &[
                &[RECOVERED_VOLUME, FIRMWARE, MODE_ON],
                &[RECOVERED_VOLUME, FIRMWARE],
                &[RECOVERED_VOLUME, FIRMWARE, ("4bb11c", None), FINAL_VOLUME],
            ],
            || {
                let confirmed = controls_direct(ID, sha).unwrap();
                assert_eq!(confirmed.readings, [(VOLUME, Ok(volume(27)))]);
                assert_eq!(
                    apply_setting(&confirmed.binding, volume(27), volume(28)),
                    Ok(ApplyResult::Applied)
                );
            },
        );
    }

    fn scopes_are_independent(data: &Path) {
        let source = data.join("fixture.rgp.luau");
        fs::write(&source, SOURCE).unwrap();
        let import = preview_import(&source).unwrap();
        commit_import(&import).unwrap();
        let sha = &import.summary().content_sha256;

        let mode = CustomSettingKey {
            plugin_id: ID.to_owned(),
            id: "mode".to_owned(),
        };
        grant(sha, true, ControlPermissions::default());
        exercise(data, &[&[FIRMWARE]], || {
            let inspection = inspect_direct(ID, sha).unwrap();
            assert_eq!(inspection.total, 1);
            assert_eq!(
                inspection.observations[0].result,
                Observation::Known(Value::FirmwareVersion("0.5".into())),
            );
            assert!(matches!(
                controls_direct(ID, sha),
                Err(CapabilityError::PermissionDenied)
            ));
        });

        grant(sha, false, READ);
        exercise(data, &[&[INITIAL_VOLUME, MODE_OFF]], || {
            let values = controls_direct(ID, sha).unwrap();
            assert_eq!(values.readings, [(VOLUME, Ok(volume(20)))]);
            assert_eq!(
                values.custom_reading(&mode),
                Some(Ok(&CustomValue::Bool(false)))
            );
            assert!(values.firmware.is_none());
            assert!(values.writable.is_empty());
            assert!(values.custom_writable.is_empty());
            assert!(matches!(
                inspect_direct(ID, sha),
                Err(CapabilityError::PermissionDenied)
            ));
        });

        grant(
            sha,
            false,
            ControlPermissions {
                adjust: true,
                ..READ
            },
        );
        let binding = exercise(data, &[&[INITIAL_VOLUME, FIRMWARE, MODE_OFF]], || {
            let values = controls_direct(ID, sha).unwrap();
            assert!(values.firmware.is_none());
            assert_eq!(values.writable, [VOLUME]);
            assert!(values.custom_writable.is_empty());
            values.binding
        });
        assert_eq!(
            exercise(
                data,
                &[
                    &[INITIAL_VOLUME, FIRMWARE],
                    &[INITIAL_VOLUME, FIRMWARE, ("4bb119", None), UPDATED_VOLUME],
                ],
                || apply_setting(&binding, volume(20), volume(25)),
            ),
            Ok(ApplyResult::Applied)
        );
        assert_eq!(
            exercise(data, &[], || apply_custom_setting(
                &binding,
                &mode,
                &CustomValue::Bool(false),
                CustomValue::Bool(true)
            )),
            Err(CapabilityError::PermissionDenied)
        );

        // Start with an active binding so the next denial tests the changed
        // grant generation, independently of the preceding rejected write.
        let binding = exercise(data, &[&[UPDATED_VOLUME, FIRMWARE, MODE_OFF]], || {
            controls_direct(ID, sha).unwrap().binding
        });
        grant(
            sha,
            false,
            ControlPermissions {
                onboard: true,
                ..READ
            },
        );
        assert_eq!(
            exercise(data, &[], || apply_setting(
                &binding,
                volume(25),
                volume(26)
            )),
            Err(CapabilityError::PermissionDenied)
        );
        exercise(
            data,
            &[
                &[UPDATED_VOLUME, MODE_OFF, FIRMWARE],
                &[MODE_OFF, FIRMWARE],
                &[MODE_OFF, FIRMWARE, ("4bb201", None), MODE_ON],
            ],
            || {
                let values = controls_direct(ID, sha).unwrap();
                assert!(values.firmware.is_none());
                assert!(values.writable.is_empty());
                assert!(values.can_write_custom(&mode));
                assert_eq!(
                    apply_custom_setting(
                        &values.binding,
                        &mode,
                        &CustomValue::Bool(false),
                        CustomValue::Bool(true),
                    ),
                    Ok(ApplyResult::Applied)
                );
                assert_eq!(
                    apply_setting(&values.binding, volume(25), volume(26)),
                    Err(CapabilityError::PermissionDenied)
                );
            },
        );
        uncertain_write_requires_new_read(data, sha);
    }

    fn half_decibel_gain_survives_supervised_worker(data: &Path) {
        let source = data.join("half-decibel.rgp.luau");
        fs::write(&source, GAIN_SOURCE).unwrap();
        let import = preview_import(&source).unwrap();
        commit_import(&import).unwrap();
        let sha = &import.summary().content_sha256;
        let preview = preview_direct_grant(GAIN_ID, sha).unwrap();
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    adjust: true,
                    ..READ
                },
            },
        )
        .unwrap();

        let gain = Setting::MicGainHalfDb;
        let read_writable = |ticks| {
            let controls = controls_direct(GAIN_ID, sha).unwrap();
            assert_eq!(controls.readings, [(GAIN, Ok(gain(ticks)))]);
            assert_eq!(controls.writable, [GAIN]);
            controls.binding
        };
        let binding = exercise(data, &[&[GAIN_ZERO]], || read_writable(0));
        exercise(data, &[], || {
            for invalid in [gain(-2), gain(25), Setting::MicGain(-3)] {
                assert_eq!(
                    apply_setting(&binding, gain(0), invalid),
                    Err(CapabilityError::ConstraintViolation)
                );
            }
        });
        assert_eq!(
            exercise(
                data,
                &[
                    &[GAIN_ZERO],
                    &[GAIN_ZERO, SET_GAIN_NEGATIVE_THREE, GAIN_NEGATIVE_THREE],
                ],
                || apply_setting(&binding, gain(0), gain(-3)),
            ),
            Ok(ApplyResult::Applied)
        );
        let binding = exercise(data, &[&[GAIN_NEGATIVE_THREE]], || read_writable(-3));
        assert_eq!(
            exercise(
                data,
                &[
                    &[GAIN_NEGATIVE_THREE],
                    &[GAIN_NEGATIVE_THREE, SET_GAIN_ZERO, GAIN_ZERO],
                ],
                || apply_setting(&binding, gain(-3), gain(0)),
            ),
            Ok(ApplyResult::Applied)
        );
        let binding = exercise(data, &[&[GAIN_ZERO]], || read_writable(0));
        assert_eq!(
            exercise(
                data,
                &[
                    &[GAIN_ZERO],
                    &[GAIN_ZERO, SET_GAIN_NEGATIVE_THREE, GAIN_OFF_GRID],
                ],
                || apply_setting(&binding, gain(0), gain(-3)),
            ),
            Ok(ApplyResult::Unconfirmed)
        );
        assert_eq!(
            exercise(data, &[], || apply_setting(&binding, gain(0), gain(-3))),
            Err(CapabilityError::TargetInvalid)
        );

        for (reply, ticks) in [(GAIN_OFF_GRID, -1), (GAIN_PROTOCOL_READ_ONLY, 6)] {
            exercise(data, &[&[reply], &[reply]], || {
                let controls = controls_direct(GAIN_ID, sha).unwrap();
                assert_eq!(controls.readings, [(GAIN, Ok(gain(ticks)))]);
                assert!(controls.writable.is_empty());
                assert_eq!(
                    apply_setting(&controls.binding, gain(ticks), gain(0)),
                    Err(CapabilityError::UnsafeWrite)
                );
            });
        }
    }

    pub fn main() -> ExitCode {
        if let Some(code) = worker() {
            return code;
        }
        if std::env::args().nth(1).as_deref() == Some("client") {
            scopes_are_independent(&test_data());
            half_decibel_gain_survives_supervised_worker(&test_data());
            super::pureaural::exercise_candidate(&test_data());
        } else {
            let data = tempfile::tempdir().unwrap();
            fs::write(data.path().join(SCRATCH), []).unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .arg("client")
                .env("LOCALAPPDATA", data.path())
                .status()
                .unwrap();
            assert!(status.success(), "supervised DirectHid test failed");
            data.close().unwrap();
            println!(
                "passed: independent DirectHid scopes, recovery, half-decibel gain and the PureAural candidate through the Windows worker"
            );
        }
        ExitCode::SUCCESS
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
