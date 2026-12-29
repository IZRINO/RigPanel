use rigpanel_plugin_api::{
    AttachmentProof, CanonicalInputId, CapabilityError, CapabilityId, ExtendedInputKind,
    GrantIdentity, HidCollectionRole, InputSurfaceSpec, InputSurfaceView, InputTriggerSpec,
    LogicalDeviceId, MACRO_IR_VERSION, MacroAction, MacroControlValue, MacroDeviceControlAction,
    MacroHidAction, MacroOpKind, MacroProgram, MacroRule, MacroTriggerMode, NamedHidCollection,
    OnboardMacroIr, OnboardMacroSpec, PatchSelector, PhysicalDeviceKey, ReadbackRule, SelectorKind,
    SettingKey, TriggerBindingValue, TriggerSource, Value, WorkerPoolKey, parse_physical_choice,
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

    let session = AttachmentProof::with_sub_device([1, 2, 3, 4, 5, 6, 7, 8], "1,7");
    assert_eq!(session.as_raw(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(session.sub_device(), Some("1,7"));

    let worker = WorkerPoolKey::new("atk.f1-extreme-2", "deadbeef", physical_dongle);
    let grant = GrantIdentity::new("atk.f1-extreme-2", "deadbeef", 1);
    assert_eq!(worker.plugin_id, grant.plugin_id);
    assert_eq!(worker.content_sha256, grant.content_sha256);
    assert_eq!(grant.grant_version, 1);
}

#[test]
fn macro_ir_rejects_unpaired_press_and_release_and_double_press() {
    let spec = atk_onboard_spec();
    let unpaired_sequences: Vec<(&str, Vec<MacroHidAction>)> = vec![
        (
            "unpaired key_down",
            vec![MacroHidAction::KeyDown {
                input: "KeyA".parse().unwrap(),
            }],
        ),
        (
            "orphan key_up",
            vec![MacroHidAction::KeyUp {
                input: "KeyA".parse().unwrap(),
            }],
        ),
        (
            "double key_down",
            vec![
                MacroHidAction::KeyDown {
                    input: "KeyA".parse().unwrap(),
                },
                MacroHidAction::KeyDown {
                    input: "KeyA".parse().unwrap(),
                },
                MacroHidAction::KeyUp {
                    input: "KeyA".parse().unwrap(),
                },
            ],
        ),
        (
            "key_tap while held",
            vec![
                MacroHidAction::KeyDown {
                    input: "KeyA".parse().unwrap(),
                },
                MacroHidAction::KeyTap {
                    input: "KeyA".parse().unwrap(),
                    hold_ms: Some(10),
                },
                MacroHidAction::KeyUp {
                    input: "KeyA".parse().unwrap(),
                },
            ],
        ),
        (
            "unpaired mouse_down",
            vec![MacroHidAction::MouseDown {
                input: "mouse_left".parse().unwrap(),
            }],
        ),
        (
            "orphan mouse_up",
            vec![MacroHidAction::MouseUp {
                input: "mouse_left".parse().unwrap(),
            }],
        ),
    ];

    for (label, events) in unpaired_sequences {
        let ir = OnboardMacroIr {
            ir_version: MACRO_IR_VERSION,
            trigger_mode: MacroTriggerMode::OnceOnPress,
            repeat_interval_ms: None,
            repeat_count: None,
            events: events.clone(),
        };
        assert_eq!(
            ir.validate_standalone(),
            Err(CapabilityError::ConstraintViolation),
            "validate_standalone should reject {label}"
        );
        assert_eq!(
            ir.validate_against(&spec),
            Err(CapabilityError::ConstraintViolation),
            "validate_against should reject {label}"
        );
        assert_eq!(
            rigpanel_plugin_api::ValueSpec::OnboardMacro
                .validate(&rigpanel_plugin_api::Value::OnboardMacro(ir)),
            Err(CapabilityError::ConstraintViolation),
            "ValueSpec::OnboardMacro should reject {label}"
        );

        let rule = MacroRule {
            id: "bad_rule".into(),
            name: "Bad".into(),
            trigger: "mouse_back".parse().unwrap(),
            modifiers: Vec::new(),
            layer: None,
            trigger_mode: MacroTriggerMode::OnceOnPress,
            repeat_interval_ms: None,
            repeat_count: None,
            preference: None,
            actions: events.into_iter().map(MacroAction::Hid).collect(),
        };
        assert_eq!(
            rule.validate(),
            Err(CapabilityError::ConstraintViolation),
            "MacroRule should reject {label}"
        );
    }
}

#[test]
fn onboard_macro_normalize_expands_taps_merges_delays_and_drops_trailing_zero() {
    let raw = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: Some(0),
        repeat_count: None,
        events: vec![
            MacroHidAction::KeyTap {
                input: "KeyC".parse().unwrap(),
                hold_ms: Some(15),
            },
            MacroHidAction::Delay { ms: 10 },
            MacroHidAction::Delay { ms: 20 },
            MacroHidAction::MouseClick {
                input: "mouse_left".parse().unwrap(),
                hold_ms: None,
            },
            MacroHidAction::Delay { ms: 0 },
        ],
    };
    let expanded = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyC".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 15 },
            MacroHidAction::KeyUp {
                input: "KeyC".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 30 },
            MacroHidAction::MouseDown {
                input: "mouse_left".parse().unwrap(),
            },
            MacroHidAction::MouseUp {
                input: "mouse_left".parse().unwrap(),
            },
        ],
    };
    assert_eq!(raw.normalize(), expanded);

    let altered_key = OnboardMacroIr {
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyV".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 15 },
            MacroHidAction::KeyUp {
                input: "KeyV".parse().unwrap(),
            },
        ],
        ..expanded.clone()
    };
    assert_ne!(raw.normalize(), altered_key.normalize());

    let altered_delay = OnboardMacroIr {
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyC".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 16 },
            MacroHidAction::KeyUp {
                input: "KeyC".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 30 },
            MacroHidAction::MouseDown {
                input: "mouse_left".parse().unwrap(),
            },
            MacroHidAction::MouseUp {
                input: "mouse_left".parse().unwrap(),
            },
        ],
        ..expanded
    };
    assert_ne!(raw.normalize(), altered_delay.normalize());
}

#[test]
fn device_target_matcher_uses_typed_logical_device_id() {
    let invalid_id = LogicalDeviceId::with_discriminator("atk.f1-extreme-2", "1/7");
    let matcher = rigpanel_plugin_api::DeviceTargetMatcher {
        logical_device_id: Some(invalid_id),
        plugin_id: None,
        category: None,
    };
    assert_eq!(
        matcher.validate(),
        Err(CapabilityError::ConstraintViolation)
    );
}

#[test]
fn physical_choice_parser_enforces_domain_bounds() {
    use rigpanel_plugin_api::CapabilityId;
    assert_eq!(
        parse_physical_choice(CapabilityId::MousePollingRate, "8000"),
        Some(8000)
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MousePollingRate, "1000hz"),
        Some(1000)
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MousePollingRate, "9000"),
        None
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MousePollingRate, "100"),
        None
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MouseDebounce, "0ms"),
        Some(0)
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MouseDebounce, "51ms"),
        None
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::PowerSleepTimeout, "30m"),
        Some(1800)
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::PowerSleepTimeout, "05s"),
        None
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::DeviceActiveProfile, "profile_4"),
        Some(4)
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::DeviceActiveProfile, "0"),
        None
    );
    assert_eq!(
        parse_physical_choice(CapabilityId::MousePollingRate, "invalid"),
        None
    );
}

#[test]
fn onboard_macro_rejects_expanded_step_overflow_and_wheel_as_mouse_button() {
    let spec = OnboardMacroSpec {
        supported_ops: vec![
            MacroOpKind::KeyDown,
            MacroOpKind::KeyUp,
            MacroOpKind::KeyTap,
            MacroOpKind::MouseDown,
            MacroOpKind::MouseUp,
            MacroOpKind::MouseClick,
            MacroOpKind::Delay,
        ],
        supported_triggers: vec![MacroTriggerMode::OnceOnPress],
        max_slots: 12,
        max_events_per_slot: 70,
        delay_granularity_ms: 1,
        max_delay_ms: 65_535,
        readback: ReadbackRule::Normalized,
    };

    let overflow_ir = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        events: (0..40)
            .map(|_| MacroHidAction::KeyTap {
                input: "KeyA".parse().unwrap(),
                hold_ms: Some(10),
            })
            .collect(),
    };
    assert_eq!(
        overflow_ir.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );

    let exact_limit_ir = OnboardMacroIr {
        events: (0..35)
            .map(|_| MacroHidAction::KeyTap {
                input: "KeyA".parse().unwrap(),
                hold_ms: Some(10),
            })
            .collect(),
        ..overflow_ir
    };
    assert_eq!(exact_limit_ir.validate_against(&spec), Ok(()));

    for wheel in ["wheel_up", "wheel_down", "wheel_left", "wheel_right"] {
        let input: CanonicalInputId = wheel.parse().unwrap();
        for action in [
            MacroHidAction::MouseDown {
                input: input.clone(),
            },
            MacroHidAction::MouseUp {
                input: input.clone(),
            },
            MacroHidAction::MouseClick {
                input,
                hold_ms: Some(10),
            },
        ] {
            assert_eq!(
                action.validate(),
                Err(CapabilityError::ConstraintViolation),
                "expected wheel input {wheel} to be rejected in {action:?}"
            );
        }
    }

    for button in [
        "mouse_left",
        "mouse_right",
        "mouse_middle",
        "mouse_back",
        "mouse_forward",
    ] {
        let action = MacroHidAction::MouseClick {
            input: button.parse().unwrap(),
            hold_ms: Some(10),
        };
        assert_eq!(action.validate(), Ok(()), "expected {button} allowed");
    }
}

fn delayed_tap_events(taps: usize) -> Vec<MacroHidAction> {
    let mut events = Vec::with_capacity(taps * 2 - 1);
    for i in 0..taps {
        events.push(MacroHidAction::KeyTap {
            input: "KeyA".parse().unwrap(),
            hold_ms: Some(10),
        });
        if i + 1 < taps {
            events.push(MacroHidAction::Delay { ms: 10 });
        }
    }
    events
}

#[test]
fn onboard_macro_accepts_delayed_tap_readback_up_to_hardware_step_limit() {
    let spec = OnboardMacroSpec {
        supported_ops: vec![
            MacroOpKind::KeyDown,
            MacroOpKind::KeyUp,
            MacroOpKind::KeyTap,
            MacroOpKind::Delay,
        ],
        supported_triggers: vec![MacroTriggerMode::OnceOnPress],
        max_slots: 12,
        max_events_per_slot: 70,
        delay_granularity_ms: 1,
        max_delay_ms: 65_535,
        readback: ReadbackRule::Normalized,
    };

    // 24 KeyTap(hold_ms=10) + 23 Delay(10) -> 47 input -> 48 hardware steps -> 95 IR events.
    let mid_ir = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::OnceOnPress,
        repeat_interval_ms: None,
        repeat_count: None,
        events: delayed_tap_events(24),
    };
    assert_eq!(mid_ir.events.len(), 47);
    assert_eq!(mid_ir.validate_against(&spec), Ok(()));
    let mid_norm = mid_ir.normalize();
    assert_eq!(mid_norm.events.len(), 95);
    assert_eq!(mid_norm.validate_against(&spec), Ok(()));

    // Full 35 KeyTap(hold_ms=10) + 34 Delay(10) -> 69 input -> 70 hardware steps -> 139 IR events.
    let full_ir = OnboardMacroIr {
        events: delayed_tap_events(35),
        ..mid_ir.clone()
    };
    assert_eq!(full_ir.events.len(), 69);
    assert_eq!(full_ir.validate_against(&spec), Ok(()));
    let full_norm = full_ir.normalize();
    assert_eq!(full_norm.events.len(), 139);
    assert_eq!(full_norm.validate_against(&spec), Ok(()));

    // 36 KeyTap -> 72 expanded steps > 70 must stay rejected.
    let over_taps = OnboardMacroIr {
        events: (0..36)
            .map(|_| MacroHidAction::KeyTap {
                input: "KeyA".parse().unwrap(),
                hold_ms: None,
            })
            .collect(),
        ..mid_ir.clone()
    };
    assert_eq!(
        over_taps.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );

    // Leading delay (1 step) + 35 KeyDown/KeyUp pairs (70 steps) -> 71 expanded steps > 70.
    let mut seventy_one_steps = vec![MacroHidAction::Delay { ms: 10 }];
    for _ in 0..35 {
        seventy_one_steps.push(MacroHidAction::KeyDown {
            input: "KeyA".parse().unwrap(),
        });
        seventy_one_steps.push(MacroHidAction::KeyUp {
            input: "KeyA".parse().unwrap(),
        });
    }
    let over_pairs = OnboardMacroIr {
        events: seventy_one_steps,
        ..mid_ir
    };
    assert_eq!(
        over_pairs.validate_against(&spec),
        Err(CapabilityError::ConstraintViolation)
    );
}

#[test]
fn named_hid_collection_multi_id_helpers_and_validation() {
    let multi = NamedHidCollection {
        alias: "aux".into(),
        role: HidCollectionRole::Auxiliary,
        interface: 1,
        usage_page: 0xFF02,
        usage: 0x0002,
        input_bytes: 17,
        output_bytes: 17,
        feature_bytes: 32,
        input_report_id: 0x07,
        output_report_id: 0x06,
        feature_report_id: 0,
        input_report_ids: vec![0x07, 0x06],
        output_report_ids: vec![0x06],
        feature_report_ids: vec![],
    };
    assert_eq!(multi.validate(), Ok(()));
    assert_eq!(multi.effective_input_report_ids(), vec![0x06, 0x07]);
    assert_eq!(multi.effective_output_report_ids(), vec![0x06]);
    assert_eq!(multi.effective_feature_report_ids(), vec![0]);
    assert!(multi.to_hid_collection_spec().is_none());

    let mut diff_feature = multi.clone();
    diff_feature.feature_bytes = 64;
    assert_ne!(multi.descriptor_key(), diff_feature.descriptor_key());

    let mut reordered = multi.clone();
    reordered.input_report_ids = vec![0x06, 0x07];
    assert_eq!(multi.descriptor_key(), reordered.descriptor_key());

    let mut single_in_out = multi.clone();
    single_in_out.input_report_ids = vec![0x06];
    assert!(single_in_out.to_hid_collection_spec().is_some());

    let mut dup = multi.clone();
    dup.input_report_ids = vec![0x06, 0x06];
    assert_eq!(dup.validate(), Err(CapabilityError::InvalidDescriptor));

    let mut mixed_zero = multi.clone();
    mixed_zero.input_report_ids = vec![0x00, 0x06];
    assert_eq!(
        mixed_zero.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut zero_bytes_with_id = multi;
    zero_bytes_with_id.feature_bytes = 0;
    zero_bytes_with_id.feature_report_id = 1;
    assert_eq!(
        zero_bytes_with_id.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );
}

#[test]
fn extended_input_kind_display_name_and_dpi_stage_helper() {
    assert_eq!(
        CanonicalInputId::parse("mouse_aux:1")
            .unwrap()
            .extended_kind(),
        Some(ExtendedInputKind::MouseAux(1))
    );
    assert_eq!(
        CanonicalInputId::parse("encoder_press:3")
            .unwrap()
            .extended_kind(),
        Some(ExtendedInputKind::EncoderPress(3))
    );
    assert_eq!(
        CanonicalInputId::parse("mouse_left")
            .unwrap()
            .extended_kind(),
        None
    );

    assert_eq!(
        SettingKey::Indexed {
            capability: CapabilityId::MouseRemap,
            selector: PatchSelector::Trigger {
                input: "mouse_left".parse().unwrap(),
                profile: Some(0),
                layer: Some(1),
            },
        }
        .display_name(),
        "mouse.remap[trigger:mouse_left@p0/l1]"
    );
    assert_eq!(
        SettingKey::Indexed {
            capability: CapabilityId::MacroOnboard,
            selector: PatchSelector::MacroSlot {
                slot: 2,
                profile: Some(1),
            },
        }
        .display_name(),
        "macro.onboard[macro_slot:2@p1]"
    );

    let mut map = std::collections::BTreeMap::new();
    map.insert("x".into(), Value::Integer(800));
    map.insert("y".into(), Value::Integer(1600));
    assert_eq!(Value::Record(map.clone()).as_dpi_stage(), Some((800, 1600)));
    map.insert("z".into(), Value::Integer(1));
    assert_eq!(Value::Record(map).as_dpi_stage(), None);
}
