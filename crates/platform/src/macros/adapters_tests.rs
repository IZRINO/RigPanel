use super::*;
use crate::ApplyState;
use rigpanel_devices::{
    HID_PAGE_BUTTON, HID_PAGE_CONSUMER, HID_PAGE_KEYBOARD, RawHidUsage, hid_usage_to_scancode,
};
use rigpanel_transports::CoreAudioEndpointCandidate;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
enum MockOp {
    KeyDown(u16),
    KeyUp(u16),
    MouseDown(HostMouseButton),
    MouseUp(HostMouseButton),
    Move(i32, i32),
    Wheel(i32, bool),
}

struct MockDeviceHostSink {
    ops: Rc<RefCell<Vec<MockOp>>>,
}

impl MockDeviceHostSink {
    fn new() -> (Self, Rc<RefCell<Vec<MockOp>>>) {
        let ops = Rc::new(RefCell::new(Vec::new()));
        (
            Self {
                ops: Rc::clone(&ops),
            },
            ops,
        )
    }
}

impl rigpanel_devices::HostInputSink for MockDeviceHostSink {
    fn key_down(&mut self, hid_usage: u16) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::KeyDown(hid_usage));
        Ok(())
    }
    fn key_up(&mut self, hid_usage: u16) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::KeyUp(hid_usage));
        Ok(())
    }
    fn mouse_down(
        &mut self,
        button: HostMouseButton,
    ) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::MouseDown(button));
        Ok(())
    }
    fn mouse_up(
        &mut self,
        button: HostMouseButton,
    ) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::MouseUp(button));
        Ok(())
    }
    fn mouse_move_rel(&mut self, dx: i32, dy: i32) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::Move(dx, dy));
        Ok(())
    }
    fn mouse_wheel(
        &mut self,
        delta: i32,
        horizontal: bool,
    ) -> Result<(), rigpanel_devices::HostInputError> {
        self.ops.borrow_mut().push(MockOp::Wheel(delta, horizontal));
        Ok(())
    }
}

#[test]
fn raw_input_converter_drops_synthetic_unattributed_and_vk_events() {
    let now = Instant::now();
    let synthetic_dev = rigpanel_devices::RawDeviceKey {
        usb: None,
        device_handle: 0,
        path_hash: 0,
    };
    let synthetic_press = rigpanel_devices::RawInputEvent {
        device: synthetic_dev,
        hid_usage: RawHidUsage {
            page: HID_PAGE_KEYBOARD,
            usage: 0x04,
        },
        canonical_name: "KeyA",
        state: RawInputState::Pressed,
    };
    assert!(!synthetic_dev.is_attributed());
    assert!(convert_raw_input_event(synthetic_press, now).is_empty());

    let dev = rigpanel_devices::RawDeviceKey {
        usb: Some(UsbId {
            vid: 0x046D,
            pid: 0xC547,
        }),
        device_handle: 0x11,
        path_hash: 0x22,
    };

    let vk_event = rigpanel_devices::RawInputEvent {
        device: dev,
        hid_usage: RawHidUsage {
            page: HID_PAGE_KEYBOARD,
            usage: 0x04,
        },
        canonical_name: "VK_RETURN",
        state: RawInputState::Pressed,
    };
    assert!(convert_raw_input_event(vk_event, now).is_empty());

    let press = rigpanel_devices::RawInputEvent {
        device: dev,
        hid_usage: RawHidUsage {
            page: HID_PAGE_KEYBOARD,
            usage: 0x04,
        },
        canonical_name: "KeyA",
        state: RawInputState::Pressed,
    };
    let converted = convert_raw_input_event(press, now);
    assert_eq!(converted.len(), 1);
    assert_eq!(converted[0].device, dev);
    assert_eq!(converted[0].input, CanonicalInputId::parse("KeyA").unwrap());
    assert!(converted[0].pressed);

    let wheel = rigpanel_devices::RawInputEvent {
        device: dev,
        hid_usage: RawHidUsage {
            page: HID_PAGE_CONSUMER,
            usage: 0x0238,
        },
        canonical_name: "wheel_up",
        state: RawInputState::Impulse { delta: 120 },
    };
    let wheel_edges = convert_raw_input_event(wheel, now);
    assert_eq!(wheel_edges.len(), 2);
    assert!(wheel_edges[0].pressed);
    assert!(!wheel_edges[1].pressed);
    assert_eq!(
        wheel_edges[0].input,
        CanonicalInputId::parse("wheel_up").unwrap()
    );

    let zero_wheel = rigpanel_devices::RawInputEvent {
        device: dev,
        hid_usage: RawHidUsage {
            page: HID_PAGE_BUTTON,
            usage: 1,
        },
        canonical_name: "wheel_down",
        state: RawInputState::Impulse { delta: 0 },
    };
    assert!(convert_raw_input_event(zero_wheel, now).is_empty());
}

#[test]
fn host_input_adapter_roundtrips_hid_usages_rejects_vk_and_releases_all() {
    for usage in 0x04u16..=0xE7 {
        if hid_usage_to_scancode(usage).is_some() {
            let id = hid_usage_to_canonical_input(usage)
                .unwrap_or_else(|| panic!("missing canonical input for HID usage {usage:#x}"));
            assert_eq!(canonical_input_to_hid_usage(&id), Some(usage));
        }
    }

    let (mock, ops) = MockDeviceHostSink::new();
    {
        let mut adapter = TrackedHostInputAdapter::new(mock);
        adapter
            .emit(HostInputEvent::KeyDown(
                CanonicalInputId::parse("LeftCtrl").unwrap(),
            ))
            .unwrap();
        adapter
            .emit(HostInputEvent::MouseDown(
                CanonicalInputId::parse("mouse_left").unwrap(),
            ))
            .unwrap();
        adapter
            .emit(HostInputEvent::MouseMoveRel { dx: 12, dy: -4 })
            .unwrap();
        adapter
            .emit(HostInputEvent::MouseWheel {
                delta_x: 30,
                delta_y: -120,
            })
            .unwrap();
        let err = adapter
            .emit(HostInputEvent::KeyDown(
                CanonicalInputId::parse("mouse_aux:0").unwrap(),
            ))
            .unwrap_err();
        assert!(matches!(err, HostInputError::UnsupportedInput(_)));

        let released = adapter.release_all().unwrap();
        assert_eq!(
            released,
            vec![
                CanonicalInputId::parse("LeftCtrl").unwrap(),
                CanonicalInputId::parse("mouse_left").unwrap(),
            ]
        );
    }
    assert_eq!(
        *ops.borrow(),
        vec![
            MockOp::KeyDown(0xE0),
            MockOp::MouseDown(HostMouseButton::Left),
            MockOp::Move(12, -4),
            MockOp::Wheel(-120, false),
            MockOp::Wheel(30, true),
            MockOp::MouseUp(HostMouseButton::Left),
            MockOp::KeyUp(0xE0),
        ]
    );
}

const TEST_DAC: UsbId = UsbId {
    vid: 0x054C,
    pid: 0x0FC0,
};

struct SyntheticCoreAudioPort {
    endpoints: Vec<CoreAudioEndpointCandidate>,
    devinsts: BTreeMap<String, u32>,
    parents: BTreeMap<u32, u32>,
    hw_ids: BTreeMap<u32, Vec<String>>,
    volume: RefCell<f32>,
    mute: RefCell<bool>,
    force_vol_readback: Option<f32>,
    force_mute_readback: Option<bool>,
    writes: RefCell<usize>,
}

impl SyntheticCoreAudioPort {
    fn single_dac(default_fallback: bool) -> Self {
        Self {
            endpoints: vec![CoreAudioEndpointCandidate {
                endpoint_id: "ep-dac".into(),
                instance_id: Some(r"SWD\MMDEVAPI\DAC".into()),
                is_default_fallback: default_fallback,
            }],
            devinsts: BTreeMap::from([(r"SWD\MMDEVAPI\DAC".into(), 30)]),
            parents: BTreeMap::from([(30, 20), (20, 10)]),
            hw_ids: BTreeMap::from([
                (10, vec![r"USB\VID_054C&PID_0FC0".into()]),
                (20, vec![r"USB\VID_054C&PID_0FC0&MI_00".into()]),
            ]),
            volume: RefCell::new(0.45),
            mute: RefCell::new(false),
            force_vol_readback: None,
            force_mute_readback: None,
            writes: RefCell::new(0),
        }
    }
}

impl CoreAudioPort for SyntheticCoreAudioPort {
    fn list_active_endpoints(
        &self,
        _flow: AudioEndpointFlow,
    ) -> Result<Vec<CoreAudioEndpointCandidate>, CoreAudioError> {
        Ok(self.endpoints.clone())
    }
    fn locate_devinst(&self, instance_id: &str) -> Option<u32> {
        self.devinsts.get(instance_id).copied()
    }
    fn parent_devinst(&self, devinst: u32) -> Option<u32> {
        self.parents.get(&devinst).copied()
    }
    fn hardware_ids(&self, devinst: u32) -> Vec<String> {
        self.hw_ids.get(&devinst).cloned().unwrap_or_default()
    }
    fn get_volume(&self, _endpoint_id: &str) -> Result<f32, CoreAudioError> {
        Ok(self.force_vol_readback.unwrap_or(*self.volume.borrow()))
    }
    fn set_volume(&self, _endpoint_id: &str, volume: f32) -> Result<(), CoreAudioError> {
        *self.writes.borrow_mut() += 1;
        *self.volume.borrow_mut() = volume;
        Ok(())
    }
    fn get_mute(&self, _endpoint_id: &str) -> Result<bool, CoreAudioError> {
        Ok(self.force_mute_readback.unwrap_or(*self.mute.borrow()))
    }
    fn set_mute(&self, _endpoint_id: &str, mute: bool) -> Result<(), CoreAudioError> {
        *self.writes.borrow_mut() += 1;
        *self.mute.borrow_mut() = mute;
        Ok(())
    }
}

#[test]
fn core_audio_controller_verifies_topology_readback_and_blocks_default_fallback() {
    let dac_id = LogicalDeviceId::new("test.dac");
    let vol_key = SettingKey::Standard(CapabilityId::AudioDeviceVolume);
    let mute_key = SettingKey::Standard(CapabilityId::AudioDeviceMute);

    // Happy path: proven topology read/write/readback.
    let mut ctrl = CoreAudioEndpointController::new(PortCoreAudioBackend::new(
        SyntheticCoreAudioPort::single_dac(false),
    ));
    ctrl.register_endpoint(dac_id.clone(), TEST_DAC, AudioEndpointFlow::Render, true);
    assert_eq!(
        ctrl.check_target(&dac_id, &vol_key),
        TargetAvailability::Ready
    );
    assert_eq!(
        ctrl.read_verified(&dac_id, &vol_key).unwrap(),
        Some(SettingValue::Standard(Setting::DeviceVolume(45)))
    );
    let vol_ok = ctrl.apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceVolume(72)));
    assert_eq!(vol_ok.state, ApplyState::Verified);
    assert_eq!(
        vol_ok.verified_value,
        Some(SettingValue::Standard(Setting::DeviceVolume(72)))
    );
    let mute_ok = ctrl.apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceMute(true)));
    assert_eq!(mute_ok.state, ApplyState::Verified);
    assert_eq!(
        mute_ok.verified_value,
        Some(SettingValue::Standard(Setting::DeviceMute(true)))
    );
    let bad_vol = ctrl.apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceVolume(101)));
    assert_eq!(bad_vol.state, ApplyState::NotExecuted);

    // Unauthorized device: zero writes.
    let unauth_id = LogicalDeviceId::new("test.unauth");
    ctrl.register_endpoint(
        unauth_id.clone(),
        TEST_DAC,
        AudioEndpointFlow::Render,
        false,
    );
    assert_eq!(
        ctrl.check_target(&unauth_id, &vol_key),
        TargetAvailability::Unauthorized
    );
    let before = *ctrl.backend().port().writes.borrow();
    assert_eq!(
        ctrl.apply_setting(
            &unauth_id,
            &SettingValue::Standard(Setting::DeviceMute(false))
        )
        .state,
        ApplyState::NotExecuted
    );
    assert_eq!(*ctrl.backend().port().writes.borrow(), before);

    // Default-endpoint fallback candidate rejected with zero writes.
    let mut fallback_ctrl = CoreAudioEndpointController::new(PortCoreAudioBackend::new(
        SyntheticCoreAudioPort::single_dac(true),
    ));
    fallback_ctrl.register_endpoint(dac_id.clone(), TEST_DAC, AudioEndpointFlow::Render, true);
    assert_eq!(
        fallback_ctrl.check_target(&dac_id, &vol_key),
        TargetAvailability::Unverified
    );
    assert_eq!(
        fallback_ctrl
            .apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceVolume(50)))
            .state,
        ApplyState::NotExecuted
    );
    assert_eq!(*fallback_ctrl.backend().port().writes.borrow(), 0);
    assert_eq!(
        fallback_ctrl
            .backend()
            .resolve_target(CoreAudioTarget::DefaultEndpoint {
                flow: AudioEndpointFlow::Render,
            }),
        Err(CoreAudioError::DefaultEndpointForbidden)
    );

    // Readback mismatch reports UnverifiedNotRestored honestly.
    let mut mismatch_port = SyntheticCoreAudioPort::single_dac(false);
    mismatch_port.force_vol_readback = Some(0.10);
    mismatch_port.force_mute_readback = Some(false);
    let mut mismatch_ctrl =
        CoreAudioEndpointController::new(PortCoreAudioBackend::new(mismatch_port));
    mismatch_ctrl.register_endpoint(dac_id.clone(), TEST_DAC, AudioEndpointFlow::Render, true);
    assert_eq!(
        mismatch_ctrl
            .apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceVolume(80)))
            .state,
        ApplyState::UnverifiedNotRestored
    );
    assert_eq!(
        mismatch_ctrl
            .apply_setting(&dac_id, &SettingValue::Standard(Setting::DeviceMute(true)))
            .state,
        ApplyState::UnverifiedNotRestored
    );
    assert_eq!(
        mismatch_ctrl.check_target(
            &dac_id,
            &SettingKey::Standard(CapabilityId::MouseMotionSync)
        ),
        TargetAvailability::Unsupported
    );
    assert_eq!(
        mismatch_ctrl.read_verified(&dac_id, &mute_key).unwrap(),
        Some(SettingValue::Standard(Setting::DeviceMute(false)))
    );
}
