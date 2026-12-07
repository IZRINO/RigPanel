use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    count: Cell<usize>,
    pureaural_count: Cell<usize>,
    pureaural_epoch: Cell<Option<u64>>,
    hid_members: RefCell<BTreeMap<u8, Vec<[u64; 8]>>>,
    worker_discoveries: Cell<usize>,
    inspections: Cell<usize>,
    pureaural_reply: RefCell<String>,
}

impl Backend for Fake {
    fn connected(&self) -> Result<Discovery, PlatformError> {
        self.worker_discoveries
            .set(self.worker_discoveries.get() + 1);
        Ok(self.discovery())
    }

    fn passive_discovery(&self, registry: &Registry) -> Result<PassiveDiscovery, PlatformError> {
        let models = self.discovery();
        let hid_topologies = collect_hid_topologies(&models, registry, |requests| {
            requests
                .iter()
                .map(|request| {
                    self.hid_members
                        .borrow()
                        .get(&request.interface_number)
                        .cloned()
                })
                .collect()
        });
        Ok(PassiveDiscovery {
            models,
            hid_topologies,
        })
    }

    fn inspect(
        &self,
        _: host::DeviceWorkerKey<'_>,
        key: BuiltinPlugin,
    ) -> Result<String, CapabilityError> {
        self.inspections.set(self.inspections.get() + 1);
        if key.get() == 2 {
            return Ok(self.pureaural_reply.borrow().clone());
        }
        assert_eq!(key.get(), 1);
        inspect_wire::encode(
            &CATALOG[0].1,
            &inventory([Observation::Known(
                EndpointCounts {
                    playback: 1,
                    capture: 1,
                }
                .into(),
            )]),
        )
    }

    fn inspect_external(
        &self,
        _: host::DeviceWorkerKey<'_>,
        _: host::ExternalTarget<'_>,
    ) -> Result<String, CapabilityError> {
        self.inspections.set(self.inspections.get() + 1);
        Err(CapabilityError::TargetInvalid)
    }
}

impl Fake {
    fn discovery(&self) -> Discovery {
        let models = vec![
            ConnectedModel {
                count: self.count.get(),
                epoch: None,
            },
            ConnectedModel {
                count: self.pureaural_count.get(),
                epoch: self
                    .pureaural_epoch
                    .get()
                    .map(|stamp| ConnectionEpoch::fixture(stamp).0),
            },
        ];
        Discovery {
            version: DISCOVERY_VERSION,
            external: vec![(0x3302, 0x4322, models[1].clone())],
            connected_models: Vec::new(),
            models,
        }
    }
}

const ID: &str = "sony.inzone-h6-air";
const PUREAURAL: &str = "nicehck.pureaural";
const VERSION_REPLY: &str = concat!(
    r#"{"version":1,"report":{"total":1,"observations":[{"capability":"device.firmware_version","#,
    r#""selector":null,"result":{"known":{"firmware_version":"0.10"}}}]}}"#,
);

pub(super) const EXTERNAL_ID: &str = "test.pureaural";
pub(super) const EXTERNAL_SOURCE: &str = r#"--[[rigpanel
schema_version = 1
grant_version = 7
plugin_id = "test.pureaural"
device = "Test PureAural"
short_name = "Test DAC"
category = "dac_amp"
power_source = "wired_only"
[match]
vid = 0x3302
pid = 0x4322
connection = "usb_type_c"
[hid]
interface = 0
usage_page = 0x000c
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
[[capabilities]]
id = "audio.device.volume"
type = "integer"
unit = "percent"
min = 0
max = 100
step = 1
access = ["read", "adjust"]
readback = "exact"
]]
while true do end
"#;

#[test]
fn one_confirmed_action_enables_or_revokes_all_bundled_controls() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    assert_eq!(
        panel.set_device_control_permission(PUREAURAL, None, true),
        Err(CapabilityError::TargetInvalid)
    );
    panel.backend.pureaural_count.set(1);
    panel.backend.pureaural_reply.replace(VERSION_REPLY.into());
    let permissions = || {
        let dashboard = panel.refresh().unwrap();
        let row = dashboard
            .devices
            .iter()
            .find(|row| row.plugin_id == PUREAURAL)
            .unwrap();
        assert!(row.installed && row.controls_available);
        assert!(row.adjust_available && row.onboard_available);
        row.control_permissions
    };

    panel
        .set_device_control_permission(PUREAURAL, None, true)
        .unwrap();
    assert!(permissions().covers(true, true));

    panel
        .set_device_control_permission(PUREAURAL, None, false)
        .unwrap();
    assert_eq!(permissions(), ControlPermissions::default());
    assert!(panel.inspect(PUREAURAL).is_ok());
}

#[test]
fn new_control_permission_requires_one_matching_device_at_confirmation() {
    for previously_installed in [false, true] {
        for (count, error) in [
            (2, CapabilityError::TargetAmbiguous),
            (0, CapabilityError::TargetInvalid),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let panel = Platform::new(temp.path().join("grants"), Fake::default());
            panel.backend.pureaural_count.set(1);
            if previously_installed {
                panel.set_installed(PUREAURAL, true).unwrap();
            }

            let row = || {
                panel
                    .refresh()
                    .unwrap()
                    .devices
                    .into_iter()
                    .find(|row| row.plugin_id == PUREAURAL)
                    .unwrap()
            };
            assert_eq!(row().connected_count, 1);

            // The attached devices change while the confirmation is open.
            panel.backend.pureaural_count.set(count);
            assert_eq!(
                panel.set_device_control_permission(PUREAURAL, None, true),
                Err(error),
                "connected count {count}, previously installed {previously_installed}"
            );

            panel.backend.pureaural_count.set(1);
            let state = row();
            assert_eq!(state.installed, previously_installed);
            assert_eq!(state.control_permissions, ControlPermissions::default());
        }
    }
}

#[test]
fn shareable_device_permission_is_limited_to_the_displayed_package_and_live_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);
    fs::create_dir(&panel.plugins).unwrap();
    let path = panel.plugins.join("test.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let row = || {
        panel
            .refresh()
            .unwrap()
            .devices
            .into_iter()
            .find(|row| row.plugin_id == EXTERNAL_ID)
            .unwrap()
    };
    let hash = row().content_sha256.unwrap();
    let denied = Err(CapabilityError::PermissionDenied);
    assert_eq!(
        panel.set_device_control_permission(EXTERNAL_ID, None, true),
        denied
    );
    panel
        .set_device_control_permission(EXTERNAL_ID, Some(&hash), true)
        .unwrap();
    let allowed = row();
    assert!(allowed.installed);
    assert!(allowed.adjust_available && !allowed.onboard_available);
    assert_eq!(
        allowed.control_permissions,
        ControlPermissions {
            read: true,
            adjust: true,
            onboard: false,
        }
    );

    fs::write(&path, format!("{EXTERNAL_SOURCE}-- edit\n")).unwrap();
    let changed = row();
    assert!(!changed.installed);
    assert_eq!(changed.control_permissions, ControlPermissions::default());
    assert_eq!(
        panel.set_device_control_permission(EXTERNAL_ID, Some(&hash), true),
        denied
    );
    let changed_hash = changed.content_sha256.unwrap();
    panel
        .set_device_control_permission(EXTERNAL_ID, Some(&changed_hash), true)
        .unwrap();
    assert!(row().control_permissions.covers(true, false));
    panel
        .set_device_control_permission(EXTERNAL_ID, Some(&changed_hash), false)
        .unwrap();
    let revoked = row();
    assert!(revoked.installed);
    assert_eq!(revoked.control_permissions, ControlPermissions::default());
}

#[test]
fn discovery_reads_external_manifest_without_starting_the_adapter() {
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("grants");
    let plugins = temp.path().join("plugins");
    fs::create_dir(&plugins).unwrap();
    fs::write(plugins.join("offline.rgp.luau"), EXTERNAL_SOURCE).unwrap();
    let panel = Platform::new(grants.clone(), Fake::default());
    panel.backend.pureaural_count.set(1);
    let dashboard = panel.refresh().unwrap();
    let candidate = dashboard
        .devices
        .iter()
        .find(|r| r.plugin_id == EXTERNAL_ID);
    assert!(candidate.is_some_and(|r| r.connected && !r.installed && r.controls_available));
    assert_eq!(
        panel.inspect(EXTERNAL_ID),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(panel.backend.inspections.get(), 0);
    assert!(!grants.exists());
}

#[test]
fn discovery_counts_physical_matches_across_imported_packages_before_authorization() {
    let local_app_data = tempfile::tempdir().unwrap();
    let panel = Platform::new(
        local_app_data.path().join("RigPanel").join("grants"),
        Fake::default(),
    );
    fs::create_dir_all(&panel.plugins).unwrap();
    fs::write(panel.plugins.join("first.rgp.luau"), EXTERNAL_SOURCE).unwrap();
    let second_id = "test.second";
    let second = EXTERNAL_SOURCE.replace(EXTERNAL_ID, second_id);
    fs::write(panel.plugins.join("second.rgp.luau"), second).unwrap();
    let rejected = EXTERNAL_SOURCE
        .replace(EXTERNAL_ID, "test.rejected")
        .replace("0x3302", "0x054c")
        .replace("0x4322", "0x0fc0")
        .replace("schema_version = 1", "schema_version = 99");
    fs::write(panel.plugins.join("rejected.rgp.luau"), rejected).unwrap();
    panel.backend.count.set(1);

    for physical_count in [1, 2, 0] {
        panel.backend.pureaural_count.set(physical_count);
        let dashboard = panel.refresh().unwrap();
        for id in [EXTERNAL_ID, second_id] {
            let row = dashboard
                .devices
                .iter()
                .find(|row| row.plugin_id == id)
                .unwrap();
            assert_eq!(row.connected_count, physical_count);
            assert!(!row.installed);
        }
        assert_eq!(dashboard.connected_device_count(), physical_count);
    }
    assert!(!panel.grants.exists());
}

#[test]
fn discovery_refresh_never_dispatches_a_worker() {
    let local_app_data = tempfile::tempdir().unwrap();
    let panel = Platform::new(
        local_app_data.path().join("RigPanel").join("grants"),
        Fake::default(),
    );
    fs::create_dir_all(&panel.plugins).unwrap();
    // The undispatched adapter would never return.
    fs::write(panel.plugins.join("inert.rgp.luau"), EXTERNAL_SOURCE).unwrap();
    panel.backend.pureaural_count.set(1);

    for _ in 0..2 {
        let dashboard = panel.refresh().unwrap();
        assert!(
            dashboard
                .devices
                .iter()
                .any(|row| row.plugin_id == EXTERNAL_ID && row.connected)
        );
    }
    assert_eq!(panel.backend.worker_discoveries.get(), 0);
    assert_eq!(panel.backend.inspections.get(), 0);
    assert!(!panel.grants.exists());
}

#[test]
fn discovery_keeps_package_interface_evidence_separate_from_physical_presence() {
    let local_app_data = tempfile::tempdir().unwrap();
    let panel = Platform::new(
        local_app_data.path().join("RigPanel").join("grants"),
        Fake::default(),
    );
    fs::create_dir_all(&panel.plugins).unwrap();
    fs::write(panel.plugins.join("first.rgp.luau"), EXTERNAL_SOURCE).unwrap();
    let second_id = "test.second";
    let second = EXTERNAL_SOURCE
        .replace(EXTERNAL_ID, second_id)
        .replace("interface = 0", "interface = 1");
    fs::write(panel.plugins.join("second.rgp.luau"), second).unwrap();
    panel.backend.pureaural_count.set(1);
    panel.backend.pureaural_epoch.set(Some(9));
    let first_target = [1, 9, 2, 11, 3, 12, 0, 0];
    let second_target = [1, 9, 4, 13, 5, 14, 0, 0];
    panel.backend.hid_members.replace(BTreeMap::from([
        (0, vec![first_target]),
        (1, vec![second_target]),
    ]));

    let dashboard = panel.refresh().unwrap();
    assert_eq!(dashboard.connected_device_count(), 1);
    for (id, target, other_target) in [
        (EXTERNAL_ID, first_target, second_target),
        (second_id, second_target, first_target),
    ] {
        let topology = dashboard
            .devices
            .iter()
            .find(|row| row.plugin_id == id)
            .unwrap()
            .hid_topology
            .as_ref()
            .unwrap();
        assert!(topology.contains_target(target));
        assert!(!topology.contains_target(other_target));
    }

    panel.backend.pureaural_count.set(2);
    let dashboard = panel.refresh().unwrap();
    assert_eq!(dashboard.connected_device_count(), 2);
    assert!(
        dashboard
            .devices
            .iter()
            .all(|row| row.hid_topology.is_none())
    );
}

#[test]
fn discovery_cannot_report_a_count_for_an_unreadable_package_directory() {
    let local_app_data = tempfile::tempdir().unwrap();
    let panel = Platform::new(
        local_app_data.path().join("RigPanel").join("grants"),
        Fake::default(),
    );
    fs::create_dir_all(panel.plugins.parent().unwrap()).unwrap();
    fs::write(&panel.plugins, b"not a directory").unwrap();
    assert!(matches!(
        panel.refresh(),
        Err(PlatformError::PluginInventory)
    ));
}

#[test]
fn edited_external_package_denies_inspection_on_both_sides() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);
    fs::create_dir(&panel.plugins).unwrap();
    let path = panel.plugins.join("offline.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let original = Registry::scan(&panel.plugins);
    let hash = original.find(EXTERNAL_ID).unwrap().fingerprint().unwrap();
    panel
        .set_installed_version(EXTERNAL_ID, true, Some(hash))
        .unwrap();
    // The installed package actually reaches the backend; this fake makes no HID calls.
    assert_eq!(
        panel.inspect(EXTERNAL_ID),
        Err(CapabilityError::TargetInvalid)
    );
    assert_eq!(panel.backend.inspections.get(), 1);

    fs::write(&path, EXTERNAL_SOURCE.replace("while true", "while truf")).unwrap();
    let changed = Registry::scan(&panel.plugins);
    let changed_hash = changed.find(EXTERNAL_ID).unwrap().fingerprint().unwrap();
    assert_ne!(hash, changed_hash);
    let denied = Err(CapabilityError::PermissionDenied);
    assert_eq!(panel.inspect(EXTERNAL_ID), denied);
    assert_eq!(panel.backend.inspections.get(), 1);
    assert_eq!(
        panel.set_installed_version(EXTERNAL_ID, true, Some(hash)),
        Err(PlatformError::Worker(CapabilityError::PermissionDenied))
    );
    for fingerprint in [hash, changed_hash] {
        let target = host::ExternalTarget::new(EXTERNAL_ID, fingerprint).unwrap();
        assert_eq!(
            external::inspect_in_worker(&panel.grants, &panel.plugins, target),
            denied
        );
    }
}

#[test]
fn absent_or_invalid_external_package_cannot_use_an_existing_grant() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);
    fs::create_dir(&panel.plugins).unwrap();
    let path = panel.plugins.join("test.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let registry = Registry::scan(&panel.plugins);
    let hash = registry.find(EXTERNAL_ID).unwrap().fingerprint().unwrap();
    panel
        .set_installed_version(EXTERNAL_ID, true, Some(hash))
        .unwrap();

    let grant = panel
        .grants
        .join(format!("{EXTERNAL_ID}.external.inspect.grant"));
    let original = fs::read_to_string(&grant).unwrap();
    fs::write(&grant, original.replacen("\n7\n", "\n6\n", 1)).unwrap();
    let target = host::ExternalTarget::new(EXTERNAL_ID, hash).unwrap();
    let denied = Err(CapabilityError::PermissionDenied);
    assert_eq!(panel.inspect(EXTERNAL_ID), denied);
    assert_eq!(
        external::inspect_in_worker(&panel.grants, &panel.plugins, target),
        denied
    );
    assert_eq!(panel.backend.inspections.get(), 0);

    fs::write(&grant, original).unwrap();
    for source in [
        Some(EXTERNAL_SOURCE.replacen("schema_version = 1", "schema_version = 2", 1)),
        None,
    ] {
        match source {
            Some(source) => fs::write(&path, source).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
        assert_eq!(panel.inspect(EXTERNAL_ID), denied);
        assert_eq!(
            external::inspect_in_worker(&panel.grants, &panel.plugins, target),
            denied
        );
    }
    assert_eq!(panel.backend.inspections.get(), 0);
}

#[test]
fn dashboard_does_not_equate_unchanged_counts_with_the_same_device_connection() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().into(), Fake::default());
    panel.backend.pureaural_count.set(1);
    panel.backend.pureaural_epoch.set(Some(71));
    panel.set_installed(PUREAURAL, true).unwrap();
    let initial = panel.refresh().unwrap().devices.pop().unwrap();
    assert!(initial.connection_epoch.is_some());
    let unchanged = panel.refresh().unwrap().devices.pop().unwrap();
    assert!(initial.connection_epoch == unchanged.connection_epoch);

    panel.backend.pureaural_epoch.set(Some(72));
    let reconnected = panel.refresh().unwrap().devices.pop().unwrap();
    assert_eq!(initial.connected_count, reconnected.connected_count);
    assert!(initial.connection_epoch != reconnected.connection_epoch);
    assert!(reconnected.installed && reconnected.connected);

    panel.backend.pureaural_epoch.set(None);
    let unknown = panel.refresh().unwrap().devices.pop().unwrap();
    assert_eq!(initial.connected_count, unknown.connected_count);
    assert!(unknown.connection_epoch.is_none());
    assert_eq!(panel.backend.inspections.get(), 0);
}

#[test]
fn discovery_pipe_preserves_complete_evidence_and_rejects_partial_evidence() {
    use rigpanel_devices::{MAX_CONNECTION_EVIDENCE_DEVICES, UsbConnectionEvidence, UsbPresence};

    let presence = || UsbPresence {
        count: MAX_CONNECTION_EVIDENCE_DEVICES,
        evidence: Some(UsbConnectionEvidence {
            power: [u64::MAX; 2],
            arrivals: (0..MAX_CONNECTION_EVIDENCE_DEVICES as u32)
                .rev()
                .map(|i| (u32::MAX - i, u64::MAX))
                .collect(),
        }),
    };
    let wire = encode_discovery(discovery_from_presence(
        (0..CATALOG.len()).map(|_| presence()).collect(),
        &[],
        &[],
    ))
    .unwrap();
    assert!(wire.len() < host::MAX_REPLY_BYTES);
    let decoded = decode_discovery(&wire).unwrap().models;
    assert!(decoded.iter().all(|row| {
        let Some(evidence) = &row.epoch else {
            return false;
        };
        row.count == MAX_CONNECTION_EVIDENCE_DEVICES
            && evidence.power == [u64::MAX; 2]
            && evidence.arrivals.last() == Some(&(u32::MAX, u64::MAX))
    }));

    for models in [
        r#"[{"count":0,"epoch":{"power":[0,0],"arrivals":[[1,4]]}}]"#,
        r#"[{"count":3,"epoch":{"power":[0,0],"arrivals":[[1,4],[2,5]]}}]"#,
        r#"[{"count":2,"epoch":{"power":[0,0],"arrivals":[[1,4],[1,5]]}}]"#,
        r#"[{"count":2,"epoch":{"power":[0,0],"arrivals":[[2,4],[1,5]]}}]"#,
        r#"[{"count":1,"epoch":{"power":[0,0],"arrivals":[[1,0]]}}]"#,
        r#"[{"count":1}]"#,
    ] {
        let wire = format!(r#"{{"version":1,"models":{models}}}"#);
        assert!(matches!(
            decode_discovery(&wire),
            Err(PlatformError::DiscoveryFormat)
        ));
    }
    assert!(matches!(
        decode_discovery(r#"{"version":2,"models":[]}"#),
        Err(PlatformError::DiscoveryFormat)
    ));

    let external: Vec<_> = (0..64)
        .map(|pid| rigpanel_devices::UsbId { vid: 0xffff, pid })
        .collect();
    let oversized_catalog = encode_discovery(discovery_from_presence(
        (0..(CATALOG.len() + external.len()))
            .map(|_| presence())
            .collect(),
        &external,
        &[],
    ))
    .unwrap();
    let count_only = decode_discovery(&oversized_catalog).unwrap();
    assert_eq!(count_only.external.len(), external.len());
    assert!(
        count_only
            .external
            .iter()
            .map(|(_, _, row)| row)
            .all(|row| { row.count == MAX_CONNECTION_EVIDENCE_DEVICES && row.epoch.is_none() })
    );
}

#[test]
fn dashboard_exposes_the_bundled_models_card_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().into(), Fake::default());
    panel.backend.count.set(1);
    panel.set_installed(ID, true).unwrap();
    panel.backend.count.set(0);
    panel.backend.pureaural_count.set(1);

    let dashboard = panel.refresh().unwrap();
    let row = |id| {
        dashboard
            .devices
            .iter()
            .find(|row| row.plugin_id == id)
            .unwrap()
    };
    let audio_box = row(ID);
    assert_eq!(audio_box.category, DeviceCategory::AudioBox);
    assert_eq!(audio_box.power_source, PowerSource::WiredOnly);
    assert_eq!(audio_box.image_asset, None);
    assert!(audio_box.installed && !audio_box.connected);

    let dac = row(PUREAURAL);
    assert_eq!(dac.category, DeviceCategory::DacAmp);
    assert_eq!(dac.power_source, PowerSource::WiredOnly);
    assert_eq!(dac.image_asset, None);
    assert_eq!(dac.connection, Connection::UsbTypeC);
    assert!(dac.connected && !dac.installed);
    assert_eq!(panel.backend.inspections.get(), 0);
}

#[test]
fn discovers_pureaural_without_reusing_the_h6_air_grant() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().into(), Fake::default());
    panel.backend.count.set(1);
    panel.set_installed(ID, true).unwrap();
    panel.backend.pureaural_count.set(2);
    let dashboard = panel.refresh().unwrap();
    let candidate = dashboard
        .devices
        .iter()
        .find(|row| row.plugin_id == PUREAURAL)
        .unwrap();
    assert_eq!(candidate.connected_count, 2);
    assert!(candidate.connected && !candidate.installed);
    assert_eq!(
        candidate.inspect_capability,
        CapabilityId::DeviceFirmwareVersion
    );
    assert_eq!(
        panel.inspect(PUREAURAL),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(panel.backend.inspections.get(), 0);
}

#[test]
fn pureaural_reads_firmware_only_until_its_authorization_is_revoked() {
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("grants");
    fs::create_dir(&grants).unwrap();
    let panel = Platform::new(grants.clone(), Fake::default());
    panel.backend.pureaural_count.set(1);
    panel.backend.pureaural_reply.replace(VERSION_REPLY.into());
    let plugin = rigpanel_nicehck_pureaural::PLUGIN;
    let entry = (
        BuiltinPlugin::new(2).unwrap(),
        BundledPlugin::new(plugin.manifest, plugin.inspect_capability, || {
            panic!("a denied worker must not invoke the adapter")
        }),
    );
    let assert_denied = || {
        assert_eq!(
            panel.inspect(PUREAURAL),
            Err(CapabilityError::PermissionDenied)
        );
        assert_eq!(
            inspect_in_worker(&grants, &entry),
            Err(CapabilityError::PermissionDenied)
        );
    };

    fs::File::create(grants.join("sony.inzone-h6-air.v1.enabled")).unwrap();
    assert_denied();
    assert_eq!(panel.backend.inspections.get(), 0);
    panel.set_installed(PUREAURAL, true).unwrap();
    let report = panel.inspect(PUREAURAL).unwrap();
    assert_eq!(report.total, 1);
    let Observation::Known(value) = &report.observations[0].result else {
        panic!("expected a typed firmware version");
    };
    assert_eq!(FirmwareVersion::try_from(value).unwrap().as_str(), "0.10");
    panel.set_installed(PUREAURAL, false).unwrap();
    assert_denied();
    assert_eq!(panel.backend.inspections.get(), 1);
}

#[test]
fn pureaural_inspection_rejects_malformed_versions_and_cross_capability_replies() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);
    panel.set_installed(PUREAURAL, true).unwrap();
    for wire in [
        VERSION_REPLY[..VERSION_REPLY.len() - 1].into(),
        VERSION_REPLY.replace("\"0.10\"", "\"0..10\""),
        VERSION_REPLY.replace("\"0.10\"", "0.10"),
        VERSION_REPLY.replace("\"version\":1", "\"version\":2"),
        VERSION_REPLY.replace("device.firmware_version", "audio.endpoint_inventory"),
        VERSION_REPLY.replace("\"selector\":null", "\"selector\":{\"slot\":2}"),
    ] {
        panel.backend.pureaural_reply.replace(wire);
        assert_eq!(
            panel.inspect(PUREAURAL),
            Err(CapabilityError::InvalidResponse)
        );
    }
}

#[test]
fn version_files_cannot_extend_pureaural_consent_to_another_slot_or_scope() {
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("grants");
    fs::create_dir(&grants).unwrap();
    for filename in [
        "sony.inzone-h6-air.v1.enabled",
        "nicehck.pureaural.v1.enabled",
        "nicehck.pureaural.v2.enabled",
    ] {
        fs::File::create(grants.join(filename)).unwrap();
    }
    let panel = Platform::new(grants.clone(), Fake::default());
    for (slot, plugin_id, grant_version) in
        [(1, PUREAURAL, 1), (1, ID, 1), (2, ID, 1), (2, PUREAURAL, 2)]
    {
        let real = rigpanel_nicehck_pureaural::PLUGIN;
        let entry = (
            BuiltinPlugin::new(slot).unwrap(),
            BundledPlugin::new(
                CapabilityManifest {
                    plugin_id,
                    grant_version,
                    ..real.manifest
                },
                CapabilityId::DeviceFirmwareVersion,
                || panic!("an incompatible grant must not invoke the adapter"),
            ),
        );
        assert_eq!(
            panel.inspect_requested(
                &entry,
                entry.1.inspect_capability,
                Operation::Read,
                GrantClass::Inspect
            ),
            Err(CapabilityError::PermissionDenied)
        );
        assert_eq!(
            inspect_in_worker(&grants, &entry),
            Err(CapabilityError::PermissionDenied)
        );
    }
    assert_eq!(panel.backend.inspections.get(), 0);
}

fn inventory(results: impl IntoIterator<Item = Observation>) -> Inspection {
    let observations: Vec<_> = results
        .into_iter()
        .map(|result| ObservedState {
            capability: CapabilityId::AudioEndpointInventory,
            selector: None,
            result,
        })
        .collect();
    Inspection {
        total: observations.len(),
        observations,
    }
}

#[test]
fn bounded_inspect_body_round_trips_zero_unknown_and_unavailable_separately() {
    let plugin = &CATALOG[0].1;
    let report = inventory([
        Observation::Known(
            EndpointCounts {
                playback: 0,
                capture: 1,
            }
            .into(),
        ),
        Observation::Unknown(Reason::IncompleteInventory),
        Observation::Unavailable(Reason::Disconnected),
    ]);
    let bytes = inspect_wire::encode(plugin, &report).unwrap();
    assert_eq!(
        inspect_wire::decode(plugin, bytes.as_bytes()),
        Ok(report.clone())
    );
    assert_eq!(inspect_wire::encode(plugin, &report).unwrap(), bytes);
    let full = format!("{bytes:<width$}", width = host::MAX_REPLY_BYTES);
    assert_eq!(inspect_wire::decode(plugin, full.as_bytes()), Ok(report));
    for bad in [
        bytes.replace("\"version\":1", "\"version\":2"),
        bytes.replace("audio.endpoint_inventory", "audio.output.volume"),
        bytes.replace("audio.endpoint_inventory", "vendor.raw"),
        bytes.replace("\"total\":3", "\"total\":4"),
        bytes.replace("\"total\":3", "\"total\":2,\"total\":3"),
        bytes.replace("\"selector\":null,", ""),
        bytes.replace("\"capture\":", "\"extra\":{},\"capture\":"),
        bytes.replace("\"capture\":", "\"capture\":{\"integer\":2},\"capture\":"),
        bytes.replace("\"integer\":0", "\"integer\":-1"),
        bytes.replace("incomplete_inventory", "disconnected"),
        r#"[1,[1,[["audio.endpoint_inventory",null,{"unknown":"incomplete_inventory"}]]]]"#.into(),
        format!("{bytes}x"),
    ] {
        assert!(
            inspect_wire::decode(plugin, bad.as_bytes()).is_err(),
            "{bad}"
        );
    }
    let at_limit = "é".repeat(host::MAX_REPLY_BYTES / 2);
    assert_eq!(
        inspect_wire::decode(plugin, at_limit.as_bytes()),
        Err(CapabilityError::InvalidResponse)
    );
    assert_eq!(
        inspect_wire::decode(plugin, format!("{at_limit}x").as_bytes()),
        Err(CapabilityError::ResponseTooLarge)
    );
}

#[test]
fn changing_an_inspect_callback_to_a_different_declared_capability_does_not_expand_v1_consent() {
    use rigpanel_plugin_api::{
        AtomicUnit, CapabilityDescriptor, EvidenceRef, ReadbackRule, TargetRole, Unit, ValueSpec,
    };
    let plugin = BundledPlugin::new(
        CapabilityManifest {
            capabilities: &[CapabilityDescriptor {
                id: CapabilityId::AudioOutputVolume,
                scope: TargetRole::PlaybackEndpoint,
                value: ValueSpec::Integer {
                    unit: Unit::Permille,
                    min: 0,
                    max: 1000,
                    step: 1,
                },
                access: &[(Operation::Read, GrantClass::Inspect)],
                atomic_unit: AtomicUnit::Endpoint,
                readback: ReadbackRule::Exact,
                evidence: EvidenceRef("offline-fixture"),
            }],
            ..rigpanel_inzone_h6_air::PLUGIN.manifest
        },
        CapabilityId::AudioOutputVolume,
        || panic!("no adapter may run"),
    );
    let temp = tempfile::tempdir().unwrap();
    fs::File::create(temp.path().join("sony.inzone-h6-air.v1.enabled")).unwrap();
    assert_eq!(
        inspect_in_worker(temp.path(), &(BuiltinPlugin::new(1).unwrap(), plugin)),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn inspection_grants_never_dispatch_writes_sampling_or_another_devices_capability() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().into(), Fake::default());
    for (id, wrong_capability) in [
        (ID, CapabilityId::DeviceFirmwareVersion),
        (PUREAURAL, CapabilityId::AudioEndpointInventory),
    ] {
        fs::File::create(temp.path().join(format!("{id}.v1.enabled"))).unwrap();
        let (_, entry) = lookup(id).unwrap();
        let cap = entry.1.inspect_capability;
        for op in [Operation::Read, Operation::Write, Operation::Invoke] {
            for class in [
                GrantClass::Inspect,
                GrantClass::Adjust,
                GrantClass::Onboard,
                GrantClass::SampleMic,
            ] {
                if (op, class) != (Operation::Read, GrantClass::Inspect) {
                    assert_eq!(
                        panel.inspect_requested(entry, cap, op, class),
                        Err(CapabilityError::PermissionDenied)
                    );
                }
            }
        }
        assert_eq!(
            panel.inspect_requested(
                entry,
                wrong_capability,
                Operation::Read,
                GrantClass::Inspect
            ),
            Err(CapabilityError::UnsupportedCapability)
        );
    }
    assert_eq!(panel.backend.inspections.get(), 0);
    assert!(panel.inspect(ID).is_ok());
    assert_eq!(panel.backend.inspections.get(), 1);
}

#[test]
fn discovery_recommends_but_never_installs_or_starts_a_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.count.set(1);
    let rows = panel.refresh().unwrap().devices;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].plugin_id, ID);
    assert!(rows[0].connected && !rows[0].installed);
    assert!(panel.inspect(ID).is_err());
    assert_eq!(panel.backend.inspections.get(), 0);
    assert!(!panel.grants.exists());
}

#[test]
fn a_users_choice_persists_until_removed_even_after_unplugging() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let first = Platform::new(root.clone(), Fake::default());
    assert!(first.set_installed(ID, true).is_err(), "no device to offer");
    first.backend.count.set(2);
    first.set_installed(ID, true).unwrap();
    first.set_installed(ID, true).unwrap();
    assert_eq!(first.refresh().unwrap().devices.len(), 1);
    assert_eq!(
        first.inspect(ID).unwrap(),
        inventory([Observation::Known(
            EndpointCounts {
                playback: 1,
                capture: 1
            }
            .into()
        )])
    );
    assert_eq!(first.backend.inspections.get(), 1);

    let next_launch = Platform::new(root, Fake::default());
    let offline = next_launch.refresh().unwrap().devices;
    assert!(offline[0].installed && !offline[0].connected);
    next_launch.set_installed(ID, false).unwrap();
    next_launch.set_installed(ID, false).unwrap();
    assert!(next_launch.refresh().unwrap().devices.is_empty());
    assert!(next_launch.inspect(ID).is_err());
}

#[test]
fn a_stale_or_invalid_grant_never_runs_the_plugin() {
    let root = tempfile::tempdir().unwrap();
    let panel = Platform::new(root.path().to_owned(), Fake::default());
    fs::File::create(root.path().join("sony.inzone-h6-air.v0.enabled")).unwrap();
    assert!(panel.inspect(ID).is_err());
    fs::write(root.path().join("sony.inzone-h6-air.v1.enabled"), b"broken").unwrap();
    assert!(matches!(panel.refresh(), Err(PlatformError::InvalidGrant)));
    assert!(panel.inspect(ID).is_err());
    assert_eq!(panel.backend.inspections.get(), 0);
    panel.set_installed(ID, false).unwrap();
    assert!(panel.refresh().unwrap().devices.is_empty());
}

#[test]
fn only_catalog_ids_can_be_installed_inspected_or_removed() {
    let root = tempfile::tempdir().unwrap();
    let panel = Platform::new(root.path().join("grants"), Fake::default());
    panel.backend.count.set(1);
    let unrelated = root.path().join("keep.txt");
    fs::write(&unrelated, b"keep").unwrap();
    for id in ["atk.mouse", "../keep.txt", "SONY.INZONE-H6-AIR"] {
        assert!(panel.set_installed(id, true).is_err());
        assert!(panel.inspect(id).is_err());
        assert!(panel.set_installed(id, false).is_err());
    }
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
    assert!(!panel.grants.exists());
}
