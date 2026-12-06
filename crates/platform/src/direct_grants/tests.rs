use super::*;
use rigpanel_plugin_luau::loader::{self, PackageFormat};
use serde_json::json;

const PILOT: &[u8] = include_bytes!("../../../../plugins/examples/pureaural-peq-direct.rgp");
const DEMO: &str = include_str!("../../../../plugins/examples/pureaural-demo.rgp.luau");

fn legacy_grant(root: &Path, package: &Package, permissions: PluginPermissions) -> PathBuf {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let grant = external::reserve_direct_grant(root, id).unwrap();
    let package_revision = external::revision(root, id).unwrap().package;
    let record = json!({
        "version": 1,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": { "package": package_revision, "grant": grant },
        "permissions": permissions,
    });
    let history = root.join(format!("{id}.external.direct-hid.json"));
    fs::write(&history, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    history
}

#[test]
fn legacy_peq_and_custom_read_does_not_grant_firmware_inspection() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let selected = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    legacy_grant(root, &package, selected);
    // These historical markers belong only to the Verified route.
    external::enable_inspection(root, &package).unwrap();

    let capabilities = support(&package);
    assert!(capabilities.operations.inspect);
    assert_eq!(capabilities.settings[0].capability, CapabilityId::AudioPeq);
    assert_eq!(capabilities.custom_settings[0].key.id, "peq_preset_index");
    assert_eq!(current(root, &package).unwrap().1, selected);
}

#[test]
fn reauthorizing_and_revoking_preserves_the_legacy_record_without_resurrecting_it() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let id = &package.manifest().plugin_id;
    let old_permissions = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    let history = legacy_grant(root, &package, old_permissions);
    let historic_bytes = fs::read(&history).unwrap();
    let (old_generation, _) = current(root, &package).unwrap();
    let new_permissions = PluginPermissions {
        inspect: true,
        ..PluginPermissions::default()
    };

    save(root, &package, old_generation, new_permissions).unwrap();
    assert_eq!(fs::read(&history).unwrap(), historic_bytes);
    let (new_generation, granted) = current(root, &package).unwrap();
    assert_ne!(new_generation, old_generation);
    assert_eq!(granted, new_permissions);

    let active = root.join(format!("{id}.external.direct-hid.v2.json"));
    let active_bytes = fs::read(&active).unwrap();
    fs::remove_file(&active).unwrap();
    let (missing_generation, granted) = current(root, &package).unwrap();
    assert_ne!(missing_generation, new_generation);
    assert_eq!(granted, PluginPermissions::default());
    assert!(save(root, &package, new_generation, new_permissions).is_err());
    fs::write(&active, &active_bytes).unwrap();

    external::revoke(root, id).unwrap();
    assert_eq!(fs::read(&history).unwrap(), historic_bytes);
    assert!(!exists(root, id));
    fs::write(active, active_bytes).unwrap();
    assert_eq!(
        current(root, &package).unwrap().1,
        PluginPermissions::default()
    );
}

#[test]
fn legacy_read_requires_reauthorization_only_if_the_declared_read_set_would_expand() {
    let mixed = DEMO
        .replace(
            "schema_version = 1",
            "schema_version = 3\nversion = \"1.0.0\"",
        )
        .replace(
            "[match]",
            r#"[[settings]]
id = "beacon"
label = "Beacon"
group = "General"
type = "bool"
access = "read"
readback = "exact"

[match]"#,
        );
    let slightly_different = mixed.replace("output_report_id = 0x4b", "output_report_id = 0x4c");
    let allowed = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    for (source, expected) in [
        (&mixed, PluginPermissions::default()),
        (&slightly_different, allowed),
    ] {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path();
        let package = loader::parse(PackageFormat::SingleFile, source.as_bytes()).unwrap();
        let history = legacy_grant(root, &package, allowed);
        let original = fs::read(&history).unwrap();

        let (preview, inherited) = current(root, &package).unwrap();
        assert_eq!(inherited, expected);
        let capabilities = support(&package);
        assert_eq!(capabilities.settings.len(), 2);
        assert_eq!(capabilities.custom_settings[0].key.id, "beacon");
        let explicit = capabilities.operations;
        save(root, &package, preview, explicit).unwrap();
        assert_eq!(current(root, &package).unwrap().1, explicit);
        assert_eq!(fs::read(history).unwrap(), original);
    }
}

#[test]
fn invalid_scoped_record_blocks_fallback_to_a_compatible_legacy_grant() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let allowed = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    legacy_grant(root, &package, allowed);
    assert_eq!(current(root, &package).unwrap().1, allowed);
    let id = &package.manifest().plugin_id;
    fs::write(root.join(format!("{id}.external.direct-hid.v2.json")), b"{").unwrap();
    assert!(matches!(
        current(root, &package),
        Err(PlatformError::InvalidGrant)
    ));
}

#[cfg(windows)]
#[test]
fn failed_scoped_publication_preserves_active_permissions_and_epoch() {
    use std::os::windows::fs::OpenOptionsExt;

    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let (initial, _) = current(root, &package).unwrap();
    let read = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    save(root, &package, initial, read).unwrap();
    let (current_generation, _) = current(root, &package).unwrap();

    let id = &package.manifest().plugin_id;
    let active = root.join(format!("{id}.external.direct-hid.v2.json"));
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ
        .open(active)
        .unwrap();
    let inspect = PluginPermissions {
        inspect: true,
        ..PluginPermissions::default()
    };

    assert!(matches!(
        save(root, &package, current_generation, inspect),
        Err(PlatformError::SaveGrant)
    ));
    assert_eq!(current(root, &package).unwrap(), (current_generation, read));
    drop(held);
    save(root, &package, current_generation, inspect).unwrap();
    assert_eq!(current(root, &package).unwrap().1, inspect);
}
