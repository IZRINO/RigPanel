use rigpanel_plugin_api::{
    ALLOWED_GLTF_EXTENSIONS, CapabilityError, DeviceModelSpec, MAX_CAMERA_PRESETS, MAX_MODEL_BYTES,
    MAX_MODEL_HOTSPOTS, MAX_MODEL_TRIANGLES, MAX_MODEL_VERTICES, ModelCameraPreset, ModelHotspot,
    valid_model_asset_path, valid_model_element_id,
};

fn valid_camera(id: &str) -> ModelCameraPreset {
    ModelCameraPreset {
        id: id.into(),
        label: "默认视角".into(),
        yaw_deg: 35.0,
        pitch_deg: 22.5,
        distance: 3.2,
        target: [0.0, 0.25, 0.0],
        fov_deg: Some(42.0),
    }
}

#[test]
fn model_contract_constants_match_spec() {
    assert_eq!(MAX_MODEL_BYTES, 2 * 1024 * 1024);
    assert_eq!(MAX_MODEL_TRIANGLES, 80_000);
    assert_eq!(MAX_MODEL_VERTICES, 240_000);
    assert_eq!(MAX_MODEL_HOTSPOTS, 32);
    assert_eq!(MAX_CAMERA_PRESETS, 8);
    assert_eq!(
        ALLOWED_GLTF_EXTENSIONS,
        ["KHR_materials_emissive_strength", "KHR_mesh_quantization"]
    );
}

#[test]
fn model_asset_paths_reject_traversal_and_non_glb_extensions() {
    for valid in ["assets/device.glb", "assets/sub/my-model_1.glb"] {
        assert!(valid_model_asset_path(valid), "expected valid: {valid}");
    }
    for invalid in [
        "device.glb",
        "presets/device.glb",
        "assets/device.gltf",
        "assets/device.GLB",
        "assets/../device.glb",
        "assets/sub/../../device.glb",
        "assets/sub\\device.glb",
        "/assets/device.glb",
        "C:/assets/device.glb",
        "assets/.hidden.glb",
        "assets/con.glb",
        "assets/device .glb",
        "assets/dir/",
    ] {
        assert!(
            !valid_model_asset_path(invalid),
            "expected invalid: {invalid}"
        );
    }
}

#[test]
fn model_element_ids_require_bounded_lowercase_ascii() {
    for valid in ["front", "knob_1", "led-ring", "3q_hero"] {
        assert!(valid_model_element_id(valid), "expected valid: {valid}");
    }
    let too_long = "a".repeat(33);
    for invalid in ["", "Front", "knob.1", "-bad", "a b", too_long.as_str()] {
        assert!(
            !valid_model_element_id(invalid),
            "expected invalid: {invalid}"
        );
    }
}

#[test]
fn device_model_spec_and_camera_preset_enforce_bounds_and_uniqueness() {
    let valid = DeviceModelSpec {
        path: "assets/models/device.glb".into(),
        default_camera: Some(valid_camera("hero")),
        presets: vec![valid_camera("front"), valid_camera("rear")],
    };
    assert_eq!(valid.validate(), Ok(()));

    let bad_path = DeviceModelSpec {
        path: "assets/../evil.glb".into(),
        default_camera: None,
        presets: Vec::new(),
    };
    assert_eq!(bad_path.validate(), Err(CapabilityError::InvalidDescriptor));

    let dup_preset = DeviceModelSpec {
        path: "assets/device.glb".into(),
        default_camera: None,
        presets: vec![valid_camera("same"), valid_camera("same")],
    };
    assert_eq!(
        dup_preset.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let too_many = DeviceModelSpec {
        path: "assets/device.glb".into(),
        default_camera: None,
        presets: (0..=MAX_CAMERA_PRESETS)
            .map(|i| valid_camera(&format!("p{i}")))
            .collect(),
    };
    assert_eq!(too_many.validate(), Err(CapabilityError::InvalidDescriptor));

    for mut bad_cam in [
        valid_camera("yaw_nan"),
        valid_camera("pitch_hi"),
        valid_camera("pitch_lo"),
        valid_camera("dist_lo"),
        valid_camera("dist_hi"),
        valid_camera("target_inf"),
        valid_camera("fov_lo"),
        valid_camera("fov_hi"),
    ] {
        match bad_cam.id.as_str() {
            "yaw_nan" => bad_cam.yaw_deg = f32::NAN,
            "pitch_hi" => bad_cam.pitch_deg = 85.1,
            "pitch_lo" => bad_cam.pitch_deg = -85.1,
            "dist_lo" => bad_cam.distance = 0.49,
            "dist_hi" => bad_cam.distance = 20.01,
            "target_inf" => bad_cam.target = [0.0, f32::INFINITY, 0.0],
            "fov_lo" => bad_cam.fov_deg = Some(19.9),
            "fov_hi" => bad_cam.fov_deg = Some(90.1),
            _ => unreachable!(),
        }
        assert_eq!(
            bad_cam.validate(),
            Err(CapabilityError::InvalidDescriptor),
            "expected invalid camera {}",
            bad_cam.id
        );
    }
}

#[test]
fn model_hotspot_validates_label_node_position_and_radius() {
    let valid = ModelHotspot {
        id: "volume-knob".into(),
        label: "音量旋钮".into(),
        node: Some("Knob_Volume".into()),
        position: [0.5, 0.2, 0.0],
        radius: 0.35,
        target: "audio.device.volume".into(),
    };
    assert_eq!(valid.validate(), Ok(()));

    for radius in [0.0, -0.1, 5.01, f32::NAN, f32::INFINITY] {
        let mut h = valid.clone();
        h.radius = radius;
        assert_eq!(h.validate(), Err(CapabilityError::InvalidDescriptor));
    }

    let mut multiline = valid.clone();
    multiline.label = "a\nb".into();
    assert_eq!(
        multiline.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut overlong_label = valid.clone();
    overlong_label.label = "x".repeat(49);
    assert_eq!(
        overlong_label.validate(),
        Err(CapabilityError::InvalidDescriptor)
    );

    let mut bad_pos = valid.clone();
    bad_pos.position = [f32::NAN, 0.0, 0.0];
    assert_eq!(bad_pos.validate(), Err(CapabilityError::InvalidDescriptor));

    let mut bad_node = valid.clone();
    bad_node.node = Some("  padded ".into());
    assert_eq!(bad_node.validate(), Err(CapabilityError::InvalidDescriptor));
}
