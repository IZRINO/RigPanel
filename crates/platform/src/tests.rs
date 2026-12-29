use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    pureaural_count: Cell<usize>,
    pureaural_epoch: Cell<Option<u64>>,
    hid_members: RefCell<BTreeMap<u8, Vec<[u64; 8]>>>,
    worker_discoveries: Cell<usize>,
}

impl Backend for Fake {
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
}

impl Fake {
    fn discovery(&self) -> Discovery {
        let pureaural = ConnectedModel {
            count: self.pureaural_count.get(),
            epoch: self
                .pureaural_epoch
                .get()
                .map(|stamp| ConnectionEpoch::fixture(stamp).0),
        };
        Discovery {
            version: DISCOVERY_VERSION,
            external: vec![(0x3302, 0x4322, pureaural)],
            connected_models: Vec::new(),
            models: Vec::new(),
        }
    }
}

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
fn external_package_direct_permission_is_limited_to_the_displayed_package() {
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("grants");
    let panel = Platform::new(grants.clone(), Fake::default());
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
    let manager = plugin_management::Manager::new(grants);
    let preview = manager.preview_direct_grant(EXTERNAL_ID, &hash).unwrap();
    assert!(preview.available.inspect && preview.available.settings.read);
    manager
        .set_direct_permissions(&preview, preview.available)
        .unwrap();
    let allowed = row();
    assert!(allowed.direct_permissions.inspect);
    assert!(allowed.direct_permissions.settings.covers(true, false));

    fs::write(&path, format!("{EXTERNAL_SOURCE}-- edit\n")).unwrap();
    let changed = row();
    assert_eq!(
        changed.direct_permissions,
        plugin_management::PluginPermissions::default()
    );
    assert!(
        manager
            .set_direct_permissions(&preview, preview.available)
            .is_err()
    );
    let changed_hash = changed.content_sha256.unwrap();
    let next_preview = manager
        .preview_direct_grant(EXTERNAL_ID, &changed_hash)
        .unwrap();
    manager
        .set_direct_permissions(&next_preview, next_preview.available)
        .unwrap();
    assert!(row().direct_permissions.settings.covers(true, false));
    panel.set_installed(EXTERNAL_ID, false).unwrap();
    assert_eq!(
        row().direct_permissions,
        plugin_management::PluginPermissions::default()
    );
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
    assert!(candidate.is_some_and(|r| {
        r.connected && r.direct_available.inspect && r.direct_available.settings.read
    }));
    assert_eq!(
        panel.set_installed(EXTERNAL_ID, true),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    );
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
    let wire = encode_discovery(discovery_from_presence(Vec::new(), &[], &[])).unwrap();
    assert!(wire.len() < host::MAX_REPLY_BYTES);
    let decoded = decode_discovery(&wire).unwrap();
    assert!(decoded.models.is_empty());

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

    let external: Vec<_> = (0..64).map(|pid| UsbId { vid: 0xffff, pid }).collect();
    let single_unit = encode_discovery(discovery_from_presence(
        vec![presence()],
        &external[..1],
        &[],
    ))
    .unwrap();
    let decoded_single = decode_discovery(&single_unit).unwrap();
    assert_eq!(decoded_single.external.len(), 1);
    let single_evidence = decoded_single.external[0].2.epoch.as_ref().unwrap();
    assert_eq!(
        decoded_single.external[0].2.count,
        MAX_CONNECTION_EVIDENCE_DEVICES
    );
    assert_eq!(single_evidence.power, [u64::MAX; 2]);
    assert_eq!(single_evidence.arrivals.last(), Some(&(u32::MAX, u64::MAX)));

    let oversized_catalog = encode_discovery(discovery_from_presence(
        (0..external.len()).map(|_| presence()).collect(),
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
            .all(|row| row.count == MAX_CONNECTION_EVIDENCE_DEVICES && row.epoch.is_none())
    );
}

#[test]
fn retired_bundled_plugins_have_no_catalog_and_legacy_grants_never_activate_external_packages() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);

    assert!(panel.refresh().unwrap().devices.is_empty());

    fs::create_dir_all(&panel.plugins).unwrap();
    fs::create_dir_all(&panel.grants).unwrap();
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp");
    fs::copy(&candidate, panel.plugins.join("nicehck.pureaural.rgp")).unwrap();

    let legacy_files = [
        ("sony.inzone-h6-air.v1.enabled", b"legacy-h6\n".to_vec()),
        ("nicehck.pureaural.v1.enabled", b"".to_vec()),
        ("nicehck.pureaural.controls.v2.read.enabled", b"".to_vec()),
        ("nicehck.pureaural.controls.v2.adjust.enabled", b"".to_vec()),
        (
            "nicehck.pureaural.controls.v2.onboard.enabled",
            b"".to_vec(),
        ),
        (
            "nicehck.pureaural.controls.v2.all.enabled",
            br#"{"version":1,"plugin_id":"nicehck.pureaural"}"#.to_vec(),
        ),
    ];
    for (name, bytes) in &legacy_files {
        fs::write(panel.grants.join(name), bytes).unwrap();
    }

    let dashboard = panel.refresh().unwrap();
    assert_eq!(dashboard.devices.len(), 1);
    let row = &dashboard.devices[0];
    assert_eq!(row.plugin_id, "nicehck.pureaural");
    assert_eq!(
        row.direct_permissions,
        plugin_management::PluginPermissions::default()
    );
    assert!(row.direct_available.inspect);
    assert!(row.direct_available.settings.covers(true, true));
    assert_eq!(
        controls_for_settings(row).err(),
        Some(CapabilityError::PermissionDenied)
    );
    assert_eq!(
        panel.set_installed("nicehck.pureaural", true),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    );
    for (name, expected_bytes) in &legacy_files {
        assert_eq!(
            fs::read(panel.grants.join(name)).unwrap(),
            *expected_bytes,
            "legacy file {name} was altered"
        );
    }
}

#[test]
fn issue_23_external_legacy_grants_never_authorize_or_open_devices() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.pureaural_count.set(1);
    fs::create_dir_all(&panel.plugins).unwrap();
    fs::create_dir_all(&panel.grants).unwrap();
    fs::write(panel.plugins.join("test.rgp.luau"), EXTERNAL_SOURCE).unwrap();

    let registry = Registry::scan(&panel.plugins);
    let package = registry.find(EXTERNAL_ID).unwrap();
    let hash = package.content_sha256().to_owned();
    let grant_version = package.manifest().grant_version;

    let legacy_files: Vec<(PathBuf, String)> = ["inspect", "read", "adjust", "onboard", "control"]
        .into_iter()
        .map(|scope| {
            let path = panel
                .grants
                .join(format!("{EXTERNAL_ID}.external.{scope}.grant"));
            let body =
                format!("RigPanel-Luau-Grant-1\n{EXTERNAL_ID}\n{grant_version}\n{hash}\n{scope}\n");
            fs::write(&path, &body).unwrap();
            (path, body)
        })
        .collect();

    let row = panel
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|row| row.plugin_id == EXTERNAL_ID)
        .unwrap();
    assert_eq!(
        row.direct_permissions,
        plugin_management::PluginPermissions::default()
    );
    assert_eq!(
        panel.set_installed_version(EXTERNAL_ID, true, Some(&hash)),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    );

    for (path, expected_body) in &legacy_files {
        assert_eq!(fs::read_to_string(path).unwrap(), *expected_body);
    }
    panel.set_installed(EXTERNAL_ID, false).unwrap();
    for (path, _) in &legacy_files {
        assert!(!path.exists());
    }
}

const DUAL_MODE_V4_ID: &str = "atk.f1-extreme-2";
const DUAL_MODE_V4_SOURCE: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.f1-extreme-2"
device = "ATK F1 EXTREME 2.0"
short_name = "F1 Extreme 2.0"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"

[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[[matches]]
vid = 0x373B
pid = 0x11FF
connection = "ble"

[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "mouse.polling_rate"
type = "choice"
values = ["125", "250", "500", "1000", "2000", "4000", "8000"]
access = ["read", "onboard"]
readback = "exact"
]]
return { read = function() return nil end, encode = function() return {} end }
"#;

#[test]
fn dual_mode_v4_discovers_second_usb_match_excludes_ble_and_flags_both_online_ambiguous() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    fs::create_dir_all(&panel.plugins).unwrap();
    fs::create_dir_all(&panel.grants).unwrap();
    fs::write(panel.plugins.join("atk.rgp.luau"), DUAL_MODE_V4_SOURCE).unwrap();

    let registry = Registry::scan(&panel.plugins);
    let dongle = UsbId {
        vid: 0x373B,
        pid: 0x11D8,
    };
    let wired = UsbId {
        vid: 0x373B,
        pid: 0x11E3,
    };
    assert_eq!(registry.external_models(), vec![dongle, wired]);
    let wired_target = [42_u64, 99, 1, 2, 3, 4, 10, 20];
    let dongle_target = [11_u64, 77, 1, 2, 3, 4, 10, 20];

    // Only second match (wired 373B:11E3) connected.
    let wired_only = Discovery {
        version: DISCOVERY_VERSION,
        models: Vec::new(),
        external: vec![
            (
                dongle.vid,
                dongle.pid,
                ConnectedModel {
                    count: 0,
                    epoch: None,
                },
            ),
            (
                wired.vid,
                wired.pid,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [10, 20],
                        arrivals: vec![(42, 99)],
                    }),
                },
            ),
        ],
        connected_models: vec![(wired.vid, wired.pid)],
    };
    let mut requested = Vec::new();
    let topologies = collect_hid_topologies(&wired_only, &registry, |reqs| {
        requested.extend(reqs.iter().map(|r| (r.model, r.interface_number)));
        reqs.iter()
            .map(|r| (r.model == wired).then_some(vec![wired_target]))
            .collect()
    });
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0], (wired, 1));

    let dashboard = panel
        .dashboard_for_registry(wired_only, &registry, &topologies)
        .unwrap();
    let row = dashboard
        .devices
        .iter()
        .find(|row| row.plugin_id == DUAL_MODE_V4_ID)
        .unwrap();
    assert!(row.connected);
    assert_eq!(row.connected_count, 1);
    assert_eq!(row.vendor_id, 0x373B);
    assert_eq!(row.product_id, 0x11E3);
    assert_eq!(row.connection, Connection::Usb);
    assert!(row.connection_epoch.is_some());
    assert!(
        row.hid_topology
            .as_ref()
            .is_some_and(|t| t.contains_target(wired_target))
    );

    // Both USB matches connected simultaneously -> TargetAmbiguous metadata.
    let both_online = Discovery {
        version: DISCOVERY_VERSION,
        models: Vec::new(),
        external: vec![
            (
                dongle.vid,
                dongle.pid,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [10, 20],
                        arrivals: vec![(11, 77)],
                    }),
                },
            ),
            (
                wired.vid,
                wired.pid,
                ConnectedModel {
                    count: 1,
                    epoch: Some(DiscoveryEvidence {
                        power: [10, 20],
                        arrivals: vec![(42, 99)],
                    }),
                },
            ),
        ],
        connected_models: vec![(dongle.vid, dongle.pid), (wired.vid, wired.pid)],
    };
    let both_topologies = collect_hid_topologies(&both_online, &registry, |reqs| {
        assert_eq!(reqs.len(), 2);
        vec![Some(vec![dongle_target]), Some(vec![wired_target])]
    });
    let both_dashboard = panel
        .dashboard_for_registry(both_online, &registry, &both_topologies)
        .unwrap();
    let both_row = both_dashboard
        .devices
        .iter()
        .find(|row| row.plugin_id == DUAL_MODE_V4_ID)
        .unwrap();
    assert!(both_row.connected);
    assert_eq!(both_row.connected_count, 2);
    assert!(both_row.connection_epoch.is_none());
    assert!(both_row.hid_topology.is_none());
}
