use super::*;
use std::{cell::RefCell, rc::Rc};

const TARGET: [u64; 8] = [u64::MAX; 8];
const CAPABILITIES: [CapabilityId; 7] = [
    CapabilityId::AudioDeviceVolume,
    CapabilityId::AudioOutputGain,
    CapabilityId::AudioAmplifierMode,
    CapabilityId::AudioDigitalFilter,
    CapabilityId::AudioMicGain,
    CapabilityId::AudioChannelBalance,
    CapabilityId::AudioPeq,
];

fn reading(capability: CapabilityId) -> Setting {
    match capability {
        CapabilityId::AudioDeviceVolume => Setting::DeviceVolume(100),
        CapabilityId::AudioOutputGain => Setting::OutputGain(OutputGain::Medium),
        CapabilityId::AudioAmplifierMode => Setting::AmplifierMode(AmplifierMode::ClassAb),
        CapabilityId::AudioDigitalFilter => Setting::DigitalFilter(DigitalFilter::NonOversampling),
        CapabilityId::AudioMicGain => Setting::MicGain(-12),
        CapabilityId::AudioChannelBalance => Setting::ChannelBalance(-50),
        CapabilityId::AudioPeq => Setting::Peq(EqCurve {
            bands: [EqBand {
                frequency_hz: 20_000,
                gain_cdb: -1200,
                q_centi: 1200,
            }; 10],
            preamp_db: -12,
        }),
        _ => panic!("unexpected capability"),
    }
}

#[derive(Default)]
struct ReadTrace {
    workers: usize,
    opens: usize,
    firmware_checks: usize,
    reads: Vec<(usize, CapabilityId)>,
    request_bytes: usize,
    reply_bytes: usize,
}

#[derive(Clone, Copy, Default)]
struct ReadScenario {
    firmware_error: Option<CapabilityError>,
    firmware_version: Option<&'static str>,
    read_error: Option<(CapabilityId, CapabilityError)>,
    batch_read_can_recover: bool,
    unsafe_encoding: Option<CapabilityId>,
}

struct ReadDevice {
    session: usize,
    trace: Rc<RefCell<ReadTrace>>,
    scenario: ReadScenario,
    observed_firmware: Option<FirmwareVersion>,
}

impl DeviceControl for ReadDevice {
    fn binding(&self) -> [u64; 8] {
        TARGET
    }

    fn read(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        self.trace
            .borrow_mut()
            .reads
            .push((self.session, capability));
        if let Some((failed, error)) = self.scenario.read_error
            && failed == capability
        {
            return Err(error);
        }
        Ok(reading(capability))
    }

    fn read_in_batch(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        match self.read(capability) {
            Err(CapabilityError::TimedOut) if self.scenario.batch_read_can_recover => {
                Ok(reading(capability))
            }
            result => result,
        }
    }

    fn read_context(&self, _: CapabilityId) -> Option<u64> {
        Some(u64::MAX)
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        self.trace.borrow_mut().firmware_checks += 1;
        self.observed_firmware = self
            .scenario
            .firmware_version
            .map(|version| FirmwareVersion::parse(version).unwrap());
        self.scenario.firmware_error.map_or(Ok(()), Err)
    }

    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        self.observed_firmware.as_ref()
    }

    fn check_write_encoding(&self, value: &Setting) -> Result<(), CapabilityError> {
        if self.scenario.unsafe_encoding == Some(value.capability()) {
            Err(CapabilityError::UnsafeWrite)
        } else {
            Ok(())
        }
    }

    fn write(&mut self, _: &Setting) -> Result<(), CapabilityError> {
        panic!("opening device settings must not write")
    }
}

fn permit_reads(root: &Path, entry: &CatalogEntry) {
    fs::create_dir(root).unwrap();
    File::create_new(grant_path(root, &entry.1.manifest)).unwrap();
    File::create_new(permission_path(root, &entry.1, GrantClass::Inspect).unwrap()).unwrap();
}

fn read_with_fake_device(scenario: ReadScenario) -> (Result<Controls, CapabilityError>, ReadTrace) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let (entry, profile) = find(PUREAURAL.plugin_id).unwrap();
    permit_reads(&root, entry);
    let trace = Rc::new(RefCell::new(ReadTrace::default()));
    let result = controls_in(&root, entry, profile, |body| {
        trace.borrow_mut().workers += 1;
        let reply = worker_with(&root, entry, body, |_, target| {
            assert_eq!(target, None);
            let session = {
                let mut trace = trace.borrow_mut();
                trace.opens += 1;
                trace.opens
            };
            Ok(Box::new(ReadDevice {
                session,
                trace: Rc::clone(&trace),
                scenario,
                observed_firmware: None,
            }))
        })?;
        let mut trace = trace.borrow_mut();
        trace.request_bytes = body.len();
        trace.reply_bytes = reply.len();
        Ok(reply)
    });
    (result, Rc::into_inner(trace).unwrap().into_inner())
}

#[test]
fn opening_device_settings_uses_one_worker_and_one_verified_session() {
    let (controls, trace) = read_with_fake_device(ReadScenario::default());
    let controls = controls.unwrap();
    assert_eq!(trace.workers, 1);
    assert_eq!(trace.opens, 1);
    assert_eq!(trace.reads, CAPABILITIES.map(|capability| (1, capability)));
    assert_eq!(controls.binding.target, TARGET);
    assert!(controls.firmware.is_none());
    assert_eq!(
        controls.binding.read_context(CapabilityId::AudioPeq),
        Some(u64::MAX)
    );
    assert_eq!(
        controls.readings,
        CAPABILITIES.map(|capability| (capability, Ok(reading(capability))))
    );
}

#[test]
fn read_all_uses_device_read_only_recovery() {
    let capability = CapabilityId::AudioMicGain;
    let (controls, trace) = read_with_fake_device(ReadScenario {
        read_error: Some((capability, CapabilityError::TimedOut)),
        batch_read_can_recover: true,
        ..ReadScenario::default()
    });
    let controls = controls.unwrap();
    assert!(
        controls
            .readings
            .contains(&(capability, Ok(Setting::MicGain(-12))))
    );
    assert_eq!((trace.workers, trace.opens), (1, 1));
}

#[test]
fn opening_device_settings_checks_firmware_once_even_if_the_check_fails() {
    for firmware_error in [
        None,
        Some(CapabilityError::UnsupportedFirmware),
        Some(CapabilityError::TimedOut),
    ] {
        let (controls, trace) = read_with_fake_device(ReadScenario {
            firmware_error,
            ..ReadScenario::default()
        });
        let controls = controls.unwrap();
        assert_eq!(trace.firmware_checks, 1, "{firmware_error:?}");
        assert_eq!(
            controls.readings,
            CAPABILITIES.map(|capability| (capability, Ok(reading(capability))))
        );
        if firmware_error.is_none() {
            assert_eq!(controls.writable, CAPABILITIES);
        } else {
            assert!(controls.writable.is_empty());
        }
    }
}

#[test]
fn unsupported_firmware_is_reported_verbatim_and_settings_stay_read_only() {
    let (controls, trace) = read_with_fake_device(ReadScenario {
        firmware_error: Some(CapabilityError::UnsupportedFirmware),
        firmware_version: Some("0.10"),
        ..ReadScenario::default()
    });
    let controls = controls.unwrap();
    assert_eq!(
        controls.firmware.as_ref().map(FirmwareVersion::as_str),
        Some("0.10")
    );
    assert!(!controls.permissions.adjust);
    assert!(controls.writable.is_empty());
    assert_eq!(trace.workers, 1);
    assert_eq!(trace.opens, 1);
    assert_eq!(trace.firmware_checks, 1);
}

#[test]
fn read_all_reply_rejects_malformed_firmware() {
    let read_with_version = |version: &str| {
        let mut reply =
            r#"{"Ok":{"read_all":{"target":[0,0,0,0,0,0,0,0],"readings":[],"firmware":"#.to_owned();
        reply.push_str(&serde_json::to_string(version).unwrap());
        reply.push_str("}}}");
        decode::<Result<Reply, CapabilityError>>(&reply)
    };
    assert!(read_with_version("0.5").is_ok());
    for malformed in ["", "0..5", "123456789012345678901234567890123"] {
        assert_eq!(
            read_with_version(malformed).err(),
            Some(CapabilityError::InvalidResponse)
        );
    }
}

#[test]
fn a_failed_capability_does_not_prevent_other_readings() {
    let failed = CapabilityId::AudioAmplifierMode;
    let error = CapabilityError::TimedOut;
    let (controls, trace) = read_with_fake_device(ReadScenario {
        read_error: Some((failed, error)),
        firmware_version: Some("0.5"),
        ..ReadScenario::default()
    });
    let controls = controls.unwrap();
    assert_eq!(trace.reads, CAPABILITIES.map(|capability| (1, capability)));
    assert_eq!(trace.firmware_checks, 1);
    assert_eq!(
        controls.readings,
        CAPABILITIES.map(|capability| {
            (
                capability,
                if capability == failed {
                    Err(error)
                } else {
                    Ok(reading(capability))
                },
            )
        })
    );
    assert!(!controls.writable.contains(&failed));
    assert!(controls.writable.contains(&CapabilityId::AudioPeq));
    assert_eq!(controls.binding.read_context(failed), None);
    assert_eq!(
        controls.firmware.as_ref().map(FirmwareVersion::as_str),
        Some("0.5")
    );
}

#[test]
fn a_value_that_cannot_be_reencoded_is_visible_but_not_writable() {
    let capability = CapabilityId::AudioPeq;
    let (controls, _) = read_with_fake_device(ReadScenario {
        unsafe_encoding: Some(capability),
        ..ReadScenario::default()
    });
    let controls = controls.unwrap();
    assert!(
        controls
            .readings
            .contains(&(capability, Ok(reading(capability))))
    );
    assert!(!controls.writable.contains(&capability));
    assert_eq!(controls.writable.len(), CAPABILITIES.len() - 1);
}

#[test]
fn an_invalid_binding_or_pending_cleanup_aborts_the_batch() {
    let capability = CapabilityId::AudioOutputGain;
    for error in [
        CapabilityError::TargetInvalid,
        CapabilityError::CleanupPending,
    ] {
        let (controls, trace) = read_with_fake_device(ReadScenario {
            read_error: Some((capability, error)),
            ..ReadScenario::default()
        });
        assert_eq!(controls.err(), Some(error));
        assert_eq!(
            trace.reads,
            [(1, CapabilityId::AudioDeviceVolume), (1, capability)]
        );
        assert_eq!(trace.firmware_checks, 0);

        let (controls, trace) = read_with_fake_device(ReadScenario {
            firmware_error: Some(error),
            ..ReadScenario::default()
        });
        assert_eq!(controls.err(), Some(error));
        assert_eq!(trace.firmware_checks, 1);
    }
}

#[test]
fn largest_full_control_reply_is_well_below_the_rgp2_frame_limit() {
    // The full success vector is wider than per-capability error results:
    // use the longest legal values, all 20-digit u64s, and `false` (5 bytes).
    let (controls, trace) = read_with_fake_device(ReadScenario {
        firmware_error: Some(CapabilityError::UnsupportedFirmware),
        firmware_version: Some("12345678901234567890123456789012"),
        ..ReadScenario::default()
    });
    assert_eq!(controls.unwrap().readings.len(), CAPABILITIES.len());
    assert!(trace.request_bytes <= host::MAX_REQUEST_BYTES);
    assert!(
        trace.reply_bytes < host::MAX_REPLY_BYTES / 2,
        "largest ReadAll reply: {} of {} allowed UTF-8 bytes",
        trace.reply_bytes,
        host::MAX_REPLY_BYTES
    );
    println!(
        "ReadAll: {} request + {} reply bytes ({} bytes allowed each)",
        trace.request_bytes,
        trace.reply_bytes,
        host::MAX_REPLY_BYTES
    );
}

struct FakeDevice {
    actual: Setting,
    writes: usize,
    lose_write_reply: bool,
    ignore_write: bool,
    context: Option<u64>,
}

impl DeviceControl for FakeDevice {
    fn binding(&self) -> [u64; 8] {
        [1; 8]
    }

    fn read(&mut self, _: CapabilityId) -> Result<Setting, CapabilityError> {
        Ok(self.actual.clone())
    }

    fn read_context(&self, _: CapabilityId) -> Option<u64> {
        self.context
    }

    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.writes += 1;
        if !self.ignore_write {
            self.actual = setting.clone();
        }
        if self.lose_write_reply {
            Err(CapabilityError::WorkerIo)
        } else {
            Ok(())
        }
    }
}

#[test]
fn stale_snapshot_never_writes_to_the_device() {
    let mut device = FakeDevice {
        actual: Setting::DigitalFilter(DigitalFilter::SlowLl),
        writes: 0,
        lose_write_reply: false,
        ignore_write: false,
        context: None,
    };
    assert_eq!(
        commit(
            &mut device,
            &Setting::DigitalFilter(DigitalFilter::FastLl),
            &Setting::DigitalFilter(DigitalFilter::FastPc),
            None,
            || Ok(()),
        ),
        Err(CapabilityError::ExternalChange),
    );
    assert_eq!(device.writes, 0);
}

#[test]
fn failed_write_with_desired_readback_does_not_authorize_restoring() {
    let before = Setting::DigitalFilter(DigitalFilter::FastLl);
    let desired = Setting::DigitalFilter(DigitalFilter::FastPc);
    let mut device = FakeDevice {
        actual: before.clone(),
        writes: 0,
        lose_write_reply: true,
        ignore_write: false,
        context: None,
    };
    assert_eq!(
        commit(&mut device, &before, &desired, None, || Ok(())),
        Ok(ApplyResult::Unconfirmed)
    );
    assert_eq!(device.writes, 1);
    assert_eq!(device.actual, desired);
}

#[test]
fn commit_can_confirm_a_settling_amplifier_without_replaying_the_write() {
    struct SettlingAmplifier {
        actual: Setting,
        writes: usize,
    }

    impl DeviceControl for SettlingAmplifier {
        fn binding(&self) -> [u64; 8] {
            TARGET
        }

        fn read(&mut self, _: CapabilityId) -> Result<Setting, CapabilityError> {
            if self.writes == 0 {
                Ok(self.actual.clone())
            } else {
                Err(CapabilityError::TimedOut)
            }
        }

        fn read_after_write(
            &mut self,
            capability: CapabilityId,
        ) -> Result<Setting, CapabilityError> {
            assert_eq!(capability, CapabilityId::AudioAmplifierMode);
            assert_eq!(self.writes, 1);
            Ok(self.actual.clone())
        }

        fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
            self.writes += 1;
            self.actual = setting.clone();
            Ok(())
        }
    }

    let before = Setting::AmplifierMode(AmplifierMode::ClassAb);
    let desired = Setting::AmplifierMode(AmplifierMode::ClassH);
    let mut device = SettlingAmplifier {
        actual: before.clone(),
        writes: 0,
    };
    assert_eq!(
        commit(&mut device, &before, &desired, None, || Ok(())),
        Ok(ApplyResult::Applied)
    );
    assert_eq!(device.writes, 1);
}

#[test]
fn revocation_in_the_worker_after_the_snapshot_prevents_any_write() {
    let before = Setting::DigitalFilter(DigitalFilter::FastLl);
    let desired = Setting::DigitalFilter(DigitalFilter::FastPc);
    let mut device = FakeDevice {
        actual: before.clone(),
        writes: 0,
        lose_write_reply: false,
        ignore_write: false,
        context: None,
    };
    assert_eq!(
        commit(&mut device, &before, &desired, None, || Err(
            CapabilityError::PermissionDenied
        )),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(device.writes, 0);
}

#[test]
fn observed_setting_must_still_be_current_when_the_user_applies() {
    let expected = Setting::DigitalFilter(DigitalFilter::FastLl);
    let desired = Setting::DigitalFilter(DigitalFilter::FastPc);
    let fresh = Readback {
        value: Setting::DigitalFilter(DigitalFilter::SlowLl),
        writable: true,
        context: None,
    };
    assert_eq!(
        apply_from_snapshot(expected, desired, fresh, |_, _| panic!("unexpected commit")),
        Err(CapabilityError::ExternalChange)
    );
}

#[test]
fn lost_worker_does_not_dispatch_a_second_commit() {
    let expected = Setting::DigitalFilter(DigitalFilter::FastLl);
    let desired = Setting::DigitalFilter(DigitalFilter::FastPc);
    let fresh = Readback {
        value: expected.clone(),
        writable: true,
        context: None,
    };
    assert_eq!(
        apply_from_snapshot(expected, desired, fresh, |_, _| Err(
            CapabilityError::CleanupPending
        )),
        Err(CapabilityError::CleanupPending)
    );
}

#[test]
fn decoded_values_alone_cannot_prove_an_unreproducible_setting_matches() {
    let value = Setting::DigitalFilter(DigitalFilter::FastLl);
    let fresh = Readback {
        value: value.clone(),
        writable: false,
        context: None,
    };
    assert_eq!(
        apply_from_snapshot(value.clone(), value, fresh, |_, _| panic!(
            "unexpected commit"
        )),
        Err(CapabilityError::UnsafeWrite),
    );
}

#[test]
fn write_success_requires_matching_readback() {
    let before = Setting::DigitalFilter(DigitalFilter::FastLl);
    let desired = Setting::DigitalFilter(DigitalFilter::FastPc);
    let mut device = FakeDevice {
        actual: before.clone(),
        writes: 0,
        lose_write_reply: false,
        ignore_write: true,
        context: None,
    };
    assert_eq!(
        commit(&mut device, &before, &desired, None, || Ok(())),
        Ok(ApplyResult::Unconfirmed),
    );
    assert_eq!(device.actual, before);
    assert_eq!(device.writes, 1);

    device.ignore_write = false;
    assert_eq!(
        commit(&mut device, &before, &desired, None, || Ok(())),
        Ok(ApplyResult::Applied),
    );
    assert_eq!(device.actual, desired);
    assert_eq!(device.writes, 2);
}

#[test]
fn unchanged_parameters_do_not_allow_a_write_after_the_adapter_context_changes() {
    let before = Setting::Peq(EqCurve {
        bands: [EqBand {
            frequency_hz: 400,
            gain_cdb: 0,
            q_centi: 80,
        }; 10],
        preamp_db: 0,
    });
    let mut desired = before.clone();
    if let Setting::Peq(curve) = &mut desired {
        curve.preamp_db = 1;
    }
    let mut device = FakeDevice {
        actual: before.clone(),
        writes: 0,
        lose_write_reply: false,
        ignore_write: false,
        context: Some(2),
    };
    assert_eq!(
        commit(&mut device, &before, &desired, Some(1), || Ok(())),
        Err(CapabilityError::ExternalChange)
    );
    assert_eq!(device.writes, 0);
}

#[test]
fn an_invalidated_binding_is_unusable_in_all_its_clones() {
    let binding = SessionBinding {
        plugin_id: PUREAURAL.plugin_id,
        target: [1; 8],
        contexts: Vec::new(),
        active: Arc::new(AtomicBool::new(true)),
    };
    let clone = binding.clone();
    assert!(binding.check_active().is_ok());
    binding.invalidate();
    assert_eq!(clone.check_active(), Err(CapabilityError::TargetInvalid));
}

#[test]
fn v1_only_permits_inspection_and_control_grants_are_independent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    fs::create_dir(&root).unwrap();
    let entry = &CATALOG[1];
    let plugin = &entry.1;
    File::create_new(grant_path(&root, &plugin.manifest)).unwrap();
    let deny = Err(CapabilityError::PermissionDenied);
    assert!(
        authorize_v1(
            &root,
            entry,
            plugin.inspect_capability,
            Operation::Read,
            GrantClass::Inspect
        )
        .is_ok()
    );
    assert_eq!(authorize(&root, entry, GrantClass::Inspect), deny);
    assert_eq!(authorize(&root, entry, GrantClass::Adjust), deny);
    File::create_new(permission_path(&root, plugin, GrantClass::Adjust).unwrap()).unwrap();
    assert_eq!(authorize(&root, entry, GrantClass::Adjust), deny);
    File::create_new(permission_path(&root, plugin, GrantClass::Inspect).unwrap()).unwrap();
    assert!(authorize(&root, entry, GrantClass::Adjust).is_ok());
    assert_eq!(authorize(&root, entry, GrantClass::Onboard), deny);
    assert_eq!(authorize(&root, entry, GrantClass::SampleMic), deny);
    assert!(revoke_all(&root, entry).is_ok());
    assert_eq!(authorize(&root, entry, GrantClass::Inspect), deny);
}
