use super::*;
use std::{cell::RefCell, rc::Rc};

const TARGET: [u64; 8] = [u64::MAX; 8];
const PUREAURAL_ID: &str = "nicehck.pureaural";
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
        CapabilityId::AudioMicGain => Setting::MicGainHalfDb(-24),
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

#[test]
fn an_off_step_builtin_microphone_value_can_be_read_but_not_submitted() {
    let (_, plugin) = lookup(PUREAURAL_ID).unwrap();
    let entry = Entry::Bundled(plugin);
    let capability = CapabilityId::AudioMicGain;
    let observed = Setting::MicGainHalfDb(-2);
    assert_eq!(
        validate_setting(entry, capability, &observed, Operation::Read),
        Ok(())
    );
    assert_eq!(
        validate_setting(entry, capability, &observed, Operation::Write),
        Err(CapabilityError::ConstraintViolation)
    );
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

#[test]
fn battery_worker_requires_read_grant_and_only_reads_the_observation() {
    use rigpanel_plugin_api::{
        AtomicUnit, BATTERY_STATUS, BundledControl, EvidenceRef, MatchRule, ReadbackRule,
        TargetRole,
    };

    struct Meter;
    const BATTERY_TARGET: [u64; 8] = [2, 10, 3, 11, 4, 12, 13, 14];
    impl DeviceControl for Meter {
        fn binding(&self) -> [u64; 8] {
            BATTERY_TARGET
        }
        fn read(&mut self, _: CapabilityId) -> Result<Setting, CapabilityError> {
            panic!("battery polling does not read settings")
        }
        fn read_battery(&mut self) -> Result<BatteryReading, CapabilityError> {
            BatteryReading::new(16, true)
        }
        fn write(&mut self, _: &Setting) -> Result<(), CapabilityError> {
            panic!("battery polling does not write")
        }
    }

    let catalog = (
        BuiltinPlugin::new(88).unwrap(),
        BundledPlugin::new(
            CapabilityManifest {
                plugin_id: "test.battery",
                device: "Battery fixture",
                short_name: "Battery",
                category: DeviceCategory::Mouse,
                power_source: PowerSource::Battery,
                image_asset: None,
                matches: MatchRule {
                    usb: rigpanel_devices::UsbId { vid: 1, pid: 2 },
                    connection: Connection::Usb,
                },
                schema_version: 1,
                grant_version: 1,
                capabilities: &[CapabilityDescriptor {
                    id: CapabilityId::PowerBattery,
                    scope: TargetRole::PhysicalDevice,
                    value: BATTERY_STATUS,
                    access: &[(Operation::Read, GrantClass::Inspect)],
                    atomic_unit: AtomicUnit::PhysicalDevice,
                    readback: ReadbackRule::Exact,
                    evidence: EvidenceRef("synthetic fixture"),
                }],
            },
            CapabilityId::PowerBattery,
            || panic!("battery polling must use its bound control path"),
        )
        .with_controls(BundledControl {
            grant_version: 1,
            scopes: &[],
            eq_sample_rate_hz: None,
            open: |_, _| panic!("use the synthetic meter"),
            external_hid: None,
        }),
    );
    let entry = Entry::Bundled(&catalog);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let epoch = DiscoveryEvidence {
        power: [13, 14],
        arrivals: vec![(2, 10)],
    };
    let request = || Request::ReadBattery {
        epoch: epoch.clone(),
    };
    assert!(matches!(
        handle(
            &root,
            entry,
            request(),
            |_| panic!("no device open without a grant"),
            |_| Ok(()),
        ),
        Err(CapabilityError::PermissionDenied)
    ));

    permit_reads(&root, &catalog);
    let reading = battery_in(&root, entry, &epoch, |wire| {
        let result = handle(
            &root,
            entry,
            decode(wire)?,
            |target| {
                assert!(target.is_none());
                Ok(Box::new(Meter))
            },
            |_| Ok(()),
        );
        encode(&result)
    })
    .unwrap();
    assert_eq!(reading, BatteryReading::new(16, true).unwrap());
    let replaced = DiscoveryEvidence {
        arrivals: vec![(2, 9)],
        ..epoch
    };
    assert!(matches!(
        handle(
            &root,
            entry,
            Request::ReadBattery { epoch: replaced },
            |_| Ok(Box::new(Meter)),
            |_| panic!("a changed physical target cannot finish this read"),
        ),
        Err(CapabilityError::TargetInvalid)
    ));

    let (_, wired) = lookup(PUREAURAL_ID).unwrap();
    assert!(!Entry::Bundled(wired).battery_available());
}

#[test]
fn granular_permissions_do_not_silently_grant_the_remaining_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let (_, bundled) = lookup(PUREAURAL_ID).unwrap();
    permit_reads(&root, bundled);
    let entry = Entry::Bundled(bundled);
    set_permission(&root, entry, GrantClass::Adjust, true).unwrap();
    let granted = || permissions(&root, entry, true).unwrap().1;
    assert_eq!(
        granted(),
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        }
    );
    assert!(!granted().covers(true, true));

    set_device_control_permission(&root, entry, true, || Ok(())).unwrap();
    assert!(granted().covers(true, true));
    set_permission(&root, entry, GrantClass::Adjust, false).unwrap();
    set_permission(&root, entry, GrantClass::Inspect, true).unwrap();
    assert_eq!(
        granted(),
        ControlPermissions {
            read: true,
            adjust: false,
            onboard: true,
        }
    );
}

#[test]
fn failed_legacy_cleanup_cannot_leave_other_scopes_active() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let (_, bundled) = lookup(PUREAURAL_ID).unwrap();
    permit_reads(&root, bundled);
    let entry = Entry::Bundled(bundled);
    set_permission(&root, entry, GrantClass::Adjust, true).unwrap();
    set_device_control_permission(&root, entry, true, || Ok(())).unwrap();
    let path = permission_path(&root, &bundled.1, GrantClass::Onboard).unwrap();
    // Not a grant but a conflicting entry that prevents RemoveFile.
    fs::create_dir(path).unwrap();
    assert_eq!(
        set_device_control_permission(&root, entry, false, || panic!("revoke is offline")),
        Err(CapabilityError::GrantUnavailable)
    );
    assert_eq!(
        permissions(&root, entry, true).unwrap().1,
        ControlPermissions::default()
    );
    assert!(is_installed(&root, entry).unwrap());
    assert_eq!(
        authorize(&root, entry, GrantClass::Adjust),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn worker_lock_blocks_unified_permission_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let (_, bundled) = lookup(PUREAURAL_ID).unwrap();
    permit_reads(&root, bundled);
    let entry = Entry::Bundled(bundled);
    let worker = lock(&root, entry, true).unwrap();
    for allow in [true, false] {
        assert_eq!(
            set_device_control_permission(&root, entry, allow, || panic!("already installed")),
            Err(CapabilityError::Busy)
        );
    }
    assert_eq!(
        permissions(&root, entry, true).unwrap().1,
        ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        }
    );
    drop(worker);
    set_device_control_permission(&root, entry, true, || Ok(())).unwrap();
    assert!(
        permissions(&root, entry, true)
            .unwrap()
            .1
            .covers(true, true)
    );
}

fn read_with_fake_device(scenario: ReadScenario) -> (Result<Controls, CapabilityError>, ReadTrace) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let (_, entry) = lookup(PUREAURAL_ID).unwrap();
    permit_reads(&root, entry);
    let entry = Entry::Bundled(entry);
    let trace = Rc::new(RefCell::new(ReadTrace::default()));
    let result = controls_in(&root, entry, |body| {
        trace.borrow_mut().workers += 1;
        let request = decode(body)?;
        let reply = encode(&handle(
            &root,
            entry,
            request,
            |target| {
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
            },
            |_| Ok(()),
        ))?;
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
            .contains(&(capability, Ok(Setting::MicGainHalfDb(-24))))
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
        plugin_id: PUREAURAL_ID.to_owned(),
        content_sha256: None,
        grant_revision: None,
        target: [1; 8],
        contexts: Vec::new(),
        direct: None,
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
    let bundled = &CATALOG[1];
    let entry = Entry::Bundled(bundled);
    let plugin = &bundled.1;
    File::create_new(grant_path(&root, &plugin.manifest)).unwrap();
    let deny = Err(CapabilityError::PermissionDenied);
    assert!(
        authorize_v1(
            &root,
            bundled,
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

#[test]
fn a_v2_grant_does_not_follow_a_bundled_descriptor_into_a_different_scope() {
    use rigpanel_plugin_api::{AtomicUnit, EvidenceRef, ReadbackRule, TargetRole};
    const ALTERED: &[CapabilityDescriptor] = &[CapabilityDescriptor {
        id: CapabilityId::AudioPeq,
        scope: TargetRole::PhysicalDevice,
        value: ValueSpec::Peq,
        access: &[
            (Operation::Read, GrantClass::Inspect),
            (Operation::Write, GrantClass::Adjust),
        ],
        atomic_unit: AtomicUnit::PhysicalDevice,
        readback: ReadbackRule::Exact,
        evidence: EvidenceRef("offline fixture"),
    }];
    let (slot, original) = &CATALOG[1];
    let altered = (
        *slot,
        BundledPlugin::new(
            CapabilityManifest {
                capabilities: ALTERED,
                ..rigpanel_nicehck_pureaural::PLUGIN.manifest
            },
            original.inspect_capability,
            || panic!("no hardware access"),
        )
        .with_controls(original.controls.unwrap()),
    );
    assert_eq!(
        write_scope(Entry::Bundled(&altered), CapabilityId::AudioPeq),
        Err(CapabilityError::InvalidDescriptor)
    );
}

#[test]
fn changing_external_bytes_denies_settings_and_apply_in_the_host_and_worker() {
    use crate::tests::{EXTERNAL_ID, EXTERNAL_SOURCE};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let plugins = temp.path().join("plugins");
    fs::create_dir(&plugins).unwrap();
    let path = plugins.join("demo.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let entry = registry.find(EXTERNAL_ID).unwrap();
    let hash = entry.fingerprint().unwrap();
    let original_target = host::ExternalTarget::new(EXTERNAL_ID, hash).unwrap();
    let Entry::External(package) = entry else {
        panic!("expected external plugin")
    };
    external::install(&root, package).unwrap();
    set_permission(&root, entry, GrantClass::Inspect, true).unwrap();
    set_permission(&root, entry, GrantClass::Adjust, true).unwrap();
    let trace = Rc::new(RefCell::new(ReadTrace::default()));
    let controls = controls_in(&root, entry, |text| {
        worker_external_with(
            &root,
            &plugins,
            original_target,
            text,
            |entry, target, _| {
                assert_eq!(entry.fingerprint(), Some(hash));
                assert_eq!(target, None);
                Ok(Box::new(ReadDevice {
                    session: 1,
                    trace: Rc::clone(&trace),
                    scenario: ReadScenario::default(),
                    observed_firmware: None,
                }))
            },
        )
    })
    .unwrap();
    assert_eq!(
        controls.readings,
        [(
            CapabilityId::AudioDeviceVolume,
            Ok(Setting::DeviceVolume(100))
        )]
    );
    assert_eq!(controls.binding.content_sha256.as_deref(), Some(hash));
    assert!(controls.permissions.adjust);

    fs::write(&path, EXTERNAL_SOURCE.replace("while true", "while truf")).unwrap();
    let changed = Registry::scan(&plugins);
    let edited = changed.find(EXTERNAL_ID).unwrap();
    let edited_target =
        host::ExternalTarget::new(EXTERNAL_ID, edited.fingerprint().unwrap()).unwrap();
    assert_ne!(edited_target.expected_sha256(), hash);
    assert!(matches!(
        controls_in(&root, edited, |_| panic!(
            "an edited plugin may not dispatch"
        )),
        Err(CapabilityError::PermissionDenied)
    ));
    let before = Setting::DeviceVolume(100);
    let desired = Setting::DeviceVolume(30);
    assert_eq!(
        apply_setting_in(
            &root,
            &plugins,
            &controls.binding,
            before.clone(),
            desired.clone()
        ),
        Err(CapabilityError::PermissionDenied)
    );
    for target in [original_target, edited_target] {
        for request in [
            Request::ReadAll,
            Request::Commit {
                target: TARGET,
                before: before.clone(),
                desired: desired.clone(),
                context: Some(u64::MAX),
            },
        ] {
            let response = worker_external_with(
                &root,
                &plugins,
                target,
                &encode(&request).unwrap(),
                |_, _, _| panic!("no device may be opened for an unapproved package"),
            )
            .unwrap();
            assert!(matches!(
                decode::<Result<Reply, CapabilityError>>(&response).unwrap(),
                Err(CapabilityError::PermissionDenied)
            ));
        }
    }

    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let request = encode(&Request::Commit {
        target: TARGET,
        before,
        desired,
        context: Some(u64::MAX),
    })
    .unwrap();
    let response = worker_external_with(
        &root,
        &plugins,
        original_target,
        &request,
        |_, target, _| {
            assert_eq!(target, Some(TARGET));
            // Change a byte after the worker selected the authenticated snapshot.
            fs::write(&path, EXTERNAL_SOURCE.replace("while true", "while truf")).unwrap();
            Ok(Box::new(ReadDevice {
                session: 2,
                trace: Rc::clone(&trace),
                scenario: ReadScenario::default(),
                observed_firmware: None,
            }))
        },
    )
    .unwrap();
    assert!(matches!(
        decode::<Result<Reply, CapabilityError>>(&response).unwrap(),
        Err(CapabilityError::PermissionDenied)
    ));
    assert_eq!(trace.borrow().reads.len(), 2);
}

#[test]
fn stale_external_grant_rejects_an_unloadable_package_by_id() {
    use crate::tests::{EXTERNAL_ID, EXTERNAL_SOURCE};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let plugins = temp.path().join("plugins");
    fs::create_dir(&plugins).unwrap();
    let path = plugins.join("demo.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(EXTERNAL_ID).unwrap() else {
        panic!("expected external plugin");
    };
    external::install(&root, package).unwrap();
    fs::write(
        &path,
        EXTERNAL_SOURCE.replacen("schema_version = 1", "schema_version = 2", 1),
    )
    .unwrap();
    let changed = Registry::scan(&plugins);
    assert!(matches!(
        control_entry(&root, &changed, EXTERNAL_ID, None),
        Err(CapabilityError::PermissionDenied)
    ));
}

#[test]
fn a_reimport_and_reauthorization_never_revive_an_old_binding() {
    use crate::{
        plugin_management::Manager,
        tests::{EXTERNAL_ID, EXTERNAL_SOURCE},
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let plugins = plugin_dir(&root);
    let manager = Manager::new(root.clone());
    let picked = temp.path().join("old.rgp.luau");
    fs::write(&picked, EXTERNAL_SOURCE).unwrap();
    let import = manager.preview_import(&picked).unwrap();
    manager.commit_import(&import).unwrap();
    let registry = Registry::scan(&plugins);
    let entry = registry.find(EXTERNAL_ID).unwrap();
    let original_hash = entry.fingerprint().unwrap();
    set_device_control_permission(&root, entry, true, || Ok(())).unwrap();
    let target = host::ExternalTarget::new(EXTERNAL_ID, original_hash).unwrap();
    let trace = Rc::new(RefCell::new(ReadTrace::default()));
    let observed = controls_in(&root, entry, |text| {
        worker_external_with(&root, &plugins, target, text, |_, _, _| {
            Ok(Box::new(ReadDevice {
                session: 1,
                trace: Rc::clone(&trace),
                scenario: ReadScenario::default(),
                observed_firmware: None,
            }))
        })
    })
    .unwrap();

    let edited = temp.path().join("new.rgp.luau");
    fs::write(&edited, format!("{EXTERNAL_SOURCE}\n-- edit\n")).unwrap();
    manager
        .commit_import(&manager.preview_import(&edited).unwrap())
        .unwrap();
    manager
        .commit_import(&manager.preview_import(&picked).unwrap())
        .unwrap();
    let registry = Registry::scan(&plugins);
    let entry = registry.find(EXTERNAL_ID).unwrap();
    assert_eq!(entry.fingerprint(), Some(original_hash));
    assert!(!is_installed(&root, entry).unwrap());
    set_device_control_permission(&root, entry, true, || Ok(())).unwrap();
    let before = trace.borrow().reads.len();
    assert_eq!(
        apply_setting_in(
            &root,
            &plugins,
            &observed.binding,
            Setting::DeviceVolume(100),
            Setting::DeviceVolume(50),
        ),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(
        observed.binding.check_active(),
        Err(CapabilityError::TargetInvalid)
    );
    assert_eq!(trace.borrow().reads.len(), before);
}

#[test]
fn an_external_manifest_alone_cannot_grant_a_new_device_protocol_or_firmware_probe() {
    use crate::tests::{EXTERNAL_ID, EXTERNAL_SOURCE};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("demo.rgp.luau");
    let inspect_descriptor = concat!(
        "[[capabilities]]\n",
        "id = \"device.firmware_version\"\n",
        "type = \"firmware_version\"\n",
        "access = \"read\"\n",
        "readback = \"exact\"\n",
    );
    for (source, can_control, can_adjust) in [
        (EXTERNAL_SOURCE.into(), true, true),
        (EXTERNAL_SOURCE.replace(inspect_descriptor, ""), true, false),
        (
            EXTERNAL_SOURCE.replace("pid = 0x4322", "pid = 0x4323"),
            false,
            false,
        ),
        (
            EXTERNAL_SOURCE.replace("input_report_id = 0x4b", "input_report_id = 0x4c"),
            false,
            false,
        ),
    ] {
        fs::write(&path, source).unwrap();
        let registry = Registry::scan(temp.path());
        let entry = registry.find(EXTERNAL_ID).expect("still discoverable");
        let Entry::External(package) = entry else {
            panic!("expected external plugin");
        };
        assert_eq!(
            registry::external_hid_policy(package).is_some(),
            can_control
        );
        assert_eq!(entry.controls_available(), can_control);
        assert_eq!(supports_scope(entry, GrantClass::Adjust), can_adjust);
        assert!(!supports_scope(entry, GrantClass::Onboard));
    }
}
