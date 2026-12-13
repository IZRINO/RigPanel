use super::*;

#[test]
fn an_invalidated_binding_is_unusable_in_all_its_clones() {
    let binding = SessionBinding {
        plugin_id: "nicehck.pureaural".to_owned(),
        content_sha256: Some("0".repeat(64)),
        target: [1; 8],
        contexts: Vec::new(),
        direct: None,
        active: Arc::new(AtomicBool::new(true)),
    };
    let clone = binding.clone();
    assert!(binding.check_active().is_ok());
    binding.invalidate();
    assert_eq!(clone.check_active(), Err(CapabilityError::TargetInvalid));
    assert_eq!(
        binding.trust_path(CapabilityId::AudioPeq),
        TrustPath::DirectHid
    );
}

#[test]
fn external_legacy_worker_and_control_apis_reject_without_opening_devices() {
    use crate::tests::{EXTERNAL_ID, EXTERNAL_SOURCE};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let plugins = temp.path().join("plugins");
    fs::create_dir_all(&plugins).unwrap();
    fs::create_dir_all(&root).unwrap();
    let path = plugins.join("demo.rgp.luau");
    fs::write(&path, EXTERNAL_SOURCE).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(EXTERNAL_ID).unwrap();
    let hash = package.content_sha256().to_owned();
    let target = host::ExternalTarget::new(EXTERNAL_ID, &hash).unwrap();

    for scope in ["inspect", "read", "adjust", "onboard", "control"] {
        fs::write(
            root.join(format!("{EXTERNAL_ID}.external.{scope}.grant")),
            format!("RigPanel-Luau-Grant-1\n{EXTERNAL_ID}\n7\n{hash}\n{scope}\n"),
        )
        .unwrap();
    }

    let unbacked_binding = SessionBinding {
        plugin_id: EXTERNAL_ID.into(),
        content_sha256: Some(hash.clone()),
        target: [u64::MAX; 8],
        contexts: Vec::new(),
        direct: None,
        active: Arc::new(AtomicBool::new(true)),
    };
    assert_eq!(
        apply_setting_in(
            &root,
            &plugins,
            &unbacked_binding,
            Setting::DeviceVolume(100),
            Setting::DeviceVolume(50),
        ),
        Err(CapabilityError::PermissionDenied)
    );

    let bundled_binding = SessionBinding {
        plugin_id: "nicehck.pureaural".into(),
        content_sha256: None,
        target: [1; 8],
        contexts: Vec::new(),
        direct: None,
        active: Arc::new(AtomicBool::new(true)),
    };
    assert_eq!(
        apply_setting(
            &bundled_binding,
            Setting::DeviceVolume(100),
            Setting::DeviceVolume(50)
        ),
        Err(CapabilityError::UnsupportedOperation)
    );

    for legacy_body in [
        r#""bind""#.to_owned(),
        r#""read_all""#.to_owned(),
        serde_json::to_string(&serde_json::json!({
            "commit": {
                "target": [1, 1, 1, 1, 1, 1, 1, 1],
                "before": {"device_volume": 100},
                "desired": {"device_volume": 50},
                "context": null,
            }
        }))
        .unwrap(),
    ] {
        let response = worker_external(&root, &plugins, target, &legacy_body).unwrap();
        assert_eq!(
            serde_json::from_str::<Result<(), CapabilityError>>(&response).unwrap(),
            Err(CapabilityError::UnsupportedOperation)
        );
    }

    fs::write(
        &path,
        EXTERNAL_SOURCE.replacen("schema_version = 1", "schema_version = 2", 1),
    )
    .unwrap();
    let changed = Registry::scan(&plugins);
    assert!(matches!(
        control_entry(&root, &changed, EXTERNAL_ID, Some(&hash)),
        Err(CapabilityError::PermissionDenied)
    ));
}

#[test]
fn pureaural_usb_id_retains_legacy_physical_model_lock_name_and_peq_encoding_check() {
    assert_eq!(
        model_lock_name(rigpanel_devices::UsbId {
            vid: 0x3302,
            pid: 0x4322,
        }),
        Some("nicehck.pureaural")
    );
    assert_eq!(
        model_lock_name(rigpanel_devices::UsbId {
            vid: 0x054c,
            pid: 0x0fc0,
        }),
        None
    );

    let safe = EqBand {
        frequency_hz: 1000,
        gain_cdb: 100,
        q_centi: 100,
    };
    assert_eq!(check_eq_band_encoding(96_000, &safe), Ok(()));

    let unsafe_band = EqBand {
        frequency_hz: 6336,
        gain_cdb: 1200,
        q_centi: 20,
    };
    assert!(matches!(
        check_eq_band_encoding(96_000, &unsafe_band),
        Err(CapabilityError::UnsafeWrite | CapabilityError::ConstraintViolation)
    ));
}
