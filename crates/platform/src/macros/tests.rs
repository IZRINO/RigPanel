use super::*;
use crate::DataDir;
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, CapabilityId, DeviceCategory, DeviceTargetMatcher,
    ExecutionPreference, InputSurfaceSpec, InputTriggerSpec, LogicalDeviceId, MACRO_IR_VERSION,
    MacroAction, MacroControlValue, MacroDeviceControlAction, MacroHidAction, MacroLayerAction,
    MacroOpKind, MacroProgram, MacroRule, MacroTriggerMode, OnboardMacroSpec, PhysicalDeviceKey,
    ReadbackRule, Setting, SettingKey, SettingValue, TriggerSource, UsbId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

fn input(id: &str) -> CanonicalInputId {
    CanonicalInputId::parse(id).unwrap()
}

fn mouse_id(name: &str) -> LogicalDeviceId {
    LogicalDeviceId::new(name)
}

fn dac_id() -> LogicalDeviceId {
    LogicalDeviceId::new("test.dac")
}

fn onboard_spec(max_events: u16) -> OnboardMacroSpec {
    OnboardMacroSpec {
        supported_ops: vec![
            MacroOpKind::KeyDown,
            MacroOpKind::KeyUp,
            MacroOpKind::KeyTap,
            MacroOpKind::Delay,
        ],
        supported_triggers: vec![MacroTriggerMode::OnceOnPress, MacroTriggerMode::HoldRepeat],
        max_slots: 4,
        max_events_per_slot: max_events,
        delay_granularity_ms: 1,
        max_delay_ms: 1000,
        readback: ReadbackRule::Exact,
    }
}

fn mouse_surface(
    id: &str,
    triggers: &[&str],
    onboard: Option<OnboardMacroSpec>,
    onboard_grant: bool,
) -> OnlineDeviceSurface {
    OnlineDeviceSurface {
        logical_device: mouse_id(id),
        physical_key: PhysicalDeviceKey::new(0x1111, 0x0001),
        category: DeviceCategory::Mouse,
        connected: true,
        verified: true,
        permissions: BindingPermissions {
            read: true,
            adjust: true,
            onboard: onboard_grant,
        },
        available_capabilities: BTreeSet::new(),
        input_surface: Some(InputSurfaceSpec {
            views: Vec::new(),
            triggers: triggers
                .iter()
                .map(|name| InputTriggerSpec {
                    input: input(name),
                    label: (*name).into(),
                    remappable: true,
                    source: TriggerSource::StandardHid,
                    view: None,
                    hotspot_polygon: Vec::new(),
                })
                .collect(),
        }),
        onboard_macro: onboard,
    }
}

fn dac_surface(adjust: bool, connected: bool) -> OnlineDeviceSurface {
    OnlineDeviceSurface {
        logical_device: dac_id(),
        physical_key: PhysicalDeviceKey::new(0x2222, 0x0002),
        category: DeviceCategory::DacAmp,
        connected,
        verified: connected,
        permissions: BindingPermissions {
            read: true,
            adjust,
            onboard: false,
        },
        available_capabilities: BTreeSet::from([
            CapabilityId::AudioDeviceMute,
            CapabilityId::AudioDeviceVolume,
        ]),
        input_surface: None,
        onboard_macro: None,
    }
}

fn hid_rule(id: &str, trigger: &str, preference: ExecutionPreference) -> MacroRule {
    MacroRule {
        id: id.into(),
        name: id.into(),
        trigger: input(trigger),
        modifiers: Vec::new(),
        layer: None,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        preference: Some(preference),
        actions: vec![
            MacroAction::Hid(MacroHidAction::KeyDown {
                input: input("LeftCtrl"),
            }),
            MacroAction::Hid(MacroHidAction::KeyTap {
                input: input("KeyC"),
                hold_ms: None,
            }),
            MacroAction::Hid(MacroHidAction::KeyUp {
                input: input("LeftCtrl"),
            }),
        ],
    }
}

fn device_rule(id: &str, trigger: &str, preference: ExecutionPreference) -> MacroRule {
    MacroRule {
        id: id.into(),
        name: id.into(),
        trigger: input(trigger),
        modifiers: Vec::new(),
        layer: None,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        preference: Some(preference),
        actions: vec![MacroAction::DeviceControl(
            MacroDeviceControlAction::DevicePatch {
                target: DeviceTargetMatcher {
                    logical_device_id: Some(dac_id()),
                    plugin_id: None,
                    category: None,
                },
                capability: CapabilityId::AudioDeviceMute,
                selector: None,
                value: MacroControlValue::Choice("toggle".into()),
            },
        )],
    }
}

fn mixed_rule(id: &str, trigger: &str, preference: ExecutionPreference) -> MacroRule {
    MacroRule {
        id: id.into(),
        name: id.into(),
        trigger: input(trigger),
        modifiers: Vec::new(),
        layer: None,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        preference: Some(preference),
        actions: vec![
            MacroAction::Hid(MacroHidAction::KeyTap {
                input: input("KeyA"),
                hold_ms: None,
            }),
            MacroAction::DeviceControl(MacroDeviceControlAction::DevicePatch {
                target: DeviceTargetMatcher {
                    logical_device_id: Some(dac_id()),
                    plugin_id: None,
                    category: None,
                },
                capability: CapabilityId::AudioDeviceMute,
                selector: None,
                value: MacroControlValue::Bool(true),
            }),
        ],
    }
}

#[derive(Default)]
struct RecordingHostSink {
    events: Vec<HostInputEvent>,
    held: BTreeSet<CanonicalInputId>,
}

impl HostInputSink for RecordingHostSink {
    fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError> {
        match &event {
            HostInputEvent::KeyDown(k) | HostInputEvent::MouseDown(k) => {
                self.held.insert(k.clone());
            }
            HostInputEvent::KeyUp(k) | HostInputEvent::MouseUp(k) => {
                self.held.remove(k);
            }
            HostInputEvent::MouseMoveRel { .. } | HostInputEvent::MouseWheel { .. } => {}
        }
        self.events.push(event);
        Ok(())
    }

    fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError> {
        let released: Vec<_> = self.held.iter().cloned().collect();
        self.held.clear();
        for item in &released {
            let ev = if item.is_standard_mouse_button() {
                HostInputEvent::MouseUp(item.clone())
            } else {
                HostInputEvent::KeyUp(item.clone())
            };
            self.events.push(ev);
        }
        Ok(released)
    }
}

struct RecordingDeviceExec {
    values: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
    ready: bool,
    writes: Vec<(LogicalDeviceId, SettingValue)>,
}

impl RecordingDeviceExec {
    fn new() -> Self {
        Self {
            values: BTreeMap::new(),
            ready: true,
            writes: Vec::new(),
        }
    }
}

impl DevicePatchExecutor for RecordingDeviceExec {
    fn check_target(&self, _target: &LogicalDeviceId, _key: &SettingKey) -> TargetAvailability {
        if self.ready {
            TargetAvailability::Ready
        } else {
            TargetAvailability::Offline
        }
    }

    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        Ok(self.values.get(&(target.clone(), key.clone())).cloned())
    }

    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome {
        self.writes.push((target.clone(), value.clone()));
        self.values
            .insert((target.clone(), value.key()), value.clone());
        ApplyOutcome::verified(value.clone())
    }
}

#[test]
fn execution_planner_covers_entire_adr0016_matrix_and_forbids_silent_fallback() {
    let mouse_ok = mouse_surface(
        "test.mouse",
        &["mouse_forward"],
        Some(onboard_spec(16)),
        true,
    );
    let mouse_no_grant = mouse_surface(
        "test.mouse",
        &["mouse_forward"],
        Some(onboard_spec(16)),
        false,
    );
    let mouse_no_onboard = mouse_surface("test.mouse", &["mouse_forward"], None, false);
    let dac_ok = dac_surface(true, true);
    let trigger_src = vec![mouse_id("test.mouse")];

    let no_fb = PlannerPolicy {
        default_preference: ExecutionPreference::OnboardOnly,
        allow_host_fallback_on_prefer_onboard: false,
        explicit_onboard_when_host_allowed: false,
    };
    let with_fb = PlannerPolicy {
        default_preference: ExecutionPreference::OnboardOnly,
        allow_host_fallback_on_prefer_onboard: true,
        explicit_onboard_when_host_allowed: false,
    };
    let explicit_onboard = PlannerPolicy {
        default_preference: ExecutionPreference::OnboardOnly,
        allow_host_fallback_on_prefer_onboard: true,
        explicit_onboard_when_host_allowed: true,
    };

    // Pure device control rows
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &device_rule("r", "mouse_forward", ExecutionPreference::OnboardOnly),
            &[mouse_ok.clone(), dac_ok.clone()],
            &trigger_src,
            no_fb
        ),
        PlannedOutcome::Blocked(BlockReason::CrossDeviceNotOnboard)
    ));
    for pref in [
        ExecutionPreference::DeviceControlOnly,
        ExecutionPreference::PreferOnboard,
        ExecutionPreference::HostFallbackAllowed,
    ] {
        assert!(matches!(
            ExecutionPlanner::plan_rule(
                &device_rule("r", "mouse_forward", pref),
                &[mouse_ok.clone(), dac_ok.clone()],
                &trigger_src,
                no_fb
            ),
            PlannedOutcome::Planned(ExecutionRoute::DeviceControl { .. })
        ));
    }

    // Pure HID: OnboardOnly feasible -> OnboardFirmware; infeasible -> Blocked (NEVER HostOs)
    let ok_plan = ExecutionPlanner::plan_rule(
        &hid_rule("r", "mouse_forward", ExecutionPreference::OnboardOnly),
        std::slice::from_ref(&mouse_ok),
        &trigger_src,
        with_fb,
    );
    let PlannedOutcome::Planned(ok_route) = ok_plan else {
        panic!("expected OnboardFirmware");
    };
    assert_eq!(ok_route.badge(), BackendBadge::OnboardFirmware);
    assert!(!ok_route.requires_anti_cheat_disclaimer());

    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::OnboardOnly),
            std::slice::from_ref(&mouse_no_grant),
            &trigger_src,
            with_fb
        ),
        PlannedOutcome::Blocked(BlockReason::OnboardUnavailable(
            OnboardIncompatibility::MissingOnboardGrant
        ))
    ));
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::OnboardOnly),
            std::slice::from_ref(&mouse_no_onboard),
            &trigger_src,
            with_fb
        ),
        PlannedOutcome::Blocked(BlockReason::OnboardUnavailable(
            OnboardIncompatibility::NoOnboardCapability
        ))
    ));

    // Pure HID: Onboard compile/write failure NEVER falls back to HostOSBackend
    let failure =
        ExecutionPlanner::handle_onboard_failure(&ok_route, CapabilityError::ReadbackMismatch);
    assert!(!failure.fallback_to_host);

    // Pure HID: PreferOnboard feasible -> OnboardFirmware
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::PreferOnboard),
            std::slice::from_ref(&mouse_ok),
            &trigger_src,
            with_fb
        ),
        PlannedOutcome::Planned(ExecutionRoute::OnboardFirmware { .. })
    ));
    // PreferOnboard infeasible -> Blocked unless user explicitly allows host fallback
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::PreferOnboard),
            std::slice::from_ref(&mouse_no_onboard),
            &trigger_src,
            no_fb
        ),
        PlannedOutcome::Blocked(BlockReason::HostFallbackNotAllowed(
            OnboardIncompatibility::NoOnboardCapability
        ))
    ));
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::PreferOnboard),
            std::slice::from_ref(&mouse_no_onboard),
            &trigger_src,
            with_fb
        ),
        PlannedOutcome::Planned(ExecutionRoute::HostOs)
    ));

    // Pure HID: DeviceControlOnly -> Blocked
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule("r", "mouse_forward", ExecutionPreference::DeviceControlOnly),
            std::slice::from_ref(&mouse_ok),
            &trigger_src,
            with_fb
        ),
        PlannedOutcome::Blocked(BlockReason::HostInjectionDisabled)
    ));

    // Pure HID: HostFallbackAllowed -> HostOs (or Onboard when explicitly requested)
    let PlannedOutcome::Planned(host_route) = ExecutionPlanner::plan_rule(
        &hid_rule(
            "r",
            "mouse_forward",
            ExecutionPreference::HostFallbackAllowed,
        ),
        std::slice::from_ref(&mouse_ok),
        &trigger_src,
        with_fb,
    ) else {
        panic!("expected HostOs");
    };
    assert_eq!(host_route.badge(), BackendBadge::HostSimulation);
    assert!(host_route.requires_anti_cheat_disclaimer());
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &hid_rule(
                "r",
                "mouse_forward",
                ExecutionPreference::HostFallbackAllowed
            ),
            std::slice::from_ref(&mouse_ok),
            &trigger_src,
            explicit_onboard
        ),
        PlannedOutcome::Planned(ExecutionRoute::OnboardFirmware { .. })
    ));

    // Mixed rows
    for pref in [
        ExecutionPreference::OnboardOnly,
        ExecutionPreference::PreferOnboard,
        ExecutionPreference::DeviceControlOnly,
    ] {
        assert!(matches!(
            ExecutionPlanner::plan_rule(
                &mixed_rule("r", "mouse_forward", pref),
                &[mouse_ok.clone(), dac_ok.clone()],
                &trigger_src,
                with_fb
            ),
            PlannedOutcome::Blocked(BlockReason::MixedRequiresHostFallback)
        ));
    }
    let PlannedOutcome::Planned(mixed_route) = ExecutionPlanner::plan_rule(
        &mixed_rule(
            "r",
            "mouse_forward",
            ExecutionPreference::HostFallbackAllowed,
        ),
        &[mouse_ok, dac_ok],
        &trigger_src,
        with_fb,
    ) else {
        panic!("expected HostAndDeviceControl");
    };
    assert_eq!(mixed_route.badge(), BackendBadge::HostAndDeviceControl);
    assert!(mixed_route.requires_anti_cheat_disclaimer());
}

#[test]
fn binding_resolver_degrades_missing_keys_to_dormant_and_recovers_on_hotplug() {
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "Portable".into(),
        description: None,
        rules: vec![
            hid_rule(
                "aux_rule",
                "mouse_aux:4",
                ExecutionPreference::HostFallbackAllowed,
            ),
            device_rule(
                "fwd_rule",
                "mouse_forward",
                ExecutionPreference::DeviceControlOnly,
            ),
        ],
    };

    // Mouse without mouse_aux:4 -> aux_rule Dormant, sibling fwd_rule still Active!
    let ctx_without_aux = ResolverContext {
        devices: vec![
            mouse_surface("test.mouse", &["mouse_forward"], None, false),
            dac_surface(true, true),
        ],
        ..Default::default()
    };
    let resolved = BindingResolver::resolve(&program, &ctx_without_aux);
    assert_eq!(
        resolved[0].state,
        RuleBindingState::Dormant {
            missing_input: input("mouse_aux:4")
        }
    );
    assert!(matches!(
        resolved[1].state,
        RuleBindingState::Active {
            route: ExecutionRoute::DeviceControl { .. }
        }
    ));

    // Hotplug mouse WITH mouse_aux:4 -> auto-recovers to Active!
    let ctx_with_aux = ResolverContext {
        devices: vec![
            mouse_surface("test.mouse", &["mouse_forward", "mouse_aux:4"], None, false),
            dac_surface(true, true),
        ],
        ..Default::default()
    };
    let recovered = BindingResolver::resolve(&program, &ctx_with_aux);
    assert!(matches!(
        recovered[0].state,
        RuleBindingState::Active {
            route: ExecutionRoute::HostOs
        }
    ));
    assert!(matches!(
        recovered[1].state,
        RuleBindingState::Active {
            route: ExecutionRoute::DeviceControl { .. }
        }
    ));

    // Foreground pause suspends HostOSBackend rules, keeps DeviceControl active.
    let mut ctx_paused = ctx_with_aux;
    ctx_paused.foreground_paused = true;
    let paused = BindingResolver::resolve(&program, &ctx_paused);
    assert_eq!(
        paused[0].state,
        RuleBindingState::Suspended {
            reason: SuspendReason::ForegroundPolicy
        }
    );
    assert!(matches!(
        paused[1].state,
        RuleBindingState::Active {
            route: ExecutionRoute::DeviceControl { .. }
        }
    ));
}

#[test]
fn ir_runtime_isolates_two_identical_model_devices() {
    let dev_a = RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x1111,
            pid: 0x0001,
        }),
        device_handle: 100,
        path_hash: 1,
    };
    let dev_b = RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x1111,
            pid: 0x0001,
        }),
        device_handle: 200,
        path_hash: 2,
    };

    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "Iso".into(),
        description: None,
        rules: vec![
            MacroRule {
                id: "mod_combo".into(),
                name: "Ctrl+Forward".into(),
                trigger: input("mouse_forward"),
                modifiers: vec![input("LeftCtrl")],
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyZ"),
                    hold_ms: None,
                })],
            },
            MacroRule {
                id: "layer_hold".into(),
                name: "Momentary".into(),
                trigger: input("mouse_back"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Layer(MacroLayerAction::LayerMomentary {
                    layer: 1,
                })],
            },
        ],
    };

    let ctx = ResolverContext {
        devices: vec![mouse_surface(
            "test.mouse",
            &["mouse_forward", "mouse_back"],
            None,
            false,
        )],
        ..Default::default()
    };
    let resolved = BindingResolver::resolve(&program, &ctx);
    let mut runtime = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    runtime.load_resolved(program, &resolved, ctx.devices, &mut sink);

    let t0 = Instant::now();
    // Hold LeftCtrl and activate momentary layer 1 on dev_a only.
    runtime.handle_input(
        RawInputEvent {
            device: dev_a,
            input: input("LeftCtrl"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    runtime.handle_input(
        RawInputEvent {
            device: dev_a,
            input: input("mouse_back"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(runtime.active_layer_for(dev_a), 1);
    assert_eq!(runtime.active_layer_for(dev_b), 0);

    // Pressing mouse_forward on dev_b must NOT inherit dev_a's LeftCtrl!
    runtime.handle_input(
        RawInputEvent {
            device: dev_b,
            input: input("mouse_forward"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert!(sink.events.is_empty());

    // Pressing mouse_forward on dev_a triggers KeyZ.
    runtime.handle_input(
        RawInputEvent {
            device: dev_a,
            input: input("mouse_forward"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(
        sink.events,
        vec![
            HostInputEvent::KeyDown(input("KeyZ")),
            HostInputEvent::KeyUp(input("KeyZ")),
        ]
    );
}

#[test]
fn ir_runtime_releases_all_stuck_keys_on_pause_foreground_disconnect_and_exit() {
    let dev = RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x1111,
            pid: 0x0001,
        }),
        device_handle: 1,
        path_hash: 1,
    };
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "Hold".into(),
        description: None,
        rules: vec![MacroRule {
            id: "hold_shift".into(),
            name: "Hold Shift".into(),
            trigger: input("mouse_forward"),
            modifiers: Vec::new(),
            layer: None,
            trigger_mode: MacroTriggerMode::WhileHeld,
            repeat_interval_ms: None,
            repeat_count: None,
            preference: Some(ExecutionPreference::HostFallbackAllowed),
            actions: vec![
                MacroAction::Hid(MacroHidAction::KeyDown {
                    input: input("LeftShift"),
                }),
                MacroAction::Hid(MacroHidAction::Delay { ms: 50 }),
                MacroAction::Hid(MacroHidAction::KeyUp {
                    input: input("LeftShift"),
                }),
            ],
        }],
    };
    let ctx = ResolverContext {
        devices: vec![mouse_surface("test.mouse", &["mouse_forward"], None, false)],
        ..Default::default()
    };
    let resolved = BindingResolver::resolve(&program, &ctx);
    let t0 = Instant::now();

    let press_and_verify =
        |runtime: &mut IrRuntime, sink: &mut RecordingHostSink, exec: &mut RecordingDeviceExec| {
            runtime.handle_input(
                RawInputEvent {
                    device: dev,
                    input: input("mouse_forward"),
                    pressed: true,
                    timestamp: t0,
                },
                sink,
                exec,
            );
            assert_eq!(runtime.held_host_inputs(), vec![input("LeftShift")]);
            assert!(sink.held.contains(&input("LeftShift")));
            assert_eq!(
                runtime.next_deadline(),
                Some(t0 + Duration::from_millis(50))
            );
        };

    // 1. Global pause
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program.clone(), &resolved, ctx.devices.clone(), &mut sink);
    press_and_verify(&mut rt, &mut sink, &mut exec);
    rt.set_paused(true, &mut sink);
    assert!(rt.held_host_inputs().is_empty());
    assert!(sink.held.is_empty());
    assert_eq!(rt.next_deadline(), None);

    // 2. Foreground suspend
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program.clone(), &resolved, ctx.devices.clone(), &mut sink);
    press_and_verify(&mut rt, &mut sink, &mut exec);
    rt.set_foreground_paused(true, &mut sink);
    assert!(rt.held_host_inputs().is_empty());
    assert!(sink.held.is_empty());
    assert_eq!(rt.next_deadline(), None);

    // 3. Device disconnect
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program.clone(), &resolved, ctx.devices.clone(), &mut sink);
    press_and_verify(&mut rt, &mut sink, &mut exec);
    rt.on_device_disconnected(dev, &mut sink);
    assert!(rt.held_host_inputs().is_empty());
    assert!(sink.held.is_empty());
    assert_eq!(rt.next_deadline(), None);

    // 4. Shutdown / exit
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program, &resolved, ctx.devices, &mut sink);
    press_and_verify(&mut rt, &mut sink, &mut exec);
    rt.shutdown(&mut sink);
    assert!(rt.held_host_inputs().is_empty());
    assert!(sink.held.is_empty());
    assert_eq!(rt.next_deadline(), None);
}

#[test]
fn ir_runtime_device_control_toggle_has_zero_os_injection_and_repeat_modes_work() {
    let dev = RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x1111,
            pid: 0x0001,
        }),
        device_handle: 1,
        path_hash: 1,
    };
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "CtrlAndRepeat".into(),
        description: None,
        rules: vec![
            device_rule(
                "mute_dac",
                "mouse_forward",
                ExecutionPreference::DeviceControlOnly,
            ),
            MacroRule {
                id: "burst".into(),
                name: "Repeat3".into(),
                trigger: input("mouse_back"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::RepeatCount,
                repeat_interval_ms: Some(10),
                repeat_count: Some(3),
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyQ"),
                    hold_ms: None,
                })],
            },
        ],
    };
    let ctx = ResolverContext {
        devices: vec![
            mouse_surface("test.mouse", &["mouse_forward", "mouse_back"], None, false),
            dac_surface(true, true),
        ],
        ..Default::default()
    };
    let resolved = BindingResolver::resolve(&program, &ctx);
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    let mute_key = SettingKey::Standard(CapabilityId::AudioDeviceMute);
    exec.values.insert(
        (dac_id(), mute_key.clone()),
        SettingValue::Standard(Setting::DeviceMute(false)),
    );
    rt.load_resolved(program, &resolved, ctx.devices, &mut sink);

    let t0 = Instant::now();
    // DeviceControl toggle -> zero OS injection!
    let ev = rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("mouse_forward"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert!(sink.events.is_empty());
    assert_eq!(ev.device_dispatches.len(), 1);
    assert_eq!(ev.device_dispatches[0].outcome.state, ApplyState::Verified);
    assert_eq!(
        exec.values.get(&(dac_id(), mute_key)),
        Some(&SettingValue::Standard(Setting::DeviceMute(true)))
    );

    // RepeatCount=3 spaced by 10ms using exact monotonic deadline queue.
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("mouse_back"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(sink.events.len(), 2);
    assert_eq!(rt.next_deadline(), Some(t0 + Duration::from_millis(10)));
    rt.advance_to(t0 + Duration::from_millis(10), &mut sink, &mut exec);
    assert_eq!(sink.events.len(), 4);
    assert_eq!(rt.next_deadline(), Some(t0 + Duration::from_millis(20)));
    rt.advance_to(t0 + Duration::from_millis(20), &mut sink, &mut exec);
    assert_eq!(sink.events.len(), 6);
    assert_eq!(rt.next_deadline(), None);
}

#[test]
fn macro_library_persists_visual_and_luau_entries_with_zero_mlua() {
    struct StubCompiler {
        program: Result<MacroProgram, MacroCompileError>,
    }
    impl MacroCompileBackend for StubCompiler {
        fn compile_luau(
            &self,
            _source: &str,
            _timeout: Duration,
        ) -> Result<MacroProgram, MacroCompileError> {
            self.program.clone()
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let data_dir = DataDir::from_local_app_data(temp.path()).unwrap();
    let lib = MacroLibrary::from_data_dir(&data_dir);
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "Copy".into(),
        description: None,
        rules: vec![hid_rule(
            "copy",
            "mouse_forward",
            ExecutionPreference::HostFallbackAllowed,
        )],
    };

    let visual = MacroLibraryEntry {
        schema_version: MACRO_LIBRARY_SCHEMA_VERSION,
        id: "visual-copy".into(),
        name: "Visual Copy".into(),
        entry: MacroEntryKind::Visual {
            program: program.clone(),
        },
    };
    lib.save(&visual).unwrap();
    assert_eq!(lib.load("visual-copy").unwrap(), visual);

    let ok_backend = StubCompiler {
        program: Ok(program.clone()),
    };
    let compiled = lib
        .compile_and_save_luau(
            "luau-copy",
            "Luau Copy",
            "return macro.program({})",
            &ok_backend,
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(compiled.active_program(), Some(&program));
    assert_eq!(lib.load("luau-copy").unwrap(), compiled);

    let err_backend = StubCompiler {
        program: Err(MacroCompileError::new("forbidden global: os")),
    };
    let failed = lib
        .compile_and_save_luau(
            "luau-bad",
            "Luau Bad",
            "os.execute('whoami')",
            &err_backend,
            Duration::from_secs(1),
        )
        .unwrap();
    assert!(failed.active_program().is_none());
    assert!(matches!(
        failed.entry,
        MacroEntryKind::LuauScript {
            compile_status: MacroCompileStatus::Failed { .. },
            ..
        }
    ));
    assert_eq!(lib.list().unwrap().len(), 3);
}

#[test]
fn ir_runtime_covers_hold_toggle_any_key_on_release_and_layers() {
    let dev = RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x1111,
            pid: 0x0001,
        }),
        device_handle: 7,
        path_hash: 7,
    };
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "ModesAndLayers".into(),
        description: None,
        rules: vec![
            MacroRule {
                id: "hold_rep".into(),
                name: "HoldRepeat".into(),
                trigger: input("KeyA"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::HoldRepeat,
                repeat_interval_ms: Some(15),
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyH"),
                    hold_ms: None,
                })],
            },
            MacroRule {
                id: "tog_rep".into(),
                name: "ToggleRepeat".into(),
                trigger: input("KeyB"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::ToggleRepeat,
                repeat_interval_ms: Some(20),
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyT"),
                    hold_ms: None,
                })],
            },
            MacroRule {
                id: "tog_any".into(),
                name: "ToggleAnyKey".into(),
                trigger: input("KeyC"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::ToggleAnyKey,
                repeat_interval_ms: Some(25),
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyY"),
                    hold_ms: None,
                })],
            },
            MacroRule {
                id: "on_rel".into(),
                name: "OnRelease".into(),
                trigger: input("KeyD"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnRelease,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                    input: input("KeyR"),
                    hold_ms: None,
                })],
            },
            MacroRule {
                id: "lay_tog".into(),
                name: "LayerToggle".into(),
                trigger: input("KeyE"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Layer(MacroLayerAction::LayerToggle {
                    layer: 2,
                })],
            },
            MacroRule {
                id: "lay_set".into(),
                name: "LayerSet".into(),
                trigger: input("KeyF"),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Layer(MacroLayerAction::LayerSet { layer: 3 })],
            },
        ],
    };
    let ctx = ResolverContext::default();
    let resolved = BindingResolver::resolve(&program, &ctx);
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program, &resolved, Vec::new(), &mut sink);
    let t0 = Instant::now();

    // HoldRepeat: fires on press, repeats at +15ms, stops on release.
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyA"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(sink.events.len(), 2);
    rt.advance_to(t0 + Duration::from_millis(15), &mut sink, &mut exec);
    assert_eq!(sink.events.len(), 4);
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyA"),
            pressed: false,
            timestamp: t0 + Duration::from_millis(20),
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.next_deadline(), None);

    // ToggleRepeat: starts on press, stops on second press of same key.
    sink.events.clear();
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyB"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(sink.events.len(), 2);
    rt.advance_to(t0 + Duration::from_millis(20), &mut sink, &mut exec);
    assert_eq!(sink.events.len(), 4);
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyB"),
            pressed: true,
            timestamp: t0 + Duration::from_millis(25),
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.next_deadline(), None);

    // ToggleAnyKey: cancelled by pressing ANY other key on the same device.
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyC"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert!(rt.next_deadline().is_some());
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyZ"),
            pressed: true,
            timestamp: t0 + Duration::from_millis(5),
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.next_deadline(), None);

    // OnRelease: silent on press, fires on release.
    sink.events.clear();
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyD"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert!(sink.events.is_empty());
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyD"),
            pressed: false,
            timestamp: t0 + Duration::from_millis(5),
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(
        sink.events,
        vec![
            HostInputEvent::KeyDown(input("KeyR")),
            HostInputEvent::KeyUp(input("KeyR"))
        ]
    );

    // LayerToggle & LayerSet
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyE"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.active_layer_for(dev), 2);
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyE"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.active_layer_for(dev), 0);
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyE"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.active_layer_for(dev), 2);
    rt.handle_input(
        RawInputEvent {
            device: dev,
            input: input("KeyF"),
            pressed: true,
            timestamp: t0,
        },
        &mut sink,
        &mut exec,
    );
    assert_eq!(rt.active_layer_for(dev), 3);
}

#[test]
fn ir_runtime_drops_synthetic_unattributed_events_with_zero_self_trigger() {
    let synthetic = RawDeviceKey {
        usb: None,
        device_handle: 0,
        path_hash: 0,
    };
    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "NoSelfTrigger".into(),
        description: None,
        rules: vec![hid_rule(
            "tap_c",
            "KeyA",
            ExecutionPreference::HostFallbackAllowed,
        )],
    };
    let ctx = ResolverContext::default();
    let resolved = BindingResolver::resolve(&program, &ctx);
    let mut rt = IrRuntime::new();
    let mut sink = RecordingHostSink::default();
    let mut exec = RecordingDeviceExec::new();
    rt.load_resolved(program, &resolved, Vec::new(), &mut sink);

    let events = rt.handle_input(
        RawInputEvent {
            device: synthetic,
            input: input("KeyA"),
            pressed: true,
            timestamp: Instant::now(),
        },
        &mut sink,
        &mut exec,
    );
    assert!(sink.events.is_empty());
    assert!(rt.held_host_inputs().is_empty());
    assert!(events.released_inputs.is_empty());
    assert!(events.host_errors.is_empty());
}

#[test]
fn planner_blocks_unsupported_device_control_capability_and_onboard_failure_never_falls_back() {
    let mouse_ok = mouse_surface(
        "test.mouse",
        &["mouse_forward"],
        Some(onboard_spec(16)),
        true,
    );
    let mut dac_missing_cap = dac_surface(true, true);
    dac_missing_cap.available_capabilities.clear();
    let dac_with_cap = dac_surface(true, true);
    let trigger_src = vec![mouse_id("test.mouse")];
    let rule = device_rule(
        "mute_rule",
        "mouse_forward",
        ExecutionPreference::DeviceControlOnly,
    );

    assert_eq!(
        ExecutionPlanner::plan_rule(
            &rule,
            &[mouse_ok.clone(), dac_missing_cap],
            &trigger_src,
            PlannerPolicy::default(),
        ),
        PlannedOutcome::Blocked(BlockReason::CapabilityUnsupported {
            device: dac_id(),
            capability: CapabilityId::AudioDeviceMute,
        })
    );
    assert!(matches!(
        ExecutionPlanner::plan_rule(
            &rule,
            &[mouse_ok.clone(), dac_with_cap],
            &trigger_src,
            PlannerPolicy::default(),
        ),
        PlannedOutcome::Planned(ExecutionRoute::DeviceControl { .. })
    ));

    // Onboard flash failure reports fallback_to_host == false via flash_onboard_rule.
    let onboard_program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "Onboard".into(),
        description: None,
        rules: vec![hid_rule(
            "ob_rule",
            "mouse_forward",
            ExecutionPreference::OnboardOnly,
        )],
    };
    let resolved = BindingResolver::resolve(
        &onboard_program,
        &ResolverContext {
            devices: vec![mouse_ok],
            ..Default::default()
        },
    );
    let mut exec = RecordingDeviceExec::new();
    let results = apply_onboard_rules(&resolved, |_| Some(0), &mut exec);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].outcome.state, ApplyState::NotExecuted);
    let action = results[0].failure_action.as_ref().expect("failure action");
    assert!(!action.fallback_to_host);

    // Typed release reasons carry Chinese display labels.
    assert_eq!(MacroReleaseReason::WindowClose.display_label(), "窗口关闭");
    assert_eq!(MacroReleaseReason::PowerSuspend.display_label(), "系统休眠");
    assert_eq!(MacroReleaseReason::Shutdown.display_label(), "程序退出");
    assert_eq!(MacroReleaseReason::GlobalPause.display_label(), "全局暂停");
    assert_eq!(
        MacroReleaseReason::ForegroundPause.display_label(),
        "前台策略暂停"
    );
    assert_eq!(
        MacroReleaseReason::DeviceDisconnect.display_label(),
        "设备断开"
    );
    assert_eq!(
        MacroReleaseReason::ManualRelease.display_label(),
        "手动释放"
    );
}
