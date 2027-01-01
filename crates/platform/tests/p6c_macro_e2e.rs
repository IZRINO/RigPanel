//! End-to-end P6-C integration test driving:
//! `*.macro.luau` -> `WorkerMacroCompiler` (real `rigpanel-worker-fixture.exe`
//! Job-Object sandbox) -> `MacroLibrary` -> `BindingResolver` (including a
//! `Dormant` missing-key rule alongside `Active` rules) -> `IrRuntime`
//! (fake `HostInputSink` + fake `DevicePatchExecutor`, identical-model
//! `RawDeviceKey` isolation, and `release_all()` on pause/exit).
#![cfg(all(windows, feature = "test-fixtures"))]

use rigpanel_platform::{
    ApplyOutcome, ApplyState, BindingPermissions, BindingResolver, DataDir, DevicePatchExecutor,
    HostInputError, HostInputEvent, HostInputSink, IrRuntime, LogicalDeviceId, MacroCompileStatus,
    MacroEntryKind, MacroLibrary, OnlineDeviceSurface, PlannerPolicy, PlatformContext,
    RawDeviceKey, RawInputEvent, ResolverContext, RuleBindingState, TargetAvailability,
    WorkerMacroCompiler, compile_macro_with,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, CapabilityId, DeviceCategory, InputSurfaceSpec,
    InputTriggerSpec, PhysicalDeviceKey, Setting, SettingKey, SettingValue, TriggerSource, UsbId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn resolve_fixture_worker() -> PathBuf {
    static FIXTURE_WORKER: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE_WORKER
        .get_or_init(|| {
            if let Some(explicit) = std::env::var_os("RIGPANEL_TEST_WORKER_FIXTURE") {
                let path = PathBuf::from(explicit);
                assert!(
                    path.is_file(),
                    "RIGPANEL_TEST_WORKER_FIXTURE does not point to a file: {}",
                    path.display()
                );
                return path;
            }
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let status = Command::new("cargo")
                .current_dir(&workspace)
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "rigpanel-worker",
                    "--features",
                    "test-fixtures",
                    "--bin",
                    "rigpanel-worker-fixture",
                ])
                .status()
                .expect("failed to invoke cargo build for rigpanel-worker-fixture");
            assert!(status.success(), "building rigpanel-worker-fixture failed");
            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .map(|dir| {
                    if dir.is_absolute() {
                        dir
                    } else {
                        workspace.join(dir)
                    }
                })
                .unwrap_or_else(|| workspace.join("target"));
            let built = target_dir.join("debug").join("rigpanel-worker-fixture.exe");
            assert!(
                built.is_file(),
                "expected built fixture binary at {}",
                built.display()
            );
            built
        })
        .clone()
}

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
    let dev_a = RawDeviceKey::new(same_usb, 0x1001, 0xAAAA_1111);
    let dev_b = RawDeviceKey::new(same_usb, 0x1002, 0xBBBB_2222);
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
