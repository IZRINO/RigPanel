use super::*;
use crate::ControlPermissions;

const DEMO: &[u8] = include_bytes!("../../../../plugins/examples/pureaural-demo.rgp.luau");
const DEMO_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../plugins/examples/pureaural-demo.fixture.json"
);
const ID: &str = "example.pureaural-demo";

fn change_source(comment: &str) -> Vec<u8> {
    [DEMO, b"\n-- ", comment.as_bytes(), b"\n"].concat()
}

fn pick(manager: &Manager, source: &[u8], name: &str) -> ImportPreview {
    let path = manager.grants.with_file_name(name);
    fs::write(&path, source).unwrap();
    manager.preview_import(&path).unwrap()
}

fn managed(manager: &Manager) -> ManagedPlugin {
    manager.list().unwrap().external.pop().unwrap()
}

fn allow_test_direct_settings(manager: &Manager) -> ManagedPlugin {
    let plugin = managed(manager);
    let preview = manager
        .preview_direct_grant(ID, &plugin.info.content_sha256)
        .unwrap();
    manager
        .set_direct_permissions(&preview, preview.available)
        .unwrap();
    let plugin = managed(manager);
    assert!(plugin.direct_permissions.inspect);
    assert!(plugin.direct_permissions.settings.covers(true, false));
    plugin
}

fn write_words(bytes: &mut Vec<u8>, words: &[u16]) {
    for &word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
}

fn write_dwords(bytes: &mut Vec<u8>, dwords: &[u32]) {
    for &word in dwords {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
}

fn stored_demo_zip() -> Vec<u8> {
    let demo = std::str::from_utf8(DEMO).unwrap().replace("\r\n", "\n");
    let (manifest, source) = demo
        .strip_prefix("--[[rigpanel\n")
        .unwrap()
        .split_once("\n]]\n")
        .unwrap();
    let mut files = Vec::new();
    let mut central = Vec::new();
    for (name, data) in [("manifest.toml", manifest), ("plugin.luau", source)] {
        let crc = !data.bytes().fold(u32::MAX, |mut crc, byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            }
            crc
        });
        let size = data.len() as u32;
        let name_size = name.len() as u16;
        let offset = files.len() as u32;
        write_words(&mut files, &[0x4b50, 0x0403, 20, 0, 0, 0, 0]);
        write_dwords(&mut files, &[crc, size, size]);
        write_words(&mut files, &[name_size, 0]);
        files.extend_from_slice(name.as_bytes());
        files.extend_from_slice(data.as_bytes());

        write_words(&mut central, &[0x4b50, 0x0201, 20, 20, 0, 0, 0, 0]);
        write_dwords(&mut central, &[crc, size, size]);
        write_words(&mut central, &[name_size, 0, 0, 0, 0]);
        write_dwords(&mut central, &[0, offset]);
        central.extend_from_slice(name.as_bytes());
    }
    let offset = files.len() as u32;
    files.extend_from_slice(&central);
    write_words(&mut files, &[0x4b50, 0x0605, 0, 0, 2, 2]);
    write_dwords(&mut files, &[central.len() as u32, offset]);
    write_words(&mut files, &[0]);
    files
}

#[test]
fn a_preview_only_installs_the_bytes_the_user_saw() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let source = scratch.path().join("picked.rgp.luau");
    fs::write(&source, DEMO).unwrap();
    let preview = manager.preview_import(&source).unwrap();
    assert_eq!(*preview.disposition(), ImportDisposition::New);
    assert!(manager.list().unwrap().external.is_empty());

    fs::write(&source, b"not the file the user saw").unwrap();
    assert_eq!(manager.commit_import(&preview), Ok(ImportDisposition::New));
    let installed = manager.list().unwrap().external.pop().unwrap();
    assert_eq!(
        installed.info.content_sha256,
        preview.summary().content_sha256
    );
    assert_eq!(fs::read(installed.file.path).unwrap(), DEMO);
    assert_eq!(
        manager.commit_import(&preview),
        Ok(ImportDisposition::AlreadyImported)
    );
}

#[test]
fn historical_verified_grants_are_ignored_across_package_versions() {
    let demo = std::str::from_utf8(DEMO).unwrap().replace("\r\n", "\n");
    let v2 = demo.replacen(
        "schema_version = 1",
        "schema_version = 2\nversion = \"1.2.3\"",
        1,
    );
    let v3 = v2
        .replacen("schema_version = 2", "schema_version = 3", 1)
        .replacen(
            "\n]]",
            r#"
[[settings]]
id = "active"
label = "活动状态"
group = "面板"
type = "bool"
access = "read"
readback = "exact"
]]"#,
            1,
        );

    // Literal SHA-256 values calculated independently from the pre-v3 framing.
    for (original, fingerprint) in [
        (
            &demo,
            "9716c939ec05887cf4c4632c29a1c4a13f8ad5eedd966202e91712332a2cdd4d",
        ),
        (
            &v2,
            "c552c3d777055c0e649d6a35bc729300f3e720e0c1a9d6b414f0ab1260887b52",
        ),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let manager = Manager::new(scratch.path().join("grants"));
        fs::create_dir_all(&manager.plugins).unwrap();
        fs::create_dir_all(&manager.grants).unwrap();
        let package = manager.plugins.join("plugin.rgp.luau");
        fs::write(&package, original).unwrap();
        for scope in ["inspect", "read", "adjust"] {
            fs::write(
                manager.grants.join(format!("{ID}.external.{scope}.grant")),
                format!("RigPanel-Luau-Grant-1\n{ID}\n1\n{fingerprint}\n{scope}\n"),
            )
            .unwrap();
        }
        let legacy = managed(&manager);
        assert_eq!(legacy.info.content_sha256, fingerprint);
        assert_eq!(legacy.direct_permissions, PluginPermissions::default());

        fs::write(&package, &v3).unwrap();
        let upgrade = managed(&manager);
        assert_ne!(upgrade.info.content_sha256, fingerprint);
        assert_eq!(upgrade.direct_permissions, PluginPermissions::default());
        assert_eq!(upgrade.direct_custom_settings[0].key.id, "active");
        assert!(upgrade.direct_available.settings.read);
    }
}

#[test]
fn stale_or_dropped_replacement_leaves_the_live_package_and_grant() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let initial = pick(&manager, DEMO, "original.rgp.luau");
    manager.commit_import(&initial).unwrap();
    let original = allow_test_direct_settings(&manager);
    let revision = external::revision(&manager.grants, ID).unwrap();

    let second_bytes = change_source("second");
    let second = pick(&manager, &second_bytes, "second.rgp.luau");
    assert_eq!(
        second.disposition(),
        &ImportDisposition::Replace {
            previous_sha256: original.info.content_sha256.clone()
        }
    );
    let canceled = pick(&manager, &change_source("cancel"), "canceled.rgp.luau");
    drop(canceled);
    assert_eq!(
        managed(&manager).direct_permissions,
        original.direct_permissions
    );
    assert_eq!(fs::read(&original.file.path).unwrap(), DEMO);
    assert_eq!(
        external::revision(&manager.grants, ID).unwrap().session,
        revision.session
    );

    let other = pick(&manager, &change_source("other"), "other.rgp.luau");
    manager.commit_import(&second).unwrap();
    assert_eq!(manager.commit_import(&other), Err(ManagementError::Changed));
    let new = managed(&manager);
    assert_eq!(new.direct_permissions, PluginPermissions::default());
    assert_eq!(new.info.content_sha256, second.summary().content_sha256);
    assert_eq!(fs::read(&new.file.path).unwrap(), second_bytes);
    assert_eq!(
        manager.set_permissions(&original, PermissionChange::RevokeAll),
        Err(ManagementError::Changed)
    );
    assert_eq!(
        manager.delete(&original.file),
        Err(ManagementError::Changed)
    );

    let rollback = pick(&manager, DEMO, "original.rgp.luau");
    manager.commit_import(&rollback).unwrap();
    assert_eq!(
        managed(&manager).info.content_sha256,
        original.info.content_sha256
    );
    assert_eq!(
        managed(&manager).direct_permissions,
        PluginPermissions::default()
    );
    assert!(external::revision(&manager.grants, ID).unwrap().session > revision.session);
}

#[test]
fn cross_format_replacement_keeps_one_active_path_and_the_exact_new_bytes() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    manager
        .commit_import(&pick(&manager, DEMO, "initial.rgp.luau"))
        .unwrap();
    let initial = allow_test_direct_settings(&manager);
    let zip = stored_demo_zip();
    let replacement = pick(&manager, &zip, "updated.rgp");
    assert!(matches!(
        replacement.disposition(),
        ImportDisposition::Replace { .. }
    ));
    manager.commit_import(&replacement).unwrap();
    let current = managed(&manager);
    assert_eq!(current.file.path, initial.file.path);
    assert_eq!(current.direct_permissions, PluginPermissions::default());
    assert_eq!(manager.list().unwrap().rejected.len(), 0);
    assert_eq!(fs::read(&current.file.path).unwrap(), zip);
    assert_eq!(
        manager.read_selected_package(&current.file.path).unwrap().0,
        PackageFormat::Zip
    );
    let offline = manager
        .check(&current, |body, _| offline::worker(body))
        .unwrap();
    assert_eq!(offline.content_sha256, current.info.content_sha256);

    manager
        .commit_import(&pick(&manager, DEMO, "initial.rgp.luau"))
        .unwrap();
    assert_eq!(fs::read(&current.file.path).unwrap(), DEMO);
}

#[test]
#[cfg(windows)]
fn failed_atomic_replacement_preserves_original_bytes_and_permissions() {
    use std::os::windows::fs::OpenOptionsExt;
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    manager
        .commit_import(&pick(&manager, DEMO, "initial.rgp.luau"))
        .unwrap();
    let initial = allow_test_direct_settings(&manager);
    let revision = external::revision(&manager.grants, ID).unwrap().session;
    let replacement = pick(&manager, &change_source("blocked"), "blocked.rgp.luau");
    // FILE_SHARE_READ lets discovery read the package, but refuses its rename.
    let lease = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&initial.file.path)
        .unwrap();
    assert_eq!(
        manager.commit_import(&replacement),
        Err(ManagementError::SavePackage)
    );
    drop(lease);
    assert_eq!(fs::read(&initial.file.path).unwrap(), DEMO);
    assert_eq!(
        managed(&manager).direct_permissions,
        initial.direct_permissions
    );
    assert_eq!(
        external::revision(&manager.grants, ID).unwrap().session,
        revision
    );
    manager.commit_import(&replacement).unwrap();
    assert_eq!(
        managed(&manager).direct_permissions,
        PluginPermissions::default()
    );
}

#[test]
fn permissions_and_delete_serialize_with_in_use_packages_and_revoke_all_scopes() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    manager
        .commit_import(&pick(&manager, DEMO, "initial.rgp.luau"))
        .unwrap();
    let plugin = allow_test_direct_settings(&manager);
    let replacement = pick(&manager, &change_source("wait"), "waiting.rgp.luau");
    let lease = controls::lock_external_grants(&manager.grants, ID, true).unwrap();
    assert_eq!(
        manager.commit_import(&replacement),
        Err(ManagementError::Busy)
    );
    assert_eq!(manager.delete(&plugin.file), Err(ManagementError::Busy));
    assert_eq!(
        manager.set_permissions(&plugin, PermissionChange::RevokeAll),
        Err(ManagementError::Busy)
    );
    drop(lease);

    manager
        .set_permissions(&plugin, PermissionChange::RevokeAll)
        .unwrap();
    assert_eq!(
        managed(&manager).direct_permissions,
        PluginPermissions::default()
    );
    allow_test_direct_settings(&manager);
    manager.delete(&plugin.file).unwrap();
    assert!(manager.list().unwrap().external.is_empty());
    assert!(!plugin.file.path.exists());
    assert!(!external::has_grant_record(&manager.grants, ID));
}

#[test]
fn scans_reject_duplicate_ids_and_recheck_rejected_files_before_removal() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let picked = pick(&manager, DEMO, "picked.rgp.luau");
    manager.commit_import(&picked).unwrap();
    let duplicate = manager.plugins.join("duplicate.rgp.luau");
    fs::write(&duplicate, change_source("duplicate")).unwrap();
    let broken = manager.plugins.join("broken.rgp.luau");
    fs::write(&broken, b"broken").unwrap();
    let list = manager.list().unwrap();
    assert!(list.external.is_empty());
    assert_eq!(list.bundled.len(), 2);
    assert_eq!(list.rejected.len(), 3);
    assert_eq!(
        manager.commit_import(&picked),
        Err(LoadError::DuplicatePluginId.into())
    );
    let duplicate = list
        .rejected
        .iter()
        .find(|item| item.file.path == duplicate)
        .unwrap();
    assert_eq!(duplicate.error, LoadError::DuplicatePluginId);
    assert_eq!(duplicate.info.as_ref().unwrap().plugin_id, ID);
    assert_eq!(duplicate.raw_sha256.as_ref().unwrap().len(), 64);
    let broken_row = list
        .rejected
        .iter()
        .find(|item| item.file.path == broken)
        .unwrap();
    assert_eq!(broken_row.error, LoadError::MissingManifest);
    assert!(broken_row.file.can_delete());
    fs::write(&broken, b"changed").unwrap();
    assert_eq!(
        manager.delete(&broken_row.file),
        Err(ManagementError::Changed)
    );
    manager.delete(&duplicate.file).unwrap();
    assert_eq!(managed(&manager).info.plugin_id, ID);
}

#[test]
fn installed_example_checks_and_runs_its_three_fixture_cases() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    manager
        .commit_import(&pick(&manager, DEMO, "example.rgp.luau"))
        .unwrap();
    let plugin = managed(&manager);
    let worker = |body: &[u8], _| offline::worker(body);
    let checked = manager.check(&plugin, worker).unwrap();
    assert_eq!(checked.plugin_id, ID);
    assert_eq!(checked.content_sha256, plugin.info.content_sha256);
    assert_eq!(checked.capabilities.len(), 3);
    let tested = manager
        .test(&plugin, Path::new(DEMO_FIXTURE), worker)
        .unwrap();
    assert_eq!(tested.plugin_id, ID);
    assert_eq!(tested.cases.len(), 3);
    assert!(tested.cases.iter().all(|case| case.outcome().is_ok()));
}

#[test]
fn reload_accepts_the_current_version_or_reports_why_the_selected_file_is_invalid() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    manager
        .commit_import(&pick(&manager, DEMO, "old.rgp.luau"))
        .unwrap();
    let old = managed(&manager);
    let newer = std::str::from_utf8(DEMO).unwrap().replace(
        "schema_version = 1",
        "schema_version = 2\nversion = \"2.0.0\"",
    );
    manager
        .commit_import(&pick(&manager, newer.as_bytes(), "new.rgp.luau"))
        .unwrap();
    let fixture = Path::new(DEMO_FIXTURE);
    let (version, _) = manager.reload_snapshot(&old, fixture).unwrap();
    assert_eq!(version.as_deref(), Some("2.0.0"));

    fs::write(&old.file.path, b"-- missing manifest").unwrap();
    assert!(matches!(
        manager.reload_snapshot(&old, fixture),
        Err(ManagementError::Package(LoadError::MissingManifest))
    ));
}

#[test]
fn preview_and_listing_never_evaluate_the_luau_module() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let broken_module = [DEMO, b"\nlocal function [\n"].concat();
    let preview = pick(&manager, &broken_module, "static.rgp.luau");
    manager.commit_import(&preview).unwrap();
    let plugin = managed(&manager);
    assert_eq!(plugin.info.plugin_id, ID);
    assert!(manager.list().unwrap().rejected.is_empty());
    assert!(matches!(
        manager.check(&plugin, |body, _| offline::worker(body)),
        Err(ManagementError::Module(_))
    ));
}

#[test]
fn template_prefills_requested_fields_and_supplies_types() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let request = TemplateRequest {
        device_name: "合成 \"设备\"".into(),
        vendor_id: 0x1234,
        product_id: 0x2345,
        category: DeviceCategory::Mouse,
        power_source: PowerSource::Battery,
    };
    let first = manager.create_template(&request).unwrap();
    let second = manager.create_template(&request).unwrap();
    assert_ne!(first, second);
    let package = loader::load(&first).unwrap();
    let manifest = package.manifest();
    assert_eq!(manifest.device, request.device_name);
    assert_eq!(manifest.matches.vid, request.vendor_id);
    assert_eq!(manifest.matches.pid, request.product_id);
    assert_eq!(manifest.category, request.category);
    assert_eq!(manifest.power_source, request.power_source);
    assert_eq!(
        super::super::direct_grants::support(&package).operations,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: false,
        }
    );
    assert_eq!(
        fs::read(first.with_file_name("rigpanel.d.luau")).unwrap(),
        include_bytes!("../../../../docs/rigpanel.d.luau")
    );
}
#[test]
fn direct_grants_are_independent_atomic_and_advance_even_for_same_fingerprint() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("grants");
    let manager = Manager::new(root.clone());
    let source = std::str::from_utf8(DEMO)
        .unwrap()
        .replace("0x3302", "0x7777");
    let id = "example.pureaural-demo";
    let path = manager.plugins.join("direct.rgp.luau");
    fs::create_dir_all(&manager.plugins).unwrap();
    fs::write(&path, &source).unwrap();
    let entry = manager.list().unwrap().external.pop().unwrap();
    let sha = entry.info.content_sha256.as_str();
    let preview = manager.preview_direct_grant(id, sha).unwrap();
    assert!(preview.available.inspect && preview.available.settings.read);
    assert!(!preview.selected.settings.read && !preview.selected.inspect);
    let partial = PluginPermissions {
        inspect: true,
        settings: ControlPermissions {
            adjust: true,
            ..ControlPermissions::default()
        },
        background_battery: false,
    };
    assert!(manager.set_direct_permissions(&preview, partial).is_err());
    let first = manager.preview_direct_grant(id, sha).unwrap();
    assert_eq!(first.selected, PluginPermissions::default());
    manager
        .set_direct_permissions(&first, first.available)
        .unwrap();
    let allowed = manager.preview_direct_grant(id, sha).unwrap();
    assert_eq!(allowed.selected, allowed.available);
    manager
        .set_direct_permissions(
            &allowed,
            PluginPermissions {
                inspect: true,
                ..PluginPermissions::default()
            },
        )
        .unwrap();
    assert!(
        manager
            .set_direct_permissions(&allowed, allowed.available)
            .is_err()
    );
    let revoked = manager.preview_direct_grant(id, sha).unwrap();
    assert!(revoked.selected.inspect && !revoked.selected.settings.adjust);
    external::revoke(&root, id).unwrap();
    assert_eq!(
        manager.preview_direct_grant(id, sha).unwrap().selected,
        PluginPermissions::default()
    );
    assert!(
        manager
            .set_direct_permissions(&revoked, revoked.available)
            .is_err()
    );
}

#[test]
fn missing_direct_record_cannot_reuse_a_live_binding_generation() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("grants");
    let manager = Manager::new(root.clone());
    let source = std::str::from_utf8(DEMO)
        .unwrap()
        .replace("0x3302", "0x7777");
    let import = pick(&manager, source.as_bytes(), "synthetic.rgp.luau");
    manager.commit_import(&import).unwrap();
    let preview = manager
        .preview_direct_grant(ID, &import.info.content_sha256)
        .unwrap();
    manager
        .set_direct_permissions(&preview, preview.available)
        .unwrap();
    let first = manager
        .preview_direct_grant(ID, &import.info.content_sha256)
        .unwrap();
    fs::remove_file(root.join(format!("{ID}.external.direct-hid.v2.json"))).unwrap();
    let missing = manager
        .preview_direct_grant(ID, &import.info.content_sha256)
        .unwrap();
    assert_eq!(missing.selected, PluginPermissions::default());
    manager
        .set_direct_permissions(&missing, missing.available)
        .unwrap();
    let regranted = manager
        .preview_direct_grant(ID, &import.info.content_sha256)
        .unwrap();
    assert_ne!(first.generation, regranted.generation);
    assert!(
        manager
            .set_direct_permissions(&first, first.available)
            .is_err()
    );
}

#[test]
fn issue_23_legacy_verified_grants_never_authorize_managed_external_plugin() {
    let scratch = tempfile::tempdir().unwrap();
    let manager = Manager::new(scratch.path().join("grants"));
    let preview = pick(&manager, DEMO, "demo.rgp.luau");
    let sha = preview.summary().content_sha256.clone();
    manager.commit_import(&preview).unwrap();
    fs::create_dir_all(&manager.grants).unwrap();
    for scope in ["inspect", "read", "adjust", "onboard", "control"] {
        fs::write(
            manager.grants.join(format!("{ID}.external.{scope}.grant")),
            format!("RigPanel-Luau-Grant-1\n{ID}\n1\n{sha}\n{scope}\n"),
        )
        .unwrap();
    }
    let plugin = managed(&manager);
    assert_eq!(plugin.direct_permissions, PluginPermissions::default());
    assert!(plugin.direct_available.inspect && plugin.direct_available.settings.read);
    manager
        .set_permissions(&plugin, PermissionChange::RevokeAll)
        .unwrap();
    assert!(!external::has_grant_record(&manager.grants, ID));
}
