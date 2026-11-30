use super::*;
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
