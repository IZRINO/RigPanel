use rigpanel_plugin_api::{MAX_MODEL_BYTES, MAX_MODEL_TRIANGLES};
use rigpanel_plugin_package::loader::{
    LoadError, ModelError, Package, PackageFormat, ResourcePreflightError, parse,
    parse_control_plane, validate_glb_bytes,
};
use serde_json::json;
use std::{
    io::{Cursor, Write},
    time::{Duration, Instant},
};
use zip::{ZipWriter, write::SimpleFileOptions};

const BASE_V3: &str = r#"
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "test.model"
device = "Test Model DAC"
short_name = "ModelDAC"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x5678
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 12
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[capabilities]]
id = "audio.device.volume"
type = "integer"
unit = "percent"
min = 0
max = 100
step = 1
access = "adjust"
readback = "exact"
"#;

const SCRIPT: &str = "return { read = function() rigpanel.err(\"unsupported_capability\") end, encode = function() rigpanel.err(\"unsupported_capability\") end }\n";

fn build_glb(mut json_bytes: Vec<u8>, bin_bytes: Option<&[u8]>) -> Vec<u8> {
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let bin_padded = bin_bytes.map(|raw| {
        let mut padded = raw.to_vec();
        while !padded.len().is_multiple_of(4) {
            padded.push(0);
        }
        padded
    });
    let total = 12 + 8 + json_bytes.len() + bin_padded.as_ref().map_or(0, |b| 8 + b.len());
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2_u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    if let Some(bin) = bin_padded {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942_u32.to_le_bytes());
        out.extend_from_slice(&bin);
    }
    out
}

fn minimal_triangle_glb(
    vertices: &[[f32; 3]],
    indices: Option<&[u16]>,
    node_name: &str,
) -> Vec<u8> {
    let mut bin = Vec::new();
    for v in vertices {
        for axis in v {
            bin.extend_from_slice(&axis.to_le_bytes());
        }
    }
    let pos_len = bin.len();
    let mut accessors = vec![json!({
        "bufferView": 0,
        "componentType": 5126,
        "count": vertices.len(),
        "type": "VEC3",
        "min": [0.0, 0.0, 0.0],
        "max": [1.0, 1.0, 0.0]
    })];
    let mut buffer_views = vec![json!({
        "buffer": 0,
        "byteOffset": 0,
        "byteLength": pos_len,
        "target": 34962
    })];
    let mut primitive = json!({
        "attributes": { "POSITION": 0 },
        "mode": 4
    });
    if let Some(idxs) = indices {
        let idx_offset = bin.len();
        for &idx in idxs {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let idx_len = bin.len() - idx_offset;
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": idx_offset,
            "byteLength": idx_len,
            "target": 34963
        }));
        accessors.push(json!({
            "bufferView": 1,
            "componentType": 5123,
            "count": idxs.len(),
            "type": "SCALAR"
        }));
        primitive["indices"] = json!(1);
    }
    let gltf = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": node_name, "mesh": 0 }],
        "meshes": [{ "primitives": [primitive] }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors
    });
    build_glb(serde_json::to_vec(&gltf).unwrap(), Some(&bin))
}

fn zip_with_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        for &(name, data) in entries {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    buf.into_inner()
}

fn model_package(manifest_extra: &str, model_path: &str, glb: &[u8]) -> Package {
    let manifest = format!("{BASE_V3}\n{manifest_extra}");
    let zip = zip_with_entries(&[
        ("manifest.toml", manifest.as_bytes()),
        ("plugin.luau", SCRIPT.as_bytes()),
        (model_path, glb),
    ]);
    parse(PackageFormat::Zip, &zip).unwrap()
}

fn preflight(package: &Package) -> Result<(), ResourcePreflightError> {
    package.preflight_resources(Instant::now() + Duration::from_secs(5))
}

#[test]
fn valid_minimal_glb_passes_preflight_and_control_plane_omits_bytes() {
    let glb = minimal_triangle_glb(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        Some(&[0, 1, 2]),
        "Knob_Volume",
    );
    let manifest = format!(
        r#"{BASE_V3}
[device_model]
path = "assets/device.glb"

[[model_hotspots]]
id = "vol"
label = "音量旋钮"
node = "Knob_Volume"
position = [0.0, 0.0, 0.0]
radius = 0.5
target = "audio.device.volume"
"#
    );
    let zip = zip_with_entries(&[
        ("manifest.toml", manifest.as_bytes()),
        ("plugin.luau", SCRIPT.as_bytes()),
        ("assets/device.glb", &glb),
    ]);
    let full = parse(PackageFormat::Zip, &zip).unwrap();
    let slim = parse_control_plane(PackageFormat::Zip, &zip).unwrap();
    assert_eq!(full.content_sha256(), slim.content_sha256());
    assert_eq!(full.device_model_spec().unwrap().path, "assets/device.glb");
    assert_eq!(full.device_model_bytes(), Some(glb.as_slice()));
    assert_eq!(slim.device_model_bytes(), None);
    assert_eq!(preflight(&full), Ok(()));

    let summary = validate_glb_bytes(&glb, &full.manifest().model_hotspots).unwrap();
    assert_eq!(summary.triangles, 1);
    assert_eq!(summary.vertices, 3);
    assert_eq!(summary.primitives, 1);
}

#[test]
fn quantized_position_accessor_and_allowed_extensions_pass() {
    // 3 vertices encoded as I16 with 8-byte padded stride (KHR_mesh_quantization).
    let mut bin = Vec::new();
    for [x, y, z] in [[0_i16, 0, 0], [1000, 0, 0], [0, 1000, 0]] {
        bin.extend_from_slice(&x.to_le_bytes());
        bin.extend_from_slice(&y.to_le_bytes());
        bin.extend_from_slice(&z.to_le_bytes());
        bin.extend_from_slice(&0_i16.to_le_bytes());
    }
    let gltf = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_mesh_quantization", "KHR_materials_emissive_strength"],
        "extensionsRequired": ["KHR_mesh_quantization"],
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "Body", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "mode": 4 }] }],
        "materials": [{
            "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 2.0 } }
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len(), "byteStride": 8 }],
        "accessors": [{
            "bufferView": 0,
            "componentType": 5122,
            "count": 3,
            "type": "VEC3",
            "normalized": true,
            "min": [0.0, 0.0, 0.0],
            "max": [1000.0, 1000.0, 0.0]
        }]
    });
    let glb = build_glb(serde_json::to_vec(&gltf).unwrap(), Some(&bin));
    let summary = validate_glb_bytes(&glb, &[]).unwrap();
    assert_eq!(summary.triangles, 1);
    assert_eq!(summary.vertices, 3);
}

#[test]
fn rejects_traversal_missing_model_and_single_file_model() {
    let manifest_traversal =
        format!("{BASE_V3}\n[device_model]\npath = \"assets/../device.glb\"\n");
    let zip = zip_with_entries(&[
        ("manifest.toml", manifest_traversal.as_bytes()),
        ("plugin.luau", SCRIPT.as_bytes()),
    ]);
    assert_eq!(
        parse(PackageFormat::Zip, &zip).unwrap_err(),
        LoadError::InvalidManifest
    );

    let manifest_missing = format!("{BASE_V3}\n[device_model]\npath = \"assets/device.glb\"\n");
    let zip_missing = zip_with_entries(&[
        ("manifest.toml", manifest_missing.as_bytes()),
        ("plugin.luau", SCRIPT.as_bytes()),
    ]);
    assert_eq!(
        parse(PackageFormat::Zip, &zip_missing).unwrap_err(),
        LoadError::MissingResource
    );

    let single = format!("--[[rigpanel\n{manifest_missing}]]\n{SCRIPT}");
    assert_eq!(
        parse(PackageFormat::SingleFile, single.as_bytes()).unwrap_err(),
        LoadError::InvalidResourcePath
    );
}

#[test]
fn rejects_oversize_over_triangles_corrupt_header_and_nan_position() {
    let oversize = vec![0_u8; MAX_MODEL_BYTES + 1];
    assert_eq!(
        validate_glb_bytes(&oversize, &[]),
        Err(ModelError::ModelTooLarge)
    );

    let corrupt = b"NOT_A_GLB_HEADER";
    assert_eq!(
        validate_glb_bytes(corrupt, &[]),
        Err(ModelError::InvalidGlb)
    );

    let mut bad_version = minimal_triangle_glb(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        "Body",
    );
    bad_version[4..8].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(
        validate_glb_bytes(&bad_version, &[]),
        Err(ModelError::InvalidGlb)
    );

    let mut trailing = minimal_triangle_glb(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        "Body",
    );
    trailing.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(
        validate_glb_bytes(&trailing, &[]),
        Err(ModelError::InvalidGlb)
    );

    let nan_glb = minimal_triangle_glb(
        &[[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        "Body",
    );
    assert_eq!(
        validate_glb_bytes(&nan_glb, &[]),
        Err(ModelError::InvalidPosition)
    );

    let inf_glb = minimal_triangle_glb(
        &[[f32::INFINITY, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        "Body",
    );
    assert_eq!(
        validate_glb_bytes(&inf_glb, &[]),
        Err(ModelError::InvalidPosition)
    );

    // Exceed MAX_MODEL_TRIANGLES (80,001 triangles referencing 3 vertices).
    let mut bin = Vec::new();
    for v in [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for axis in v {
            bin.extend_from_slice(&axis.to_le_bytes());
        }
    }
    let pos_len = bin.len();
    let idx_offset = bin.len();
    let tri_count = MAX_MODEL_TRIANGLES + 1;
    for _ in 0..tri_count {
        for idx in [0_u16, 1, 2] {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
    }
    let idx_len = bin.len() - idx_offset;
    let gltf = json!({
        "asset": { "version": "2.0" },
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "mode": 4 }] }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": pos_len },
            { "buffer": 0, "byteOffset": idx_offset, "byteLength": idx_len }
        ],
        "accessors": [
            {
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [1.0, 1.0, 0.0]
            },
            { "bufferView": 1, "componentType": 5123, "count": tri_count * 3, "type": "SCALAR" }
        ]
    });
    let over_tris = build_glb(serde_json::to_vec(&gltf).unwrap(), Some(&bin));
    assert!(over_tris.len() <= MAX_MODEL_BYTES);
    assert_eq!(
        validate_glb_bytes(&over_tris, &[]),
        Err(ModelError::GeometryBudgetExceeded)
    );
}

#[test]
fn rejects_external_uris_draco_and_unknown_extensions() {
    let ext_buffer = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": 16, "uri": "evil.bin" }],
        "meshes": []
    });
    assert_eq!(
        validate_glb_bytes(
            &build_glb(serde_json::to_vec(&ext_buffer).unwrap(), None),
            &[]
        ),
        Err(ModelError::ExternalUri)
    );

    let data_image = json!({
        "asset": { "version": "2.0" },
        "images": [{ "uri": "data:image/png;base64,AAAA" }],
        "meshes": []
    });
    assert_eq!(
        validate_glb_bytes(
            &build_glb(serde_json::to_vec(&data_image).unwrap(), None),
            &[]
        ),
        Err(ModelError::ExternalUri)
    );

    let draco = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_draco_mesh_compression"],
        "extensionsRequired": ["KHR_draco_mesh_compression"],
        "meshes": []
    });
    assert_eq!(
        validate_glb_bytes(&build_glb(serde_json::to_vec(&draco).unwrap(), None), &[]),
        Err(ModelError::DisallowedExtension)
    );

    let unknown_ext = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["VENDOR_custom_ext"],
        "meshes": []
    });
    assert_eq!(
        validate_glb_bytes(
            &build_glb(serde_json::to_vec(&unknown_ext).unwrap(), None),
            &[]
        ),
        Err(ModelError::DisallowedExtension)
    );

    let primitive_draco = json!({
        "asset": { "version": "2.0" },
        "meshes": [{ "primitives": [{
            "attributes": { "POSITION": 0 },
            "extensions": { "KHR_draco_mesh_compression": {} }
        }] }]
    });
    assert_eq!(
        validate_glb_bytes(
            &build_glb(serde_json::to_vec(&primitive_draco).unwrap(), None),
            &[]
        ),
        Err(ModelError::DisallowedExtension)
    );
}

#[test]
fn rejects_missing_hotspot_node_via_preflight() {
    let glb = minimal_triangle_glb(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        Some(&[0, 1, 2]),
        "Body",
    );
    let pkg = model_package(
        r#"[device_model]
path = "assets/device.glb"

[[model_hotspots]]
id = "vol"
label = "音量旋钮"
node = "DoesNotExist"
position = [0.0, 0.0, 0.0]
radius = 0.5
target = "audio.device.volume"
"#,
        "assets/device.glb",
        &glb,
    );
    assert_eq!(
        preflight(&pkg),
        Err(ResourcePreflightError::Model(
            ModelError::MissingHotspotNode
        ))
    );
}

#[test]
fn manifest_rejects_device_model_on_v1_v2_v4_unknown_fields_and_undeclared_targets() {
    let glb = minimal_triangle_glb(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        Some(&[0, 1, 2]),
        "Knob_Volume",
    );
    let check_manifest = |manifest: &str| {
        let zip = zip_with_entries(&[
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", SCRIPT.as_bytes()),
            ("assets/device.glb", &glb),
        ]);
        parse(PackageFormat::Zip, &zip)
    };

    for schema_version in [1, 2] {
        let base = if schema_version == 1 {
            BASE_V3
                .replace("schema_version = 3", "schema_version = 1")
                .replace("version = \"1.0.0\"\n", "")
        } else {
            BASE_V3.replace("schema_version = 3", "schema_version = 2")
        };
        assert_eq!(
            check_manifest(&format!(
                "{base}\n[device_model]\npath = \"assets/device.glb\"\n"
            ))
            .unwrap_err(),
            LoadError::InvalidManifest
        );
        assert_eq!(
            check_manifest(&format!("{base}\nmodel_hotspots = []\n")).unwrap_err(),
            LoadError::InvalidManifest
        );
    }

    assert_eq!(
        check_manifest(&BASE_V3.replace("schema_version = 3", "schema_version = 4")).unwrap_err(),
        LoadError::InvalidManifest
    );

    assert_eq!(
        check_manifest(&format!(
            "{BASE_V3}\n[device_model]\npath = \"assets/device.glb\"\nextra = true\n"
        ))
        .unwrap_err(),
        LoadError::InvalidManifest
    );

    assert_eq!(
        check_manifest(&format!(
            "{BASE_V3}\n[[model_hotspots]]\nid = \"vol\"\nlabel = \"音量\"\nposition = [0.0, 0.0, 0.0]\nradius = 0.5\ntarget = \"audio.device.volume\"\n"
        ))
        .unwrap_err(),
        LoadError::InvalidManifest
    );

    assert_eq!(
        check_manifest(&format!(
            "{BASE_V3}\n[device_model]\npath = \"assets/device.glb\"\n\n[[model_hotspots]]\nid = \"mute\"\nlabel = \"静音\"\nposition = [0.0, 0.0, 0.0]\nradius = 0.5\ntarget = \"audio.device.mute\"\n"
        ))
        .unwrap_err(),
        LoadError::InvalidManifest
    );

    assert_eq!(
        check_manifest(&format!(
            "{BASE_V3}\n[device_model]\npath = \"assets/device.glb\"\n\n[[model_hotspots]]\nid = \"led\"\nlabel = \"灯\"\nposition = [0.0, 0.0, 0.0]\nradius = 0.5\ntarget = \"setting.missing\"\n"
        ))
        .unwrap_err(),
        LoadError::InvalidManifest
    );

    let with_setting = format!(
        r#"{BASE_V3}
[[settings]]
id = "led-mode"
label = "LED 模式"
group = "外观"
type = "bool"
access = "adjust"
readback = "exact"

[device_model]
path = "assets/device.glb"

[[model_hotspots]]
id = "led"
label = "LED"
position = [0.0, 0.0, 0.0]
radius = 0.5
target = "setting.led-mode"
"#
    );
    let pkg = check_manifest(&with_setting).unwrap();
    assert_eq!(preflight(&pkg), Ok(()));
    assert_eq!(pkg.manifest().model_hotspots.len(), 1);
}

#[test]
fn v3_without_device_model_keeps_pinned_pureaural_package_identical() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp"
    ))
    .unwrap();
    let pkg = parse(PackageFormat::Zip, &bytes).unwrap();
    assert!(pkg.device_model_spec().is_none());
    assert!(pkg.device_model_bytes().is_none());
    assert!(pkg.manifest().model_hotspots.is_empty());
    assert_eq!(
        rigpanel_plugin_package::loader::raw_sha256(&bytes),
        "8073075335760a2178bc0ed7ed368c035a5028a5af37d140d46dbab439dcee29"
    );
}
