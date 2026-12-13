use super::suite::{Session, Target, exercise_hid};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, EqBand, EqCurve, PresetGroup,
    PresetSource, Setting, apply_setting, controls_direct, delete_plugin_user_preset,
    load_plugin_presets, load_plugin_presets_with_status, offline_fixture_dashboard,
    plugin_management::{
        PluginPermissions, commit_import, delete as delete_plugin, list as list_plugins,
        preview_direct_grant, preview_import, set_direct_permissions,
    },
    save_plugin_user_preset, unique_matching_preset,
};
use rigpanel_plugin_luau::MockExchange;
use std::{fs, path::Path};

const ID_ALPHA: &str = "example.peq-timeline";
const ID_BETA: &str = "example.peq-other";

const LUAU_PEQ: &str = r#"
local function encode_curve(opcode, curve)
    local out = buffer.create(64)
    buffer.writeu8(out, 0, 0x4b)
    buffer.writeu8(out, 1, opcode)
    buffer.writei8(out, 2, curve.preamp_db)
    for i = 1, 10 do
        local band = curve.bands[i]
        local off = 3 + (i - 1) * 6
        buffer.writeu16(out, off, band.frequency_hz)
        buffer.writei16(out, off + 2, band.gain_cdb)
        buffer.writeu16(out, off + 4, band.q_centi)
    end
    return out
end

local function decode_curve(reply)
    local bands = {}
    for i = 1, 10 do
        local off = 3 + (i - 1) * 6
        bands[i] = {
            frequency_hz = buffer.readu16(reply, off),
            gain_cdb = buffer.readi16(reply, off + 2),
            q_centi = buffer.readu16(reply, off + 4),
        }
    end
    return {
        preamp_db = buffer.readi8(reply, 2),
        bands = bands,
    }
end

return {
    read = function(hid, id)
        if id ~= "audio.eq.peq" then rigpanel.err("unsupported_capability") end
        local req = buffer.fromstring(string.char(0x4b, 0xc1))
        local reply = hid.query(req, function(candidate)
            return buffer.readu8(candidate, 1) == 0xc1
        end)
        return decode_curve(reply)
    end,
    encode = function(id, value)
        if id ~= "audio.eq.peq" then rigpanel.err("unsupported_capability") end
        return { encode_curve(0xd1, value) }
    end,
}
"#;

const LUAU_NO_PEQ: &str = r#"
return {
    read = function() rigpanel.err("unsupported_capability") end,
    encode = function() rigpanel.err("unsupported_capability") end,
}
"#;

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

fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut files = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let crc = !data.iter().fold(u32::MAX, |mut crc, &byte| {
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
        files.extend_from_slice(data);

        write_words(&mut central, &[0x4b50, 0x0201, 20, 20, 0, 0, 0, 0]);
        write_dwords(&mut central, &[crc, size, size]);
        write_words(&mut central, &[name_size, 0, 0, 0, 0]);
        write_dwords(&mut central, &[0, offset]);
        central.extend_from_slice(name.as_bytes());
    }
    let offset = files.len() as u32;
    let count = entries.len() as u16;
    files.extend_from_slice(&central);
    write_words(&mut files, &[0x4b50, 0x0605, 0, 0, count, count]);
    write_dwords(&mut files, &[central.len() as u32, offset]);
    write_words(&mut files, &[0]);
    files
}

fn curve(top_hz: u16, gain_cdb: i16, preamp_db: i8) -> EqCurve {
    let freqs = [31, 62, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, top_hz];
    let mut bands = freqs.map(|frequency_hz| EqBand {
        frequency_hz,
        gain_cdb: 0,
        q_centi: 100,
    });
    bands[9].gain_cdb = gain_cdb;
    EqCurve { bands, preamp_db }
}

fn report_for_curve(opcode: u8, curve: &EqCurve) -> Vec<u8> {
    let mut frame = vec![0_u8; 64];
    frame[0] = 0x4b;
    frame[1] = opcode;
    frame[2] = curve.preamp_db as u8;
    for (index, band) in curve.bands.iter().enumerate() {
        let offset = 3 + index * 6;
        frame[offset..offset + 2].copy_from_slice(&band.frequency_hz.to_le_bytes());
        frame[offset + 2..offset + 4].copy_from_slice(&band.gain_cdb.to_le_bytes());
        frame[offset + 4..offset + 6].copy_from_slice(&band.q_centi.to_le_bytes());
    }
    frame
}

fn read_exchange(curve: &EqCurve) -> MockExchange {
    MockExchange::Query {
        request: vec![0x4b, 0xc1],
        replies: vec![report_for_curve(0xc1, curve)],
    }
}

fn send_exchange(curve: &EqCurve) -> MockExchange {
    MockExchange::Send {
        request: report_for_curve(0xd1, curve),
    }
}

fn presets_v2(sample_rate_hz: u32, prefix: &str) -> String {
    format!(
        r#"{{
  "version": 2,
  "sample_rate_hz": {sample_rate_hz},
  "groups": [
    {{ "id": "game" }},
    {{ "id": "music" }}
  ],
  "presets": [
    {{
      "name": "{prefix} 游戏",
      "group": "game",
      "curve": {{
        "preamp_db": 0,
        "bands": [
          {{ "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 9000, "gain_cdb": 200, "q_centi": 100 }}
        ]
      }}
    }},
    {{
      "name": "{prefix} 音乐",
      "group": "music",
      "curve": {{
        "preamp_db": -1,
        "bands": [
          {{ "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 9000, "gain_cdb": -100, "q_centi": 100 }}
        ]
      }}
    }}
  ]
}}"#
    )
}

fn import_package(
    data: &Path,
    file_name: &str,
    plugin_id: &str,
    version: &str,
    peq_rate: Option<u32>,
    presets_json: Option<&str>,
) -> String {
    let mut manifest = format!(
        "schema_version = 3\nversion = \"{version}\"\ngrant_version = 1\nplugin_id = \"{plugin_id}\"\ndevice = \"Synthetic {plugin_id}\"\nshort_name = \"Synthetic\"\ncategory = \"dac_amp\"\npower_source = \"wired_only\"\n"
    );
    if let Some(rate) = peq_rate {
        manifest.push_str(&format!("eq_sample_rate_hz = {rate}\n"));
    }
    if presets_json.is_some() {
        manifest.push_str("eq_presets = \"presets/curves.json\"\n");
    }
    let source = if peq_rate.is_some() {
        manifest.push_str(
            "capabilities = [\n  { id = \"audio.eq.peq\", type = \"peq\", access = \"onboard\", readback = \"exact\" },\n]\n",
        );
        LUAU_PEQ
    } else {
        manifest.push_str(
            "capabilities = [\n  { id = \"audio.device.volume\", type = \"integer\", unit = \"percent\", min = 0, max = 100, step = 1, access = \"adjust\", readback = \"exact\" },\n]\n",
        );
        LUAU_NO_PEQ
    };
    manifest.push_str(
        "[match]\nvid = 0x1234\npid = 0x5679\nconnection = \"usb_type_c\"\n\n[hid]\ninterface = 0\nusage_page = 0x000c\nusage = 0x0001\ninput_bytes = 64\noutput_bytes = 64\ninput_report_id = 0x4b\noutput_report_id = 0x4b\n",
    );
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("manifest.toml", manifest.as_bytes()),
        ("plugin.luau", source.as_bytes()),
    ];
    if let Some(json) = presets_json {
        entries.push(("presets/curves.json", json.as_bytes()));
    }
    let path = data.join(file_name);
    fs::write(&path, stored_zip(&entries)).unwrap();
    let preview = preview_import(&path).unwrap();
    let sha = preview.summary().content_sha256.clone();
    commit_import(&preview).unwrap();
    sha
}

pub(super) fn exercise(data: &Path) {
    let presets_96k = presets_v2(96_000, "96k包");
    let presets_24k = presets_v2(24_000, "24k包");
    let sha_96k = import_package(
        data,
        "alpha-96k.rgp",
        ID_ALPHA,
        "1.0.0",
        Some(96_000),
        Some(&presets_96k),
    );
    let sha_beta = import_package(data, "beta-96k.rgp", ID_BETA, "1.0.0", Some(96_000), None);

    let baseline = curve(9_000, 0, 0);
    let low_curve = curve(9_000, 150, -2);
    let high_curve = curve(16_000, 300, -1);
    let beta_curve = curve(8_000, -120, 1);

    // 1. Offline / unauthorized browsing, group inspection, local create, save-as, rename,
    //    delete, replacement, rollback, re-import and ID isolation emit ZERO HID reports,
    //    while ignoring and preserving legacy official.json files byte-for-byte.
    let preset_dir_alpha = data.join("RigPanel").join("presets").join(ID_ALPHA);
    fs::create_dir_all(&preset_dir_alpha).unwrap();
    let official_file_alpha = preset_dir_alpha.join("official.json");
    let legacy_official_bytes = b"\x00legacy-vendor-official-cache\xff\r\n{\"presets\":[{\"name\":\"\xe6\x97\xa7\xe5\x8e\x82\xe5\x95\x86\"}]}\r\n".to_vec();
    fs::write(&official_file_alpha, &legacy_official_bytes).unwrap();
    let custom_file_alpha = preset_dir_alpha.join("custom.json");
    exercise_hid(data, &[], || {
        let dashboard = offline_fixture_dashboard().unwrap();
        let row_alpha = dashboard
            .devices
            .iter()
            .find(|row| row.plugin_id == ID_ALPHA)
            .unwrap();
        assert!(row_alpha.settings_available());
        assert!(!row_alpha.connected);
        let row_beta = dashboard
            .devices
            .iter()
            .find(|row| row.plugin_id == ID_BETA)
            .unwrap();
        assert!(row_beta.settings_available());
        assert!(!row_beta.package_presets_declared);

        // Browse bundled presets, create local curves, rename, delete, reload both sources.
        let initial = load_plugin_presets(ID_ALPHA, &sha_96k).unwrap();
        assert_eq!(
            initial
                .iter()
                .map(|p| (&p.group, p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                (&PresetGroup::Game, "96k包 游戏", PresetSource::Plugin),
                (&PresetGroup::Music, "96k包 音乐", PresetSource::Plugin),
            ]
        );
        assert_eq!(
            fs::read(&official_file_alpha).unwrap(),
            legacy_official_bytes
        );
        save_plugin_user_preset(
            ID_ALPHA,
            &sha_96k,
            None,
            "离线新建",
            "断网",
            low_curve.clone(),
        )
        .unwrap();
        save_plugin_user_preset(
            ID_ALPHA,
            &sha_96k,
            Some("离线新建"),
            "通用自建",
            "24k也兼容",
            low_curve.clone(),
        )
        .unwrap();
        save_plugin_user_preset(ID_ALPHA, &sha_96k, None, "临时曲线", "", low_curve.clone())
            .unwrap();
        delete_plugin_user_preset(ID_ALPHA, &sha_96k, "临时曲线").unwrap();
        save_plugin_user_preset(
            ID_ALPHA,
            &sha_96k,
            None,
            "高频自建",
            "需要96k",
            high_curve.clone(),
        )
        .unwrap();
        save_plugin_user_preset(ID_BETA, &sha_beta, None, "乙包曲线", "", beta_curve.clone())
            .unwrap();

        let merged_alpha = load_plugin_presets(ID_ALPHA, &sha_96k).unwrap();
        assert_eq!(
            merged_alpha
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                ("96k包 游戏", PresetSource::Plugin),
                ("96k包 音乐", PresetSource::Plugin),
                ("通用自建", PresetSource::LocalCustom),
                ("高频自建", PresetSource::LocalCustom),
            ]
        );
        assert_eq!(
            fs::read(&official_file_alpha).unwrap(),
            legacy_official_bytes
        );
        let merged_beta = load_plugin_presets(ID_BETA, &sha_beta).unwrap();
        assert_eq!(
            merged_beta
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [("乙包曲线", PresetSource::LocalCustom)]
        );

        // Replacement with stricter 24 kHz package filters incompatible curve without touching custom.json.
        let preserved_bytes = fs::read(&custom_file_alpha).unwrap();
        let sha_24k = import_package(
            data,
            "alpha-24k.rgp",
            ID_ALPHA,
            "1.1.0",
            Some(24_000),
            Some(&presets_24k),
        );
        let loaded_24k = load_plugin_presets(ID_ALPHA, &sha_24k).unwrap();
        assert_eq!(
            loaded_24k
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                ("24k包 游戏", PresetSource::Plugin),
                ("24k包 音乐", PresetSource::Plugin),
                ("通用自建", PresetSource::LocalCustom),
            ]
        );
        assert_eq!(fs::read(&custom_file_alpha).unwrap(), preserved_bytes);
        assert_eq!(
            fs::read(&official_file_alpha).unwrap(),
            legacy_official_bytes
        );

        // Replacement with a non-PEQ version disables presets while keeping custom.json intact.
        let sha_no_peq = import_package(data, "alpha-nopeq.rgp", ID_ALPHA, "2.0.0", None, None);
        assert_eq!(load_plugin_presets(ID_ALPHA, &sha_no_peq), Ok(Vec::new()));
        assert_eq!(
            delete_plugin_user_preset(ID_ALPHA, &sha_96k, "通用自建"),
            Err(CapabilityError::PermissionDenied)
        );
        assert_eq!(
            delete_plugin_user_preset(ID_ALPHA, &sha_no_peq, "通用自建"),
            Err(CapabilityError::UnsupportedCapability)
        );
        assert_eq!(fs::read(&custom_file_alpha).unwrap(), preserved_bytes);
        assert_eq!(
            fs::read(&official_file_alpha).unwrap(),
            legacy_official_bytes
        );

        // Removal and re-import of compatible 96 kHz package recovers all original local curves.
        let installed = list_plugins()
            .unwrap()
            .external
            .into_iter()
            .find(|entry| entry.info.plugin_id == ID_ALPHA)
            .unwrap();
        delete_plugin(&installed.file).unwrap();
        let sha_reimported = import_package(
            data,
            "alpha-96k-again.rgp",
            ID_ALPHA,
            "1.0.0",
            Some(96_000),
            Some(&presets_96k),
        );
        assert_eq!(sha_reimported, sha_96k);
        assert_eq!(
            load_plugin_presets(ID_ALPHA, &sha_96k).unwrap(),
            merged_alpha
        );
        assert_eq!(fs::read(&custom_file_alpha).unwrap(), preserved_bytes);
        assert_eq!(
            fs::read(&official_file_alpha).unwrap(),
            legacy_official_bytes
        );
    });

    // 2. Authorized entry read is checked on its own timeline; subsequent local preset actions
    //    and unauthorized writes emit ZERO HID reports.
    let preview = preview_direct_grant(ID_ALPHA, &sha_96k).unwrap();
    set_direct_permissions(
        &preview,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
            background_battery: false,
        },
    )
    .unwrap();
    let read_only = exercise_hid(
        data,
        &[Session {
            target: Target::Discover,
            exchanges: vec![read_exchange(&baseline)],
        }],
        || controls_direct(ID_ALPHA, &sha_96k).unwrap(),
    );
    assert_eq!(
        read_only.readings,
        [(CapabilityId::AudioPeq, Ok(Setting::Peq(baseline.clone())))]
    );
    assert!(read_only.writable.is_empty());

    exercise_hid(data, &[], || {
        assert_eq!(load_plugin_presets(ID_ALPHA, &sha_96k).unwrap().len(), 4);
        save_plugin_user_preset(
            ID_ALPHA,
            &sha_96k,
            None,
            "读授权下另存",
            "",
            low_curve.clone(),
        )
        .unwrap();
        assert_eq!(load_plugin_presets(ID_ALPHA, &sha_96k).unwrap().len(), 5);
        delete_plugin_user_preset(ID_ALPHA, &sha_96k, "读授权下另存").unwrap();
        assert_eq!(
            apply_setting(
                &read_only.binding,
                Setting::Peq(baseline.clone()),
                Setting::Peq(low_curve.clone()),
            ),
            Err(CapabilityError::PermissionDenied)
        );
    });

    // 3. Explicit apply succeeds only with onboard grant + unique binding + confirmed readback.
    let preview = preview_direct_grant(ID_ALPHA, &sha_96k).unwrap();
    set_direct_permissions(
        &preview,
        PluginPermissions {
            inspect: false,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    )
    .unwrap();
    let writable = exercise_hid(
        data,
        &[Session {
            target: Target::Discover,
            exchanges: vec![read_exchange(&baseline)],
        }],
        || controls_direct(ID_ALPHA, &sha_96k).unwrap(),
    );
    assert_eq!(writable.writable, [CapabilityId::AudioPeq]);

    // Still zero HID reports for browsing/saving even when onboard writes are authorized.
    exercise_hid(data, &[], || {
        let presets = load_plugin_presets(ID_ALPHA, &sha_96k).unwrap();
        assert!(
            presets
                .iter()
                .any(|p| p.name == "通用自建" && p.source == PresetSource::LocalCustom)
        );
        assert!(
            presets
                .iter()
                .any(|p| p.name == "96k包 游戏" && p.source == PresetSource::Plugin)
        );
    });

    // Explicit apply with matching readback succeeds.
    assert_eq!(
        exercise_hid(
            data,
            &[
                Session {
                    target: Target::Bound,
                    exchanges: vec![read_exchange(&baseline)],
                },
                Session {
                    target: Target::Bound,
                    exchanges: vec![
                        read_exchange(&baseline),
                        send_exchange(&low_curve),
                        read_exchange(&low_curve),
                    ],
                },
            ],
            || apply_setting(
                &writable.binding,
                Setting::Peq(baseline.clone()),
                Setting::Peq(low_curve.clone()),
            ),
        ),
        Ok(ApplyResult::Applied)
    );

    // Mismatched readback stays unconfirmed and invalidates the binding (subsequent apply emits zero HID).
    assert_eq!(
        exercise_hid(
            data,
            &[
                Session {
                    target: Target::Bound,
                    exchanges: vec![read_exchange(&low_curve)],
                },
                Session {
                    target: Target::Bound,
                    exchanges: vec![
                        read_exchange(&low_curve),
                        send_exchange(&high_curve),
                        read_exchange(&low_curve),
                    ],
                },
            ],
            || apply_setting(
                &writable.binding,
                Setting::Peq(low_curve.clone()),
                Setting::Peq(high_curve.clone()),
            ),
        ),
        Ok(ApplyResult::Unconfirmed)
    );
    assert_eq!(
        exercise_hid(data, &[], || apply_setting(
            &writable.binding,
            Setting::Peq(low_curve.clone()),
            Setting::Peq(high_curve.clone()),
        )),
        Err(CapabilityError::TargetInvalid)
    );

    // 4. Confirmed DirectHid readback matches unique bundled or local custom curve, rejects
    //    preamp-only diffs and duplicates, recomputes dynamically, and tolerates corrupt custom.json.
    let loaded_96k = load_plugin_presets_with_status(ID_ALPHA, &sha_96k).unwrap();
    assert_eq!(loaded_96k.custom_error, None);
    let bundled_game = loaded_96k
        .presets
        .iter()
        .find(|p| p.name == "96k包 游戏" && p.source == PresetSource::Plugin)
        .unwrap()
        .curve
        .clone();
    let read_curve = |expected: &EqCurve| {
        let controls = exercise_hid(
            data,
            &[Session {
                target: Target::Discover,
                exchanges: vec![read_exchange(expected)],
            }],
            || controls_direct(ID_ALPHA, &sha_96k).unwrap(),
        );
        match &controls.readings[0] {
            (CapabilityId::AudioPeq, Ok(Setting::Peq(curve))) => curve.clone(),
            other => panic!("unexpected PEQ readback: {other:?}"),
        }
    };

    let confirmed_bundled = read_curve(&bundled_game);
    assert_eq!(
        unique_matching_preset(&confirmed_bundled, &loaded_96k.presets, Some(96_000))
            .map(|p| p.name.as_str()),
        Some("96k包 游戏")
    );

    let confirmed_local = read_curve(&low_curve);
    assert_eq!(
        unique_matching_preset(&confirmed_local, &loaded_96k.presets, Some(96_000))
            .map(|p| p.name.as_str()),
        Some("通用自建")
    );

    let mut diff_preamp = bundled_game.clone();
    diff_preamp.preamp_db = 3;
    let confirmed_diff_preamp = read_curve(&diff_preamp);
    assert_eq!(
        unique_matching_preset(&confirmed_diff_preamp, &loaded_96k.presets, Some(96_000)),
        None
    );

    // Local copy with identical curve makes bundled match ambiguous -> None until renamed/deleted.
    save_plugin_user_preset(
        ID_ALPHA,
        &sha_96k,
        None,
        "游戏副本",
        "",
        bundled_game.clone(),
    )
    .unwrap();
    let with_dup = load_plugin_presets_with_status(ID_ALPHA, &sha_96k).unwrap();
    assert_eq!(
        unique_matching_preset(&confirmed_bundled, &with_dup.presets, Some(96_000)),
        None
    );

    save_plugin_user_preset(
        ID_ALPHA,
        &sha_96k,
        Some("通用自建"),
        "新名自建",
        "",
        low_curve.clone(),
    )
    .unwrap();
    delete_plugin_user_preset(ID_ALPHA, &sha_96k, "游戏副本").unwrap();
    let after_rename_delete = load_plugin_presets_with_status(ID_ALPHA, &sha_96k).unwrap();
    assert_eq!(
        unique_matching_preset(
            &confirmed_bundled,
            &after_rename_delete.presets,
            Some(96_000)
        )
        .map(|p| p.name.as_str()),
        Some("96k包 游戏")
    );
    assert_eq!(
        unique_matching_preset(&confirmed_local, &after_rename_delete.presets, Some(96_000))
            .map(|p| p.name.as_str()),
        Some("新名自建")
    );

    // 24 kHz package excludes 16 kHz local curve and Nyquist-incompatible confirmed curves.
    let confirmed_high = read_curve(&high_curve);
    let sha_24k_check = import_package(
        data,
        "alpha-24k-check.rgp",
        ID_ALPHA,
        "1.2.0",
        Some(24_000),
        Some(&presets_24k),
    );
    let loaded_24k_check = load_plugin_presets_with_status(ID_ALPHA, &sha_24k_check).unwrap();
    assert_eq!(
        unique_matching_preset(&confirmed_high, &loaded_24k_check.presets, Some(24_000)),
        None
    );

    // Corrupting custom.json leaves disk bytes untouched, surfaces SettingsStorage, and still
    // lets bundled presets match uniquely.
    let corrupt_bytes = b"{corrupt custom json";
    fs::write(&custom_file_alpha, corrupt_bytes).unwrap();
    let loaded_corrupt = load_plugin_presets_with_status(ID_ALPHA, &sha_24k_check).unwrap();
    assert_eq!(
        loaded_corrupt.custom_error,
        Some(CapabilityError::SettingsStorage)
    );
    assert_eq!(fs::read(&custom_file_alpha).unwrap(), corrupt_bytes);
    let bundled_24k = loaded_corrupt
        .presets
        .iter()
        .find(|p| p.name == "24k包 游戏")
        .unwrap()
        .curve
        .clone();
    assert_eq!(
        unique_matching_preset(&bundled_24k, &loaded_corrupt.presets, Some(24_000))
            .map(|p| p.name.as_str()),
        Some("24k包 游戏")
    );
}
