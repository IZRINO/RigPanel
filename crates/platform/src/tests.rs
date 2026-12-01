use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    count: Cell<usize>,
    pureaural_count: Cell<usize>,
    pureaural_epoch: Cell<Option<u64>>,
    inspections: Cell<usize>,
    pureaural_reply: RefCell<String>,
}

impl Backend for Fake {
    fn connected(&self) -> Result<Vec<ConnectedModel>, PlatformError> {
        Ok(vec![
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
        ])
    }

    fn inspect(&self, key: BuiltinPlugin) -> Result<String, CapabilityError> {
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
}

const ID: &str = "sony.inzone-h6-air";
const PUREAURAL: &str = "nicehck.pureaural";
const VERSION_REPLY: &str = concat!(
    r#"{"version":1,"report":{"total":1,"observations":[{"capability":"device.firmware_version","#,
    r#""selector":null,"result":{"known":{"firmware_version":"0.10"}}}]}}"#,
);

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
    let wire = encode_discovery((0..CATALOG.len()).map(|_| presence()).collect()).unwrap();
    assert!(wire.len() < host::MAX_REPLY_BYTES);
    let decoded = decode_discovery(&wire).unwrap();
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

    let oversized_catalog = encode_discovery((0..24).map(|_| presence()).collect()).unwrap();
    let count_only = decode_discovery(&oversized_catalog).unwrap();
    assert_eq!(count_only.len(), 24);
    assert!(
        count_only
            .iter()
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
    let at_limit = "é".repeat(2048);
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
