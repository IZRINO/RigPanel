//! End-to-end isolation tests for `Operation::CompileMacro` running against the
//! real `rigpanel-worker.exe` binary inside a Windows Job Object.

#[cfg(windows)]
mod suite {
    use rigpanel_plugin_api::{
        CanonicalInputId, CapabilityId, DeviceCategory, DeviceTargetMatcher, ExecutionPreference,
        MACRO_IR_VERSION, MacroAction, MacroControlValue, MacroDeviceControlAction, MacroHidAction,
        MacroProgram, MacroRule, MacroTriggerMode,
    };
    use rigpanel_plugin_host::{HostError, MAX_REQUEST_BYTES, compile_macro_luau_with_executable};
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const WORKER_EXE: &str = env!("CARGO_BIN_EXE_rigpanel-worker");

    fn worker_path() -> &'static Path {
        Path::new(WORKER_EXE)
    }

    fn valid_script() -> &'static str {
        r#"
            return macro.program({
                ir_version = 1,
                name = "Worker Compile",
                rules = {
                    macro.rule({
                        id = "mute_dac",
                        name = "Mute DAC",
                        trigger = macro.input("mouse_aux:1"),
                        trigger_mode = "once_on_press",
                        preference = "device_control_only",
                        actions = {
                            macro.device_patch({
                                target = { category = "dac_amp" },
                                capability = "audio.device.mute",
                                value = "toggle",
                            })
                        },
                    }),
                    macro.rule({
                        id = "copy_chord",
                        name = "Copy",
                        trigger = "mouse_forward",
                        trigger_mode = "once_on_press",
                        preference = "prefer_onboard",
                        actions = {
                            macro.key_down("LeftCtrl"),
                            macro.key_tap("KeyC"),
                            macro.delay(15),
                            macro.key_up("LeftCtrl"),
                        },
                    }),
                },
            })
        "#
    }

    #[test]
    fn real_worker_compiles_macro_luau_to_exact_ir() {
        let expected = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "Worker Compile".into(),
            description: None,
            rules: vec![
                MacroRule {
                    id: "mute_dac".into(),
                    name: "Mute DAC".into(),
                    trigger: CanonicalInputId::parse("mouse_aux:1").unwrap(),
                    modifiers: Vec::new(),
                    layer: None,
                    trigger_mode: MacroTriggerMode::OnceOnPress,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    preference: Some(ExecutionPreference::DeviceControlOnly),
                    actions: vec![MacroAction::DeviceControl(
                        MacroDeviceControlAction::DevicePatch {
                            target: DeviceTargetMatcher {
                                logical_device_id: None,
                                plugin_id: None,
                                category: Some(DeviceCategory::DacAmp),
                            },
                            capability: CapabilityId::AudioDeviceMute,
                            selector: None,
                            value: MacroControlValue::Choice("toggle".into()),
                        },
                    )],
                },
                MacroRule {
                    id: "copy_chord".into(),
                    name: "Copy".into(),
                    trigger: CanonicalInputId::parse("mouse_forward").unwrap(),
                    modifiers: Vec::new(),
                    layer: None,
                    trigger_mode: MacroTriggerMode::OnceOnPress,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    preference: Some(ExecutionPreference::PreferOnboard),
                    actions: vec![
                        MacroAction::Hid(MacroHidAction::KeyDown {
                            input: CanonicalInputId::parse("LeftCtrl").unwrap(),
                        }),
                        MacroAction::Hid(MacroHidAction::KeyTap {
                            input: CanonicalInputId::parse("KeyC").unwrap(),
                            hold_ms: None,
                        }),
                        MacroAction::Hid(MacroHidAction::Delay { ms: 15 }),
                        MacroAction::Hid(MacroHidAction::KeyUp {
                            input: CanonicalInputId::parse("LeftCtrl").unwrap(),
                        }),
                    ],
                },
            ],
        };
        let compiled = compile_macro_luau_with_executable(
            worker_path(),
            valid_script(),
            Duration::from_secs(5),
        )
        .expect("worker compiles valid macro script");
        assert_eq!(compiled, expected);
    }

    #[test]
    fn real_worker_rejects_invalid_scripts_and_bounds() {
        let oversized = " ".repeat(MAX_REQUEST_BYTES + 1);
        assert!(matches!(
            compile_macro_luau_with_executable(worker_path(), &oversized, Duration::from_secs(2)),
            Err(HostError::RequestTooLarge)
        ));

        assert!(matches!(
            compile_macro_luau_with_executable(worker_path(), valid_script(), Duration::ZERO),
            Err(HostError::TimedOut)
        ));

        let vk_script = r#"
            return macro.program({
                ir_version = 1,
                name = "Bad VK",
                rules = {
                    macro.rule({
                        id = "r1",
                        name = "VK",
                        trigger = "mouse_back",
                        trigger_mode = "once_on_press",
                        actions = { macro.key_tap("VK_RETURN") },
                    })
                },
            })
        "#;
        assert!(matches!(
            compile_macro_luau_with_executable(worker_path(), vk_script, Duration::from_secs(5)),
            Err(HostError::OperationFailed)
        ));

        let huge_output = r#"
            local actions = {}
            for i = 1, 256 do
                actions[i] = macro.key_tap("KeyA", 1)
            end
            local rules = {}
            for r = 1, 10 do
                rules[r] = macro.rule({
                    id = "rule_" .. tostring(r),
                    name = "Rule " .. tostring(r),
                    trigger = "mouse_back",
                    trigger_mode = "once_on_press",
                    actions = actions,
                })
            end
            return macro.program({
                ir_version = 1,
                name = "Too Big",
                rules = rules,
            })
        "#;
        assert!(matches!(
            compile_macro_luau_with_executable(worker_path(), huge_output, Duration::from_secs(5)),
            Err(HostError::ResponseTooLarge)
        ));
    }

    #[test]
    fn real_worker_kills_infinite_loop_and_oom_with_zero_side_effects() {
        let start = Instant::now();
        let loop_err = compile_macro_luau_with_executable(
            worker_path(),
            "while true do end",
            Duration::from_millis(300),
        )
        .expect_err("infinite loop must time out");
        assert!(
            matches!(loop_err, HostError::TimedOut),
            "expected TimedOut, got {loop_err:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(3));

        let oom_script = r#"
            local t = {}
            local chunk = string.rep("X", 1024 * 1024)
            for i = 1, 32 do
                t[i] = chunk .. tostring(i)
            end
            return {}
        "#;
        let oom_err =
            compile_macro_luau_with_executable(worker_path(), oom_script, Duration::from_secs(5))
                .expect_err("32 MiB allocation must fail under 16 MiB Luau heap limit");
        assert!(
            matches!(oom_err, HostError::OperationFailed),
            "expected OperationFailed for OOM, got {oom_err:?}"
        );

        // Fresh worker immediately after loop kill & OOM still succeeds cleanly.
        let compiled = compile_macro_luau_with_executable(
            worker_path(),
            valid_script(),
            Duration::from_secs(5),
        )
        .expect("subsequent compile unaffected");
        assert_eq!(compiled.name, "Worker Compile");
    }

    #[test]
    fn real_worker_refuses_compile_macro_outside_job_object() {
        let body = valid_script().as_bytes();
        let mut frame = Vec::with_capacity(8 + body.len());
        frame.extend_from_slice(b"RGP0\x09\x00");
        frame.extend_from_slice(&(body.len() as u16).to_le_bytes());
        frame.extend_from_slice(body);

        let mut child = Command::new(worker_path())
            .arg("--rigpanel-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn worker");
        child.stdin.take().unwrap().write_all(&frame).unwrap();
        let output = child.wait_with_output().expect("wait worker");
        assert!(
            !output.status.success(),
            "CompileMacro must refuse execution outside the worker Job Object"
        );
        assert!(output.stdout.is_empty());
    }
}
