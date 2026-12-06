use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_api::Value;
use rigpanel_plugin_luau::{MockExchange, MockHidTransport};

const DEMO: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-demo.rgp.luau");
const DEMO_ID: &str = "example.pureaural-demo";
const PILOT: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-peq-direct.rgp");
const PILOT_ID: &str = "example.pureaural-peq-direct";
const TARGET: [u64; 8] = [14, 20, 16, 40, 18, 60, 0, 0];

fn installed_fixture(
    filename: &str,
    bytes: &[u8],
) -> (tempfile::TempDir, PathBuf, PathBuf, Registry) {
    let local_app_data = tempfile::tempdir().unwrap();
    let root = local_app_data.path().join("RigPanel/grants");
    let plugins = plugin_dir(&root);
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join(filename), bytes).unwrap();
    let registry = Registry::scan(&plugins);
    (local_app_data, root, plugins, registry)
}

#[test]
fn an_explicit_direct_inspection_grant_enables_the_existing_model_and_only_inspection() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("demo.rgp.luau", DEMO);
    let Some(Entry::External(package)) = registry.find(DEMO_ID) else {
        panic!("expected the existing external sample");
    };
    let (initial, selected) = direct_details(&root, package).unwrap();
    assert_eq!(selected, PluginPermissions::default());
    direct_grants::save(
        &root,
        package,
        initial,
        PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    )
    .unwrap();

    let target = target_for(package).unwrap();
    let result = read_direct_with(&root, package, None, None, |_| {
        panic!("the host must not dispatch settings reads with only inspect");
    });
    assert!(matches!(result, Err(CapabilityError::PermissionDenied)));
    let inspection = inspect_direct_with(&root, package, |body| {
        worker_using(&root, &plugins, target, body, |package, binding, d| {
            assert!(binding.is_none());
            let mut reply = vec![0; 64];
            reply[..7].copy_from_slice(&[0x4b, 0x80, 0x0c, 3, b'0', b'.', b'5']);
            LuauControl::new_direct_simulated(
                package,
                MockHidTransport::new(
                    TARGET,
                    vec![MockExchange::Query {
                        request: vec![0x4b, 0x80, 0x0c],
                        replies: vec![reply],
                    }],
                ),
                d,
            )
        })
    })
    .unwrap();
    assert_eq!(
        inspection.observations[0].result,
        Observation::Known(Value::FirmwareVersion("0.5".parse().unwrap()))
    );
    assert!(!external::installed(&root, package));
}

#[test]
fn old_pilot_setting_read_grant_never_authorizes_exported_firmware_inspection() {
    let (_local_app_data, root, plugins, registry) = installed_fixture("pilot.rgp", PILOT);
    let Some(Entry::External(package)) = registry.find(PILOT_ID) else {
        panic!("expected the published pilot package");
    };
    // Fixed check through the old route was independently authorized.
    external::enable_inspection(&root, package).unwrap();
    let legacy_path = root.join(format!("{PILOT_ID}.external.direct-hid.json"));
    let sequence = external::reserve_direct_grant(&root, PILOT_ID).unwrap();
    let legacy = serde_json::json!({
        "version": 1,
        "plugin_id": PILOT_ID,
        "grant_version": package.manifest().grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": {"package": 0, "grant": sequence},
        "permissions": {"inspect": false, "settings": {"read": true, "adjust": false, "onboard": false}}
    });
    let bytes = legacy.to_string().into_bytes();
    fs::write(&legacy_path, &bytes).unwrap();

    let (generation, permits) = direct_details(&root, package).unwrap();
    assert!(permits.settings.read);
    assert!(!permits.inspect);
    assert!(external::installed(&root, package));
    assert!(external::can_inspect(package));
    assert_eq!(
        inspect_direct_with(&root, package, |_| {
            panic!("host dispatched fixed inspection using settings read authority");
        }),
        Err(CapabilityError::PermissionDenied)
    );
    let reply = exchange_scoped_with(
        TrustPath::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(generation),
        Command::Inspect,
        |body| {
            worker_using::<MockHidTransport>(
                &root,
                &plugins,
                target_for(package).unwrap(),
                body,
                |_, _, _| panic!("worker opened HID for an unauthorized fixed inspection"),
            )
        },
    );
    assert!(matches!(reply, Err(CapabilityError::PermissionDenied)));
    assert_eq!(fs::read(&legacy_path).unwrap(), bytes);
}
