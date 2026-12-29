//! CLI developer commands run against packages and synthetic reports only.
#![cfg(windows)]

use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn demo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples")
        .join(name)
}

fn demo_parts() -> (String, String) {
    let source = std::fs::read_to_string(demo("pureaural-demo.rgp.luau"))
        .unwrap()
        .replace("\r\n", "\n");
    let (manifest, script) = source
        .strip_prefix("--[[rigpanel\n")
        .unwrap()
        .split_once("\n]]\n")
        .unwrap();
    (manifest.to_owned(), script.to_owned())
}

fn cli(data: &Path, args: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
        .env("LOCALAPPDATA", data)
        .args(args)
        .output()
        .unwrap()
}

fn check(data: &Path, plugin: &Path, options: &[&str]) -> Output {
    let mut args = vec![
        OsStr::new("plugin"),
        OsStr::new("check"),
        plugin.as_os_str(),
    ];
    args.extend(options.iter().map(OsStr::new));
    cli(data, &args)
}

fn test_fixture(data: &Path, plugin: &Path, fixture: &Path, options: &[&str]) -> Output {
    let mut args = vec![
        OsStr::new("plugin"),
        OsStr::new("test"),
        plugin.as_os_str(),
        OsStr::new("--fixture"),
        fixture.as_os_str(),
    ];
    args.extend(options.iter().map(OsStr::new));
    cli(data, &args)
}

fn write_archive(path: &Path, manifest: &str, source: &str, resources: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, bytes) in [
        ("manifest.toml", manifest.as_bytes()),
        ("plugin.luau", source.as_bytes()),
    ]
    .into_iter()
    .chain(resources.iter().copied())
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

const PUREAURAL_CAPABILITIES: [&str; 8] = [
    "device.firmware_version",
    "audio.device.volume",
    "audio.output.gain",
    "audio.amplifier.mode",
    "audio.digital_filter",
    "audio.mic.gain",
    "audio.channel_balance",
    "audio.eq.peq",
];
const PUREAURAL_INDEX: &str = "setting.peq_preset_index";

fn pureaural_candidate(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/nicehck-pureaural/candidate")
        .join(name)
}

fn candidate_fixture() -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(pureaural_candidate("fixture.json")).unwrap()).unwrap()
}

fn candidate_case<'a>(fixture: &'a mut serde_json::Value, key: &str) -> &'a mut serde_json::Value {
    fixture["cases"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|case| case["target"]["standard"] == key)
        .unwrap()
}

#[test]
fn pureaural_candidate_checks_the_complete_device_and_runs_both_fixtures_offline() {
    use rigpanel_plugin_api::{CapabilityId, GrantClass, Operation, Unit, ValueSpecView};
    use rigpanel_plugin_package::loader::BundledPresetGroupKind::{Game, Music};

    let data = tempfile::tempdir().unwrap();
    let plugin = pureaural_candidate("nicehck.pureaural.rgp");
    let report = ok(check(data.path(), &plugin, &[]));
    assert_eq!(ok(check(data.path(), &plugin, &["--candidate"])), report);
    let _ = ok(test_fixture(
        data.path(),
        &plugin,
        &pureaural_candidate("fixture.json"),
        &[],
    ));
    assert!(
        report
            .lines()
            .any(|line| line == "plugin_id: nicehck.pureaural"),
        "{report}"
    );
    assert!(
        report.lines().any(|line| line
            == concat!(
                "content_sha256: ",
                "7d3b414df882bb6d754ff161ab10a58b7a21d0ae8fbb6ce387424ac2895cae25"
            )),
        "{report}"
    );
    assert_eq!(
        report
            .lines()
            .filter_map(|line| line.strip_prefix("  "))
            .collect::<Vec<_>>(),
        [&PUREAURAL_CAPABILITIES[..], &[PUREAURAL_INDEX]].concat()
    );

    let package = rigpanel_plugin_package::loader::load(&plugin).unwrap();
    let manifest = package.manifest();
    assert_eq!(manifest.schema_version, 3);
    assert_eq!(manifest.version.as_deref(), Some("1.1.0"));
    assert_eq!(manifest.grant_version, 2);
    assert_eq!(manifest.device, "NICEHCK PureAural");
    let usb = manifest.primary_match().usb();
    assert_eq!((usb.vid, usb.pid), (0x3302, 0x4322));
    let mic = manifest.descriptor(CapabilityId::AudioMicGain).unwrap();
    assert!(matches!(
        mic.value,
        ValueSpecView::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 3,
        }
    ));
    assert_eq!(manifest.eq_sample_rate_hz, Some(96_000));
    assert_eq!(
        manifest.required_grant(CapabilityId::AudioPeq, Operation::Write),
        Ok(GrantClass::Onboard)
    );
    let [index] = manifest.settings.as_slice() else {
        panic!("expected a single read-only preset index");
    };
    assert_eq!(index.id, "peq_preset_index");
    assert_eq!(index.write_grant(), None);
    assert!(matches!(
        index.value_spec(),
        ValueSpecView::Integer {
            min: 0,
            max: 255,
            step: 1,
            ..
        }
    ));
    let groups = package.eq_presets().unwrap();
    assert_eq!(
        groups.iter().map(|g| &g.kind).collect::<Vec<_>>(),
        [&Music, &Game]
    );
    assert_ne!(groups[0].presets[0].curve, groups[1].presets[0].curve);
    for preset in groups.iter().flat_map(|group| &group.presets) {
        assert!(preset.name.contains("合成示例"), "{}", preset.name);
        assert!(
            preset.description.contains("合成示例"),
            "{}",
            preset.description
        );
        for band in &preset.curve.bands {
            band.peaking_biquad_q2_30(96_000).unwrap();
        }
    }

    for name in ["fixture.json", "fixture-restore.json"] {
        let out = test_fixture(
            data.path(),
            &plugin,
            &pureaural_candidate(name),
            &["--candidate", "--trace"],
        );
        let trace = String::from_utf8_lossy(&out.stderr).into_owned();
        let summary = ok(out);
        for id in PUREAURAL_CAPABILITIES.into_iter().chain([PUREAURAL_INDEX]) {
            assert!(
                summary.lines().any(|line| line == format!("{id}：通过")),
                "{name}: {summary}"
            );
        }
        assert!(
            trace.contains("device.firmware_version/inspect "),
            "{trace}"
        );
    }
    assert!(!data.path().join("RigPanel").exists());
}

#[test]
fn pureaural_candidate_archive_contains_only_the_versioned_sources() {
    let archive = std::fs::read(pureaural_candidate("nicehck.pureaural.rgp")).unwrap();
    assert_eq!(
        hex::encode(ring::digest::digest(&ring::digest::SHA256, &archive)),
        "8073075335760a2178bc0ed7ed368c035a5028a5af37d140d46dbab439dcee29"
    );
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).unwrap();
    let names = ["manifest.toml", "plugin.luau", "presets/synthetic.json"];
    assert_eq!(zip.len(), names.len());
    for (i, name) in names.into_iter().enumerate() {
        let mut entry = zip.by_index(i).unwrap();
        assert_eq!(entry.name(), name);
        assert_eq!(entry.unix_mode(), Some(0o100644));
        assert_eq!(entry.last_modified(), Some(zip::DateTime::default()));
        assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        assert_eq!(
            content,
            std::fs::read(pureaural_candidate(name)).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn pureaural_candidate_reports_missing_or_inconsistent_preset_indices_as_failed_reads() {
    let data = tempfile::tempdir().unwrap();
    let plugin = pureaural_candidate("nicehck.pureaural.rgp");
    let path = data.path().join("mixed-index.fixture.json");
    for missing in [false, true] {
        let mut fixture = candidate_fixture();
        let index = fixture["cases"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|case| case["target"]["custom"] == "peq_preset_index")
            .unwrap();
        let steps = index["exchanges"].as_array_mut().unwrap();
        assert_eq!(steps.len(), 10);
        let replies = steps[9]["query"]["replies"].as_array_mut().unwrap();
        if missing {
            replies.clear();
        } else {
            let mut bytes = hex::decode(replies[0].as_str().unwrap()).unwrap();
            bytes[36] ^= 1;
            replies[0] = hex::encode(bytes).into();
        }
        std::fs::write(&path, serde_json::to_vec(&fixture).unwrap()).unwrap();
        let result = test_fixture(data.path(), &plugin, &path, &["--candidate"]);
        let summary = String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.code(), Some(1), "{summary}");
        assert!(
            summary.contains("setting.peq_preset_index：失败（读取，"),
            "{summary}"
        );
        assert_eq!(
            summary.matches("：通过").count(),
            PUREAURAL_CAPABILITIES.len(),
            "{summary}"
        );
    }
}

#[test]
fn pureaural_candidate_rejects_bad_firmware_and_unrestorable_microphone_without_sending() {
    use rigpanel_plugin_api::CapabilityError;
    use serde_json::json;

    let data = tempfile::tempdir().unwrap();
    let plugin = pureaural_candidate("nicehck.pureaural.rgp");
    let mut all = candidate_fixture();

    // RGP0 requires one write for an adjustable case. A correctly decoded
    // off-grid original must instead fail at preflight, not during decoding.
    let mic_read = &candidate_case(&mut all, "audio.mic.gain")["exchanges"][0];
    let unsupported = "4b800c00302e313000".to_owned() + &"00".repeat(55);
    let malformed = "4b800c00302e7800".to_owned() + &"00".repeat(56);
    let off_grid = "4b80020280ff".to_owned() + &"00".repeat(58);
    let cases = [
        (
            json!([mic_read, {"query": {"request": "4b800c", "replies": [unsupported]}}]),
            0,
            CapabilityError::UnsupportedFirmware,
        ),
        (
            json!([mic_read, {"query": {"request": "4b800c", "replies": [malformed]}}]),
            0,
            CapabilityError::UnsupportedFirmware,
        ),
        (
            json!([mic_read, {"clean_input_timeout": {"request": "4b800c"}}]),
            0,
            CapabilityError::TimedOut,
        ),
        (
            json!([{"query": {"request": "4b8002", "replies": [off_grid]}}]),
            -1,
            CapabilityError::ConstraintViolation,
        ),
    ];
    let path = data.path().join("negative.fixture.json");
    for (exchanges, before, error) in cases {
        let mut candidate = all.clone();
        let mic = candidate_case(&mut candidate, "audio.mic.gain");
        mic["exchanges"] = exchanges;
        mic["before"]["half_decibel"] = json!(before);
        std::fs::write(&path, serde_json::to_vec(&candidate).unwrap()).unwrap();

        let result = test_fixture(data.path(), &plugin, &path, &["--candidate", "--trace"]);
        assert_eq!(result.status.code(), Some(1));
        let summary = String::from_utf8(result.stdout).unwrap();
        let trace = String::from_utf8(result.stderr).unwrap();
        assert!(
            summary.contains(&format!("audio.mic.gain：失败（预编码，{error}）")),
            "{summary}\n{trace}"
        );
        assert!(trace.contains("audio.mic.gain/read "), "{trace}");
        assert!(!trace.contains("audio.mic.gain/write "), "{trace}");
        assert_eq!(
            summary.matches("：通过").count(),
            PUREAURAL_CAPABILITIES.len(),
            "{summary}"
        );
    }
}

#[test]
fn pureaural_candidate_does_not_retry_a_snapshot_or_an_unverified_write_readback() {
    use serde_json::json;

    let data = tempfile::tempdir().unwrap();
    let plugin = pureaural_candidate("nicehck.pureaural.rgp");
    let path = data.path().join("timeout.fixture.json");
    for (key, request, position, phase, label) in [
        ("audio.mic.gain", "4b8002", 0, "read", "读取"),
        ("audio.device.volume", "4b8085", 3, "readback", "读回"),
    ] {
        let mut fixture = candidate_fixture();
        let steps = candidate_case(&mut fixture, key)["exchanges"]
            .as_array_mut()
            .unwrap();
        // Make a retry appear to succeed if the wrong phase permits it.
        let confirmation = steps[position].clone();
        steps.insert(
            position,
            json!({"clean_input_timeout": {"request": request}}),
        );
        steps.insert(position + 1, confirmation);
        std::fs::write(&path, serde_json::to_vec(&fixture).unwrap()).unwrap();
        let result = test_fixture(data.path(), &plugin, &path, &["--candidate", "--trace"]);
        let summary = String::from_utf8(result.stdout).unwrap();
        let trace = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(1), "{summary}\n{trace}");
        assert!(
            summary.contains(&format!("{key}：失败（{label}，TimedOut）")),
            "{summary}\n{trace}"
        );
        assert_eq!(
            trace
                .lines()
                .filter(|line| line.contains(&format!("{key}/{phase} ")) && line.contains(" query "))
                .count(),
            1,
            "{trace}"
        );
    }
}

const CUSTOM_MANIFEST: &str = r#"
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.custom-test"
device = "Synthetic Settings"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x5678
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b
"#;

fn mic_gain_plugin_source(half_decibel: bool) -> String {
    let legacy = include_str!("fixtures/mic-gain-legacy.rgp.luau").replace("\r\n", "\n");
    if half_decibel {
        legacy.replace(
            r#"unit = "decibel", min = -12, max = 12"#,
            r#"unit = "half_decibel", min = -24, max = 24"#,
        )
    } else {
        legacy
    }
}

struct MicGainCase<'a> {
    before: serde_json::Value,
    write: Option<serde_json::Value>,
    reject: &'a [serde_json::Value],
    exchanges: &'a [serde_json::Value],
}

fn run_mic_gain_fixture(data: &Path, plugin: &Path, case: MicGainCase<'_>) -> Output {
    use serde_json::json;
    let fixture = data.join("mic-gain.fixture.json");
    std::fs::write(
        &fixture,
        serde_json::to_vec(&json!({
            "version": 2,
            "cases": [{
                "target": {"standard": "audio.mic.gain"},
                "before": case.before,
                "write": case.write,
                "reject": case.reject,
                "exchanges": case.exchanges,
            }],
        }))
        .unwrap(),
    )
    .unwrap();
    test_fixture(data, plugin, &fixture, &["--trace"])
}

fn mic_gain_read(reply: &str) -> serde_json::Value {
    serde_json::json!({"query": {"request": "4b8010", "replies": [reply]}})
}

#[test]
fn microphone_gain_round_trips_legacy_decibels_and_recovers_half_decibel_ticks() {
    use serde_json::json;
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("mic-gain.rgp.luau");
    for (half_decibel, before, zero, out_of_range, off_grid, wrong_type) in [
        (
            false,
            json!({"integer": -3}),
            json!({"integer": 0}),
            json!({"integer": 15}),
            json!({"integer": -2}),
            json!({"half_decibel": -3}),
        ),
        (
            true,
            json!({"half_decibel": -3}),
            json!({"half_decibel": 0}),
            json!({"half_decibel": 27}),
            json!({"half_decibel": -2}),
            json!({"integer": -3}),
        ),
    ] {
        std::fs::write(&plugin, mic_gain_plugin_source(half_decibel)).unwrap();
        if !half_decibel {
            let report = ok(check(data.path(), &plugin, &[]));
            assert_eq!(
                report
                    .lines()
                    .find_map(|line| line.strip_prefix("content_sha256: ")),
                Some("bc1c4d98317d0b49bd35c071902f25c16b3c532779d61e68f01e6ba8dbd95cc1"),
                "{report}"
            );
        }
        let reject = [out_of_range, off_grid, wrong_type];
        for (before, write, initial_report, write_report, final_report) in [
            (
                before.clone(),
                zero.clone(),
                "4b80fd00",
                "4b0100",
                "4b800000",
            ),
            (zero, before, "4b800000", "4b01fd", "4b80fd00"),
        ] {
            let out = run_mic_gain_fixture(
                data.path(),
                &plugin,
                MicGainCase {
                    before,
                    write: Some(write),
                    reject: &reject,
                    exchanges: &[
                        mic_gain_read(initial_report),
                        json!({"send": {"request": write_report}}),
                        mic_gain_read(final_report),
                    ],
                },
            );
            assert!(
                ok(out).contains("audio.mic.gain：通过"),
                "half_decibel={half_decibel}"
            );
        }
    }
}

#[test]
fn microphone_gain_reads_off_grid_and_refuses_unrecoverable_snapshots_before_send() {
    use serde_json::json;
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("mic-gain.rgp.luau");
    std::fs::write(&plugin, mic_gain_plugin_source(true)).unwrap();

    for (ticks, reply, failure) in [
        (-2, "4b80fe00", "预编码，ConstraintViolation"),
        (6, "4b800600", "预编码，UnsafeWrite"),
    ] {
        let out = run_mic_gain_fixture(
            data.path(),
            &plugin,
            MicGainCase {
                before: json!({"half_decibel": ticks}),
                write: Some(json!({"half_decibel": 0})),
                reject: &[json!({"half_decibel": 27})],
                exchanges: &[mic_gain_read(reply)],
            },
        );
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        let trace = String::from_utf8(out.stderr).unwrap();
        assert!(
            stdout.contains(&format!("audio.mic.gain：失败（{failure}）")),
            "{stdout}\n{trace}"
        );
        assert!(
            trace
                .lines()
                .any(|line| line.contains("audio.mic.gain/read ") && line.contains(reply)),
            "{trace}"
        );
        assert!(!trace.contains("audio.mic.gain/write "), "{trace}");
    }
}

#[test]
fn read_only_microphone_gain_fixture_treats_off_grid_ticks_as_valid_readings() {
    use serde_json::json;
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("mic-gain.rgp.luau");
    let source = mic_gain_plugin_source(true).replace(r#"access = "adjust""#, r#"access = "read""#);
    std::fs::write(&plugin, source).unwrap();
    let run = |invalid| {
        run_mic_gain_fixture(
            data.path(),
            &plugin,
            MicGainCase {
                before: json!({"half_decibel": -2}),
                write: None,
                reject: &[invalid],
                exchanges: &[mic_gain_read("4b80fe00")],
            },
        )
    };
    assert!(ok(run(json!({"half_decibel": -25}))).contains("audio.mic.gain：通过"));
    let out = run(json!({"half_decibel": 1}));
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("audio.mic.gain：失败（边界校验，ConstraintViolation）"),
        "{stdout}"
    );
}

#[test]
fn microphone_gain_rejects_fractional_out_of_range_and_wrong_type_luau_readings() {
    use serde_json::json;
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("mic-gain.rgp.luau");
    std::fs::write(&plugin, mic_gain_plugin_source(true)).unwrap();

    for (reply, reason) in [
        ("4b80fd01", "fractional"),
        ("4b801900", "above range"),
        ("4b80e700", "below range"),
        ("4b80fd02", "string"),
    ] {
        let out = run_mic_gain_fixture(
            data.path(),
            &plugin,
            MicGainCase {
                before: json!({"half_decibel": -3}),
                write: Some(json!({"half_decibel": 0})),
                reject: &[json!({"half_decibel": 27})],
                exchanges: &[mic_gain_read(reply)],
            },
        );
        assert_eq!(out.status.code(), Some(1), "{reason}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        let trace = String::from_utf8(out.stderr).unwrap();
        assert!(
            stdout.contains("audio.mic.gain：失败（读取，InvalidResponse）"),
            "{reason}: {stdout}\n{trace}"
        );
        assert!(!trace.contains("audio.mic.gain/write "), "{trace}");
    }
}

#[test]
fn microphone_gain_requires_exact_half_decibel_readback() {
    use serde_json::json;
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("mic-gain.rgp.luau");
    std::fs::write(&plugin, mic_gain_plugin_source(true)).unwrap();

    let out = run_mic_gain_fixture(
        data.path(),
        &plugin,
        MicGainCase {
            before: json!({"half_decibel": -3}),
            write: Some(json!({"half_decibel": 0})),
            reject: &[json!({"half_decibel": 27})],
            exchanges: &[
                mic_gain_read("4b80fd00"),
                json!({"send": {"request": "4b0100"}}),
                mic_gain_read("4b800100"),
            ],
        },
    );
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let trace = String::from_utf8(out.stderr).unwrap();
    assert!(
        stdout.contains("audio.mic.gain：失败（读回，ReadbackMismatch）"),
        "{stdout}\n{trace}"
    );
    assert_eq!(trace.matches("audio.mic.gain/write ").count(), 1, "{trace}");
}

#[test]
fn read_only_custom_setting_passes_check_and_offline_trace_without_encode() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("read-only.rgp");
    let manifest = format!(
        r#"{CUSTOM_MANIFEST}
[[settings]]
id = "spatial-hint"
label = "空间提示"
group = "反馈"
type = "bool"
access = "read"
readback = "exact"
"#
    );
    write_archive(
        &plugin,
        &manifest,
        r#"return {
            read = function(hid, key)
                assert(key == "setting.spatial-hint")
                local reply = hid.query(buffer.fromstring("\075\016"), function() return true end)
                return buffer.readu8(reply, 2) == 1
            end,
        }"#,
        &[],
    );
    let fixture = data.path().join("read-only.fixture.json");
    std::fs::write(
        &fixture,
        r#"{"version": 2, "cases": [{
            "target": {"custom": "spatial-hint"}, "before": {"bool": true},
            "exchanges": [{"query": {"request": "4b10", "replies": ["4b100100"]}}]
        }]}"#,
    )
    .unwrap();

    let out = test_fixture(data.path(), &plugin, &fixture, &["--trace"]);
    let trace = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(ok(out).contains("setting.spatial-hint：通过"));
    assert!(trace.contains("setting.spatial-hint/read"), "{trace}");
    assert!(ok(check(data.path(), &plugin, &[])).contains("setting.spatial-hint"));
}

#[test]
fn custom_scalar_fixtures_check_single_writes_readback_and_exchange_order() {
    use serde_json::json;

    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("custom.rgp");
    let manifest = format!(
        r#"{CUSTOM_MANIFEST}
[[settings]]
id = "indicator"
label = "指示灯"
group = "面板"
type = "bool"
access = "adjust"
readback = "exact"

[[settings]]
id = "offset"
label = "偏移"
group = "输出"
type = "integer"
min = -4
max = 5
step = 3
access = "adjust"
readback = "exact"

[[settings]]
id = "mode"
label = "模式"
group = "输出"
type = "choice"
values = [{{ id = "near", label = "近场" }}, {{ id = "far", label = "远场" }}]
access = "onboard"
readback = "exact"
"#
    );
    write_archive(
        &plugin,
        &manifest,
        r#"local function frame(...) return buffer.fromstring(string.char(75, ...)) end
        local opcodes = { ["setting.indicator"] = 16, ["setting.offset"] = 17, ["setting.mode"] = 18 }
        return {
            read = function(hid, key)
                local opcode = assert(opcodes[key])
                local reply = hid.query(frame(128, opcode), function(candidate)
                    return buffer.readu8(candidate, 1) == 128 and buffer.readu8(candidate, 2) == opcode
                end)
                local raw = buffer.readi8(reply, 3)
                if opcode == 16 then return raw == 1 end
                if opcode == 17 then return raw end
                return if raw == 0 then "near" else "far"
            end,
            encode = function(key, value)
                local opcode = assert(opcodes[key])
                if opcode == 16 then value = if value then 1 else 0 end
                if opcode == 18 then
                    assert(value == "near" or value == "far")
                    value = if value == "near" then 0 else 1
                end
                return { { report = frame(1, opcode, value % 256), after_ms = 20 } }
            end,
            write = function(hid, key, _, frames)
                assert(opcodes[key] and #frames == 1)
                hid.send(frames[1])
            end,
        }"#,
        &[],
    );
    let fixture = data.path().join("custom.fixture.json");
    let query = |opcode: u8, byte: u8| {
        json!({"query":{
            "request":format!("4b80{opcode:02x}"),
            "replies":[format!("4b80{opcode:02x}{byte:02x}")]
        }})
    };
    let exchanges = |opcode: u8, before, after| {
        [
            query(opcode, before),
            json!({"send":{"request":format!("4b01{opcode:02x}{after:02x}"),"after_ms":20}}),
            query(opcode, after),
        ]
    };
    let original = json!({
        "version": 2,
        "cases": [
            {"target":{"custom":"indicator"},"before":{"bool":false},"write":{"bool":true},
                "reject":[{"integer":1}],"exchanges":exchanges(16,0,1)},
            {"target":{"custom":"offset"},"before":{"integer":-4},"write":{"integer":2},
                "reject":[{"integer":0}],"exchanges":exchanges(17,252,2)},
            {"target":{"custom":"mode"},"before":{"choice":"near"},"write":{"choice":"far"},
                "reject":[{"choice":"远场"}],"exchanges":exchanges(18,0,1)}
        ]
    });
    let run = |cases: &serde_json::Value| {
        std::fs::write(&fixture, serde_json::to_vec(cases).unwrap()).unwrap();
        test_fixture(data.path(), &plugin, &fixture, &["--trace"])
    };
    let check = ok(check(data.path(), &plugin, &[]));
    let out = run(&original);
    let trace = String::from_utf8_lossy(&out.stderr).into_owned();
    let summary = ok(out);
    for id in ["indicator", "offset", "mode"] {
        assert!(check.contains(&format!("setting.{id}")), "{check}");
        assert!(
            summary.contains(&format!("setting.{id}：通过")),
            "{summary}"
        );
        let offset = |phase| trace.find(&format!("setting.{id}/{phase} ")).unwrap();
        assert!(offset("read") < offset("write") && offset("write") < offset("readback"));
    }

    let mut bad = original.clone();
    bad["cases"][1]["exchanges"][2] = query(17, 255);
    let out = run(&bad);
    assert!(!out.status.success());
    let summary = String::from_utf8_lossy(&out.stdout);
    assert!(
        summary.contains("setting.offset：失败（读回，ReadbackMismatch）"),
        "{summary}"
    );
    let trace = String::from_utf8_lossy(&out.stderr);
    assert_eq!(trace.matches("setting.offset/write ").count(), 1, "{trace}");

    let mut bad = original.clone();
    bad["cases"][2]["exchanges"]
        .as_array_mut()
        .unwrap()
        .swap(1, 2);
    let out = run(&bad);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("setting.mode：失败（写入，"));

    let mut bad = original.clone();
    bad["cases"][0]["target"]["standard"] = json!("audio.device.mute");
    let out = run(&bad);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("setting.indicator/read"));
}

#[test]
fn check_reports_the_manifest_and_hash_without_an_install() {
    let data = tempfile::tempdir().unwrap();
    let output = ok(cli(
        data.path(),
        &[
            OsStr::new("plugin"),
            OsStr::new("check"),
            demo("pureaural-demo.rgp.luau").as_os_str(),
        ],
    ));
    assert!(output.contains("example.pureaural-demo"));
    for capability in [
        "device.firmware_version",
        "audio.device.volume",
        "audio.output.gain",
    ] {
        assert!(output.lines().any(|line| line.trim() == capability));
    }
    let hash = output
        .lines()
        .find_map(|line| line.strip_prefix("content_sha256: "))
        .unwrap();
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    assert!(!data.path().join("RigPanel").exists());
}

#[test]
fn plugin_options_reject_invalid_values_and_modes_before_opening_files() {
    let data = tempfile::tempdir().unwrap();
    for (args, expected_error) in [
        (
            &["check", "missing.rgp", "--log-level", "INFO"][..],
            "trace, debug, info, warn, error",
        ),
        (
            &["check", "missing.rgp", "--log-level"][..],
            "--log-level 需要级别",
        ),
        (
            &["check", "missing.rgp", "--trace"][..],
            "--trace 仅用于 plugin test",
        ),
        (
            &["test", "missing.rgp", "--trace"][..],
            "plugin test 需要 --fixture",
        ),
        (
            &["test", "missing.rgp", "--fixture"][..],
            "--fixture 需要 JSON 夹具路径",
        ),
        (
            &[
                "test",
                "missing.rgp",
                "--fixture",
                "missing.json",
                "--trace",
                "--trace",
            ][..],
            "--trace 只能指定一次",
        ),
        (
            &["check", "missing.rgp", "--fault-inject"][..],
            "--fault-inject 仅用于 plugin test",
        ),
        (
            &[
                "test",
                "missing.rgp",
                "--fixture",
                "missing.json",
                "--fault-inject",
                "--fault-inject",
            ][..],
            "--fault-inject 只能指定一次",
        ),
    ] {
        let args: Vec<_> = std::iter::once(OsStr::new("plugin"))
            .chain(args.iter().map(OsStr::new))
            .collect();
        let out = cli(data.path(), &args);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains(expected_error), "{args:?}: {error}");
    }
}

#[test]
fn fixture_path_can_start_with_two_dashes() {
    let data = tempfile::tempdir().unwrap();
    std::fs::copy(
        demo("pureaural-demo.fixture.json"),
        data.path().join("--trace"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
        .current_dir(data.path())
        .env("LOCALAPPDATA", data.path())
        .arg("plugin")
        .arg("test")
        .arg(demo("pureaural-demo.rgp.luau"))
        .args(["--fixture", "--trace"])
        .output()
        .unwrap();
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = ok(out);
    assert_eq!(stdout.matches("：通过").count(), 3);
}

#[test]
fn check_logs_follow_the_threshold_and_only_write_to_stderr() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("logging.rgp.luau");
    let (manifest, demo) = demo_parts();
    let source = r#"
rigpanel.log("debug", "debug-message")
rigpanel.log("info", "温度🚀\n\27[31mend\255")
rigpanel.log("error", "error-message")
"#;
    std::fs::write(
        &plugin,
        format!("--[[rigpanel\n{manifest}\n]]\n{source}{demo}"),
    )
    .unwrap();
    let run = |options| check(data.path(), &plugin, options);

    let default = run(&[]);
    let stderr = std::str::from_utf8(&default.stderr).unwrap();
    assert!(
        stderr.contains("info") && stderr.contains("温度🚀"),
        "{stderr}"
    );
    assert!(stderr.contains("end�"), "{stderr}");
    assert!(stderr.contains(r"\n\x1b[31m"), "{stderr}");
    assert!(stderr.contains("error-message"), "{stderr}");
    assert!(!stderr.contains("debug-message"), "{stderr}");
    assert!(!stderr.contains('\u{1b}'), "{stderr}");
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    let stdout = ok(default);
    assert!(stdout.starts_with("plugin_id: example.pureaural-demo\ncontent_sha256: "));
    assert!(!stdout.contains("温度") && !stdout.contains("-message"));

    let debug = run(&["--log-level", "debug"]);
    let stderr = std::str::from_utf8(&debug.stderr).unwrap();
    assert!(stderr.contains("debug-message"), "{stderr}");
    assert_eq!(ok(debug), stdout);

    let error = run(&["--log-level", "error"]);
    let stderr = std::str::from_utf8(&error.stderr).unwrap();
    assert!(stderr.contains("error-message"), "{stderr}");
    assert!(
        !stderr.contains("debug-message") && !stderr.contains("温度"),
        "{stderr}"
    );
    assert_eq!(ok(error), stdout);
}

#[test]
fn losing_stderr_does_not_change_the_offline_result_or_exit_code() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("logs.rgp.luau");
    let (manifest, demo) = demo_parts();
    let run = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .env("LOCALAPPDATA", data.path())
            .arg("plugin")
            .arg("check")
            .arg(&plugin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take());
        child.wait_with_output().unwrap()
    };

    std::fs::write(
        &plugin,
        format!("--[[rigpanel\n{manifest}\n]]\nrigpanel.log('info', 'offline')\n{demo}"),
    )
    .unwrap();
    let out = run();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .starts_with("plugin_id: example.pureaural-demo")
    );

    std::fs::write(
        &plugin,
        format!("--[[rigpanel\n{manifest}\n]]\nerror('failed init')\n"),
    )
    .unwrap();
    let out = run();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
}

#[test]
fn check_validates_log_arguments_even_at_error_threshold() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("log-arguments.rgp.luau");
    let (manifest, demo) = demo_parts();
    for (arguments, invalid_argument) in [
        (r#""INFO", "msg""#, "invalid RigPanel log level"),
        (r#""debug", 7"#, "RigPanel log message must be a string"),
    ] {
        std::fs::write(
            &plugin,
            format!("--[[rigpanel\n{manifest}\n]]\nrigpanel.log({arguments})\n{demo}"),
        )
        .unwrap();
        let out = check(data.path(), &plugin, &["--log-level", "error"]);
        assert_eq!(out.status.code(), Some(1), "{arguments}");
        assert!(out.stdout.is_empty(), "{arguments}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("InvalidDescriptor"), "{stderr}");
        assert!(
            stderr.contains("plugin.rgp.luau:") && stderr.contains(invalid_argument),
            "{stderr}"
        );
    }
}

#[test]
fn check_diagnostics_point_to_the_physical_single_file_line_and_zip_chunk_line() {
    let data = tempfile::tempdir().unwrap();
    let (manifest, _) = demo_parts();

    let prefix = format!("--[[rigpanel\n{manifest}\n]]\n");
    let filename = "location.rgp.luau";
    let init_failure = "-- init\nerror('init-location-marker')\n";
    let location = prefix.lines().count() + 2;
    for newline in ["\n", "\r\n"] {
        let plugin = data.path().join(filename);
        std::fs::write(
            &plugin,
            format!("{prefix}{init_failure}").replace('\n', newline),
        )
        .unwrap();
        let out = check(data.path(), &plugin, &[]);
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains(&format!("plugin.rgp.luau:{location}")),
            "{stderr}"
        );
        assert!(
            stderr.contains("init-location-marker") && stderr.contains("InvalidDescriptor"),
            "{stderr}"
        );
        assert!(!stderr.contains(filename), "{stderr}");
    }

    let plugin = data.path().join("another-name.rgp");
    write_archive(&plugin, &manifest, "-- syntax\nlocal invalid = )\n", &[]);
    let out = check(data.path(), &plugin, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("plugin.luau:2") && stderr.contains("InvalidDescriptor"),
        "{stderr}"
    );
    assert!(
        !stderr.contains(&data.path().display().to_string()),
        "{stderr}"
    );
}

#[test]
fn fixture_checks_all_three_capabilities_and_reports_a_bad_round_trip() {
    let data = tempfile::tempdir().unwrap();
    let plugin = demo("pureaural-demo.rgp.luau");
    let fixture = demo("pureaural-demo.fixture.json");
    let run = |fixture: &Path| {
        cli(
            data.path(),
            &[
                OsStr::new("plugin"),
                OsStr::new("test"),
                plugin.as_os_str(),
                OsStr::new("--fixture"),
                fixture.as_os_str(),
            ],
        )
    };
    let output = ok(run(&fixture));
    for capability in [
        "device.firmware_version",
        "audio.device.volume",
        "audio.output.gain",
    ] {
        assert!(
            output
                .lines()
                .any(|line| line == format!("{capability}：通过")),
            "{output}"
        );
    }

    let bad = data.path().join("wrong-frame.json");
    let body = std::fs::read_to_string(fixture).unwrap();
    assert!(body.contains("4b01850119"));
    std::fs::write(&bad, body.replace("4b01850119", "4b0185011a")).unwrap();
    let out = run(&bad);
    assert!(!out.status.success());
    let output = String::from_utf8(out.stdout).unwrap();
    assert!(output.contains("audio.device.volume：失败"), "{output}");
    assert!(output.contains("audio.output.gain：通过"), "{output}");
    assert!(!data.path().join("RigPanel").exists());
}

#[test]
fn trace_reports_actual_candidate_decisions_and_the_first_send_difference() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("trace.rgp.luau");
    let (manifest, demo_source) = demo_parts();
    let source = demo_source.replace(
        "    return hid.query(request, function(report)\n",
        "    return hid.query(request, function(report)\n\
         if opcode == VERSION and buffer.readu8(report, 2) == GAIN then\n\
             rigpanel.log('info', 'firmware-rejection-probe')\n\
         end\n",
    );
    std::fs::write(&plugin, format!("--[[rigpanel\n{manifest}\n]]\n{source}")).unwrap();

    let template = std::fs::read(demo("pureaural-demo.fixture.json")).unwrap();
    let mut body: serde_json::Value = serde_json::from_slice(&template).unwrap();
    let firmware = &mut body["cases"][0];
    let candidates = firmware["exchanges"][0]["query"]["replies"]
        .as_array_mut()
        .unwrap();
    let hit = candidates[1].clone();
    candidates.insert(0, format!("4a8019{}", "00".repeat(61)).into());
    firmware["inspect_exchanges"] = serde_json::json!([
        {"query": {"request": "4b800c", "replies": [hit]}}
    ]);
    body["cases"][1]["exchanges"][2]["send"]["request"] = "4b0185011a".into();
    let fixture = data.path().join("trace.json");
    std::fs::write(&fixture, serde_json::to_vec(&body).unwrap()).unwrap();

    let plain = test_fixture(data.path(), &plugin, &fixture, &["--log-level", "trace"]);
    assert_eq!(plain.status.code(), Some(1));
    let stderr = String::from_utf8(plain.stderr).unwrap();
    assert!(!stderr.contains("HID Trace"), "{stderr}");

    let traced = test_fixture(data.path(), &plugin, &fixture, &["--trace"]);
    assert_eq!(traced.status.code(), Some(1));
    assert_eq!(traced.stdout, plain.stdout);
    let stderr = String::from_utf8(traced.stderr).unwrap();
    assert!(stderr.contains("HID Trace"), "{stderr}");
    assert_eq!(
        stderr.matches("firmware-rejection-probe").count(),
        1,
        "{stderr}"
    );
    let positions = ["matches=skipped", "matches=false", "matches=true"].map(|event| {
        stderr
            .find(event)
            .unwrap_or_else(|| panic!("{event}: {stderr}"))
    });
    assert!(
        positions[0] < positions[1] && positions[1] < positions[2],
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("send") && line.contains("4b01850119")),
        "{stderr}"
    );
    assert!(
        stderr.lines().any(|line| {
            line.contains("diff offset=4")
                && line.contains("4b01850119")
                && line.contains("4b0185011a")
        }),
        "{stderr}"
    );
}

#[test]
fn trace_marks_truncation_without_losing_the_first_difference() {
    let data = tempfile::tempdir().unwrap();
    let plugin = demo("pureaural-demo.rgp.luau");
    let template = std::fs::read(demo("pureaural-demo.fixture.json")).unwrap();
    let mut body: serde_json::Value = serde_json::from_slice(&template).unwrap();
    let candidates = body["cases"][0]["exchanges"][0]["query"]["replies"]
        .as_array_mut()
        .unwrap();
    let hit = candidates[1].clone();
    *candidates = vec![candidates[0].clone(); 110];
    candidates.push(hit);
    body["cases"][1]["exchanges"][2]["send"]["request"] = "4b0185011a".into();
    let fixture = data.path().join("many-candidates.json");
    std::fs::write(&fixture, serde_json::to_vec(&body).unwrap()).unwrap();

    let out = test_fixture(data.path(), &plugin, &fixture, &["--trace"]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("device.firmware_version：通过"), "{stdout}");
    assert!(stdout.contains("audio.device.volume：失败"), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("截断"), "{stderr}");
    assert!(stderr.contains("diff offset=4"), "{stderr}");
    assert!(stderr.matches("matches=false").count() < 96, "{stderr}");
}

#[test]
fn trace_explains_fixture_exchange_failures_and_nonmatching_inputs() {
    let data = tempfile::tempdir().unwrap();
    let plugin = demo("pureaural-demo.rgp.luau");
    let mut body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(demo("pureaural-demo.fixture.json")).unwrap())
            .unwrap();
    let exchanges = &mut body["cases"][0]["exchanges"];
    let original = exchanges[0].clone();
    let reply = original["query"]["replies"][1].clone();
    let query = |replies: serde_json::Value| serde_json::json!({"query": {"request": "4b800c", "replies": replies}});
    let fixture = data.path().join("invalid-exchanges.json");
    for (exchanges, phase_and_error, message) in [
        (
            serde_json::json!([]),
            "读取，InvalidResponse",
            "额外的 query 调用",
        ),
        (
            serde_json::json!([{"send": {"request": "4b800c"}}]),
            "读取，InvalidResponse",
            "交换类型不符",
        ),
        (
            serde_json::json!([&original, &original]),
            "报文交换，InvalidResponse",
            "未耗尽交换 count=1",
        ),
        (
            serde_json::json!([query(serde_json::json!([]))]),
            "读取，TimedOut",
            "模拟查询超时",
        ),
        (
            serde_json::json!([query(serde_json::json!(["4b80", &reply]))]),
            "读取，InvalidResponse",
            "input len=2 4b80 matches=error",
        ),
    ] {
        body["cases"][0]["exchanges"] = exchanges;
        std::fs::write(&fixture, serde_json::to_vec(&body).unwrap()).unwrap();
        let out = test_fixture(data.path(), &plugin, &fixture, &["--trace"]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains(&format!(
                "device.firmware_version：失败（{phase_and_error}）"
            )),
            "{stdout}"
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(message), "{stderr}");
    }
}

#[test]
fn test_reports_vm_stack_and_match_error_without_changing_the_case_summary() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("callback.rgp");
    let (manifest, demo_source) = demo_parts();
    let source = demo_source.replace(
        "    return hid.query(request, function(report)\n",
        "    return hid.query(request, function(report)\n\
         if opcode == VERSION and buffer.readu8(report, 2) == GAIN then\n\
             local function fail_match()\n\
                 error('callback-location-marker')\n\
             end\n\
             fail_match()\n\
         end\n",
    );
    let error_line = source
        .lines()
        .position(|line| line.contains("error('callback-location-marker')"))
        .unwrap()
        + 1;
    write_archive(&plugin, &manifest, &source, &[]);

    let fixture = demo("pureaural-demo.fixture.json");
    let out = test_fixture(data.path(), &plugin, &fixture, &["--trace"]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("device.firmware_version：失败（读取，InvalidResponse）"),
        "{stdout}"
    );
    assert!(stdout.contains("audio.output.gain：通过"), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(&format!("plugin.luau:{error_line}"))
            && stderr.contains("callback-location-marker")
            && stderr.contains("matches=error"),
        "{stderr}"
    );
    assert!(stderr.contains("at plugin.luau:"), "{stderr}");
}

#[test]
fn check_keeps_large_input_outside_the_device_ipc_limit() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("大文件.rgp.luau");
    let source = std::fs::read_to_string(demo("pureaural-demo.rgp.luau")).unwrap();
    let source = format!("{source}\n--{}\n", "x".repeat(48 * 1024));
    std::fs::write(&plugin, source).unwrap();
    let out = cli(
        data.path(),
        &[
            OsStr::new("plugin"),
            OsStr::new("check"),
            plugin.as_os_str(),
        ],
    );
    assert!(ok(out).contains("example.pureaural-demo"));
}

#[test]
fn check_times_out_a_nonterminating_module() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("loop.rgp.luau");
    let (manifest, _) = demo_parts();
    std::fs::write(
        &plugin,
        format!("--[[rigpanel\n{manifest}\n]]\nwhile true do end\n"),
    )
    .unwrap();
    let out = cli(
        data.path(),
        &[
            OsStr::new("plugin"),
            OsStr::new("check"),
            plugin.as_os_str(),
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("TimedOut"));
    assert!(out.stdout.is_empty());
}

#[test]
fn check_accepts_zip_and_validates_its_module_exports() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("demo.rgp");
    let (manifest, source) = demo_parts();
    write_archive(&plugin, &manifest, &source, &[]);
    assert!(ok(check(data.path(), &plugin, &[])).contains("example.pureaural-demo"));

    write_archive(
        &plugin,
        &manifest,
        "return { read = function() end, encode = 'diagnostic-marker' }",
        &[],
    );
    let out = check(data.path(), &plugin, &[]);
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("InvalidDescriptor"), "{error}");
    assert!(!error.contains("diagnostic-marker"), "{error}");
}

const DIRECT_PEQ_MANIFEST: &str =
    include_str!("../../../plugins/examples/pureaural-peq-direct/manifest.toml");
const DIRECT_PEQ_SOURCE: &str =
    include_str!("../../../plugins/examples/pureaural-peq-direct/plugin.luau");

fn grouped_peq_presets() -> serde_json::Value {
    let existing: serde_json::Value = serde_json::from_str(include_str!(
        "../../../plugins/examples/pureaural-peq-direct/presets/synthetic.json"
    ))
    .unwrap();
    let curve = &existing["presets"][0]["curve"];
    serde_json::json!({
        "version": 2,
        "sample_rate_hz": 96000,
        "groups": [
            { "id": "game" },
            { "id": "voice", "label": "对白" },
            { "id": "music" },
            { "id": "flat", "label": "平直" }
        ],
        "presets": [
            { "name": "音乐示例", "group": "music", "curve": curve },
            { "name": "游戏示例", "group": "game", "curve": curve },
            { "name": "平直示例", "group": "flat", "curve": curve },
            { "name": "对白示例", "group": "voice", "curve": curve }
        ]
    })
}

#[test]
fn grouped_peq_presets_pass_check_and_offline_fixture() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("grouped-peq.rgp");
    let presets = serde_json::to_vec(&grouped_peq_presets()).unwrap();
    write_archive(
        &plugin,
        DIRECT_PEQ_MANIFEST,
        DIRECT_PEQ_SOURCE,
        &[("presets/synthetic.json", &presets)],
    );
    assert_peq_example_checks_offline(data.path(), &plugin);
}

#[test]
fn legacy_peq_presets_still_pass_check_and_offline_fixture() {
    let data = tempfile::tempdir().unwrap();
    let plugin = demo("pureaural-peq-direct.rgp");
    assert_peq_example_checks_offline(data.path(), &plugin);
}

fn assert_peq_example_checks_offline(data: &Path, plugin: &Path) {
    let report = ok(check(data, plugin, &[]));
    assert!(report.contains("plugin_id: example.pureaural-peq-direct"));
    assert!(report.lines().any(|line| line.trim() == "audio.eq.peq"));

    let fixture = demo("pureaural-peq-direct.fixture.json");
    let report = ok(test_fixture(data, plugin, &fixture, &[]));
    assert!(report.lines().any(|line| line == "audio.eq.peq：通过"));
    assert!(!data.join("RigPanel").exists());
}

#[test]
fn check_preflights_grouped_peq_presets_before_initializing_luau() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("invalid-grouped-peq.rgp");
    let mut duplicate_name = grouped_peq_presets();
    duplicate_name["presets"][0]["name"] = serde_json::json!("Example");
    duplicate_name["presets"][1]["name"] = serde_json::json!("eXAMPLE");
    let mut unknown_group = grouped_peq_presets();
    let mut orphan = unknown_group["presets"][0].clone();
    orphan["name"] = serde_json::json!("未声明分组示例");
    orphan["group"] = serde_json::json!("undeclared");
    unknown_group["presets"]
        .as_array_mut()
        .unwrap()
        .push(orphan);
    for (presets, diagnostic) in [
        (duplicate_name, "plugin preset names must be unique"),
        (
            unknown_group,
            "plugin preset references an undeclared group",
        ),
    ] {
        let presets = serde_json::to_vec(&presets).unwrap();
        write_archive(
            &plugin,
            DIRECT_PEQ_MANIFEST,
            "error('resources-before-vm')",
            &[("presets/synthetic.json", &presets)],
        );
        assert_resource_failure(
            check(data.path(), &plugin, &[]),
            &format!("包内均衡器预设不符合要求（{diagnostic}）"),
        );
    }
}

#[test]
fn check_preflights_declared_resources_before_initializing_luau() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("resources.rgp");
    let (manifest, source) = demo_parts();
    let manifest = manifest.replace("schema_version = 1", "schema_version = 2\nversion = \"1\"");
    let png = hex::decode(concat!(
        "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489",
        "0000000d49444154789c6310314a390100027b0173704738320000000049454e44ae426082"
    ))
    .unwrap();
    let webp =
        hex::decode("524946461e000000574542505650384c110000002f000000100750995294acc88188e87f0000")
            .unwrap();
    for (path, pixels) in [("assets/device.png", png), ("assets/device.webp", webp)] {
        let manifest = format!("device_image = \"{path}\"\n{manifest}");
        write_archive(&plugin, &manifest, &source, &[(path, &pixels)]);
        assert!(ok(check(data.path(), &plugin, &[])).contains("example.pureaural-demo"));

        let mut invalid = pixels;
        if path.ends_with(".png") {
            invalid[41] = 0; // Keep PNG structure and dimensions, corrupt IDAT.
        } else {
            invalid[25..37].fill(0xff); // Keep RIFF layout and VP8L dimension fields.
        }
        write_archive(
            &plugin,
            &manifest,
            "error('resources-before-vm')",
            &[(path, &invalid)],
        );
        assert_resource_failure(check(data.path(), &plugin, &[]), "包内设备图");
    }

    let path = "presets/bad.json";
    write_archive(
        &plugin,
        &format!("eq_presets = \"{path}\"\n{manifest}"),
        "error('resources-before-vm')",
        &[(
            path,
            br#"{"version":1,"sample_rate_hz":48000,"presets":[]}"#,
        )],
    );
    assert_resource_failure(check(data.path(), &plugin, &[]), "包内均衡器预设");
}

fn assert_resource_failure(out: Output, resource_kind: &str) {
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(resource_kind), "{stderr}");
    assert!(!stderr.contains("resources-before-vm"), "{stderr}");
    assert!(!stderr.contains("InvalidDescriptor"), "{stderr}");
}

#[test]
fn external_plugins_reject_install_and_point_to_grant_direct() {
    let data = tempfile::tempdir().unwrap();
    let id = OsStr::new("example.pureaural-demo");
    let root = data.path().join("RigPanel");
    let packages = root.join("plugins");
    std::fs::create_dir_all(&packages).unwrap();
    std::fs::copy(
        demo("pureaural-demo.rgp.luau"),
        packages.join("demo.rgp.luau"),
    )
    .unwrap();

    let install = OsStr::new("install");
    let omitted = cli(data.path(), &[install, id]);
    assert!(!omitted.status.success());
    let error = String::from_utf8(omitted.stderr).unwrap();
    assert!(error.contains("grant-direct"), "{error}");

    let stale = "0".repeat(64);
    let out = cli(
        data.path(),
        &[install, id, OsStr::new("--sha256"), OsStr::new(&stale)],
    );
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("grant-direct"), "{error}");
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn test_rejects_a_broken_inspect_export_when_firmware_read_is_valid() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("bad-inspect.rgp.luau");
    let (manifest, source) = demo_parts();
    assert!(source.contains("inspect = firmware,"));
    let source = source.replace(
        "inspect = firmware,",
        "inspect = function(hid) firmware(hid); return '9.9' end,",
    );
    std::fs::write(&plugin, format!("--[[rigpanel\n{manifest}\n]]\n{source}")).unwrap();
    let fixture = demo("pureaural-demo.fixture.json");
    let out = cli(
        data.path(),
        &[
            OsStr::new("plugin"),
            OsStr::new("test"),
            plugin.as_os_str(),
            OsStr::new("--fixture"),
            fixture.as_os_str(),
        ],
    );
    let output = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success(), "{output}");
    assert!(
        output.contains("device.firmware_version：失败（固件检查，ReadbackMismatch）"),
        "{output}"
    );
    assert!(output.contains("audio.device.volume：通过"), "{output}");
    assert!(output.contains("audio.output.gain：通过"), "{output}");
}

#[test]
fn worker_rejects_retired_slots_one_and_two_and_keeps_generic_pnp_discover() {
    let data = tempfile::tempdir().unwrap();
    let worker_exe =
        Path::new(env!("CARGO_BIN_EXE_rigpanel-cli")).with_file_name("rigpanel-worker.exe");
    assert!(
        worker_exe.is_file(),
        "missing sibling {}",
        worker_exe.display()
    );
    for frame in [
        &b"RGP1\x02\x01"[..],     // retired Health(1)
        &b"RGP1\x02\x02"[..],     // retired Health(2)
        &b"RGP1\x03\x01"[..],     // retired Inspect(1)
        &b"RGP1\x03\x02"[..],     // retired Inspect(2)
        &b"RGP2\x04\x01\0\0"[..], // retired Control(1)
        &b"RGP2\x04\x02\0\0"[..], // retired Control(2)
    ] {
        let mut child = Command::new(&worker_exe)
            .env("LOCALAPPDATA", data.path())
            .arg("--rigpanel-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(frame).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            !out.status.success(),
            "slot frame {frame:?} was not rejected"
        );
        assert!(out.stdout.is_empty(), "slot frame {frame:?} wrote stdout");
    }

    let mut discover = Command::new(&worker_exe)
        .env("LOCALAPPDATA", data.path())
        .arg("--rigpanel-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    discover
        .stdin
        .take()
        .unwrap()
        .write_all(b"RGP1\x01\x00")
        .unwrap();
    let out = discover.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(out.stdout.starts_with(b"RGP1\x01\x00\0"));
    let len = u16::from_le_bytes([out.stdout[7], out.stdout[8]]) as usize;
    let payload = std::str::from_utf8(&out.stdout[9..9 + len]).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(parsed["version"], 1);
    assert_eq!(parsed["models"].as_array().unwrap().len(), 0);
}

#[test]
fn retired_bundled_cli_commands_are_rejected() {
    let data = tempfile::tempdir().unwrap();
    for args in [
        vec!["install", "nicehck.pureaural"],
        vec!["grant-read", "nicehck.pureaural"],
        vec!["inspect", "nicehck.pureaural"],
        vec!["settings", "nicehck.pureaural"],
        vec!["install", "sony.inzone-h6-air"],
        vec!["inspect", "sony.inzone-h6-air"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .env("LOCALAPPDATA", data.path())
            .args(&args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn restore_fixture_returns_each_changed_setting_to_its_original_value() {
    let change = candidate_fixture();
    let restore: serde_json::Value = serde_json::from_slice(
        &std::fs::read(pureaural_candidate("fixture-restore.json")).unwrap(),
    )
    .unwrap();
    let cases = restore["cases"].as_array().unwrap();
    for forward in change["cases"].as_array().unwrap() {
        let target = &forward["target"];
        let inverse = cases.iter().find(|case| &case["target"] == target).unwrap();
        if let Some(wanted) = forward.get("write") {
            assert_eq!(&inverse["before"], wanted, "{target}");
            assert_eq!(inverse["write"], forward["before"], "{target}");
        } else {
            assert_eq!(inverse["before"], forward["before"], "{target}");
            assert_eq!(inverse.get("write"), None, "{target}");
        }
    }
}

#[test]
fn fault_inject_flags_write_resend_after_timeout_and_exits_nonzero() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("resend.rgp.luau");
    let fixture = data.path().join("resend.fixture.json");
    std::fs::write(
        &plugin,
        r#"--[[rigpanel
schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "test.cli-resend"
device = "CLI Resend Test"
short_name = "Resend"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
  { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = ["read", "adjust"], readback = "exact" },
]
[match]
vid = 0x1234
pid = 0x567a
connection = "usb"
[hid]
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 4
output_bytes = 4
input_report_id = 1
output_report_id = 1
]]
local function match_cmd(cmd)
  return function(buf)
    return buffer.len(buf) == 4 and buffer.readu8(buf, 0) == 1 and buffer.readu8(buf, 1) == cmd
  end
end
return {
  read = function(hid, _key)
    local r = hid.query(buffer.fromstring(string.char(1, 0x80)), match_cmd(0x80))
    return buffer.readu8(r, 2), nil
  end,
  encode = function(_key, value, _ctx)
    return { buffer.fromstring(string.char(1, 0x01, value)) }
  end,
  write = function(hid, _key, _value, frames)
    hid.send(frames[1])
    local ack = hid.try_query(buffer.fromstring(string.char(1, 0x90)), match_cmd(0x90))
    if ack == nil then
      hid.send(frames[1])
    end
  end,
}
"#,
    )
    .unwrap();
    std::fs::write(
        &fixture,
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "cases": [{
                "target": { "standard": "audio.device.volume" },
                "before": { "integer": 10 },
                "write": { "integer": 20 },
                "reject": [{ "integer": 101 }],
                "exchanges": [
                    { "query": { "request": "0180", "replies": ["01800a00"] } },
                    { "send": { "request": "010114" } },
                    { "query": { "request": "0190", "replies": ["01900000"] } },
                    { "query": { "request": "0180", "replies": ["01801400"] } }
                ]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // Baseline passes cleanly.
    let _ = ok(test_fixture(data.path(), &plugin, &fixture, &[]));

    // Fault injection must catch the write resend after clean timeout and exit non-zero.
    let out = test_fixture(data.path(), &plugin, &fixture, &["--fault-inject"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("write_resend"),
        "expected write_resend violation, got stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("after_timeout=true"),
        "expected after_timeout=true flag, got stderr:\n{stderr}"
    );
}
