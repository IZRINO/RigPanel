use super::{ResourceError, json, preset_package, test_curve};
use serde_json::Value;

fn valid_library() -> Value {
    let mut curve = test_curve();
    for band in &mut curve.bands {
        band.frequency_hz = 11999;
    }
    json!({
        "version": 2,
        "sample_rate_hz": 24000,
        "groups": [{"id": "game"}, {"id": "reference", "label": "参考"}],
        "presets": [
            {"name": "游戏示例", "description": "", "group": "game", "curve": curve},
            {"name": "参考示例", "group": "reference", "curve": curve},
        ],
    })
}

fn assert_valid(library: &Value) {
    let rate = library["sample_rate_hz"].as_u64().unwrap() as u32;
    preset_package(library.to_string().as_bytes(), rate, true)
        .eq_presets()
        .expect("valid grouped preset library");
}

fn assert_rejected(library: &Value, case: &str) {
    assert!(
        preset_package(library.to_string().as_bytes(), 24000, true)
            .eq_presets()
            .is_err(),
        "accepted {case}: {library}"
    );
}

#[test]
fn group_ids_and_references_must_be_valid_unique_and_used() {
    let valid = valid_library();
    assert_valid(&valid);
    let mut single = valid.clone();
    single["groups"].as_array_mut().unwrap().pop();
    single["presets"].as_array_mut().unwrap().pop();
    assert_valid(&single);
    single.as_object_mut().unwrap().remove("groups");
    assert_rejected(&single, "missing groups");

    let mut boundary = valid.clone();
    let max_id = "a_-012345678901234567890";
    assert_eq!(max_id.len(), 24);
    boundary["groups"][1]["id"] = json!(max_id);
    boundary["presets"][1]["group"] = json!(max_id);
    assert_valid(&boundary);
    for id in [
        "", "0start", "Upper", "a.dot", "a 空", "a/.x", "custom", "plugin", "CuStOm", "PLUGIN",
    ] {
        let mut invalid = valid.clone();
        invalid["groups"][1]["id"] = json!(id);
        invalid["presets"][1]["group"] = json!(id);
        assert_rejected(&invalid, id);
    }
    let mut invalid = boundary;
    invalid["groups"][1]["id"] = json!(format!("{max_id}z"));
    invalid["presets"][1]["group"] = invalid["groups"][1]["id"].clone();
    assert_rejected(&invalid, "25-character ID");

    for (groups, case) in [
        (json!([]), "no groups"),
        (json!([{"id": "game"}, {"id": "game"}]), "repeated group ID"),
        (
            json!([{"id": "game"}, {"id": "reference", "label": "参考"}, {"id": "music"}]),
            "declared but unused group",
        ),
    ] {
        let mut invalid = valid.clone();
        invalid["groups"] = groups;
        assert_rejected(&invalid, case);
    }
    let mut five = valid.clone();
    for (id, label) in [("music", None), ("a", Some("甲")), ("b", Some("乙"))] {
        let mut group = json!({"id": id});
        if let Some(label) = label {
            group["label"] = json!(label);
        }
        five["groups"].as_array_mut().unwrap().push(group);
        let mut preset = valid["presets"][0].clone();
        preset["name"] = json!(format!("示例 {id}"));
        preset["group"] = json!(id);
        five["presets"].as_array_mut().unwrap().push(preset);
    }
    assert_rejected(&five, "five nonempty groups (including music and game)");
    five["groups"].as_array_mut().unwrap().pop();
    five["presets"].as_array_mut().unwrap().pop();
    assert_valid(&five);

    let mut invalid = valid.clone();
    invalid["presets"][1]["group"] = json!("undeclared");
    assert_rejected(&invalid, "undeclared reference");
    invalid["presets"][1]
        .as_object_mut()
        .unwrap()
        .remove("group");
    assert_rejected(&invalid, "missing reference");
    invalid["presets"][1]["group"] = Value::Null;
    assert_rejected(&invalid, "null reference");
}

#[test]
fn labels_are_bounded_single_line_text_and_cannot_collide_with_host_labels() {
    let valid = valid_library();
    let mut boundary = valid.clone();
    boundary["groups"][1]["label"] = json!("声".repeat(32));
    assert_valid(&boundary);
    boundary["groups"][1]["label"] = json!("声");
    assert_valid(&boundary);

    let bad_labels = [
        "",
        " leading",
        "trailing\u{3000}",
        "two\nlines",
        "two\rlines",
        "a\tb",
        "a\u{0}b",
        "a\u{85}b",
        "a\u{2028}b",
        "a\u{2029}b",
        "自定义",
        "插件附带",
        "音乐",
        "游戏",
        "Custom",
        "Plugin",
        "Music",
        "Game",
        "cUsToM",
        "pLuGiN",
        "mUsIc",
        "gAmE",
        "custom",
        "plugin",
        "music",
        "game",
    ];
    for label in bad_labels
        .into_iter()
        .map(str::to_owned)
        .chain(["声".repeat(33)])
        .chain(
            ['\u{061c}', '\u{200e}', '\u{200f}']
                .into_iter()
                .chain('\u{202a}'..='\u{202e}')
                .chain('\u{2066}'..='\u{2069}')
                .map(|ch| format!("before{ch}after")),
        )
    {
        let mut invalid = valid.clone();
        invalid["groups"][1]["label"] = json!(label);
        assert_rejected(&invalid, &format!("label {label:?}"));
    }
    let mut invalid = valid.clone();
    invalid["groups"][1]
        .as_object_mut()
        .unwrap()
        .remove("label");
    assert_rejected(&invalid, "missing label");
    invalid["groups"][1]["label"] = Value::Null;
    assert_rejected(&invalid, "null label");

    for (builtin, label) in [("music", "音乐"), ("game", "游戏")] {
        let mut invalid = valid.clone();
        invalid["groups"][0]["id"] = json!(builtin);
        invalid["presets"][0]["group"] = json!(builtin);
        assert_valid(&invalid);
        invalid["groups"][0]["label"] = json!(label);
        assert_rejected(&invalid, "label on builtin");
        invalid["groups"][0]["label"] = Value::Null;
        assert_rejected(&invalid, "explicit null label on builtin");
    }
}

#[test]
fn v2_uses_case_insensitive_labels_and_names_across_the_whole_package() {
    let valid = valid_library();
    for (first, equivalent) in [
        ("Reference", "rEFERENCE"),
        ("Σ", "ς"),
        ("Straße", "STRASSE"),
    ] {
        let mut duplicate_label = valid.clone();
        duplicate_label["groups"][0] = json!({"id": "game-example", "label": first});
        duplicate_label["presets"][0]["group"] = json!("game-example");
        assert_valid(&duplicate_label);
        duplicate_label["groups"][1]["label"] = json!(equivalent);
        assert_rejected(&duplicate_label, "case-insensitive duplicate label");

        let mut duplicate_name = valid.clone();
        duplicate_name["presets"][0]["name"] = json!(first);
        duplicate_name["presets"][1]["name"] = json!(equivalent);
        assert_eq!(
            preset_package(duplicate_name.to_string().as_bytes(), 24000, true).eq_presets(),
            Err(ResourceError::DuplicatePresetName),
            "{first} / {equivalent}",
        );
    }
}

#[test]
fn v2_rejects_unknown_and_repeated_fields_and_non_object_records() {
    let valid = valid_library();
    assert_valid(&valid);
    for record in [
        "",
        "/groups/0",
        "/presets/0",
        "/presets/0/curve",
        "/presets/0/curve/bands/4",
    ] {
        let mut invalid = valid.clone();
        invalid.pointer_mut(record).unwrap()["unknown"] = Value::Null;
        assert_rejected(&invalid, &format!("unknown field at {record}"));
    }
    let source = valid.to_string();
    for key in [
        r#""version":2"#,
        r#""id":"game""#,
        r#""label":"参考""#,
        r#""group":"reference""#,
        r#""name":"参考示例""#,
        r#""preamp_db":-1"#,
        r#""frequency_hz":11999"#,
    ] {
        let duplicate = source.replacen(key, &format!("{key},{key}"), 1);
        assert_ne!(duplicate, source);
        assert_eq!(
            preset_package(duplicate.as_bytes(), 24000, true).eq_presets(),
            Err(ResourceError::InvalidPresetFile),
            "duplicate field: {key}",
        );
    }
    for (record, positional) in [
        ("", json!([2, 24000, valid["groups"], valid["presets"]])),
        ("/groups/0", json!(["game"])),
        (
            "/presets/0",
            json!(["游戏示例", "", valid["presets"][0]["curve"], "game"]),
        ),
        (
            "/presets/0/curve",
            json!([valid["presets"][0]["curve"]["bands"], -1]),
        ),
        ("/presets/0/curve/bands/0", json!([11999, 150, 80])),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(record).unwrap() = positional;
        assert_rejected(&invalid, "array instead of object");
    }
}

#[test]
fn v2_keeps_preset_resource_and_curve_boundaries() {
    let valid = valid_library();
    let mut boundary = valid.clone();
    boundary["presets"][0]["name"] = json!("响".repeat(48));
    boundary["presets"][0]["description"] = json!("声".repeat(240));
    for i in 2..64 {
        let mut preset = valid["presets"][0].clone();
        preset["name"] = json!(format!("示例 {i}"));
        boundary["presets"].as_array_mut().unwrap().push(preset);
    }
    let mut bytes = boundary.to_string().into_bytes();
    bytes.resize(128 * 1024, b' ');
    preset_package(&bytes, 24000, true).eq_presets().unwrap();
    bytes.push(b' ');
    assert_eq!(
        preset_package(&bytes, 24000, true).eq_presets(),
        Err(ResourceError::PresetFileTooLarge)
    );
    boundary["presets"]
        .as_array_mut()
        .unwrap()
        .push(valid["presets"][0].clone());
    assert_eq!(
        preset_package(boundary.to_string().as_bytes(), 24000, true).eq_presets(),
        Err(ResourceError::InvalidPresetCount)
    );
    for (path, value) in [
        ("/presets", json!([])),
        ("/presets/0/name", json!("响".repeat(49))),
        ("/presets/0/description", json!("声".repeat(241))),
        ("/presets/0/curve/preamp_db", json!(0.5)),
        ("/presets/0/curve/preamp_db", json!(9)),
        (
            "/presets/0/curve/bands",
            json!(vec![test_curve().bands[0]; 9]),
        ),
        (
            "/presets/0/curve/bands",
            json!(vec![test_curve().bands[0]; 11]),
        ),
        ("/presets/0/curve/bands/0/frequency_hz", json!(12000)),
        ("/presets/0/curve/bands/9/frequency_hz", json!(12001)),
        ("/presets/0/curve/bands/9/gain_cdb", json!(1201)),
        ("/presets/0/curve/bands/9/q_centi", json!(19)),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert_rejected(&invalid, path);
    }
    let mut odd_rate = valid.clone();
    odd_rate["sample_rate_hz"] = json!(24001);
    odd_rate["presets"][0]["curve"]["bands"][0]["frequency_hz"] = json!(12000);
    assert_valid(&odd_rate);

    for (rate, declares_peq, expected) in [
        (24000, false, ResourceError::UnsupportedPeq),
        (96000, true, ResourceError::SampleRateMismatch),
    ] {
        assert_eq!(
            preset_package(valid.to_string().as_bytes(), rate, declares_peq).eq_presets(),
            Err(expected)
        );
    }
}
