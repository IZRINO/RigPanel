//! End-to-end P6-C integration test driving:
//! `*.macro.luau` -> `WorkerMacroCompiler` (real `rigpanel-worker-fixture.exe`
//! Job-Object sandbox) -> `MacroLibrary` -> `BindingResolver` (including a
//! `Dormant` missing-key rule alongside `Active` rules) -> `IrRuntime`
//! (fake `HostInputSink` + fake `DevicePatchExecutor`, identical-model
//! `RawDeviceKey` isolation, and `release_all()` on pause/exit).
#![cfg(all(windows, feature = "test-fixtures"))]

mod common;

use common::resolve_fixture_worker;
use rigpanel_platform::plugin_management::{
    PluginPermissions, commit_import_with, preview_direct_grant_with, preview_import_with,
    set_direct_permissions_with,
};
use rigpanel_platform::{
    ApplyOutcome, ApplyState, BindingPermissions, BindingResolver, ConnectionEpoch,
    ControlPermissions, Dashboard, DataDir, DevicePatchExecutor, ExecutionRoute, GlobalProfile,
    HidTopologyEpoch, HostInputError, HostInputEvent, HostInputSink, IrRuntime, LogicalDeviceId,
    MacroCompileStatus, MacroEntryKind, MacroLibrary, ModelRow, OnlineDeviceSurface,
    PROFILE_SCHEMA_VERSION, PlannerPolicy, PlatformContext, PlatformControlExecutor, ProfileTarget,
    RawDeviceKey, RawInputEvent, ResolverContext, RuleBindingState, TargetAvailability,
    WorkerMacroCompiler, apply_profile, compile_macro_with, flash_onboard_rule,
    offline_fixture_dashboard_with,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, CapabilityId, DeviceCategory, InputSurfaceSpec,
    InputTriggerSpec, MACRO_IR_VERSION, MacroHidAction, MacroTriggerMode, OnboardMacroIr,
    PhysicalDeviceKey, Setting, SettingKey, SettingValue, TriggerSource, UsbId, Value,
    mock::MockExchange,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct FakeHostSink {
    events: Vec<HostInputEvent>,
    held: Vec<CanonicalInputId>,
    release_all_calls: usize,
}

impl FakeHostSink {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            held: Vec::new(),
            release_all_calls: 0,
        }
    }
}

impl HostInputSink for FakeHostSink {
    fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError> {
        match &event {
            HostInputEvent::KeyDown(id) | HostInputEvent::MouseDown(id) => {
                if !self.held.contains(id) {
                    self.held.push(id.clone());
                }
            }
            HostInputEvent::KeyUp(id) | HostInputEvent::MouseUp(id) => {
                self.held.retain(|item| item != id);
            }
            HostInputEvent::MouseMoveRel { .. } | HostInputEvent::MouseWheel { .. } => {}
        }
        self.events.push(event);
        Ok(())
    }

    fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError> {
        self.release_all_calls += 1;
        Ok(std::mem::take(&mut self.held))
    }
}

struct FakeDeviceExec {
    state: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
    writes: Vec<(LogicalDeviceId, SettingValue)>,
}

impl FakeDeviceExec {
    fn new() -> Self {
        Self {
            state: BTreeMap::new(),
            writes: Vec::new(),
        }
    }
}

impl DevicePatchExecutor for FakeDeviceExec {
    fn check_target(&self, _target: &LogicalDeviceId, _key: &SettingKey) -> TargetAvailability {
        TargetAvailability::Ready
    }

    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        Ok(self.state.get(&(target.clone(), key.clone())).cloned())
    }

    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome {
        self.writes.push((target.clone(), value.clone()));
        self.state
            .insert((target.clone(), value.key()), value.clone());
        ApplyOutcome::verified(value.clone())
    }
}

fn input(id: &str) -> CanonicalInputId {
    CanonicalInputId::parse(id).unwrap()
}

fn sample_macro_source() -> &'static str {
    r#"
        return macro.program({
            ir_version = 1,
            name = "P6C E2E Suite",
            rules = {
                macro.rule({
                    id = "active_copy",
                    name = "Copy While Held",
                    trigger = macro.input("mouse_forward"),
                    trigger_mode = "while_held",
                    preference = "host_fallback_allowed",
                    actions = {
                        macro.key_down("LeftCtrl"),
                        macro.key_down("KeyC"),
                        macro.key_up("KeyC"),
                        macro.key_up("LeftCtrl"),
                    },
                }),
                macro.rule({
                    id = "active_mute_dac",
                    name = "Mute DAC",
                    trigger = macro.input("mouse_aux:0"),
                    trigger_mode = "once_on_press",
                    preference = "device_control_only",
                    actions = {
                        macro.device_patch({
                            target = { category = "dac_amp" },
                            capability = "audio.device.mute",
                            value = "toggle",
                        }),
                    },
                }),
                macro.rule({
                    id = "dormant_missing_key",
                    name = "Missing Encoder",
                    trigger = macro.input("encoder_press:9"),
                    trigger_mode = "once_on_press",
                    preference = "host_fallback_allowed",
                    actions = {
                        macro.key_tap("KeyZ"),
                    },
                }),
            },
        })
    "#
}

#[test]
fn macro_luau_compiles_persists_resolves_isolates_devices_and_releases_all() {
    let worker = resolve_fixture_worker();
    let temp = tempfile::tempdir().unwrap();
    let ctx = PlatformContext::new(DataDir::from_root(temp.path().join("RigPanel")).unwrap())
        .with_worker_executable(worker.clone());

    // Verify compile_macro_with honors PlatformContext's configured worker binary.
    let direct_program =
        compile_macro_with(&ctx, sample_macro_source(), Duration::from_secs(5)).unwrap();
    assert_eq!(direct_program.rules.len(), 3);

    // Compile through WorkerMacroCompiler and persist/reload via MacroLibrary.
    let compiler = WorkerMacroCompiler::with_executable(worker);
    let library = MacroLibrary::from_data_dir(ctx.data_dir());
    let saved = library
        .compile_and_save_luau(
            "p6c-suite",
            "P6C E2E Suite",
            sample_macro_source(),
            &compiler,
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(matches!(
        &saved.entry,
        MacroEntryKind::LuauScript {
            compile_status: MacroCompileStatus::Compiled,
            compiled_ir: Some(_),
            ..
        }
    ));

    let reloaded = library.load("p6c-suite").unwrap();
    let program = reloaded.active_program().expect("compiled IR").clone();
    assert_eq!(program, direct_program);

    // Resolve with one Dormant missing-key rule alongside two Active rules.
    let dac_id = LogicalDeviceId::new("test.dac");
    let mouse_id = LogicalDeviceId::new("test.mouse");
    let resolver_ctx = ResolverContext {
        devices: vec![
            OnlineDeviceSurface {
                logical_device: mouse_id,
                physical_key: PhysicalDeviceKey::new(0x046D, 0xC547),
                category: DeviceCategory::Mouse,
                connected: true,
                verified: true,
                permissions: BindingPermissions {
                    read: true,
                    adjust: true,
                    onboard: false,
                },
                available_capabilities: BTreeSet::new(),
                input_surface: Some(InputSurfaceSpec {
                    views: Vec::new(),
                    triggers: vec![InputTriggerSpec {
                        input: input("mouse_aux:0"),
                        label: "Side Aux".into(),
                        remappable: true,
                        source: TriggerSource::VendorReport,
                        view: None,
                        hotspot_polygon: Vec::new(),
                    }],
                }),
                onboard_macro: None,
            },
            OnlineDeviceSurface {
                logical_device: dac_id.clone(),
                physical_key: PhysicalDeviceKey::new(0x054C, 0x0FC0),
                category: DeviceCategory::DacAmp,
                connected: true,
                verified: true,
                permissions: BindingPermissions {
                    read: true,
                    adjust: true,
                    onboard: false,
                },
                available_capabilities: BTreeSet::from([CapabilityId::AudioDeviceMute]),
                input_surface: None,
                onboard_macro: None,
            },
        ],
        has_standard_keyboard: true,
        has_standard_mouse: true,
        planner_policy: PlannerPolicy::default(),
        global_paused: false,
        foreground_paused: false,
    };

    let resolved = BindingResolver::resolve(&program, &resolver_ctx);
    assert_eq!(resolved.len(), 3);
    let by_id: BTreeMap<&str, &RuleBindingState> = resolved
        .iter()
        .map(|item| (item.rule_id.as_str(), &item.state))
        .collect();
    assert!(matches!(
        by_id["active_copy"],
        RuleBindingState::Active { .. }
    ));
    assert!(matches!(
        by_id["active_mute_dac"],
        RuleBindingState::Active { .. }
    ));
    assert_eq!(
        by_id["dormant_missing_key"],
        &RuleBindingState::Dormant {
            missing_input: input("encoder_press:9")
        }
    );

    let mut host_sink = FakeHostSink::new();
    let mut device_exec = FakeDeviceExec::new();
    device_exec.state.insert(
        (
            dac_id.clone(),
            SettingKey::Standard(CapabilityId::AudioDeviceMute),
        ),
        SettingValue::Standard(Setting::DeviceMute(false)),
    );

    let mut runtime = IrRuntime::new();
    runtime.load_resolved(program, &resolved, resolver_ctx.devices, &mut host_sink);

    // Two identical-model physical devices (same VID/PID, distinct handle/path_hash).
    let same_usb = Some(UsbId {
        vid: 0x046D,
        pid: 0xC547,
    });
    let dev_a = RawDeviceKey {
        usb: same_usb,
        device_handle: 0x1001,
        path_hash: 0xAAAA_1111,
    };
    let dev_b = RawDeviceKey {
        usb: same_usb,
        device_handle: 0x1002,
        path_hash: 0xBBBB_2222,
    };
    let t0 = Instant::now();

    // Press mouse_forward on dev_a -> holds LeftCtrl + KeyC.
    runtime.handle_input(
        RawInputEvent {
            device: dev_a,
            input: input("mouse_forward"),
            pressed: true,
            timestamp: t0,
        },
        &mut host_sink,
        &mut device_exec,
    );
    assert_eq!(
        host_sink.events,
        vec![
            HostInputEvent::KeyDown(input("LeftCtrl")),
            HostInputEvent::KeyDown(input("KeyC")),
        ]
    );

    // Releasing mouse_forward on identical-model dev_b MUST NOT release dev_a's hold.
    runtime.handle_input(
        RawInputEvent {
            device: dev_b,
            input: input("mouse_forward"),
            pressed: false,
            timestamp: t0 + Duration::from_millis(20),
        },
        &mut host_sink,
        &mut device_exec,
    );
    assert_eq!(
        runtime.held_host_inputs(),
        vec![input("KeyC"), input("LeftCtrl")]
    );

    // Device control rule toggles DAC mute without emitting any host input.
    let host_len_before_dac = host_sink.events.len();
    let dac_events = runtime.handle_input(
        RawInputEvent {
            device: dev_a,
            input: input("mouse_aux:0"),
            pressed: true,
            timestamp: t0 + Duration::from_millis(30),
        },
        &mut host_sink,
        &mut device_exec,
    );
    assert_eq!(host_sink.events.len(), host_len_before_dac);
    assert_eq!(dac_events.device_dispatches.len(), 1);
    assert_eq!(
        dac_events.device_dispatches[0].outcome.state,
        ApplyState::Verified
    );
    assert_eq!(
        device_exec.writes,
        vec![(dac_id, SettingValue::Standard(Setting::DeviceMute(true)))]
    );

    // Global pause releases 100% of held host inputs via release_all().
    let pause_events = runtime.set_paused(true, &mut host_sink);
    assert!(runtime.held_host_inputs().is_empty());
    assert!(host_sink.held.is_empty());
    assert!(host_sink.release_all_calls >= 1);
    assert!(pause_events.released_inputs.contains(&input("LeftCtrl")));
    assert!(pause_events.released_inputs.contains(&input("KeyC")));

    // Resume, trigger again, and confirm shutdown() also releases everything.
    runtime.set_paused(false, &mut host_sink);
    runtime.handle_input(
        RawInputEvent {
            device: dev_b,
            input: input("mouse_forward"),
            pressed: true,
            timestamp: t0 + Duration::from_millis(50),
        },
        &mut host_sink,
        &mut device_exec,
    );
    assert!(!runtime.held_host_inputs().is_empty());
    let calls_before_shutdown = host_sink.release_all_calls;
    let shutdown_events = runtime.shutdown(&mut host_sink);
    assert!(runtime.held_host_inputs().is_empty());
    assert!(host_sink.held.is_empty());
    assert!(host_sink.release_all_calls > calls_before_shutdown);
    assert!(shutdown_events.released_inputs.contains(&input("LeftCtrl")));
    assert!(shutdown_events.released_inputs.contains(&input("KeyC")));
}

#[test]
fn real_worker_rejects_infinite_loop_vk_and_os_scripts_with_zero_side_effects() {
    let worker = resolve_fixture_worker();
    let temp = tempfile::tempdir().unwrap();
    let compiler = WorkerMacroCompiler::with_executable(worker);
    let library = MacroLibrary::new(temp.path().join("macros"));
    let sentinel = temp.path().join("must-not-exist.txt");

    // 1. Infinite loop killed by worker deadline interrupt / Job Object.
    let loop_entry = library
        .compile_and_save_luau(
            "bad-loop",
            "Infinite Loop",
            "while true do end",
            &compiler,
            Duration::from_millis(400),
        )
        .unwrap();
    assert!(loop_entry.active_program().is_none());
    assert!(matches!(
        &loop_entry.entry,
        MacroEntryKind::LuauScript {
            compile_status: MacroCompileStatus::Failed { .. },
            compiled_ir: None,
            ..
        }
    ));

    // 2. Windows VK_* input rejected by real worker.
    let vk_script = r#"
        return macro.program({
            ir_version = 1,
            name = "Reject VK",
            rules = {
                macro.rule({
                    id = "vk_rule",
                    name = "VK",
                    trigger = "mouse_back",
                    trigger_mode = "once_on_press",
                    actions = { macro.key_tap("VK_SPACE") },
                })
            },
        })
    "#;
    let vk_entry = library
        .compile_and_save_luau(
            "bad-vk",
            "Bad VK",
            vk_script,
            &compiler,
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(vk_entry.active_program().is_none());
    assert!(matches!(
        &vk_entry.entry,
        MacroEntryKind::LuauScript {
            compile_status: MacroCompileStatus::Failed { .. },
            compiled_ir: None,
            ..
        }
    ));

    // 3. Sandbox escape attempting `os.execute` rejected with zero side effects.
    let os_script = format!(
        "os.execute('echo pwn > {}'); return macro.program({{ ir_version = 1, name = 'Bad OS', rules = {{}} }})",
        sentinel.display().to_string().replace('\\', "/")
    );
    let os_entry = library
        .compile_and_save_luau(
            "bad-os",
            "Bad OS",
            &os_script,
            &compiler,
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(os_entry.active_program().is_none());
    assert!(
        !sentinel.exists(),
        "sandboxed script must have zero side effects"
    );
    assert!(matches!(
        &os_entry.entry,
        MacroEntryKind::LuauScript {
            compile_status: MacroCompileStatus::Failed { .. },
            compiled_ir: None,
            ..
        }
    ));
}

const V4_EXEC_BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];
const V4_EXEC_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.p6c-v4-exec"
device = "Synthetic V4 Executor Mouse"
short_name = "V4Exec"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"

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
  { input = "mouse_back", label = "Back", remappable = true, source = "standard_hid" },
]

[onboard_macro]
supported_ops = ["key_down", "key_up", "key_tap", "delay"]
supported_triggers = ["once_on_press"]
max_slots = 4
max_events_per_slot = 32
delay_granularity_ms = 1
max_delay_ms = 5000
readback = "normalized"

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "mouse.polling_rate"
type = "choice"
values = ["500", "1000", "2000"]
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "macro.onboard"
type = "onboard_macro"
selector = "macro_slot"
access = ["read", "onboard"]
readback = "normalized"
]]

local function frame17(cmd, a, b, c)
    local buf = buffer.create(17)
    buffer.writeu8(buf, 0, 0x08)
    buffer.writeu8(buf, 1, cmd)
    if a then buffer.writeu8(buf, 2, a) end
    if b then buffer.writeu8(buf, 3, b) end
    if c then buffer.writeu8(buf, 4, c) end
    return buf
end

local function match_cmd(cmd)
    return function(buf)
        return buffer.len(buf) == 17 and buffer.readu8(buf, 0) == 0x08 and buffer.readu8(buf, 1) == cmd
    end
end

local function rate_from_code(code)
    if code == 1 then return "500" end
    if code == 2 then return "1000" end
    if code == 3 then return "2000" end
    rigpanel.err("invalid_response")
end

local function code_from_rate(rate)
    if rate == "500" then return 1 end
    if rate == "1000" then return 2 end
    if rate == "2000" then return 3 end
    rigpanel.err("constraint_violation")
end

return {
    read = function(hid, key, selector)
        if key == "mouse.polling_rate" then
            local r = hid.query(frame17(0x22), match_cmd(0x22))
            return rate_from_code(buffer.readu8(r, 2)), nil
        elseif key == "macro.onboard" then
            local r = hid.query(frame17(0x24, selector.slot), match_cmd(0x24))
            local tag = buffer.readu8(r, 2)
            local key_name = tag == 1 and "KeyA" or "KeyC"
            return {
                ir_version = 1,
                trigger_mode = "once_on_press",
                events = {
                    { op = "key_tap", input = key_name, hold_ms = buffer.readu8(r, 3) },
                },
            }, nil
        end
        rigpanel.err("unsupported_capability")
    end,
    encode = function(key, value, _ctx, selector)
        if key == "mouse.polling_rate" then
            return { frame17(0x32, code_from_rate(value)) }
        elseif key == "macro.onboard" then
            local first = value.events[1]
            local tag = (first and first.input == "KeyC") and 2 or 1
            local hold = (first and first.hold_ms) or 10
            return { frame17(0x34, selector.slot, tag, hold) }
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

fn install_v4_exec_plugin(ctx: &PlatformContext, perms: PluginPermissions) -> ModelRow {
    let src_path = ctx.data_dir().root().join("v4-exec.rgp.luau");
    fs::create_dir_all(ctx.data_dir().root()).unwrap();
    fs::write(&src_path, V4_EXEC_PLUGIN.as_bytes()).unwrap();
    let preview = preview_import_with(ctx, &src_path).unwrap();
    let plugin_id = preview.summary().plugin_id.clone();
    let sha = preview.summary().content_sha256.clone();
    commit_import_with(ctx, &preview).unwrap();
    let grant_preview = preview_direct_grant_with(ctx, &plugin_id, &sha).unwrap();
    set_direct_permissions_with(ctx, &grant_preview, perms).unwrap();
    let dash = offline_fixture_dashboard_with(ctx).unwrap();
    let mut row = dash
        .devices
        .into_iter()
        .find(|d| d.plugin_id == plugin_id)
        .unwrap();
    row.connected = true;
    row.connected_count = 1;
    row.connection_epoch = Some(ConnectionEpoch::fixture_for_target(V4_EXEC_BINDING));
    row.hid_topology = Some(HidTopologyEpoch::fixture(V4_EXEC_BINDING));
    row
}

fn run_in_p6c_subproc(test_name: &str, inner: impl FnOnce(&Path)) {
    if std::env::var_os("RIGPANEL_P6C_SUBPROC").is_some() {
        let data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        inner(&data);
        return;
    }
    let _worker = resolve_fixture_worker();
    let data = tempfile::tempdir().unwrap();
    fs::write(data.path().join("scoped-worker-fixture"), []).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env("LOCALAPPDATA", data.path())
        .env("RIGPANEL_P6C_SUBPROC", "1")
        .status()
        .unwrap();
    assert!(status.success(), "subprocess {test_name} failed");
}

#[test]
fn platform_control_executor_runs_real_rgp3_compare_and_commit_and_onboard_flash_without_fallback()
{
    run_in_p6c_subproc(
        "platform_control_executor_runs_real_rgp3_compare_and_commit_and_onboard_flash_without_fallback",
        |data| {
            let worker = resolve_fixture_worker();
            let ctx = PlatformContext::new(DataDir::from_local_app_data(data).unwrap())
                .with_worker_executable(worker);
            let row = install_v4_exec_plugin(
                &ctx,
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
            let mouse_id = LogicalDeviceId::new("test.p6c-v4-exec");

            // Scripted HID sessions:
            // 1. ReadAll for mouse.polling_rate (= "1000")
            // 2. CompareAndCommit mouse.polling_rate "1000" -> "2000" (verified readback "2000")
            // 3. read_indexed macro.onboard slot 0 (= KeyA tap 10ms)
            // 4. CompareAndCommit macro.onboard slot 0 -> KeyC tap 20ms (verified normalized readback)
            // 5. read_indexed macro.onboard slot 0 (= KeyC tap 20ms)
            // 6. CompareAndCommit macro.onboard slot 0 -> KeyA tap 15ms (mismatched readback KeyC 20ms -> UnverifiedNotRestored!)
            let sessions = serde_json::json!([
                {
                    "target": "Either",
                    "exchanges": [MockExchange::Query {
                        request: frame17(0x22, 0, 0, 0),
                        replies: vec![frame17(0x22, 2, 0, 0)],
                    }]
                },
                {
                    "target": "Bound",
                    "exchanges": [
                        MockExchange::Query {
                            request: frame17(0x22, 0, 0, 0),
                            replies: vec![frame17(0x22, 2, 0, 0)],
                        },
                        MockExchange::Send {
                            request: frame17(0x32, 3, 0, 0),
                        },
                        MockExchange::Query {
                            request: frame17(0x22, 0, 0, 0),
                            replies: vec![frame17(0x22, 3, 0, 0)],
                        },
                    ]
                },
                {
                    "target": "Either",
                    "exchanges": [MockExchange::Query {
                        request: frame17(0x24, 0, 0, 0),
                        replies: vec![frame17(0x24, 1, 10, 0)],
                    }]
                },
                {
                    "target": "Bound",
                    "exchanges": [
                        MockExchange::Query {
                            request: frame17(0x24, 0, 0, 0),
                            replies: vec![frame17(0x24, 1, 10, 0)],
                        },
                        MockExchange::Send {
                            request: frame17(0x34, 0, 2, 20),
                        },
                        MockExchange::Query {
                            request: frame17(0x24, 0, 0, 0),
                            replies: vec![frame17(0x24, 2, 20, 0)],
                        },
                    ]
                },
                {
                    "target": "Either",
                    "exchanges": [MockExchange::Query {
                        request: frame17(0x24, 0, 0, 0),
                        replies: vec![frame17(0x24, 2, 20, 0)],
                    }]
                },
                {
                    "target": "Bound",
                    "exchanges": [
                        MockExchange::Query {
                            request: frame17(0x24, 0, 0, 0),
                            replies: vec![frame17(0x24, 2, 20, 0)],
                        },
                        MockExchange::Send {
                            request: frame17(0x34, 0, 1, 15),
                        },
                        MockExchange::Query {
                            request: frame17(0x24, 0, 0, 0),
                            replies: vec![frame17(0x24, 2, 20, 0)],
                        },
                    ]
                },
            ]);
            fs::write(
                data.join("sessions.json"),
                serde_json::to_vec(&sessions).unwrap(),
            )
            .unwrap();

            // 1. Offline/unauthorized checks emit ZERO worker sessions.
            let mut offline_row = row.clone();
            offline_row.connected = false;
            offline_row.connected_count = 0;
            let mut offline_exec = PlatformControlExecutor::new(
                ctx.clone(),
                Dashboard {
                    devices: vec![offline_row],
                    connected_models: Vec::new(),
                },
            );
            let polling_key = SettingKey::Standard(CapabilityId::MousePollingRate);
            assert_eq!(
                offline_exec.check_target(&mouse_id, &polling_key),
                TargetAvailability::Offline
            );
            let desired_polling = SettingValue::Standard(
                Setting::from_value(
                    CapabilityId::MousePollingRate,
                    &Value::Choice("2000".into()),
                )
                .unwrap(),
            );
            let report_offline = apply_profile(
                &GlobalProfile {
                    schema_version: PROFILE_SCHEMA_VERSION,
                    id: "offline-test".into(),
                    name: "Offline".into(),
                    description: None,
                    macro_set_id: None,
                    targets: vec![ProfileTarget {
                        logical_device: mouse_id.clone(),
                        settings: vec![desired_polling.clone()],
                    }],
                },
                &mut offline_exec,
            );
            assert_eq!(report_offline.not_executed_count(), 1);
            assert_eq!(
                report_offline.items[0].skip_reason,
                Some(TargetAvailability::Offline)
            );
            assert!(!data.join("timeline.jsonl").exists());

            // 2. Real RGP3 CompareAndCommit profile execution succeeds as Verified.
            let mut exec = PlatformControlExecutor::new(
                ctx.clone(),
                Dashboard {
                    devices: vec![row],
                    connected_models: vec![(0x373B, 0x11D8)],
                },
            );
            let read_before = exec.read_verified(&mouse_id, &polling_key).unwrap();
            assert_eq!(
                read_before,
                Some(SettingValue::Standard(
                    Setting::from_value(
                        CapabilityId::MousePollingRate,
                        &Value::Choice("1000".into()),
                    )
                    .unwrap(),
                ))
            );
            let profile_report = apply_profile(
                &GlobalProfile {
                    schema_version: PROFILE_SCHEMA_VERSION,
                    id: "live-polling".into(),
                    name: "Live Polling".into(),
                    description: None,
                    macro_set_id: None,
                    targets: vec![ProfileTarget {
                        logical_device: mouse_id.clone(),
                        settings: vec![desired_polling],
                    }],
                },
                &mut exec,
            );
            assert!(!profile_report.is_atomic_transaction);
            assert_eq!(profile_report.verified_count(), 1);

            // 3. Real OnboardFirmware flash succeeds via GrantClass::Onboard + normalized readback.
            let ok_ir = OnboardMacroIr {
                ir_version: MACRO_IR_VERSION,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                events: vec![MacroHidAction::KeyTap {
                    input: input("KeyC"),
                    hold_ms: Some(20),
                }],
            };
            let ok_route = ExecutionRoute::OnboardFirmware {
                target: mouse_id.clone(),
                ir: ok_ir,
            };
            let ok_flash = flash_onboard_rule("ob_ok", &ok_route, 0, &mut exec).unwrap();
            assert_eq!(ok_flash.outcome.state, ApplyState::Verified);
            assert!(ok_flash.failure_action.is_none());

            // 4. OnboardFirmware readback mismatch reports UnverifiedNotRestored +
            //    failure_action.fallback_to_host == false (ZERO silent fallback to HostOSBackend!).
            let fail_ir = OnboardMacroIr {
                ir_version: MACRO_IR_VERSION,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                events: vec![MacroHidAction::KeyTap {
                    input: input("KeyA"),
                    hold_ms: Some(15),
                }],
            };
            let fail_route = ExecutionRoute::OnboardFirmware {
                target: mouse_id.clone(),
                ir: fail_ir,
            };
            let fail_flash = flash_onboard_rule("ob_fail", &fail_route, 0, &mut exec).unwrap();
            assert_eq!(fail_flash.outcome.state, ApplyState::UnverifiedNotRestored);
            let failure_action = fail_flash
                .failure_action
                .expect("failed onboard flash must return OnboardFailureAction");
            assert!(!failure_action.fallback_to_host);

            // Double-check all 6 scripted RGP3 sessions completed strictly.
            let timeline = fs::read_to_string(data.join("timeline.jsonl")).unwrap();
            assert_eq!(timeline.lines().count(), 6);
            ctx.shutdown_workers();
        },
    );
}
