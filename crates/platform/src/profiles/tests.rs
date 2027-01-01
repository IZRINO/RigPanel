use super::*;
use crate::DataDir;
use crate::macros::DevicePatchExecutor;
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, CustomSettingKey, CustomValue, LogicalDeviceId, Setting,
    SettingKey, SettingValue,
};
use std::collections::BTreeMap;

fn dac() -> LogicalDeviceId {
    LogicalDeviceId::new("test.dac")
}

fn mouse() -> LogicalDeviceId {
    LogicalDeviceId::new("test.mouse")
}

fn sample_profile() -> GlobalProfile {
    GlobalProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        id: "work-desk".into(),
        name: "Work Desk".into(),
        description: Some("Daily audio and mouse settings".into()),
        macro_set_id: Some("desk-macros".into()),
        targets: vec![
            ProfileTarget {
                logical_device: dac(),
                settings: vec![
                    SettingValue::Standard(Setting::DeviceVolume(42)),
                    SettingValue::Standard(Setting::DeviceMute(false)),
                ],
            },
            ProfileTarget {
                logical_device: mouse(),
                settings: vec![SettingValue::Custom {
                    key: CustomSettingKey {
                        plugin_id: "test.mouse".into(),
                        id: "led_mode".into(),
                    },
                    value: CustomValue::Choice("static".into()),
                }],
            },
        ],
    }
}

struct MockExecutor {
    availability: BTreeMap<(LogicalDeviceId, SettingKey), TargetAvailability>,
    outcomes: BTreeMap<(LogicalDeviceId, SettingKey), ApplyOutcome>,
    current: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
    writes: Vec<(LogicalDeviceId, SettingValue)>,
}

impl MockExecutor {
    fn new() -> Self {
        Self {
            availability: BTreeMap::new(),
            outcomes: BTreeMap::new(),
            current: BTreeMap::new(),
            writes: Vec::new(),
        }
    }
}

impl DevicePatchExecutor for MockExecutor {
    fn check_target(&self, target: &LogicalDeviceId, key: &SettingKey) -> TargetAvailability {
        self.availability
            .get(&(target.clone(), key.clone()))
            .copied()
            .unwrap_or(TargetAvailability::Offline)
    }

    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        Ok(self.current.get(&(target.clone(), key.clone())).cloned())
    }

    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome {
        self.writes.push((target.clone(), value.clone()));
        let key = value.key();
        if let Some(outcome) = self.outcomes.get(&(target.clone(), key.clone())).cloned() {
            if outcome.state == ApplyState::Verified
                && let Some(verified) = &outcome.verified_value
            {
                self.current.insert((target.clone(), key), verified.clone());
            }
            return outcome;
        }
        self.current.insert((target.clone(), key), value.clone());
        ApplyOutcome::verified(value.clone())
    }
}

#[test]
fn profile_store_atomic_crud_export_import_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = DataDir::from_local_app_data(temp.path()).unwrap();
    let store = ProfileStore::from_data_dir(&data_dir);
    assert!(store.list().unwrap().is_empty());

    let profile = sample_profile();
    store.save(&profile).unwrap();
    assert_eq!(store.list().unwrap(), vec![profile.clone()]);
    assert_eq!(store.load("work-desk").unwrap(), profile);

    let exported = store.export_json("work-desk").unwrap();
    store.delete("work-desk").unwrap();
    assert_eq!(
        store.load("work-desk").unwrap_err(),
        ProfileError::NotFound("work-desk".into())
    );

    let imported = store.import_json(exported.as_bytes()).unwrap();
    assert_eq!(imported, profile);
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn import_rejects_bad_version_unknown_corrupt_oversized_and_forbidden_fields() {
    let bad_version = br#"{"schema_version":2,"id":"p1","name":"P1","targets":[]}"#;
    assert_eq!(
        validate_profile_json(bad_version).unwrap_err(),
        ProfileError::InvalidSchemaVersion(2)
    );

    let unknown_field = br#"{"schema_version":1,"id":"p1","name":"P1","extra":true,"targets":[]}"#;
    assert!(matches!(
        validate_profile_json(unknown_field),
        Err(ProfileError::Corrupt(_))
    ));

    let corrupt = b"{not valid json";
    assert!(matches!(
        validate_profile_json(corrupt),
        Err(ProfileError::Corrupt(_))
    ));

    let oversized = vec![b' '; MAX_PROFILE_BYTES + 1];
    assert!(matches!(
        validate_profile_json(&oversized),
        Err(ProfileError::Oversized { .. })
    ));

    for forbidden_json in [
        r#"{"schema_version":1,"id":"p1","name":"P1","protocol_frames":[[1,2]],"targets":[]}"#,
        r#"{"schema_version":1,"id":"p1","name":"P1","grants":{"read":true},"targets":[]}"#,
        r#"{"schema_version":1,"id":"p1","name":"P1","session_id":"abc","targets":[]}"#,
        r#"{"schema_version":1,"id":"p1","name":"P1","targets":[{"logical_device":{"plugin_id":"test.dac"},"settings":[],"attachment_proof":[1,2,3]}]}"#,
    ] {
        assert!(
            matches!(
                validate_profile_json(forbidden_json.as_bytes()),
                Err(ProfileError::ForbiddenField(_))
            ),
            "expected ForbiddenField for {forbidden_json}"
        );
    }

    // Also reject read-only capability and unsafe IDs.
    let read_only = GlobalProfile {
        schema_version: 1,
        id: "con".into(),
        name: "Reserved".into(),
        description: None,
        macro_set_id: None,
        targets: Vec::new(),
    };
    assert_eq!(
        read_only.validate().unwrap_err(),
        ProfileError::InvalidId("con".into())
    );
}

#[test]
fn multi_device_apply_reports_honest_3_state_and_skips_unsafe_targets() {
    let profile = GlobalProfile {
        schema_version: 1,
        id: "mixed".into(),
        name: "Mixed".into(),
        description: None,
        macro_set_id: None,
        targets: vec![
            ProfileTarget {
                logical_device: dac(),
                settings: vec![
                    SettingValue::Standard(Setting::DeviceVolume(55)),
                    SettingValue::Standard(Setting::DeviceMute(true)),
                ],
            },
            ProfileTarget {
                logical_device: mouse(),
                settings: vec![SettingValue::Custom {
                    key: CustomSettingKey {
                        plugin_id: "test.mouse".into(),
                        id: "led_mode".into(),
                    },
                    value: CustomValue::Choice("off".into()),
                }],
            },
            ProfileTarget {
                logical_device: LogicalDeviceId::new("test.unverified"),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(10))],
            },
            ProfileTarget {
                logical_device: LogicalDeviceId::new("test.offline"),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(20))],
            },
        ],
    };

    let mut exec = MockExecutor::new();
    let vol_key = SettingKey::Standard(CapabilityId::AudioDeviceVolume);
    let mute_key = SettingKey::Standard(CapabilityId::AudioDeviceMute);
    let led_key = SettingKey::Custom(CustomSettingKey {
        plugin_id: "test.mouse".into(),
        id: "led_mode".into(),
    });

    exec.availability
        .insert((dac(), vol_key.clone()), TargetAvailability::Ready);
    exec.availability
        .insert((dac(), mute_key.clone()), TargetAvailability::Ready);
    exec.outcomes.insert(
        (dac(), mute_key.clone()),
        ApplyOutcome::unverified_not_restored("readback mismatch"),
    );
    exec.availability
        .insert((mouse(), led_key.clone()), TargetAvailability::Unauthorized);
    exec.availability.insert(
        (LogicalDeviceId::new("test.unverified"), vol_key.clone()),
        TargetAvailability::Unverified,
    );
    exec.availability.insert(
        (LogicalDeviceId::new("test.offline"), vol_key.clone()),
        TargetAvailability::Offline,
    );

    let report = apply_profile(&profile, &mut exec);
    assert!(!report.is_atomic_transaction);
    assert_eq!(report.verified_count(), 1);
    assert_eq!(report.unverified_not_restored_count(), 1);
    assert_eq!(report.not_executed_count(), 3);
    assert!(!report.all_verified());

    // Zero speculative writes to unauthorized, unverified, or offline targets.
    assert_eq!(exec.writes.len(), 2);
    assert!(exec.writes.iter().all(|(target, _)| target == &dac()));

    assert_eq!(report.items[0].state, ApplyState::Verified);
    assert_eq!(report.items[1].state, ApplyState::UnverifiedNotRestored);
    assert_eq!(
        report.items[2].skip_reason,
        Some(TargetAvailability::Unauthorized)
    );
    assert_eq!(
        report.items[3].skip_reason,
        Some(TargetAvailability::Unverified)
    );
    assert_eq!(
        report.items[4].skip_reason,
        Some(TargetAvailability::Offline)
    );
}

#[test]
fn store_rejects_id_mismatch_and_oversized_file_on_load() {
    let temp = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(temp.path().join("profiles"));
    std::fs::create_dir_all(store.dir()).unwrap();

    let json = serde_json::to_vec(&sample_profile()).unwrap();
    std::fs::write(store.dir().join("other-name.json"), json).unwrap();
    assert!(matches!(
        store.load("other-name"),
        Err(ProfileError::IdMismatch { .. })
    ));

    std::fs::write(
        store.dir().join("huge.json"),
        vec![b'x'; MAX_PROFILE_BYTES + 1],
    )
    .unwrap();
    assert!(matches!(
        store.load("huge"),
        Err(ProfileError::Oversized { .. })
    ));
}
