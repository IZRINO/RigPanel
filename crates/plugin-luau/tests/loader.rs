use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, EqBand, EqCurve, GrantClass, Operation, Setting,
    Value,
};
use rigpanel_plugin_luau::loader::{
    ImageFormat, LoadError, MAX_PACKAGE_BYTES, Package, PackageFormat, ResourceError, parse, scan,
};
use serde_json::json;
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

const PEQ_CAPABILITY: &str = r#"

[[capabilities]]
id = "audio.eq.peq"
type = "peq"
access = "onboard"
readback = "exact"
"#;

fn single_file(manifest: &str, source: &str) -> String {
    format!("--[[rigpanel\n{manifest}\n]]\n{source}")
}

fn zip_package(entries: &[(&str, &[u8])], comment: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.set_comment(comment);
    for (name, contents) in entries {
        if name.ends_with('/') {
            assert!(contents.is_empty());
            zip.add_directory(*name, SimpleFileOptions::default())
                .unwrap();
            continue;
        }
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

// 2 × 3 RGBA images exported independently of the plugin loader.
const PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000001549444154789c63940eb9b58f818181810944a0300030e0020d18ba0a7a",
    "0000000049454e44ae426082",
);
const WEBP: &str = "524946461e000000574542505650384c110000002f018000100750aa6e54bbbe8188e87f0000";
const LOSSY_WEBP: &str = concat!(
    "524946463c000000574542505650382030000000f001009d012a02000300014026",
    "25a00274ba01f80005f40000fef14daffdc1c7b071ec1c7ef5bffcc12bf20dca800000",
);
const ALPHA_WEBP: &str = concat!(
    "524946465e00000057454250565038580a00000010000000010000020000414c50480700000000bebebebebebe00",
    "5650382030000000f001009d012a0200030001402625a00274ba01f80005f40000fef14daffdc1c7b071ec",
    "1c7ef5bffcc12bf20dca800000",
);

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(&hex[start..start + 2], 16).unwrap())
        .collect()
}

fn image_package(path: &str, bytes: &[u8]) -> Package {
    let manifest = MANIFEST.replace(
        "schema_version = 1",
        &format!("schema_version = 2\nversion = \"1.2.3\"\ndevice_image = \"{path}\""),
    );
    parse(
        PackageFormat::Zip,
        &zip_package(
            &[
                ("manifest.toml", manifest.as_bytes()),
                ("plugin.luau", b"return {}"),
                (path, bytes),
            ],
            "",
        ),
    )
    .unwrap()
}

fn preset_package(preset_json: &[u8], rate: u32, declares_peq: bool) -> Package {
    let mut manifest = MANIFEST.replace(
        "schema_version = 1",
        &format!(
            "schema_version = 2\nversion = \"1.2.3\"\neq_sample_rate_hz = {rate}\neq_presets = \"presets/dac/list.json\""
        ),
    );
    if declares_peq {
        manifest.push_str(PEQ_CAPABILITY);
    }
    parse(
        PackageFormat::Zip,
        &zip_package(
            &[
                ("manifest.toml", manifest.as_bytes()),
                ("plugin.luau", b"while true do end"),
                ("presets/dac/list.json", preset_json),
            ],
            "",
        ),
    )
    .unwrap()
}

fn test_curve() -> EqCurve {
    EqCurve {
        preamp_db: -1,
        bands: [EqBand {
            frequency_hz: 12_000,
            gain_cdb: 150,
            q_centi: 80,
        }; 10],
    }
}

#[test]
fn plugin_supplied_presets_keep_their_names_and_full_curves() {
    let curve = test_curve();
    let list = json!({
        "version": 1,
        "sample_rate_hz": 96000,
        "presets": [{ "name": "清晰人声", "curve": curve }],
    });
    let package = preset_package(list.to_string().as_bytes(), 96000, true);
    let presets = package.eq_presets().unwrap();

    assert_eq!(presets.len(), 1);
    assert_eq!(presets[0].name, "清晰人声");
    assert_eq!(presets[0].description, "");
    assert_eq!(presets[0].curve, curve);
}

#[test]
fn preset_library_requires_the_matching_peq_descriptor_sample_rate_and_complete_curve() {
    let library = json!({
        "version": 1,
        "sample_rate_hz": 24000,
        "presets": [{ "name": "Reference", "curve": test_curve() }],
    });
    let raw = library.to_string();
    for (rate, declares_peq, error) in [
        (24000, false, ResourceError::UnsupportedPeq),
        (48000, true, ResourceError::SampleRateMismatch),
        (24000, true, ResourceError::InvalidCurve), // The centre is exactly at Nyquist.
    ] {
        assert_eq!(
            preset_package(raw.as_bytes(), rate, declares_peq).eq_presets(),
            Err(error)
        );
    }

    let mut incompatible = library;
    incompatible["presets"][0]["curve"]["bands"][0]["gain_cdb"] = json!(1201);
    incompatible["sample_rate_hz"] = json!(96000);
    assert_eq!(
        preset_package(incompatible.to_string().as_bytes(), 96000, true).eq_presets(),
        Err(ResourceError::InvalidCurve)
    );
    incompatible["presets"][0]["curve"]["bands"]
        .as_array_mut()
        .unwrap()
        .truncate(9);
    assert_eq!(
        preset_package(incompatible.to_string().as_bytes(), 96000, true).eq_presets(),
        Err(ResourceError::InvalidPresetFile)
    );
}

#[test]
fn preset_library_limits_size_count_text_and_duplicate_names() {
    let fixture = json!({
        "version": 1,
        "sample_rate_hz": 96000,
        "presets": [{ "name": "Reference", "curve": test_curve() }],
    });
    let read = |data: serde_json::Value| {
        preset_package(data.to_string().as_bytes(), 96000, true).eq_presets()
    };
    let mut invalid = fixture.clone();
    invalid["version"] = json!(2);
    assert_eq!(read(invalid), Err(ResourceError::InvalidPresetFile));

    let mut oversized = fixture.to_string().into_bytes();
    oversized.resize(128 * 1024 + 1, b' ');
    assert_eq!(
        preset_package(&oversized, 96000, true).eq_presets(),
        Err(ResourceError::PresetFileTooLarge)
    );

    let mut invalid = fixture.clone();
    invalid["presets"] = json!([]);
    assert_eq!(read(invalid), Err(ResourceError::InvalidPresetCount));
    let mut invalid = fixture.clone();
    invalid["presets"] = json!(vec![fixture["presets"][0].clone(); 65]);
    assert_eq!(read(invalid), Err(ResourceError::InvalidPresetCount));

    for name in [
        "".to_owned(),
        " leading space".into(),
        "line\nbreak".into(),
        "宽".repeat(49),
    ] {
        let mut invalid = fixture.clone();
        invalid["presets"][0]["name"] = json!(name);
        assert_eq!(read(invalid), Err(ResourceError::InvalidPresetText));
    }
    let mut invalid = fixture.clone();
    invalid["presets"][0]["description"] = json!("响".repeat(241));
    assert_eq!(read(invalid), Err(ResourceError::InvalidPresetText));

    let mut duplicate = fixture.clone();
    duplicate["presets"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "name": "reference", "curve": test_curve() }));
    assert_eq!(read(duplicate), Err(ResourceError::DuplicatePresetName));
}

#[test]
fn declared_png_and_webp_supply_the_payload_and_dimensions_for_decoding() {
    for (extension, format, hex) in [
        ("png", ImageFormat::Png, PNG),
        ("webp", ImageFormat::Webp, WEBP),
        ("webp", ImageFormat::Webp, LOSSY_WEBP),
        ("webp", ImageFormat::Webp, ALPHA_WEBP),
    ] {
        let bytes = from_hex(hex);
        let package = image_package(&format!("assets/front.{extension}"), &bytes);
        let image = package.device_image().unwrap();
        assert_eq!(image.format, format);
        assert_eq!((image.width, image.height), (2, 3));
        assert_eq!(image.bytes.as_ref(), bytes.as_slice());
    }
}

#[test]
fn images_with_bad_headers_oversized_canvases_or_animation_fall_back() {
    let png = from_hex(PNG);
    assert!(
        image_package("assets/front.webp", &png)
            .device_image()
            .is_none()
    );
    assert!(
        image_package("assets/front.png", &png[..png.len() - 1])
            .device_image()
            .is_none()
    );
    let mut oversized = png;
    let axis = 2048_u32.to_be_bytes();
    oversized[16..20].copy_from_slice(&axis);
    oversized[20..24].copy_from_slice(&axis);
    assert!(
        image_package("assets/front.png", &oversized)
            .device_image()
            .is_none()
    );

    let mut webp = from_hex(ALPHA_WEBP);
    webp[20] |= 0x02; // Animation flag in VP8X.
    assert!(
        image_package("assets/front.webp", &webp)
            .device_image()
            .is_none()
    );
    let mut webp = from_hex(ALPHA_WEBP);
    webp[27] = 3; // A canvas that disagrees with the coded frame height.
    assert!(
        image_package("assets/front.webp", &webp)
            .device_image()
            .is_none()
    );
    let mut webp = from_hex(WEBP);
    // Width and height 2048, exceeding the pixel limit of 2,097,152.
    let dimensions = (2047_u32 | (2047 << 14) | (1 << 28)).to_le_bytes();
    webp[21..25].copy_from_slice(&dimensions);
    assert!(
        image_package("assets/front.webp", &webp)
            .device_image()
            .is_none()
    );
}

#[test]
fn png_decode_input_omits_compressed_profile_metadata_but_preserves_pixels() {
    let original = from_hex(PNG);
    let mut tagged = original.clone();
    let icc_chunk = from_hex(concat!(
        "000000246943435070726f66696c650000789c2bc8494c4ecdc8cf49492d522828",
        "ca4fcbcc4905004c210795b59db6fc"
    ));
    tagged.splice(33..33, icc_chunk);
    let package = image_package("assets/device.png", &tagged);
    let image = package.device_image().unwrap();
    assert_eq!(image.bytes.as_ref(), original.as_slice());
    assert_eq!(package.asset("assets/device.png"), Some(tagged.as_slice()));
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
fn installed_scan_accepts_replacement_bytes_without_renaming_the_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("plugin.rgp.luau");
    let archive = zip_package(
        &[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("plugin.luau", b"return {}"),
        ],
        "",
    );
    fs::write(&path, &archive).unwrap();

    assert!(rigpanel_plugin_luau::loader::load(&path).is_err());
    let discovery = scan(directory.path(), &[]).unwrap();
    assert!(discovery.rejected.is_empty(), "{:?}", discovery.rejected);
    assert_eq!(
        discovery.packages[0].content_sha256(),
        parse(PackageFormat::Zip, &archive)
            .unwrap()
            .content_sha256()
    );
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
fn v2_zip_loads_the_exact_declared_resource_path_from_static_manifest() {
    let manifest = MANIFEST.replace(
        "schema_version = 1",
        "schema_version = 2\nversion = \"1.2.3\"\ndevice_image = \"assets/dac/front.png\"",
    );
    let archive = zip_package(
        &[
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", b"while true do end"),
            ("assets/device.webp", b"unrelated"),
            ("assets/dac/front.png", b"image bytes"),
        ],
        "",
    );
    let package = parse(PackageFormat::Zip, &archive).unwrap();
    assert_eq!(package.image_asset(), Some("assets/dac/front.png"));
    assert_eq!(
        package.asset("assets/dac/front.png"),
        Some(b"image bytes".as_slice())
    );
}

#[test]
fn resource_references_require_an_exact_regular_entry_in_the_correct_tree() {
    let v2 = MANIFEST.replace(
        "schema_version = 1",
        "schema_version = 2\nversion = \"1.2.3\"",
    );
    for (field, target, expected) in [
        (
            "device_image",
            "assets/front.png",
            LoadError::MissingResource,
        ),
        (
            "device_image",
            "assets/folder.png",
            LoadError::MissingResource,
        ),
        (
            "device_image",
            "assets/../../front.png",
            LoadError::InvalidResourcePath,
        ),
        (
            "device_image",
            "presets/curves.json",
            LoadError::InvalidResourcePath,
        ),
        (
            "eq_presets",
            "assets/Front.png",
            LoadError::InvalidResourcePath,
        ),
    ] {
        let manifest = v2.replace("[match]", &format!("{field} = \"{target}\"\n\n[match]"));
        let zip = zip_package(
            &[
                ("manifest.toml", manifest.as_bytes()),
                ("plugin.luau", b"return {}"),
                ("assets/Front.png", b""),
                ("assets/folder.png/", b""),
                ("presets/curves.json", b""),
            ],
            "",
        );
        assert_eq!(
            parse(PackageFormat::Zip, &zip).unwrap_err(),
            expected,
            "{field} target {target}"
        );
    }
    let single = single_file(
        &v2.replace("[match]", "device_image = \"assets/front.png\"\n\n[match]"),
        "return {}",
    );
    assert_eq!(
        parse(PackageFormat::SingleFile, single.as_bytes()).unwrap_err(),
        LoadError::InvalidResourcePath
    );
}

#[test]
fn zip_rejects_unsafe_paths_links_and_duplicate_names() {
    for unsafe_path in [
        "../plugin.luau",
        "presets/../preset.json",
        "presets/..json",
        "presets/preset..backup.json",
        "assets/dac/../front.png",
        "presets/folder//empty.json",
        "assets/aux/front.png",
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

    let mut dir_flag = zip_package(
        &[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("plugin.luau", b"return {}"),
            ("assets/device.png", b"fake regular file"),
        ],
        "",
    );
    let asset_central = dir_flag
        .windows(4)
        .enumerate()
        .filter_map(|(i, bytes)| (bytes == b"PK\x01\x02").then_some(i))
        .find(|&i| dir_flag[i + 46..].starts_with(b"assets/device.png"))
        .unwrap();
    dir_flag[asset_central + 38] |= 0x10; // The DOS directory flag contradicts the filename.
    assert_eq!(
        parse(PackageFormat::Zip, &dir_flag).unwrap_err(),
        LoadError::UnsafeEntry
    );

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
fn package_rejects_oversized_original_distribution_and_zip_entry_count() {
    let oversized = vec![0; MAX_PACKAGE_BYTES + 1];
    assert_eq!(
        parse(PackageFormat::Zip, &oversized).unwrap_err(),
        LoadError::PackageTooLarge
    );

    let names: Vec<_> = (0..127)
        .map(|i| format!("presets/fixture{i}.json"))
        .collect();
    let mut entries = vec![
        ("manifest.toml", MANIFEST.as_bytes()),
        ("plugin.luau", b"return {}".as_slice()),
    ];
    entries.extend(names.iter().map(|name| (name.as_str(), b"{}".as_slice())));
    assert_eq!(
        parse(PackageFormat::Zip, &zip_package(&entries, "")).unwrap_err(),
        LoadError::PackageTooLarge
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
fn legacy_v1_single_file_and_zip_keep_the_exact_package_fingerprint() {
    let single = single_file(MANIFEST, "return {}");
    // Created independently with ZIP32 and a fixed archive date, including both v1
    // conventions for optional inert bytes. The expected digest came from v1 framing.
    let archive = from_hex(
        &include_str!("fixtures/legacy-v1.rgp.hex")
            .split_whitespace()
            .collect::<String>(),
    );
    for (format, bytes, expected) in [
        (
            PackageFormat::SingleFile,
            single.as_bytes(),
            "f573235b727d7f4da550b7d0960c947b0196c5f574a91e16e9217d314a5e1b44",
        ),
        (
            PackageFormat::Zip,
            archive.as_slice(),
            "43da36574f59974d07b7e941e2181aa7a230286d93e494223ba3a2bf7a629ead",
        ),
    ] {
        let package = parse(format, bytes).unwrap();
        assert_eq!(package.manifest().schema_version, 1);
        assert!(package.manifest().version.is_none());
        assert_eq!(package.manifest().plugin_id, "test.dac");
        assert_eq!(package.content_sha256(), expected);
        assert!(package.device_image().is_none());
        assert!(package.eq_presets().unwrap().is_empty());
    }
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
        scan.packages[0].path(),
        Some(directory.path().join("valid.rgp.luau").as_path())
    );
    for reject in &scan.rejected {
        let raw = fs::read(&reject.path).unwrap();
        assert_eq!(
            reject.raw_sha256.as_deref(),
            Some(rigpanel_plugin_luau::loader::raw_sha256(&raw).as_str())
        );
        if matches!(
            reject.error,
            LoadError::DuplicatePluginId | LoadError::ReservedPluginId
        ) {
            let format = PackageFormat::from_path(&reject.path).unwrap();
            let parsed = parse(format, &raw).unwrap();
            assert_eq!(reject.fingerprint.as_deref(), Some(parsed.content_sha256()));
            assert_eq!(
                reject.manifest.as_ref().unwrap().plugin_id,
                parsed.manifest().plugin_id
            );
        } else {
            assert!(reject.manifest.is_none());
            assert!(reject.fingerprint.is_none());
        }
    }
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
fn scan_detects_directory_capacity_before_an_addition_or_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let source = single_file(MANIFEST, "return {}");
    fs::write(directory.path().join("valid.rgp.luau"), &source).unwrap();
    for i in 0..63 {
        fs::write(
            directory.path().join(format!("broken-{i}.rgp")),
            b"not a package",
        )
        .unwrap();
    }
    let result = scan(directory.path(), &[]).unwrap();
    let incoming = parse(PackageFormat::SingleFile, source.as_bytes()).unwrap();
    assert_eq!(result.packages.len(), 1);
    assert_eq!(result.rejected.len(), 63);
    assert_eq!(
        result.rejected[0].raw_sha256.as_deref(),
        Some("e948b2079b482fd6391d51c959f1ecfe54b266caf42ca42f70b726fc5e270043")
    );
    assert!(!result.allows_change(None, &incoming));
    assert!(result.allows_change(Some(&result.packages[0]), &incoming));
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
