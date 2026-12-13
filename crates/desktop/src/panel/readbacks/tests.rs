use super::*;
use crate::panel::{
    CardTelemetry, ReadRecovery, TargetStateUnknown, discard_uncertain_model,
    home_snapshot_changed, retain_connected, smoke,
};
use rigpanel_platform::{CapabilityId, Dashboard, DeviceCategory, PowerSource, Setting};
use std::collections::HashMap;

fn direct_model(id: &str) -> ModelRow {
    let mut row = smoke::model(
        id,
        "DAC",
        DeviceCategory::DacAmp,
        PowerSource::WiredOnly,
        1,
        false,
    );
    row.content_sha256 = Some("1".repeat(64));
    row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
    row.direct_available.inspect = true;
    row.direct_available.settings.read = true;
    row.direct_permissions = row.direct_available;
    row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    row.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    row.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    row
}

fn firmware_version() -> FirmwareVersion {
    FirmwareVersion::parse("0.5").unwrap()
}

fn readings(row: &ModelRow) -> CardTelemetry {
    let mut cache = CardTelemetry::default();
    cache.record_firmware(
        firmware_version(),
        ReadEvidence::capture(row, Scope::Inspect(TrustPath::DirectHid)).unwrap(),
    );
    cache.record_settings(
        ReadEvidence::capture(row, Scope::Read(TrustPath::DirectHid)).unwrap(),
        &[Setting::DeviceVolume(42)],
        None,
    );
    cache
}

fn dashboard(devices: impl Into<Vec<ModelRow>>) -> Dashboard {
    Dashboard {
        devices: devices.into(),
        connected_models: Vec::new(),
    }
}

fn after_refresh(before: &ModelRow, after: ModelRow) -> Option<CardTelemetry> {
    let mut cache = HashMap::from([(before.plugin_id.clone(), readings(before))]);
    retain_connected(
        &mut cache,
        Some(&dashboard([before.clone()])),
        &dashboard([after]),
        &ReadRecovery::default(),
    );
    cache.remove(&before.plugin_id)
}

fn visible_readings(cache: &CardTelemetry) -> (Option<FirmwareVersion>, bool) {
    let firmware = cache.firmware_readback().map(|(version, _)| version);
    let mut settings = cache.clone();
    settings.clear_inspection();
    (firmware, !settings.is_empty())
}

#[test]
fn unconfirmed_write_discards_every_cache_for_its_model() {
    let first = direct_model("fixture.first");
    let second = direct_model("fixture.second");
    let mut separate = direct_model("fixture.separate");
    separate.product_id += 1;
    let mut cache = HashMap::from([
        (first.plugin_id.clone(), readings(&first)),
        (second.plugin_id.clone(), readings(&second)),
        (separate.plugin_id.clone(), readings(&separate)),
    ]);
    let target = TargetStateUnknown::for_model(&first);
    let inventory = dashboard([first, second, separate]);

    discard_uncertain_model(&mut cache, Some(&inventory), &target);
    retain_connected(
        &mut cache,
        Some(&inventory),
        &inventory,
        &ReadRecovery::default(),
    );

    assert_eq!(
        cache.keys().map(String::as_str).collect::<Vec<_>>(),
        ["fixture.separate"]
    );
}

#[test]
fn pending_recovery_discards_late_readbacks_across_matching_packages() {
    let first = direct_model("fixture.first");
    let second = direct_model("fixture.second");
    let mut separate = direct_model("fixture.separate");
    separate.product_id += 1;
    let recovery = ReadRecovery::default();
    recovery.require_for_test(&first, CapabilityId::AudioDeviceVolume);
    let mut cache = HashMap::from([
        (first.plugin_id.clone(), readings(&first)),
        (second.plugin_id.clone(), readings(&second)),
        (separate.plugin_id.clone(), readings(&separate)),
    ]);
    let inventory = dashboard([first, second, separate]);

    retain_connected(&mut cache, Some(&inventory), &inventory, &recovery);

    assert_eq!(
        cache.keys().map(String::as_str).collect::<Vec<_>>(),
        ["fixture.separate"]
    );
}

#[test]
fn home_watch_detects_scope_renewal_and_changing_physical_count() {
    let row = direct_model("fixture.direct");
    let before = dashboard([row.clone()]);
    assert!(!home_snapshot_changed(&before, &dashboard([row.clone()])));

    let mut renewed = row.clone();
    renewed.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    assert!(home_snapshot_changed(&before, &dashboard([renewed])));

    let mut multiple = row;
    multiple.connected_count = 2;
    assert!(home_snapshot_changed(&before, &dashboard([multiple])));
}

#[test]
fn passive_refresh_preserves_confirmed_direct_settings_and_firmware() {
    let row = direct_model("fixture.direct");
    let cache = after_refresh(&row, row.clone()).unwrap();

    assert_eq!(visible_readings(&cache), (Some(firmware_version()), true));
}

#[test]
fn revoking_one_scope_clears_its_readings_even_if_the_legacy_route_is_authorized() {
    let mut row = direct_model("fixture.direct");
    row.installed = true;
    row.control_permissions.read = true;

    let mut inspect_revoked = row.clone();
    inspect_revoked.direct_permissions.inspect = false;
    inspect_revoked.direct_inspect_authorization = None;
    inspect_revoked.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    let cache = after_refresh(&row, inspect_revoked).unwrap();
    assert_eq!(visible_readings(&cache), (None, true));

    let mut read_revoked = row.clone();
    read_revoked.direct_permissions.settings.read = false;
    read_revoked.direct_read_authorization = None;
    read_revoked.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    let cache = after_refresh(&row, read_revoked).unwrap();
    assert_eq!(visible_readings(&cache), (Some(firmware_version()), false));
}

#[test]
fn renewal_of_an_authorized_scope_clears_only_its_readings() {
    let row = direct_model("fixture.direct");

    let mut inspect_renewed = row.clone();
    inspect_renewed.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    inspect_renewed.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    let cache = after_refresh(&row, inspect_renewed).unwrap();
    assert_eq!(visible_readings(&cache), (None, true));

    let mut read_renewed = row.clone();
    read_renewed.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    read_renewed.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
    let cache = after_refresh(&row, read_renewed).unwrap();
    assert_eq!(visible_readings(&cache), (Some(firmware_version()), false));
}

#[test]
fn replacing_one_matching_package_invalidates_only_its_readings() {
    let first = direct_model("fixture.first");
    let mut second = direct_model("fixture.second");
    second.content_sha256 = Some("2".repeat(64));
    let mut cache = HashMap::from([
        (first.plugin_id.clone(), readings(&first)),
        (second.plugin_id.clone(), readings(&second)),
    ]);
    let before = dashboard([first.clone(), second.clone()]);
    let mut replacement = first.clone();
    replacement.content_sha256 = Some("3".repeat(64));
    let after = dashboard([replacement, second.clone()]);

    retain_connected(&mut cache, Some(&before), &after, &ReadRecovery::default());

    assert!(!cache.contains_key(&first.plugin_id));
    assert_eq!(
        visible_readings(&cache[&second.plugin_id]),
        (Some(firmware_version()), true)
    );
}

#[test]
fn losing_a_unique_proven_physical_connection_clears_both_readings() {
    let row = direct_model("fixture.direct");
    type Change = (&'static str, fn(&mut ModelRow));
    let changes: [Change; 7] = [
        ("unplugged", |row| {
            row.connected = false;
            row.connected_count = 0;
            row.connection_epoch = None;
        }),
        ("missing connection evidence", |row| {
            row.connection_epoch = None
        }),
        ("new connection epoch after reconnect or wake", |row| {
            row.connection_epoch = Some(ConnectionEpoch::fixture(2));
        }),
        ("changed power evidence", |row| {
            row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 1, 2]));
        }),
        ("missing topology evidence", |row| row.hid_topology = None),
        ("changed composite interface", |row| {
            row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 4, 1, 3, 1, 0, 0]));
        }),
        ("another unit of the same model", |row| {
            row.connected_count = 2
        }),
    ];

    for (scenario, change) in changes {
        let mut after = row.clone();
        change(&mut after);
        assert!(after_refresh(&row, after).is_none(), "{scenario}");
    }
}

#[test]
fn external_packages_ignore_stale_legacy_flags_and_require_direct_evidence() {
    let mut row = direct_model("fixture.external-direct-required");
    row.installed = true;
    row.inspect_available = true;
    row.control_permissions.read = true;

    assert!(ReadEvidence::capture(&row, Scope::Inspect(TrustPath::DirectHid)).is_some());
    assert!(ReadEvidence::capture(&row, Scope::Read(TrustPath::DirectHid)).is_some());
    assert!(super::can_inspect_now(&row));

    row.direct_permissions.inspect = false;
    assert!(!super::can_inspect_now(&row));
    assert!(ReadEvidence::capture(&row, Scope::Inspect(TrustPath::DirectHid)).is_none());

    row.direct_permissions.inspect = true;
    row.content_sha256 = None;
    assert!(!super::can_inspect_now(&row));
    assert!(ReadEvidence::capture(&row, Scope::Inspect(TrustPath::DirectHid)).is_none());
    assert!(ReadEvidence::capture(&row, Scope::Read(TrustPath::DirectHid)).is_none());
}
