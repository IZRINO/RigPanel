use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use glam::Vec3;
use image::{ImageFormat, RgbaImage};
use rigpanel_platform::{DeviceModelSpec, ModelCameraPreset, ModelHotspot};
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET};
use windows::core::HRESULT;

use crate::viewport3d::bridge::{TickMode, ViewportBridge};
use crate::viewport3d::camera::{
    CameraPreset, DEFAULT_DISTANCE, DEFAULT_FOV_DEG, DEFAULT_PITCH_DEG, DEFAULT_YAW_DEG,
    MAX_DISTANCE, MAX_PITCH_DEG, MIN_DISTANCE, MIN_PITCH_DEG, OrbitCamera,
};
use crate::viewport3d::device::{
    AdapterPreference, D3D11Device, DEFAULT_STAGE_HEIGHT, DEFAULT_STAGE_WIDTH, HW_RING_DEPTH,
    MAX_HW_HEIGHT, MAX_HW_WIDTH, MAX_WARP_HEIGHT, MAX_WARP_WIDTH, ViewportError, WARP_RING_DEPTH,
    is_device_lost_hr, recommended_viewport_params,
};
use crate::viewport3d::metrics::{StatSummary, current_private_usage_bytes};
use crate::viewport3d::picking::{HotspotVolume, pick_hotspot, screen_uv_to_ray};
use crate::viewport3d::pipeline::{
    SceneMode, build_beveled_cube, srgb_u8_to_linear, wrap_straight_bgra_render_image,
};
use crate::viewport3d::scene::{
    MAX_MODEL_BYTES, MAX_MODEL_TRIANGLES, MAX_MODEL_VERTICES, SceneError, load_glb_bytes,
};

fn pack_glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json_bytes = json.as_bytes().to_vec();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while !bin_bytes.len().is_multiple_of(4) {
        bin_bytes.push(0);
    }
    let total_len = 12
        + 8
        + json_bytes.len()
        + if bin_bytes.is_empty() {
            0
        } else {
            8 + bin_bytes.len()
        };
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    if !bin_bytes.is_empty() {
        out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(&bin_bytes);
    }
    out
}

fn tiny_png_bytes(rgba: [u8; 4]) -> Vec<u8> {
    let mut img = RgbaImage::new(2, 2);
    for px in img.pixels_mut() {
        *px = image::Rgba(rgba);
    }
    let mut buf = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut buf), ImageFormat::Png)
        .expect("encode png");
    buf
}

fn build_f32_triangle_glb(
    include_normals: bool,
    image_payload: Option<&[u8]>,
    extra_json_ext: Option<&str>,
) -> Vec<u8> {
    let mut bin = Vec::<u8>::new();
    // 3 vertices forming a triangle shifted by (+2, +1, 0) in local node space.
    let positions: [[f32; 3]; 3] = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
    let pos_off = bin.len();
    for p in positions {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let pos_len = bin.len() - pos_off;

    let norm_off = bin.len();
    if include_normals {
        for _ in 0..3 {
            for c in [0.0f32, 0.0, 1.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    let norm_len = bin.len() - norm_off;

    let uv_off = bin.len();
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [0.5, 1.0]] {
        for c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let uv_len = bin.len() - uv_off;

    let idx_off = bin.len();
    for i in [0u16, 1, 2] {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - idx_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let img_info = image_payload.map(|bytes| {
        let off = bin.len();
        bin.extend_from_slice(bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        (off, bytes.len())
    });

    let mut views = vec![
        format!(r#"{{"buffer":0,"byteOffset":{pos_off},"byteLength":{pos_len}}}"#),
        format!(r#"{{"buffer":0,"byteOffset":{uv_off},"byteLength":{uv_len}}}"#),
        format!(r#"{{"buffer":0,"byteOffset":{idx_off},"byteLength":{idx_len}}}"#),
    ];
    let mut accessors = vec![
        r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-1,-1,0],"max":[1,1,0]}"#.to_string(),
        r#"{"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}"#.to_string(),
        r#"{"bufferView":2,"componentType":5123,"count":3,"type":"SCALAR"}"#.to_string(),
    ];
    let mut attrs = r#""POSITION":0,"TEXCOORD_0":1"#.to_string();
    if include_normals {
        let v_idx = views.len();
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{norm_off},"byteLength":{norm_len}}}"#
        ));
        let a_idx = accessors.len();
        accessors.push(format!(
            r#"{{"bufferView":{v_idx},"componentType":5126,"count":3,"type":"VEC3"}}"#
        ));
        attrs.push_str(&format!(r#","NORMAL":{a_idx}"#));
    }

    let mut images_json = String::new();
    let mut textures_json = String::new();
    let mut base_tex_json = String::new();
    if let Some((img_off, img_len)) = img_info {
        let v_idx = views.len();
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{img_off},"byteLength":{img_len}}}"#
        ));
        images_json = format!(r#","images":[{{"bufferView":{v_idx},"mimeType":"image/png"}}]"#);
        textures_json = r#","textures":[{"source":0}]"#.to_string();
        base_tex_json = r#","baseColorTexture":{"index":0}"#.to_string();
    }

    let ext_json = if let Some(ext) = extra_json_ext {
        format!(r#","extensionsUsed":["{ext}"],"extensionsRequired":["{ext}"]"#)
    } else {
        r#","extensionsUsed":["KHR_materials_emissive_strength"]"#.to_string()
    };

    let json = format!(
        r#"{{"asset":{{"version":"2.0"}}{ext_json},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{{"name":"Housing","mesh":0,"translation":[2.0,1.0,0.0]}},{{"name":"Knob_Volume","translation":[2.0,1.0,0.5]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[0.2,0.5,0.9,1.0],"metallicFactor":0.8,"roughnessFactor":0.25{base_tex_json}}},"emissiveFactor":[0.1,0.2,0.3],"extensions":{{"KHR_materials_emissive_strength":{{"emissiveStrength":2.0}}}}}}],"meshes":[{{"primitives":[{{"attributes":{{{attrs}}},"indices":2,"material":0}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{}],"accessors":[{}]{images_json}{textures_json}}}"#,
        bin.len(),
        views.join(","),
        accessors.join(",")
    );
    pack_glb(&json, &bin)
}

fn build_quantized_cube_glb() -> Vec<u8> {
    // 4-vertex front quad using KHR_mesh_quantization:
    // POSITION: I16 normalized ([-16384..16384] -> [-0.5..0.5])
    // NORMAL:   I8 normalized ([0, 0, 127] -> [0, 0, 1])
    // TEXCOORD_0: U16 normalized ([0..65535] -> [0..1])
    let mut bin = Vec::<u8>::new();
    let pos_off = bin.len();
    for p in [
        [-16384i16, -16384, 0],
        [16384, -16384, 0],
        [16384, 16384, 0],
        [-16384, 16384, 0],
    ] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let pos_len = bin.len() - pos_off;

    let norm_off = bin.len();
    for _ in 0..4 {
        bin.extend_from_slice(&[0u8, 0, 127]);
    }
    let norm_len = bin.len() - norm_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let uv_off = bin.len();
    for uv in [[0u16, 65535], [65535, 65535], [65535, 0], [0, 0]] {
        for c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let uv_len = bin.len() - uv_off;

    let idx_off = bin.len();
    for i in [0u16, 1, 2, 0, 2, 3] {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - idx_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":["KHR_mesh_quantization"],"extensionsRequired":["KHR_mesh_quantization"],"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"name":"QuantQuad","mesh":0,"scale":[2.0,2.0,1.0]}}],"materials":[{{"doubleSided":true,"pbrMetallicRoughness":{{"baseColorFactor":[0.7,0.4,0.2,1.0],"metallicFactor":0.3,"roughnessFactor":0.4}}}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":0}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":{pos_off},"byteLength":{pos_len}}},{{"buffer":0,"byteOffset":{norm_off},"byteLength":{norm_len}}},{{"buffer":0,"byteOffset":{uv_off},"byteLength":{uv_len}}},{{"buffer":0,"byteOffset":{idx_off},"byteLength":{idx_len}}}],"accessors":[{{"bufferView":0,"componentType":5122,"normalized":true,"count":4,"type":"VEC3","min":[-16384,-16384,0],"max":[16384,16384,0]}},{{"bufferView":1,"componentType":5120,"normalized":true,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"normalized":true,"count":4,"type":"VEC2"}},{{"bufferView":3,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#,
        bin.len()
    );
    pack_glb(&json, &bin)
}

#[test]
fn device_lost_hr_classification() {
    assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_REMOVED));
    assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_RESET));
    assert!(!is_device_lost_hr(HRESULT(0)));
}

#[test]
fn locked_stage1_empirical_params_clamp_hw_and_warp() {
    assert_eq!(
        recommended_viewport_params(false, DEFAULT_STAGE_WIDTH, DEFAULT_STAGE_HEIGHT),
        (960, 480, HW_RING_DEPTH)
    );
    let (hw_w, hw_h, hw_r) = recommended_viewport_params(false, 2560, 1440);
    assert_eq!((hw_w, hw_h, hw_r), (MAX_HW_WIDTH, MAX_HW_HEIGHT, 3));

    let (sw_w, sw_h, sw_r) = recommended_viewport_params(true, 960, 480);
    assert!(sw_w <= MAX_WARP_WIDTH && sw_h <= MAX_WARP_HEIGHT);
    assert_eq!((sw_w, sw_h, sw_r), (640, 320, WARP_RING_DEPTH));

    let (sw2_w, sw2_h, sw2_r) = recommended_viewport_params(true, 1920, 1080);
    assert_eq!((sw2_w, sw2_h, sw2_r), (MAX_WARP_WIDTH, MAX_WARP_HEIGHT, 2));

    let mut bridge = ViewportBridge::new_capped(
        AdapterPreference::Warp,
        DEFAULT_STAGE_WIDTH,
        DEFAULT_STAGE_HEIGHT,
    );
    bridge.ensure_gpu().expect("ensure capped warp");
    assert_eq!(bridge.active_dimensions(), (640, 320));
    assert_eq!(bridge.active_ring_depth(), 2);
}

#[test]
fn stat_summary_percentiles() {
    let samples = [10.0, 2.0, 5.0, 1.0, 8.0, 3.0, 9.0, 4.0, 7.0, 6.0];
    let s = StatSummary::from_samples(&samples);
    assert!((s.p50 - 6.0).abs() < 1e-6);
    assert!((s.p95 - 10.0).abs() < 1e-6);
    assert!((s.max - 10.0).abs() < 1e-6);
}

#[test]
fn orbit_camera_clamps_wraps_and_converges_to_idle() {
    let mut cam = OrbitCamera::default();
    assert!(!cam.is_dirty());

    cam.orbit_by(0.0, 5.0);
    cam.snap();
    assert!((cam.pitch_rad().to_degrees() - MAX_PITCH_DEG).abs() < 1e-3);

    cam.orbit_by(0.0, -10.0);
    cam.snap();
    assert!((cam.pitch_rad().to_degrees() - MIN_PITCH_DEG).abs() < 1e-3);

    cam.zoom_scale(0.001);
    cam.snap();
    assert!((cam.distance() - MIN_DISTANCE).abs() < 1e-4);

    cam.zoom_scale(1000.0);
    cam.snap();
    assert!((cam.distance() - MAX_DISTANCE).abs() < 1e-4);

    // Shortest-arc yaw wraparound from +179 deg to -179 deg moves +2 deg, not -358 deg.
    cam.apply_preset(&CameraPreset::from_degrees(
        "a", "A", 179.0, 0.0, 3.0, [0.0; 3], 38.0,
    ));
    cam.snap();
    cam.apply_preset(&CameraPreset::from_degrees(
        "b", "B", -179.0, 0.0, 3.0, [0.0; 3], 38.0,
    ));
    assert!(cam.is_dirty());
    assert!(cam.step(0.05));
    assert!(
        cam.yaw_rad().abs() > 3.0,
        "must take short arc across ±180°, got {}",
        cam.yaw_rad()
    );

    // Damping converges cleanly and clears dirty flag.
    for _ in 0..240 {
        if !cam.step(1.0 / 60.0) {
            break;
        }
    }
    assert!(!cam.is_dirty());

    // Custom spec default camera and preset override.
    let spec = DeviceModelSpec {
        path: "assets/device.glb".into(),
        default_camera: Some(ModelCameraPreset {
            id: "hero".into(),
            label: "默认视角".into(),
            yaw_deg: 45.0,
            pitch_deg: 15.0,
            distance: 4.0,
            target: [0.0, 0.1, 0.0],
            fov_deg: Some(35.0),
        }),
        presets: vec![ModelCameraPreset {
            id: "front".into(),
            label: "定制正视".into(),
            yaw_deg: 5.0,
            pitch_deg: 2.0,
            distance: 2.5,
            target: [0.0; 3],
            fov_deg: None,
        }],
    };
    let presets = CameraPreset::list_for_spec(Some(&spec));
    assert_eq!(presets[0].label, "定制正视");
    let mut spec_cam = OrbitCamera::from_model_spec(Some(&spec));
    assert!((spec_cam.distance() - 4.0).abs() < 1e-4);
    assert!(spec_cam.apply_named_preset("side", &presets));
    spec_cam.snap();
    assert!((spec_cam.yaw_rad().to_degrees() - 90.0).abs() < 1e-3);
    assert!(spec_cam.apply_named_preset("reset", &presets));
    spec_cam.snap();
    assert!((spec_cam.yaw_rad().to_degrees() - 45.0).abs() < 1e-3);
}

#[test]
fn preset_ids_handle_reset_collision_and_duplicate_plugin_ids() {
    let spec = DeviceModelSpec {
        path: "assets/device.glb".into(),
        default_camera: Some(ModelCameraPreset {
            id: "hero".into(),
            label: "默认视角".into(),
            yaw_deg: 25.0,
            pitch_deg: 12.0,
            distance: 3.5,
            target: [0.0; 3],
            fov_deg: Some(36.0),
        }),
        presets: vec![
            ModelCameraPreset {
                id: "reset".into(),
                label: "插件同名重置".into(),
                yaw_deg: -60.0,
                pitch_deg: 5.0,
                distance: 2.2,
                target: [0.0; 3],
                fov_deg: None,
            },
            ModelCameraPreset {
                id: "macro".into(),
                label: "特写一".into(),
                yaw_deg: 10.0,
                pitch_deg: 0.0,
                distance: 1.5,
                target: [0.0; 3],
                fov_deg: None,
            },
            ModelCameraPreset {
                id: "macro".into(),
                label: "特写二".into(),
                yaw_deg: -35.0,
                pitch_deg: 18.0,
                distance: 1.8,
                target: [0.0; 3],
                fov_deg: None,
            },
        ],
    };

    let presets = CameraPreset::list_for_spec(Some(&spec));
    assert_eq!(presets.len(), 6);
    assert_eq!(presets[4].id, "reset");
    assert_eq!(presets[4].label, "插件同名重置");
    assert_eq!(presets[5].id, "macro");
    assert_eq!(presets[5].label, "特写二");
    let unique_ids: std::collections::HashSet<&str> =
        presets.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(unique_ids.len(), presets.len());

    let mut cam = OrbitCamera::from_model_spec(Some(&spec));
    // Direct button click applies the plugin preset even when its id is "reset".
    cam.apply_preset(&presets[4]);
    cam.snap();
    assert!((cam.yaw_rad().to_degrees() + 60.0).abs() < 1e-3);

    // Named "reset" always restores default_camera instead of the colliding plugin preset.
    assert!(cam.apply_named_preset("reset", &presets));
    cam.snap();
    assert!((cam.yaw_rad().to_degrees() - 25.0).abs() < 1e-3);

    // Duplicate plugin id resolves to the winning (last) entry.
    assert!(cam.apply_named_preset("macro", &presets));
    cam.snap();
    assert!((cam.yaw_rad().to_degrees() + 35.0).abs() < 1e-3);
}

#[test]
fn raycast_hotspot_picking_handles_hit_miss_occlusion_and_behind() {
    let cam = OrbitCamera::from_preset(CameraPreset::from_degrees(
        "front", "Front", 0.0, 0.0, 4.0, [0.0; 3], 40.0,
    ));
    let hotspots = vec![
        HotspotVolume {
            position: Vec3::new(0.0, 0.0, -0.5),
            radius: 0.25,
        },
        HotspotVolume {
            position: Vec3::new(0.0, 0.0, 0.5),
            radius: 0.20,
        },
        HotspotVolume {
            position: Vec3::new(0.0, 0.0, 8.0), // Behind camera at z=4.0
            radius: 0.30,
        },
    ];

    // Center ray hits nearest front sphere (index 1 at z=0.5), not occluded sphere (index 0 at z=-0.5).
    let center = screen_uv_to_ray([0.5, 0.5], &cam, 2.0);
    assert_eq!(pick_hotspot(&center, &hotspots), Some(1));

    // Corner ray misses all spheres.
    let corner = screen_uv_to_ray([0.02, 0.02], &cam, 2.0);
    assert_eq!(pick_hotspot(&corner, &hotspots), None);

    // Sphere strictly behind camera is ignored even if aligned with center.
    let behind_only = [hotspots[2]];
    assert_eq!(pick_hotspot(&center, &behind_only), None);

    // Tangential boundary edge within radius still hits; far outside misses.
    let edge_hit = crate::viewport3d::Ray {
        origin: Vec3::new(0.19, 0.0, 4.0),
        direction: Vec3::NEG_Z,
    };
    assert_eq!(pick_hotspot(&edge_hit, &hotspots[1..2]), Some(0));
    let edge_miss = crate::viewport3d::Ray {
        origin: Vec3::new(0.21, 0.0, 4.0),
        direction: Vec3::NEG_Z,
    };
    assert_eq!(pick_hotspot(&edge_miss, &hotspots[1..2]), None);
}

#[test]
fn scene_loader_parses_f32_emissive_texture_hotspots_and_computes_normals() {
    let png = tiny_png_bytes([64, 180, 240, 255]);
    let glb = build_f32_triangle_glb(false, Some(&png), None);
    let hotspots = vec![
        ModelHotspot {
            id: "knob".into(),
            label: "音量旋钮".into(),
            node: Some("Knob_Volume".into()),
            position: [0.0, 0.0, 0.0],
            radius: 0.25,
            target: "audio.device.volume".into(),
        },
        ModelHotspot {
            id: "eq".into(),
            label: "均衡器".into(),
            node: None,
            position: [2.0, 1.0, 0.0],
            radius: 0.2,
            target: "audio.eq.peq".into(),
        },
    ];

    let scene = load_glb_bytes(&glb, &hotspots).expect("load f32 glb");
    assert_eq!(scene.triangle_count, 1);
    assert_eq!(scene.vertex_count, 3);
    assert_eq!(scene.hotspots.len(), 2);
    // Triangle centered at (2, 1, 0) normalizes to origin.
    assert!((scene.bounds_center - Vec3::new(2.0, 1.0, 0.0)).length() < 1e-4);
    assert!(scene.hotspots[0].position.z > 0.2);
    assert!(scene.hotspots[1].position.length() < 1e-4);

    // Emissive strength multiplier applied (0.1*2, 0.2*2, 0.3*2).
    let mat = &scene.materials[1];
    assert!((mat.emissive_factor[0] - 0.2).abs() < 1e-4);
    assert!((mat.emissive_factor[2] - 0.6).abs() < 1e-4);
    assert!(mat.base_color_texture.is_some());

    // Missing normals computed cleanly as unit vectors.
    for v in &scene.primitives[0].vertices {
        let n = Vec3::from_array(v.normal);
        assert!((n.length() - 1.0).abs() < 1e-4);
    }

    // Corrupt embedded texture falls back cleanly to base_color_factor without failing.
    let corrupt_tex_glb = build_f32_triangle_glb(true, Some(b"not-a-valid-png"), None);
    let fallback_scene = load_glb_bytes(&corrupt_tex_glb, &[]).expect("corrupt texture fallback");
    assert!(fallback_scene.materials[1].base_color_texture.is_none());
}

#[test]
fn scene_loader_supports_khr_mesh_quantization_and_rejects_bad_inputs() {
    let glb = build_quantized_cube_glb();
    let scene = load_glb_bytes(&glb, &[]).expect("load quantized glb");
    assert_eq!(scene.triangle_count, 2);
    assert_eq!(scene.vertex_count, 4);
    for v in &scene.primitives[0].vertices {
        assert!(Vec3::from_array(v.pos).length() <= 1.01);
        assert!((Vec3::from_array(v.normal) - Vec3::Z).length() < 0.05);
    }

    assert!(matches!(
        load_glb_bytes(b"bad", &[]),
        Err(SceneError::InvalidGlb(_))
    ));
    let big = vec![0u8; MAX_MODEL_BYTES + 1];
    assert!(matches!(
        load_glb_bytes(&big, &[]),
        Err(SceneError::TooLarge)
    ));

    let draco = build_f32_triangle_glb(true, None, Some("KHR_draco_mesh_compression"));
    assert!(matches!(
        load_glb_bytes(&draco, &[]),
        Err(SceneError::DisallowedExtension)
    ));

    let missing_node = vec![ModelHotspot {
        id: "missing".into(),
        label: "缺失".into(),
        node: Some("NoSuchNode".into()),
        position: [0.0; 3],
        radius: 0.2,
        target: "audio.device.volume".into(),
    }];
    assert!(matches!(
        load_glb_bytes(&glb, &missing_node),
        Err(SceneError::MissingHotspotNode(_))
    ));
}

#[test]
fn warp_renders_loaded_glb_with_texture_and_hotspot_highlight() {
    let png = tiny_png_bytes([220, 120, 48, 255]);
    let glb = build_f32_triangle_glb(true, Some(&png), None);
    let hotspots = vec![ModelHotspot {
        id: "knob".into(),
        label: "音量".into(),
        node: Some("Knob_Volume".into()),
        position: [0.0, 0.0, 0.0],
        radius: 0.25,
        target: "audio.device.volume".into(),
    }];
    let scene = Arc::new(load_glb_bytes(&glb, &hotspots).expect("scene"));
    let cam = OrbitCamera::from_preset(CameraPreset::front());

    let mut bridge = ViewportBridge::new_capped(AdapterPreference::Warp, 320, 180);
    bridge.set_scene(Some(scene)).expect("attach scene");
    bridge
        .tick(
            SceneMode::LoadedModel {
                camera: cam.pose(),
                highlighted_hotspot: None,
                accent_rgb: [0.95, 0.17, 0.04],
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render model");
    let frame_normal = bridge
        .current_frame()
        .expect("normal frame")
        .as_bytes(0)
        .expect("bytes")
        .to_vec();

    let opaque = frame_normal
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] == 255)
        .count();
    let transparent = frame_normal
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] == 0)
        .count();
    assert!(opaque > 500, "expected rendered model pixels, got {opaque}");
    assert!(transparent > 1000, "expected transparent background");

    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::LoadedModel {
                camera: cam.pose(),
                highlighted_hotspot: Some(0),
                accent_rgb: [0.95, 0.17, 0.04],
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render highlighted model");
    let frame_highlight = bridge
        .current_frame()
        .expect("highlight frame")
        .as_bytes(0)
        .expect("bytes");
    assert_ne!(
        frame_normal.as_slice(),
        frame_highlight,
        "hotspot highlight must visually change rendered frame"
    );
}

#[test]
fn beveled_cube_has_outward_cw_winding() {
    let (verts, indices) = build_beveled_cube(0.14);
    assert!(indices.len() >= 12 * 3 && indices.len() % 3 == 0);
    for &[i0, i1, i2] in indices.as_chunks::<3>().0 {
        let a = verts[i0 as usize];
        let b = verts[i1 as usize];
        let c = verts[i2 as usize];
        let e1 = [
            b.pos[0] - a.pos[0],
            b.pos[1] - a.pos[1],
            b.pos[2] - a.pos[2],
        ];
        let e2 = [
            c.pos[0] - a.pos[0],
            c.pos[1] - a.pos[1],
            c.pos[2] - a.pos[2],
        ];
        let cross = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let dot = cross[0] * a.normal[0] + cross[1] * a.normal[1] + cross[2] * a.normal[2];
        assert!(dot > 0.0, "inverted triangle winding: dot={dot}");
    }
}

#[test]
fn pipeline_rejects_zero_dimensions_and_ring_depth() {
    let dev = D3D11Device::create(AdapterPreference::Warp).expect("WARP device");
    let err = crate::viewport3d::ViewportPipeline::new(&dev, 0, 64, 2);
    assert!(matches!(err, Err(ViewportError::InvalidConfig(_))));
    let err = crate::viewport3d::ViewportPipeline::new(&dev, 64, 64, 0);
    assert!(matches!(err, Err(ViewportError::InvalidConfig(_))));
}

#[test]
fn warp_straight_alpha_anti_halo_and_bgra_channel_order() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 256, 256, 2);
    bridge.mark_dirty();

    let l240 = srgb_u8_to_linear(240);
    bridge
        .tick(
            SceneMode::SolidQuad {
                linear_rgb: [l240, l240, l240],
                angle_rad: 0.47,
                scale: 0.62,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render bright slanted quad");
    assert_eq!(bridge.sample_count(), Some(4));

    let img = bridge.current_frame().expect("frame present");
    let bytes = img.as_bytes(0).expect("frame bytes");
    assert_eq!(bytes.len(), 256 * 256 * 4);

    let mut edge_count = 0usize;
    let mut transparent_count = 0usize;
    let mut opaque_count = 0usize;
    for &[b, g, r, a] in bytes.as_chunks::<4>().0 {
        if a == 0 {
            transparent_count += 1;
            assert_eq!(
                (b, g, r),
                (0, 0, 0),
                "transparent pixel must be zero RGB, got ({b}, {g}, {r}, {a})"
            );
        } else if (16..=240).contains(&a) {
            edge_count += 1;
            assert!(
                b >= 200 && g >= 200 && r >= 200,
                "premultiplied halo detected at alpha={a}: B={b} G={g} R={r}"
            );
        } else if a == 255 {
            opaque_count += 1;
        }
    }
    assert!(
        edge_count > 10,
        "expected MSAA edge pixels, got {edge_count}"
    );
    assert!(transparent_count > 1000, "expected transparent background");
    assert!(opaque_count > 1000, "expected opaque quad interior");

    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::SolidQuad {
                linear_rgb: [
                    srgb_u8_to_linear(240),
                    srgb_u8_to_linear(32),
                    srgb_u8_to_linear(16),
                ],
                angle_rad: 0.0,
                scale: 0.7,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render asymmetric quad");

    let img = bridge.current_frame().expect("asymmetric frame");
    let bytes = img.as_bytes(0).expect("asymmetric bytes");
    let center = (128 * 256 + 128) * 4;
    let [b, g, r, a] = [
        bytes[center],
        bytes[center + 1],
        bytes[center + 2],
        bytes[center + 3],
    ];
    assert_eq!(a, 255);
    assert!(b.abs_diff(16) <= 2, "expected B~16, got {b}");
    assert!(g.abs_diff(32) <= 2, "expected G~32, got {g}");
    assert!(r.abs_diff(240) <= 2, "expected R~240, got {r}");
}

#[test]
fn wrap_straight_bgra_preserves_byte_order_verbatim() {
    let raw = vec![16u8, 32, 240, 128];
    let img = wrap_straight_bgra_render_image(1, 1, raw.clone()).expect("wrap");
    assert_eq!(img.as_bytes(0), Some(raw.as_slice()));
}

#[test]
fn idle_bridge_is_lazy_and_submits_zero_frames() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 128, 128, 2);
    assert!(!bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 0);

    for _ in 0..5 {
        let res = bridge
            .tick(
                SceneMode::Showcase {
                    yaw_rad: 0.3,
                    pitch_rad: 0.2,
                },
                TickMode::Pipelined,
                |_| {},
            )
            .expect("idle tick");
        assert!(res.is_none());
    }
    assert!(!bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 0);

    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.3,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("dirty tick");
    assert!(bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 1);
    assert!(bridge.current_frame().is_some());

    for _ in 0..5 {
        let res = bridge
            .tick(
                SceneMode::Showcase {
                    yaw_rad: 1.0,
                    pitch_rad: 0.5,
                },
                TickMode::Pipelined,
                |_| {},
            )
            .expect("post-render idle tick");
        assert!(res.is_none());
    }
    assert_eq!(bridge.frames_rendered(), 1);
}

#[test]
fn warp_showcase_renders_object_and_translucent_shadow() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 320, 180, 2);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.55,
                pitch_rad: 0.35,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("showcase render");

    let bytes = bridge
        .current_frame()
        .expect("frame")
        .as_bytes(0)
        .expect("bytes");
    let mut opaque = 0usize;
    let mut translucent = 0usize;
    for px in bytes.as_chunks::<4>().0 {
        match px[3] {
            255 => opaque += 1,
            1..=254 => translucent += 1,
            0 => {}
        }
    }
    assert!(opaque > 500, "expected lit cube pixels, got {opaque}");
    assert!(
        translucent > 200,
        "expected soft contact shadow/AA pixels, got {translucent}"
    );
}

#[test]
fn warp_device_reset_clears_stale_runtime_and_50_cycle_memory_stability() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut produced = 0usize;

    let mut priv_cycle5 = 0usize;
    let mut priv_cycle50 = 0usize;

    for cycle in 1..=50 {
        let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 320, 180, 2);
        let mut last_id = None;
        for f in 0..5 {
            bridge.mark_dirty();
            let d = dropped.clone();
            bridge
                .tick(
                    SceneMode::Showcase {
                        yaw_rad: (cycle as f32 * 0.2) + (f as f32 * 0.15),
                        pitch_rad: 0.3,
                    },
                    TickMode::Synchronous,
                    move |_| {
                        d.fetch_add(1, Ordering::Relaxed);
                    },
                )
                .expect("cycle frame");
            let id = bridge.current_frame().expect("frame").id;
            if last_id != Some(id) {
                produced += 1;
                last_id = Some(id);
            }
        }
        let d = dropped.clone();
        bridge.release_gpu_resources(move |_| {
            d.fetch_add(1, Ordering::Relaxed);
        });
        assert!(!bridge.is_gpu_active());
        assert!(bridge.current_frame().is_none());

        if cycle == 5 {
            priv_cycle5 = current_private_usage_bytes().expect("priv cycle 5");
        } else if cycle == 50 {
            priv_cycle50 = current_private_usage_bytes().expect("priv cycle 50");
        }
    }

    assert_eq!(
        dropped.load(Ordering::Relaxed),
        produced,
        "every replaced/released RenderImage must invoke on_drop"
    );
    let delta_bytes = priv_cycle50 as i64 - priv_cycle5 as i64;
    eprintln!(
        "WARP 50x lifecycle: produced={produced} dropped={} priv_c5={}KiB priv_c50={}KiB delta={:+.1}KiB",
        dropped.load(Ordering::Relaxed),
        priv_cycle5 / 1024,
        priv_cycle50 / 1024,
        delta_bytes as f64 / 1024.0
    );

    // Exercise explicit reset_device rebuild path once.
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 128, 128, 1);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.2,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("before reset");
    let reset_drops = Arc::new(AtomicUsize::new(0));
    let rd = reset_drops.clone();
    bridge
        .reset_device(move |_| {
            rd.fetch_add(1, Ordering::Relaxed);
        })
        .expect("reset_device");
    assert_eq!(reset_drops.load(Ordering::Relaxed), 1);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.4,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("after reset");
    assert!(bridge.current_frame().is_some());

    // Failed rebuild after reset_device must not retain a stale active runtime.
    let mut bad_bridge = ViewportBridge::new(AdapterPreference::Warp, 0, 128, 1);
    assert!(bad_bridge.reset_device(|_| {}).is_err());
    assert!(!bad_bridge.is_gpu_active());
    assert!(bad_bridge.current_frame().is_none());
}

#[test]
fn scene_loader_rejects_dag_shared_child_expansion() {
    // 64-layer binary DAG (< 16 KiB): without visited-node rejection, traversal hits 2^64 visits.
    let mut nodes = Vec::with_capacity(65);
    for i in 0..64 {
        let next = i + 1;
        nodes.push(format!(r#"{{"children":[{next},{next}]}}"#));
    }
    let mut bin = Vec::<u8>::new();
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    nodes.push(r#"{"mesh":0}"#.to_string());
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}]}}"#,
        nodes.join(","),
        bin.len(),
        bin.len()
    );
    let glb = pack_glb(&json, &bin);
    assert!(glb.len() < 16 * 1024);
    assert!(matches!(
        load_glb_bytes(&glb, &[]),
        Err(SceneError::InvalidGlb(_))
    ));
}

#[test]
fn scene_loader_rejects_nested_extensions_and_extension_uris() {
    let mut bin = Vec::<u8>::new();
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let base_tail = format!(
        r#""meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}]"#,
        bin.len(),
        bin.len()
    );

    // Undeclared extension nested under materials.
    let mat_ext = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"materials":[{{"extensions":{{"VENDOR_evil_ext":{{}}}}}}],{base_tail}}}"#
    );
    assert!(matches!(
        load_glb_bytes(&pack_glb(&mat_ext, &bin), &[]),
        Err(SceneError::DisallowedExtension)
    ));

    // Undeclared extension nested under nodes.
    let node_ext = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0,"extensions":{{"VENDOR_node_ext":{{}}}}}}],"materials":[{{}}],{base_tail}}}"#
    );
    assert!(matches!(
        load_glb_bytes(&pack_glb(&node_ext, &bin), &[]),
        Err(SceneError::DisallowedExtension)
    ));

    // Nested URI smuggled inside an allowed extension object.
    let ext_uri = format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":["KHR_materials_emissive_strength"],"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"materials":[{{"extensions":{{"KHR_materials_emissive_strength":{{"emissiveStrength":1.0,"nested":{{"uri":"https://example.invalid/leak.png"}}}}}}}}],{base_tail}}}"#
    );
    assert!(matches!(
        load_glb_bytes(&pack_glb(&ext_uri, &bin), &[]),
        Err(SceneError::ExternalUri)
    ));

    // Nested URI inside buffers entry.
    let buf_nested_uri = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"materials":[{}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],"buffers":[{"byteLength":36,"nested":{"uri":"data:application/octet-stream;base64,AAAA"}}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}]}"#;
    assert!(matches!(
        load_glb_bytes(&pack_glb(buf_nested_uri, &bin), &[]),
        Err(SceneError::ExternalUri)
    ));
}

#[test]
fn scene_loader_rejects_oversized_geometry_before_budget_allocation() {
    // 1. Oversized triangle strip using compact U8 indices (80,003 bytes -> 80,001 tris > 80k).
    let strip_count = MAX_MODEL_TRIANGLES + 3;
    let mut bin = Vec::<u8>::with_capacity(36 + strip_count + 4);
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let idx_off = bin.len();
    for i in 0..strip_count {
        bin.push((i % 3) as u8);
    }
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1,"mode":5}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}},{{"buffer":0,"byteOffset":{idx_off},"byteLength":{strip_count}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},{{"bufferView":1,"componentType":5121,"count":{strip_count},"type":"SCALAR"}}]}}"#,
        bin.len()
    );
    let strip_glb = pack_glb(&json, &bin);
    assert!(strip_glb.len() < MAX_MODEL_BYTES);
    assert!(matches!(
        load_glb_bytes(&strip_glb, &[]),
        Err(SceneError::GeometryBudgetExceeded)
    ));

    // 2. Oversized vertex count using compact I8 VEC3 positions (240,001 * 3 = 720,003 bytes).
    let vert_count = MAX_MODEL_VERTICES + 1;
    let pos_len = vert_count * 3;
    let mut vbin = vec![0u8; pos_len];
    vbin[3] = 10;
    vbin[7] = 10;
    let vjson = format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":["KHR_mesh_quantization"],"extensionsRequired":["KHR_mesh_quantization"],"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],"buffers":[{{"byteLength":{pos_len}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{pos_len}}}],"accessors":[{{"bufferView":0,"componentType":5120,"normalized":true,"count":{vert_count},"type":"VEC3","min":[0,0,0],"max":[10,10,0]}}]}}"#
    );
    let vert_glb = pack_glb(&vjson, &vbin);
    assert!(vert_glb.len() < MAX_MODEL_BYTES);
    assert!(matches!(
        load_glb_bytes(&vert_glb, &[]),
        Err(SceneError::GeometryBudgetExceeded)
    ));
}

#[test]
fn camera_and_picking_handle_non_finite_inputs_without_latching_dirty() {
    let preset = CameraPreset::from_degrees(
        "bad",
        "Bad",
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        [f32::NAN, 0.0, f32::INFINITY],
        f32::NAN,
    );
    assert!((preset.yaw_rad - DEFAULT_YAW_DEG.to_radians()).abs() < 1e-4);
    assert!((preset.pitch_rad - DEFAULT_PITCH_DEG.to_radians()).abs() < 1e-4);
    assert!((preset.distance - DEFAULT_DISTANCE).abs() < 1e-4);
    assert_eq!(preset.target, Vec3::ZERO);
    assert!((preset.fov_y_rad - DEFAULT_FOV_DEG.to_radians()).abs() < 1e-4);

    // Bypass from_degrees to exercise apply_preset directly with NaN/Inf fields.
    let raw_bad = CameraPreset {
        id: "raw".into(),
        label: "Raw".into(),
        yaw_rad: f32::INFINITY,
        pitch_rad: f32::NAN,
        distance: f32::NAN,
        target: Vec3::new(f32::NEG_INFINITY, f32::NAN, 0.0),
        fov_y_rad: f32::INFINITY,
    };
    let mut cam = OrbitCamera::from_preset(raw_bad.clone());
    assert!(cam.yaw_rad().is_finite() && cam.pitch_rad().is_finite());
    assert!(cam.distance().is_finite() && cam.target().is_finite());
    assert!(cam.fov_y_rad().is_finite());

    cam.apply_preset(&raw_bad);
    cam.orbit_by(f32::NAN, 0.1);
    cam.orbit_by(0.1, f32::INFINITY);
    cam.orbit_by(f32::MAX, 0.0);
    cam.zoom_wheel(f32::NAN);
    cam.zoom_wheel(f32::INFINITY);
    cam.zoom_scale(f32::NAN);
    cam.zoom_scale(f32::INFINITY);
    cam.zoom_scale(-2.0);
    let _ = cam.step(f32::NAN);
    for _ in 0..240 {
        if !cam.step(1.0 / 60.0) {
            break;
        }
    }
    assert!(!cam.is_dirty(), "camera must converge and clear dirty");
    assert!(cam.yaw_rad().is_finite() && cam.pitch_rad().is_finite());
    assert!(cam.distance().is_finite() && cam.target().is_finite());
    assert!(cam.fov_y_rad().is_finite());

    let nan_ray = crate::viewport3d::Ray {
        origin: Vec3::ZERO,
        direction: Vec3::splat(f32::NAN),
    };
    assert_eq!(
        pick_hotspot(
            &nan_ray,
            &[HotspotVolume {
                position: Vec3::ZERO,
                radius: 1.0,
            }],
        ),
        None
    );
}
