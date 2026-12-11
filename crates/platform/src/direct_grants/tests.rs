use super::*;
use rigpanel_plugin_luau::loader::{self, PackageFormat};
use serde_json::json;

const PILOT: &[u8] = include_bytes!("../../../../plugins/examples/pureaural-peq-direct.rgp");
const DEMO: &str = include_str!("../../../../plugins/examples/pureaural-demo.rgp.luau");

fn legacy_grant(root: &Path, package: &Package, permissions: PluginPermissions) -> PathBuf {
    grant_without_observation_epochs(root, package, permissions, Format::Legacy)
}

fn grant_without_observation_epochs(
    root: &Path,
    package: &Package,
    permissions: PluginPermissions,
    format: Format,
) -> PathBuf {
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let grant = external::reserve_direct_grant(root, id).unwrap();
    let package_revision = external::revision(root, id).unwrap().package;
    let record = json!({
        "version": format as u8,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": { "package": package_revision, "grant": grant },
        "permissions": permissions,
    });
    let history = path(root, id, format).unwrap();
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
    let grant = authorization(root, &package).unwrap();
    assert_eq!(grant.permissions, selected);
    assert!(grant.inspect_epoch().is_none());
    assert!(grant.read_epoch().is_some());
}

#[test]
fn revoking_inspection_preserves_the_settings_read_epoch() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let initial = authorization(root, &package).unwrap();
    let both = PluginPermissions {
        inspect: true,
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        background_battery: false,
    };
    save(root, &package, initial.generation, both).unwrap();
    let before = authorization(root, &package).unwrap();
    assert!(before.inspect_epoch().is_some());
    assert!(before.read_epoch().is_some());

    save(
        root,
        &package,
        before.generation,
        PluginPermissions {
            inspect: false,
            ..both
        },
    )
    .unwrap();
    let after = authorization(root, &package).unwrap();
    assert_ne!(after.generation, before.generation);
    assert!(after.inspect_epoch().is_none());
    assert!(
        after.read_epoch() == before.read_epoch(),
        "revoking inspection must not invalidate the settings observation"
    );
}

#[test]
fn observation_epochs_follow_revocation_and_regrant_after_a_scoped_record_upgrade() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    let both = PluginPermissions {
        inspect: true,
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        background_battery: false,
    };
    let history = grant_without_observation_epochs(root, &package, both, Format::Scoped);
    let original = fs::read(&history).unwrap();
    let before = authorization(root, &package).unwrap();
    assert_eq!(before.permissions, both);
    assert!(before.inspect_epoch().is_some());
    assert!(before.read_epoch().is_some());
    assert_eq!(fs::read(history).unwrap(), original);

    let inspect_only = PluginPermissions {
        inspect: true,
        ..PluginPermissions::default()
    };
    save(root, &package, before.generation, inspect_only).unwrap();
    let revoked = authorization(root, &package).unwrap();
    assert!(revoked.inspect_epoch() == before.inspect_epoch());
    assert!(revoked.read_epoch().is_none());

    save(root, &package, revoked.generation, both).unwrap();
    let regranted = authorization(root, &package).unwrap();
    assert!(regranted.inspect_epoch() == before.inspect_epoch());
    assert!(regranted.read_epoch().is_some());
    assert!(regranted.read_epoch() != before.read_epoch());
    assert_ne!(revoked.generation, regranted.generation);

    let with_onboard = PluginPermissions {
        settings: ControlPermissions {
            onboard: true,
            ..both.settings
        },
        ..both
    };
    save(root, &package, regranted.generation, with_onboard).unwrap();
    let write_granted = authorization(root, &package).unwrap();
    assert!(write_granted.inspect_epoch() == regranted.inspect_epoch());
    assert!(write_granted.read_epoch() == regranted.read_epoch());
    assert_ne!(write_granted.generation, regranted.generation);

    save(root, &package, write_granted.generation, with_onboard).unwrap();
    let reaffirmed = authorization(root, &package).unwrap();
    assert!(reaffirmed.inspect_epoch() != write_granted.inspect_epoch());
    assert!(reaffirmed.read_epoch() != write_granted.read_epoch());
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
    let before = authorization(root, &package).unwrap();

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
        save(root, &package, before.generation, inspect),
        Err(PlatformError::SaveGrant)
    ));
    let failed = authorization(root, &package).unwrap();
    assert_eq!(failed.generation, before.generation);
    assert_eq!(failed.permissions, read);
    assert!(failed.inspect_epoch().is_none());
    assert!(failed.read_epoch() == before.read_epoch());
    drop(held);
    save(root, &package, before.generation, inspect).unwrap();
    assert_eq!(current(root, &package).unwrap().1, inspect);
}

const BATTERY_ONLY_SOURCE: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.battery-only"
device = "Synthetic Battery Mouse"
short_name = "Battery Mouse"
category = "mouse"
power_source = "battery"

capabilities = [
    { id = "power.battery", type = "battery_status", access = "read", readback = "exact" },
]

[match]
vid = 0x1234
pid = 0x5679
connection = "usb"

[hid]
interface = 0
usage_page = 0xff00
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x01
output_report_id = 0x01
]]
return {
    read = function(hid, id)
        assert(id == "power.battery")
        local reply = hid.query(buffer.fromstring("\x01\xa0"), function(candidate)
            return buffer.readu8(candidate, 1) == 0xa0
        end)
        return { percent = buffer.readu8(reply, 2), charging = buffer.readu8(reply, 3) ~= 0 }
    end,
}
"#;

#[test]
fn battery_only_package_exposes_direct_read_and_background_battery_consent() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let package = loader::parse(PackageFormat::SingleFile, BATTERY_ONLY_SOURCE.as_bytes()).unwrap();
    let caps = support(&package);
    assert!(caps.settings.is_empty());
    assert!(caps.custom_settings.is_empty());
    assert_eq!(
        caps.operations,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
            background_battery: true,
        }
    );

    let (initial, current_perms) = current(root, &package).unwrap();
    assert_eq!(current_perms, PluginPermissions::default());

    // Background battery requires DirectHid/read.
    let without_read = PluginPermissions {
        background_battery: true,
        ..PluginPermissions::default()
    };
    assert!(matches!(
        save(root, &package, initial, without_read),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    ));

    // Read-only is valid and does not grant background battery.
    let read_only = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..ControlPermissions::default()
        },
        ..PluginPermissions::default()
    };
    save(root, &package, initial, read_only).unwrap();
    let (after_read, granted) = current(root, &package).unwrap();
    assert_eq!(granted, read_only);
    assert!(!granted.background_battery);

    // Explicit per-package background battery consent binds to a new generation.
    let with_battery = PluginPermissions {
        background_battery: true,
        ..read_only
    };
    save(root, &package, after_read, with_battery).unwrap();
    let (after_battery, granted) = current(root, &package).unwrap();
    assert_ne!(after_battery, after_read);
    assert_eq!(granted, with_battery);

    // Revoking and re-granting advances grant_generation.
    save(root, &package, after_battery, read_only).unwrap();
    let (after_revoke, granted) = current(root, &package).unwrap();
    assert_eq!(granted, read_only);
    save(root, &package, after_revoke, with_battery).unwrap();
    let (after_regrant, granted) = current(root, &package).unwrap();
    assert_ne!(after_regrant, after_battery);
    assert_eq!(granted, with_battery);
}

#[test]
fn existing_v2_and_legacy_records_never_auto_grant_background_battery() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let mixed = BATTERY_ONLY_SOURCE.replace(
        "capabilities = [",
        "capabilities = [\n    { id = \"audio.device.volume\", type = \"integer\", unit = \"percent\", min = 0, max = 100, step = 1, access = \"read\", readback = \"exact\" },",
    );
    let package = loader::parse(PackageFormat::SingleFile, mixed.as_bytes()).unwrap();
    let manifest = package.manifest();
    let id = &manifest.plugin_id;
    let grant = external::reserve_direct_grant(root, id).unwrap();
    let package_revision = external::revision(root, id).unwrap().package;

    // Pre-issue-15 v2 record omitting `background_battery` defaults to false.
    let old_v2 = json!({
        "version": 2,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": {
            "package": package_revision,
            "grant": grant,
            "observations": { "inspect": null, "read": grant }
        },
        "permissions": {
            "inspect": false,
            "settings": { "read": true, "adjust": false, "onboard": false }
        }
    });
    fs::write(
        path(root, id, Format::Scoped).unwrap(),
        serde_json::to_vec_pretty(&old_v2).unwrap(),
    )
    .unwrap();
    let (_, perms) = current(root, &package).unwrap();
    assert!(perms.settings.read);
    assert!(!perms.background_battery);

    // Tampered legacy v1 record with background_battery=true is rejected.
    fs::remove_file(path(root, id, Format::Scoped).unwrap()).unwrap();
    let bad_v1 = json!({
        "version": 1,
        "plugin_id": id,
        "grant_version": manifest.grant_version,
        "content_sha256": package.content_sha256(),
        "trust": "direct_hid",
        "generation": { "package": package_revision, "grant": grant },
        "permissions": {
            "inspect": false,
            "settings": { "read": true, "adjust": false, "onboard": false },
            "background_battery": true
        }
    });
    fs::write(
        path(root, id, Format::Legacy).unwrap(),
        serde_json::to_vec_pretty(&bad_v1).unwrap(),
    )
    .unwrap();
    assert_eq!(
        current(root, &package).unwrap().1,
        PluginPermissions::default()
    );

    // Wired package cannot enable background_battery.
    let wired = loader::parse(PackageFormat::Zip, PILOT).unwrap();
    assert!(!support(&wired).operations.background_battery);
    let (wired_gen, _) = current(root, &wired).unwrap();
    assert!(matches!(
        save(
            root,
            &wired,
            wired_gen,
            PluginPermissions {
                settings: ControlPermissions {
                    read: true,
                    ..ControlPermissions::default()
                },
                background_battery: true,
                ..PluginPermissions::default()
            }
        ),
        Err(PlatformError::Worker(CapabilityError::UnsupportedOperation))
    ));
}
