use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, GrantIdentity, InputSurfaceSpec, InputSurfaceView,
    InputTriggerSpec, LogicalDeviceId, MACRO_IR_VERSION, MacroAction, MacroControlValue,
    MacroDeviceControlAction, MacroHidAction, MacroOpKind, MacroProgram, MacroRule,
    MacroTriggerMode, OnboardMacroIr, OnboardMacroSpec, PatchSelector, PhysicalDeviceKey,
    ReadbackRule, SelectorKind, SessionBinding, TriggerBindingValue, TriggerSource, WorkerPoolKey,
};

fn atk_onboard_spec() -> OnboardMacroSpec {
    OnboardMacroSpec {
        supported_ops: vec![
            MacroOpKind::KeyDown,
            MacroOpKind::KeyUp,
            MacroOpKind::MouseDown,
            MacroOpKind::MouseUp,
            MacroOpKind::Delay,
        ],
        supported_triggers: vec![
            MacroTriggerMode::HoldRepeat,
            MacroTriggerMode::ToggleRepeat,
            MacroTriggerMode::ToggleAnyKey,
            MacroTriggerMode::RepeatCount,
        ],
        max_slots: 12,
        max_events_per_slot: 70,
        delay_granularity_ms: 1,
        max_delay_ms: 65_535,
        readback: ReadbackRule::Normalized,
    }
}

#[test]
fn canonical_input_id_accepts_hid_names_and_rejects_vk_or_vendor_codes() {
    for valid in [
        "mouse_left",
        "mouse_right",
        "mouse_middle",
        "mouse_back",
        "mouse_forward",
        "wheel_up",
        "KeyA",
        "Digit0",
        "F12",
        "LeftCtrl",
        "MediaPlayPause",
        "mouse_aux:0",
        "mouse_aux:255",
        "device_aux:1",
        "encoder_cw:0",
        "encoder_ccw:2",
        "encoder_press:3",
    ] {
        let id = CanonicalInputId::parse(valid).unwrap();
        assert_eq!(id.as_str(), valid);
    }

    for invalid in [
        "",
        "VK_A",
        "vk_lbutton",
        "Vk_Space",
        "0x41",
        "mouse_aux:",
        "mouse_aux:01",
        "mouse_aux:256",
        "mouse_aux:-1",
        "encoder_cw:abc",
        "mouse left",
        "KeyA\n",
        "unknown_vendor_key",
    ] {
        assert_eq!(
            CanonicalInputId::parse(invalid).unwrap_err(),
            CapabilityError::ConstraintViolation,
            "expected rejection for {invalid:?}"
        );
    }
}

#[test]
fn patch_selector_and_input_surface_validation_enforce_bounds() {
    let input = CanonicalInputId::parse("mouse_back").unwrap();
    let selector = PatchSelector::Trigger {
        input: input.clone(),
        profile: Some(0),
        layer: None,
    };
    assert_eq!(selector.kind(), SelectorKind::Trigger);
    assert_eq!(selector.validate(), Ok(()));

    let valid_surface = InputSurfaceSpec {
        views: vec![InputSurfaceView {
            id: "top".into(),
            image: "assets/preview-top.webp".into(),
        }],
        triggers: vec![InputTriggerSpec {
            input: input.clone(),
            label: "侧键后退".into(),
            remappable: true,
            source: TriggerSource::StandardHid,
            view: Some("top".into()),
            hotspot_polygon: vec![[0.1, 0.2], [0.3, 0.2], [0.3, 0.4], [0.1, 0.4]],
        }],
    };
    assert_eq!(valid_surface.validate(), Ok(()));

    let mut bad_polygon = valid_surface.clone();
    bad_polygon.triggers[0].hotspot_polygon = vec![[0.1, 0.1], [0.5, 0.5]];
    assert_eq!(
        bad_polygon.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    bad_polygon.triggers[0].hotspot_polygon = vec![[0.1, 0.1], [1.2, 0.1], [0.2, 0.5]];
    assert_eq!(
        bad_polygon.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    bad_polygon.triggers[0].hotspot_polygon = vec![[0.1, 0.1], [0.5, 0.5], [0.9, 0.9]];
    assert_eq!(
        bad_polygon.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    bad_polygon.triggers[0].hotspot_polygon = vec![[f32::NAN, 0.1], [0.2, 0.1], [0.2, 0.3]];
    assert_eq!(
        bad_polygon.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut missing_view = valid_surface.clone();
    missing_view.triggers[0].view = Some("side".into());
    assert_eq!(
        missing_view.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut bad_image = valid_surface;
    bad_image.views[0].image = "assets/../escape.png".into();
    assert_eq!(
        bad_image.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );
}

#[test]
fn macro_program_and_onboard_ir_reject_loops_and_unsupported_ops() {
    let spec = atk_onboard_spec();
    assert_eq!(spec.validate(), Ok(()));

    let mut unavailable = spec.clone();
    unavailable.readback = ReadbackRule::Unavailable;
    assert_eq!(
        unavailable.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut dup_ops = spec.clone();
    dup_ops.supported_ops.push(MacroOpKind::Delay);
    assert_eq!(dup_ops.validate(), Err(CapabilityError::InvalidDescriptor));

    let valid_ir = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::RepeatCount,
        repeat_interval_ms: None,
        repeat_count: Some(3),
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyA".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 20 },
            MacroHidAction::KeyUp {
                input: "KeyA".parse().unwrap(),
            },
        ],
    };
    assert_eq!(valid_ir.validate_against(&spec), Ok(()));

    let zero_delay_loop = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::HoldRepeat,
        repeat_interval_ms: None,
        repeat_count: None,
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyA".parse().unwrap(),
            },
            MacroHidAction::KeyUp {
                input: "KeyA".parse().unwrap(),
            },
        ],
    };
    assert_eq!(
        zero_delay_loop.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );

    let missing_repeat_count = OnboardMacroIr {
        repeat_count: None,
        ..valid_ir.clone()
    };
    assert_eq!(
        missing_repeat_count.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );

    let unsupported_op = OnboardMacroIr {
        events: vec![MacroHidAction::KeyTap {
            input: "KeyA".parse().unwrap(),
            hold_ms: Some(10),
        }],
        ..valid_ir.clone()
    };
    assert_eq!(
        unsupported_op.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );

    let mut coarse_spec = spec.clone();
    coarse_spec.delay_granularity_ms = 5;
    let off_grid_delay = OnboardMacroIr {
        events: vec![MacroHidAction::Delay { ms: 12 }],
        ..valid_ir
    };
    assert_eq!(
        off_grid_delay.validate_against(&coarse_spec),
        Err(CapabilityError::ConstraintViolation)
    );

    let program = MacroProgram {
        ir_version: MACRO_IR_VERSION,
        name: "桌面示例".into(),
        description: Some("跨设备控制与键位动作".into()),
        rules: vec![MacroRule {
            id: "rule_1".into(),
            name: "静音切换".into(),
            trigger: "mouse_aux:0".parse().unwrap(),
            modifiers: vec!["LeftCtrl".parse().unwrap()],
            layer: None,
            trigger_mode: MacroTriggerMode::OnceOnPress,
            repeat_interval_ms: None,
            repeat_count: None,
            preference: None,
            actions: vec![MacroAction::DeviceControl(
                MacroDeviceControlAction::DevicePatch {
                    target: rigpanel_plugin_api::DeviceTargetMatcher {
                        logical_device_id: None,
                        plugin_id: None,
                        category: Some(rigpanel_plugin_api::DeviceCategory::DacAmp),
                    },
                    capability: rigpanel_plugin_api::CapabilityId::AudioDeviceMute,
                    selector: None,
                    value: MacroControlValue::Bool(true),
                },
            )],
        }],
    };
    assert_eq!(program.validate(), Ok(()));

    let binding = TriggerBindingValue::Input {
        input: "mouse_forward".parse().unwrap(),
    };
    assert_eq!(binding.validate(), Ok(()));
}

#[test]
fn five_key_identity_model_separates_logical_physical_session_worker_and_grant() {
    let logical = LogicalDeviceId::with_discriminator("atk.f1-extreme-2", "1,7");
    assert_eq!(logical.validate(), Ok(()));

    let bad_logical = LogicalDeviceId::with_discriminator("atk.f1-extreme-2", "1/7");
    assert_eq!(
        bad_logical.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );
    let ws_logical = LogicalDeviceId::with_discriminator("atk.f1-extreme-2", "1 7");
    assert_eq!(
        ws_logical.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let physical_dongle = PhysicalDeviceKey::new(0x373B, 0x11D8);
    let physical_wired = PhysicalDeviceKey::new(0x373B, 0x11E3);
    assert_ne!(physical_dongle, physical_wired);

    let session = SessionBinding::with_sub_device([1, 2, 3, 4, 5, 6, 7, 8], "1,7");
    assert_eq!(session.as_raw(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(session.sub_device(), Some("1,7"));

    let worker = WorkerPoolKey::new("atk.f1-extreme-2", "deadbeef", physical_dongle);
    let grant = GrantIdentity::new("atk.f1-extreme-2", "deadbeef", 1);
    assert_eq!(worker.plugin_id, grant.plugin_id);
    assert_eq!(worker.content_sha256, grant.content_sha256);
    assert_eq!(grant.grant_version, 1);
}
