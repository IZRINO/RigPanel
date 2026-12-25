//! Exercise host controls through a short-lived Windows worker and a fake HID session.
#[cfg(windows)]
#[path = "scoped_worker/presets.rs"]
mod presets;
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
        ApplyResult, BatteryReading, ConnectionEpoch, ControlPermissions, HidTopologyEpoch,
        ModelRow, apply_custom_setting, apply_setting, controls_direct, inspect_direct,
        offline_fixture_dashboard, read_device_battery, worker_entry_with_direct_fixture,
    };
    use rigpanel_plugin_api::{
        CapabilityError, CapabilityId, CustomSettingKey, CustomValue, Observation, Setting, Value,
    };
    use rigpanel_plugin_luau::{MockExchange, MockHidTransport, diagnostics::ExchangeKind};
    use serde::{Deserialize, Serialize};
    use std::{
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
    const BATTERY_ID: &str = "example.supervised-battery-only";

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

    const BATTERY_SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.supervised-battery-only"
device = "Synthetic battery mouse"
short_name = "Battery Mouse"
category = "mouse"
power_source = "battery"

capabilities = [
    { id = "power.battery", type = "battery_status", access = "read", readback = "exact" },
]

[match]
vid = 0x1234
pid = 0x5679
connection = "usb"

[hid]
interface = 0
usage_page = 0xff00
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
local function frame(...) return buffer.fromstring(string.char(0x4b, ...)) end
return {
    read = function(hid, id)
        assert(id == "power.battery")
        local reply = hid.query(frame(0xa4), function(candidate)
            return buffer.readu8(candidate, 1) == 0xa4
        end)
        return {
            percent = buffer.readu8(reply, 2),
            charging = buffer.readu8(reply, 3) ~= 0,
        }
    end,
}
"#;

    #[derive(Serialize, Deserialize)]
    pub(super) enum Target {
        Either,
        Discover,
        Bound,
        Expected([u64; 8]),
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
        complete: bool,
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
            assert!(timeline.complete, "{timeline:?}");
        }
    }

    fn worker() -> Option<ExitCode> {
        worker_entry_with_direct_fixture(|binding| {
            let data = test_data();
            let script: Vec<Session> =
                serde_json::from_slice(&fs::read(data.join(SCRIPT)).unwrap()).unwrap();
            let session = script.into_iter().nth(timeline(&data).len()).unwrap();
            match session.target {
                Target::Either => assert!(binding.is_none() || binding == Some(BINDING)),
                Target::Discover => assert_eq!(binding, None),
                Target::Bound => assert_eq!(binding, Some(BINDING)),
                Target::Expected(expected) => assert_eq!(binding, Some(expected)),
            }
            Ok(
                MockHidTransport::new(BINDING, session.exchanges).observe_session(
                    move |outputs, complete| {
                        let mut output = fs::OpenOptions::new()
                            .append(true)
                            .open(data.join(TIMELINE))
                            .unwrap();
                        let reports = outputs
                            .into_iter()
                            .map(|(kind, bytes)| (kind, hex::encode(bytes)))
                            .collect();
                        serde_json::to_writer(
                            &mut output,
                            &Timeline {
                                pid: std::process::id(),
                                reports,
                                complete,
                            },
                        )
                        .unwrap();
                        writeln!(output).unwrap();
                    },
                ),
            )
        })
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
                background_battery: false,
            }
        );
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect,
                settings,
                background_battery: false,
            },
        )
        .unwrap();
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
                background_battery: false,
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

    fn battery_session(percent: u8, charging: bool) -> Session {
        let mut reply = vec![0; 64];
        reply[..4].copy_from_slice(&[0x4b, 0xa4, percent, u8::from(charging)]);
        Session {
            target: Target::Bound,
            exchanges: vec![MockExchange::Query {
                request: vec![0x4b, 0xa4],
                replies: vec![reply],
            }],
        }
    }

    fn connected_model_row(id: &str) -> ModelRow {
        let mut row = offline_fixture_dashboard()
            .unwrap()
            .devices
            .into_iter()
            .find(|row| row.plugin_id == id)
            .unwrap();
        row.connected = true;
        row.connected_count = 1;
        row.connection_epoch = Some(ConnectionEpoch::fixture_for_target(BINDING));
        row.hid_topology = Some(HidTopologyEpoch::fixture(BINDING));
        row
    }

    fn background_battery_requires_per_package_consent(data: &Path) {
        let source = data.join("battery-only.rgp.luau");
        fs::write(&source, BATTERY_SOURCE).unwrap();
        let import = preview_import(&source).unwrap();
        commit_import(&import).unwrap();
        let sha = import.summary().content_sha256.clone();

        // Battery-only package exposes read + background_battery in the same consent flow.
        let preview = preview_direct_grant(BATTERY_ID, &sha).unwrap();
        assert_eq!(
            preview.available,
            PluginPermissions {
                inspect: false,
                settings: READ,
                background_battery: true,
            }
        );

        // No consent yet -> zero HID output reports.
        let unconsented = connected_model_row(BATTERY_ID);
        assert!(unconsented.direct_battery_available());
        assert!(!unconsented.direct_battery_authorized());
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&unconsented)),
            Err(CapabilityError::PermissionDenied)
        );

        // background_battery without DirectHid/read is rejected at consent time.
        assert!(
            set_direct_permissions(
                &preview,
                PluginPermissions {
                    background_battery: true,
                    ..PluginPermissions::default()
                }
            )
            .is_err()
        );

        // DirectHid/read alone (without per-package background battery) -> zero HID output reports.
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect: false,
                settings: READ,
                background_battery: false,
            },
        )
        .unwrap();
        let read_only = connected_model_row(BATTERY_ID);
        assert!(!read_only.direct_battery_authorized());
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&read_only)),
            Err(CapabilityError::PermissionDenied)
        );

        // Grant DirectHid/read + per-package background_battery -> reads confirmed percent + charging.
        let preview = preview_direct_grant(BATTERY_ID, &sha).unwrap();
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect: false,
                settings: READ,
                background_battery: true,
            },
        )
        .unwrap();
        let authorized = connected_model_row(BATTERY_ID);
        assert!(authorized.direct_battery_authorized());
        assert_eq!(
            exercise_hid(data, &[battery_session(74, false)], || {
                read_device_battery(&authorized)
            }),
            Ok(BatteryReading::new(74, false).unwrap())
        );
        assert_eq!(
            exercise_hid(data, &[battery_session(88, true)], || {
                read_device_battery(&authorized)
            }),
            Ok(BatteryReading::new(88, true).unwrap())
        );

        // Subsequent invalid reading (> 100) fails cleanly without returning a bogus sample.
        assert_eq!(
            exercise_hid(data, &[battery_session(101, false)], || {
                read_device_battery(&authorized)
            }),
            Err(CapabilityError::Unconfirmed)
        );

        // Ambiguous identical-model targets and wired targets are rejected with zero HID output.
        let mut ambiguous = authorized.clone();
        ambiguous.connected_count = 2;
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&ambiguous)),
            Err(CapabilityError::TargetAmbiguous)
        );
        let wired = connected_model_row(GAIN_ID);
        assert!(!wired.supports_battery());
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&wired)),
            Err(CapabilityError::UnsupportedCapability)
        );

        // Missing hid_topology is rejected at the host with zero HID output.
        let mut missing_topology = authorized.clone();
        missing_topology.hid_topology = None;
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&missing_topology)),
            Err(CapabilityError::TargetInvalid)
        );

        // Changed ConnectionEpoch (replug / wake) is rejected before any HID query is sent.
        let mut mismatched_epoch = authorized.clone();
        mismatched_epoch.connection_epoch = Some(ConnectionEpoch::fixture(1));
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&mismatched_epoch)),
            Err(CapabilityError::TargetInvalid)
        );
        let stale_target = [1, 1, 2, 1, 3, 1, 0, 0];
        let mut stale_epoch = authorized.clone();
        stale_epoch.connection_epoch = Some(ConnectionEpoch::fixture_for_target(stale_target));
        stale_epoch.hid_topology = Some(HidTopologyEpoch::fixture(stale_target));
        assert_eq!(
            exercise_hid(
                data,
                &[Session {
                    target: Target::Expected(stale_target),
                    exchanges: Vec::new(),
                }],
                || read_device_battery(&stale_epoch),
            ),
            Err(CapabilityError::TargetInvalid)
        );

        // Revoking background_battery (and even re-granting) invalidates the earlier generation.
        let preview = preview_direct_grant(BATTERY_ID, &sha).unwrap();
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect: false,
                settings: READ,
                background_battery: false,
            },
        )
        .unwrap();
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&authorized)),
            Err(CapabilityError::PermissionDenied)
        );
        let preview = preview_direct_grant(BATTERY_ID, &sha).unwrap();
        set_direct_permissions(
            &preview,
            PluginPermissions {
                inspect: false,
                settings: READ,
                background_battery: true,
            },
        )
        .unwrap();
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&authorized)),
            Err(CapabilityError::PermissionDenied)
        );

        // Replacing the package resets consent and rejects the previous package's ModelRow.
        let fresh = connected_model_row(BATTERY_ID);
        let replacement = BATTERY_SOURCE.replace("version = \"1.0.0\"", "version = \"1.0.1\"");
        let replacement_path = data.join("battery-only-v2.rgp.luau");
        fs::write(&replacement_path, replacement).unwrap();
        let replace_preview = preview_import(&replacement_path).unwrap();
        commit_import(&replace_preview).unwrap();
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&fresh)),
            Err(CapabilityError::PermissionDenied)
        );
        let replaced = connected_model_row(BATTERY_ID);
        assert!(!replaced.direct_battery_authorized());
        assert_eq!(
            exercise_hid(data, &[], || read_device_battery(&replaced)),
            Err(CapabilityError::PermissionDenied)
        );
    }

    type TestCase = (&'static str, fn(&Path));
    const CASES: &[TestCase] = &[
        ("scopes_are_independent", scopes_are_independent),
        (
            "half_decibel_gain_survives_supervised_worker",
            half_decibel_gain_survives_supervised_worker,
        ),
        (
            "background_battery_requires_per_package_consent",
            background_battery_requires_per_package_consent,
        ),
        ("pureaural_candidate", super::pureaural::exercise_candidate),
        ("presets", super::presets::exercise),
    ];

    struct RunnerArgs {
        list: bool,
        exact: bool,
        ignored: bool,
        filters: Vec<String>,
    }

    fn parse_runner_args(mut args: impl Iterator<Item = String>) -> Result<RunnerArgs, String> {
        let mut parsed = RunnerArgs {
            list: false,
            exact: false,
            ignored: false,
            filters: Vec::new(),
        };
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--list" => parsed.list = true,
                "--exact" => parsed.exact = true,
                "--ignored" => parsed.ignored = true,
                "--nocapture" | "--quiet" => {}
                "--test-threads" => {
                    let count = args
                        .next()
                        .ok_or_else(|| "missing value for --test-threads".to_owned())?;
                    if !count.parse::<usize>().is_ok_and(|n| n > 0) {
                        return Err(format!("invalid --test-threads value: {count}"));
                    }
                }
                other
                    if other
                        .strip_prefix("--test-threads=")
                        .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n > 0)) => {}
                other if other.starts_with("--") => {
                    return Err(format!("unsupported test runner argument: {other}"));
                }
                _ => parsed.filters.push(arg),
            }
        }
        Ok(parsed)
    }

    fn matches_filter(name: &str, args: &RunnerArgs) -> bool {
        args.filters.is_empty()
            || args.filters.iter().any(|filter| {
                if args.exact {
                    name == filter
                } else {
                    name.contains(filter)
                }
            })
    }

    pub fn main() -> ExitCode {
        if let Some(code) = worker() {
            return code;
        }
        let mut raw_args = std::env::args().skip(1);
        let first = raw_args.next();
        if first.as_deref() == Some("client") {
            let requested: Vec<String> = raw_args.collect();
            let data = test_data();
            let selected: Vec<_> = CASES
                .iter()
                .copied()
                .filter(|(name, _)| requested.is_empty() || requested.iter().any(|r| r == name))
                .collect();
            let mut passed = 0usize;
            let mut failed = 0usize;
            for (name, test) in selected {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&data))) {
                    Ok(()) => {
                        passed += 1;
                        println!("passed: {name}");
                    }
                    Err(_) => {
                        failed += 1;
                        eprintln!("failed: {name}");
                    }
                }
            }
            let status = if failed == 0 { "ok" } else { "FAILED" };
            println!("test result: {status}. {passed} passed; {failed} failed");
            return if failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }

        let args = match parse_runner_args(first.into_iter().chain(raw_args)) {
            Ok(args) => args,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        if args.ignored {
            return ExitCode::SUCCESS;
        }
        let selected: Vec<_> = CASES
            .iter()
            .copied()
            .filter(|(name, _)| matches_filter(name, &args))
            .collect();
        if args.list {
            for (name, _) in selected {
                println!("{name}: test");
            }
            return ExitCode::SUCCESS;
        }
        if selected.is_empty() {
            println!("test result: ok. 0 passed; 0 failed");
            return ExitCode::SUCCESS;
        }

        let data = tempfile::tempdir().unwrap();
        fs::write(data.path().join(SCRATCH), []).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("client").env("LOCALAPPDATA", data.path());
        for (name, _) in selected {
            command.arg(name);
        }
        let status = command.status().unwrap();
        data.close().unwrap();
        if status.success() {
            ExitCode::SUCCESS
        } else {
            eprintln!("supervised DirectHid test failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
