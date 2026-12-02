use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, GrantClass, Operation, Setting, Value,
};
use rigpanel_plugin_luau::loader::{LoadError, MAX_PACKAGE_BYTES, PackageFormat, parse, scan};
use std::{
    fs,
    io::{Cursor, Write},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MANIFEST: &str = r#"
schema_version = 1
grant_version = 1
plugin_id = "test.dac"
device = "Test DAC"
short_name = "DAC"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x1122
connection = "usb"

[hid]
interface = 0
usage_page = 12
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#;

const CONTROL_CAPABILITIES: &str = r#"

[[capabilities]]
id = "audio.device.volume"
type = "integer"
unit = "percent"
min = 0
max = 80
step = 5
access = ["read", "adjust"]
readback = "exact"

[[capabilities]]
id = "audio.device.mute"
type = "bool"
access = ["read", "adjust"]
readback = "exact"

[[capabilities]]
id = "audio.output.gain"
type = "choice"
values = ["low", "high"]
access = "read"
readback = "exact"
"#;

fn single_file(manifest: &str, source: &str) -> String {
    format!("--[[rigpanel\n{manifest}\n]]\n{source}")
}

fn zip_package(entries: &[(&str, &[u8])], comment: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.set_comment(comment);
    for (name, contents) in entries {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn static_scan_lists_plugins_with_broken_source_and_infinite_loops() {
    let directory = tempfile::tempdir().unwrap();
    let loop_manifest = MANIFEST.replace("test.dac", "test.loop");
    fs::write(
        directory.path().join("loop.rgp.luau"),
        single_file(&loop_manifest, "while true do end"),
    )
    .unwrap();
    fs::write(
        directory.path().join("syntax.rgp.luau"),
        single_file(MANIFEST, "return { definitely invalid !"),
    )
    .unwrap();

    let discovery = scan(directory.path(), &[]).unwrap();

    assert!(discovery.rejected.is_empty());
    let ids = discovery
        .packages
        .iter()
        .map(|package| package.manifest().plugin_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["test.dac", "test.loop"]);
}

#[test]
fn zip_uses_static_manifest_and_exposes_only_packaged_assets() {
    let zip = zip_package(
        &[
            ("presets/flat.json", br#"{"name":"flat"}"#),
            ("presets/Music - 平直.json", b"{}"),
            ("plugin.luau", b"return {}"),
            ("assets/device.webp", b"asset fixture"),
            ("manifest.toml", MANIFEST.as_bytes()),
        ],
        "",
    );
    let package = parse(PackageFormat::Zip, &zip).unwrap();
    assert_eq!(package.manifest().plugin_id, "test.dac");
    assert_eq!(package.source(), "return {}");
    assert_eq!(package.image_asset(), Some("assets/device.webp"));
    assert_eq!(
        package.asset("presets/flat.json"),
        Some(br#"{"name":"flat"}"#.as_slice())
    );
    assert_eq!(package.asset("plugin.luau"), None);
    assert_eq!(
        package.asset("presets/Music - 平直.json"),
        Some(b"{}".as_slice())
    );
}

#[test]
fn zip_rejects_unsafe_paths_links_and_duplicate_names() {
    for unsafe_path in [
        "../plugin.luau",
        "presets/../preset.json",
        "presets/..json",
        "presets/preset..backup.json",
        "/plugin.luau",
        r"C:\plugin.luau",
        r"presets\flat.json",
    ] {
        let zip = zip_package(
            &[
                ("manifest.toml", MANIFEST.as_bytes()),
                ("plugin.luau", b"return {}"),
                (unsafe_path, b"invalid"),
            ],
            "",
        );
        assert_eq!(
            parse(PackageFormat::Zip, &zip).unwrap_err(),
            LoadError::UnsafeEntry,
            "{unsafe_path}"
        );
    }

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("manifest.toml", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(MANIFEST.as_bytes()).unwrap();
    zip.start_file("plugin.luau", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"return {}").unwrap();
    zip.add_symlink(
        "assets/device.webp",
        "../outside.webp",
        SimpleFileOptions::default(),
    )
    .unwrap();
    let mut symlink = zip.finish().unwrap().into_inner();
    assert_eq!(
        parse(PackageFormat::Zip, &symlink).unwrap_err(),
        LoadError::UnsafeEntry
    );
    let symlink_central = symlink
        .windows(4)
        .enumerate()
        .filter_map(|(i, bytes)| (bytes == b"PK\x01\x02").then_some(i))
        .find(|&i| symlink[i + 46..].starts_with(b"assets/device.webp"))
        .unwrap();
    symlink[symlink_central + 5] = 0;
    assert!(matches!(
        parse(PackageFormat::Zip, &symlink),
        Err(LoadError::UnsafeEntry)
    ));

    // The ZIP writer does not emit duplicates. Rename a second, equally
    // long logical path in both headers.
    let mut duplicate = zip_package(
        &[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("plugin.luau", b"return {}"),
            ("presets/name1.json", b"{}"),
            ("presets/name2.json", b"{}"),
        ],
        "",
    );
    let name = b"presets/name2.json";
    let occurrences: Vec<usize> = duplicate
        .windows(name.len())
        .enumerate()
        .filter_map(|(i, bytes)| (bytes == name).then_some(i))
        .collect();
    assert_eq!(occurrences.len(), 2);
    for index in occurrences {
        duplicate[index..index + name.len()].copy_from_slice(b"presets/name1.json");
    }
    assert_eq!(
        parse(PackageFormat::Zip, &duplicate).unwrap_err(),
        LoadError::DuplicateEntry
    );
}

#[test]
fn zip_rejects_oversized_total_and_missing_files() {
    let large = vec![b'z'; MAX_PACKAGE_BYTES];
    let zip = zip_package(
        &[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("plugin.luau", b"return {}"),
            ("presets/oversized.json", &large),
        ],
        "",
    );
    assert!(zip.len() < 64 * 1024);
    assert_eq!(
        parse(PackageFormat::Zip, &zip).unwrap_err(),
        LoadError::PackageTooLarge
    );
    let no_manifest = zip_package(&[("plugin.luau", b"return {}")], "");
    assert_eq!(
        parse(PackageFormat::Zip, &no_manifest).unwrap_err(),
        LoadError::MissingManifest
    );
    let no_code = zip_package(&[("manifest.toml", MANIFEST.as_bytes())], "");
    assert_eq!(
        parse(PackageFormat::Zip, &no_code).unwrap_err(),
        LoadError::MissingSource
    );
}

#[test]
fn zip_rejects_non_zip32_entry_metadata() {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("manifest.toml", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(MANIFEST.as_bytes()).unwrap();
    zip.start_file("plugin.luau", SimpleFileOptions::default().large_file(true))
        .unwrap();
    zip.write_all(b"return {}").unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    assert!(matches!(
        parse(PackageFormat::Zip, &bytes),
        Err(LoadError::InvalidZip)
    ));
}

#[test]
fn raw_archive_comment_cannot_override_the_central_directory() {
    let package = zip_package(
        &[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("plugin.luau", b"return {}"),
        ],
        "",
    );
    let mut with_comment = package;
    let end = with_comment.len();
    let empty_zip_end = zip_package(&[], "");
    with_comment[end - 2..].copy_from_slice(&(empty_zip_end.len() as u16).to_le_bytes());
    with_comment.extend_from_slice(&empty_zip_end);
    assert_eq!(
        parse(PackageFormat::Zip, &with_comment)
            .unwrap()
            .manifest()
            .plugin_id,
        "test.dac"
    );
}

#[test]
fn fingerprint_depends_on_every_distribution_byte() {
    let single = single_file(MANIFEST, "return {} -- a");
    let identical = parse(PackageFormat::SingleFile, single.as_bytes()).unwrap();
    let changed = single_file(MANIFEST, "return {} -- b");
    let different_line_endings = single.replace('\n', "\r\n");
    let hash = identical.content_sha256();
    assert_eq!(
        hash,
        parse(PackageFormat::SingleFile, single.as_bytes())
            .unwrap()
            .content_sha256()
    );
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    for changed in [changed, different_line_endings] {
        assert_ne!(
            hash,
            parse(PackageFormat::SingleFile, changed.as_bytes())
                .unwrap()
                .content_sha256()
        );
    }

    let root = [
        ("manifest.toml", MANIFEST.as_bytes()),
        ("plugin.luau", b"return {}"),
    ];
    let mut package = zip_package(&root, "packaged A");
    let old = parse(PackageFormat::Zip, &package).unwrap();
    *package.last_mut().unwrap() = b'B';
    let changed_comment = parse(PackageFormat::Zip, &package).unwrap();
    assert_ne!(old.content_sha256(), changed_comment.content_sha256());
    let mut extended = root.to_vec();
    extended.push(("presets/flat.json", br#"{"name":"A"}"#));
    let with_preset = parse(PackageFormat::Zip, &zip_package(&extended, "")).unwrap();
    extended[2].1 = br#"{"name":"B"}"#;
    let changed_preset = parse(PackageFormat::Zip, &zip_package(&extended, "")).unwrap();
    assert_ne!(
        with_preset.content_sha256(),
        changed_preset.content_sha256()
    );
}

#[test]
fn scan_rejects_all_duplicate_ids_and_reserved_ids_without_hiding_peers() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("first.rgp.luau"),
        single_file(MANIFEST, "return {}"),
    )
    .unwrap();
    fs::write(
        directory.path().join("other.rgp"),
        zip_package(
            &[
                ("manifest.toml", MANIFEST.as_bytes()),
                ("plugin.luau", b"return {}"),
            ],
            "",
        ),
    )
    .unwrap();
    for (file, id) in [
        ("reserved.rgp.luau", "nicehck.pureaural"),
        ("valid.rgp.luau", "test.other"),
        ("unsafe.rgp.luau", "../not-an-id"),
        ("device-name.rgp.luau", "con.dev"),
    ] {
        fs::write(
            directory.path().join(file),
            single_file(&MANIFEST.replace("test.dac", id), "return {}"),
        )
        .unwrap();
    }
    let scan = scan(directory.path(), &["nicehck.pureaural"]).unwrap();
    let ids: Vec<_> = scan
        .packages
        .iter()
        .map(|package| package.manifest().plugin_id.as_str())
        .collect();
    assert_eq!(ids, ["test.other"]);
    assert_eq!(
        scan.rejected
            .iter()
            .map(|package| package.error)
            .collect::<Vec<_>>(),
        [
            LoadError::InvalidManifest,
            LoadError::DuplicatePluginId,
            LoadError::DuplicatePluginId,
            LoadError::ReservedPluginId,
            LoadError::InvalidManifest,
        ]
    );
}

#[test]
fn schema_rejects_wrong_units_wider_ranges_and_unverifiable_writes() {
    let manifest = format!("{MANIFEST}{CONTROL_CAPABILITIES}");
    for invalid in [
        manifest.replace("unit = \"percent\"", "unit = \"decibel\""),
        manifest.replace("step = 5", "step = 0"),
        manifest.replace("max = 80", "max = 101"),
        manifest.replace("type = \"bool\"", "type = \"peq\""),
        manifest.replace(
            "values = [\"low\", \"high\"]",
            "values = [\"low\", \"turbo\"]",
        ),
        manifest.replace(
            "values = [\"low\", \"high\"]",
            "values = [\"low\", \"low\"]",
        ),
        manifest.replace("readback = \"exact\"", "readback = \"unavailable\""),
        manifest.replace(
            "access = [\"read\", \"adjust\"]",
            "access = [\"adjust\", \"onboard\"]",
        ),
        manifest.replace("grant_version = 1", "grant_version = 0"),
        format!("{manifest}{CONTROL_CAPABILITIES}"),
    ] {
        assert_eq!(
            parse(
                PackageFormat::SingleFile,
                single_file(&invalid, "return {}").as_bytes()
            )
            .unwrap_err(),
            LoadError::InvalidManifest,
            "{invalid}"
        );
    }
}

#[test]
fn manifest_view_preserves_canonical_types_steps_and_scope() {
    let manifest = format!("{MANIFEST}{CONTROL_CAPABILITIES}");
    let package = parse(
        PackageFormat::SingleFile,
        single_file(&manifest, "return {}").as_bytes(),
    )
    .unwrap();
    let view = package.manifest().view();
    let volume = CapabilityId::AudioDeviceVolume;
    let mute = CapabilityId::AudioDeviceMute;
    let gain = CapabilityId::AudioOutputGain;
    let patch = |capability, value| CanonicalPatch {
        capability,
        selector: None,
        value,
    };
    assert_eq!(
        view.required_grant(volume, Operation::Write),
        Ok(GrantClass::Adjust)
    );
    assert_eq!(
        view.validate_patch(&patch(volume, Value::Integer(80))),
        Ok(())
    );
    for invalid in [
        Value::Choice("75".into()),
        Value::Integer(79),
        Value::Integer(85),
    ] {
        assert_eq!(
            view.validate_patch(&patch(volume, invalid)),
            Err(CapabilityError::ConstraintViolation)
        );
    }
    assert_eq!(view.validate_patch(&patch(mute, Value::Bool(true))), Ok(()));
    assert_eq!(
        Setting::from_value(mute, &Value::Bool(true)),
        Ok(Setting::DeviceMute(true))
    );
    assert_eq!(
        Setting::from_value(mute, &Value::Integer(1)),
        Err(CapabilityError::ConstraintViolation)
    );
    assert_eq!(
        view.validate_patch(&patch(gain, Value::Choice("low".into()))),
        Err(CapabilityError::UnsupportedOperation)
    );
    assert_eq!(
        view.descriptor(gain)
            .unwrap()
            .value
            .validate(&Value::Choice("medium".into())),
        Err(CapabilityError::ConstraintViolation)
    );
}

#[test]
fn validating_from_an_owned_view_checks_edited_manifest() {
    let manifest = format!("{MANIFEST}{CONTROL_CAPABILITIES}");
    let package = parse(
        PackageFormat::SingleFile,
        single_file(&manifest, "return {}").as_bytes(),
    )
    .unwrap();
    let mut owned = package.manifest().clone();
    owned.capabilities[1].id = CapabilityId::AudioMicGain;
    assert_eq!(
        owned.view().validate_patch(&CanonicalPatch {
            capability: CapabilityId::AudioMicGain,
            selector: None,
            value: Value::Integer(80),
        }),
        Err(CapabilityError::InvalidDescriptor)
    );
}

#[test]
fn scan_limits_total_retained_package_size() {
    let directory = tempfile::tempdir().unwrap();
    let long_script = format!("--{}", "x".repeat(MAX_PACKAGE_BYTES / 2));
    for i in 0..17 {
        fs::write(
            directory.path().join(format!("plugin-{i}.rgp.luau")),
            single_file(
                &MANIFEST.replace("test.dac", &format!("test.dac.{i}")),
                &long_script,
            ),
        )
        .unwrap();
    }
    assert!(matches!(
        scan(directory.path(), &[]),
        Err(LoadError::PackageTooLarge)
    ));
}
