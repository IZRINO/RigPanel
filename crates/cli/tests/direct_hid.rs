#![cfg(windows)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples")
        .join(name)
}

fn test_trial(data: &Path, fixture: &Path, trace: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"));
    cmd.env("LOCALAPPDATA", data)
        .args(["plugin", "test"])
        .arg(example("pureaural-peq-direct.rgp"))
        .arg("--fixture")
        .arg(fixture);
    if trace {
        cmd.arg("--trace");
    }
    cmd.output().unwrap()
}

#[test]
fn pureaural_peq_trial_runs_the_packaged_v2_fixture() {
    let sandbox = tempfile::tempdir().unwrap();
    let result = test_trial(
        sandbox.path(),
        &example("pureaural-peq-direct.fixture.json"),
        true,
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("audio.eq.peq"));
    assert!(stdout.contains("device.firmware_version"));
    assert!(
        stdout.contains("setting.peq_preset_index：通过"),
        "{stdout}"
    );
    assert!(
        stderr.contains("HID Trace") && stderr.contains("4b8009000000"),
        "{stderr}"
    );
    assert!(!sandbox.path().join("RigPanel/grants").exists());
}

#[test]
fn pureaural_requires_all_ten_bands_to_report_the_same_preset_index() {
    let sandbox = tempfile::tempdir().unwrap();
    let fixture = sandbox.path().join("damaged-peq.fixture.json");
    let original: serde_json::Value =
        serde_json::from_slice(&fs::read(example("pureaural-peq-direct.fixture.json")).unwrap())
            .unwrap();
    for missing in [false, true] {
        let mut damaged = original.clone();
        let case = damaged["cases"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|case| case["target"]["custom"] == "peq_preset_index")
            .expect("the trial fixture must cover the declared setting");
        let exchanges = case["exchanges"].as_array_mut().unwrap();
        assert_eq!(exchanges.len(), 10);
        let replies = exchanges[9]["query"]["replies"].as_array_mut().unwrap();
        if missing {
            replies.clear();
        } else {
            let mut reply = replies[0].as_str().unwrap().to_owned();
            // TTGK active preset index is byte 36. Only change the last band.
            reply.replace_range(72..74, "08");
            replies[0] = serde_json::Value::String(reply);
        }
        fs::write(&fixture, serde_json::to_vec(&damaged).unwrap()).unwrap();
        let out = test_trial(sandbox.path(), &fixture, false);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!out.status.success(), "{stdout}");
        assert!(
            stdout.contains("setting.peq_preset_index：失败（读取，"),
            "{stdout}"
        );
        assert!(stdout.contains("audio.eq.peq：通过"), "{stdout}");
    }
}

#[test]
fn settings_direct_hid_requires_the_exact_fingerprint_and_read_grant_for_a_pure_custom_package() {
    use rigpanel_plugin_api::CapabilityError;
    use rigpanel_plugin_luau::loader::{PackageFormat, parse};

    const ID: &str = "example.direct-custom-settings";
    let sandbox = tempfile::tempdir().unwrap();
    let plugins = sandbox.path().join("RigPanel/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let source = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.direct-custom-settings"
device = "Synthesized Settings"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xffff
pid = 0xffff
connection = "usb"

[hid]
interface = 0
usage_page = 0xfffe
usage = 1
input_bytes = 4
output_bytes = 4
input_report_id = 1
output_report_id = 1

[[settings]]
id = "spatial-hint"
label = "空间提示"
group = "反馈"
type = "bool"
access = "read"
readback = "exact"
]]
return { read = function() return true end }
"#;
    let package = parse(PackageFormat::SingleFile, source.as_bytes()).unwrap();
    assert_eq!(package.manifest().plugin_id, ID);
    fs::write(plugins.join("custom.rgp.luau"), source).unwrap();
    let changed = format!("{source}-- updated package\n");
    let stale_fingerprint = parse(PackageFormat::SingleFile, changed.as_bytes()).unwrap();
    assert_ne!(stale_fingerprint.content_sha256(), package.content_sha256());

    for fingerprint in [stale_fingerprint.content_sha256(), package.content_sha256()] {
        let result = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .env("LOCALAPPDATA", sandbox.path())
            .args(["settings", ID, "--direct-hid", "--sha256", fingerprint])
            .output()
            .unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(!result.status.success(), "{stderr}");
        assert!(
            stderr.contains(rigpanel_presentation::error(
                CapabilityError::PermissionDenied
            )),
            "{stderr}"
        );
        assert!(result.stdout.is_empty());
    }
    assert!(!sandbox.path().join("RigPanel/grants").exists());
}

#[test]
fn grant_direct_refuses_the_confirmation_token_from_a_pipe() {
    let sandbox = tempfile::tempdir().unwrap();
    let plugins = sandbox.path().join("RigPanel/plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let source = include_str!("../../../plugins/examples/pureaural-demo.rgp.luau")
        .replace("0x3302", "0x7777");
    let package = rigpanel_plugin_luau::loader::parse(
        rigpanel_plugin_luau::loader::PackageFormat::SingleFile,
        source.as_bytes(),
    )
    .unwrap();
    std::fs::write(plugins.join("direct.rgp.luau"), source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
        .env("LOCALAPPDATA", sandbox.path())
        .args([
            "grant-direct",
            "example.pureaural-demo",
            "--sha256",
            package.content_sha256(),
            "--allow",
            "read,adjust",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(b"DIRECT\r\n");
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("交互终端")
    );
    assert!(!sandbox.path().join("RigPanel/grants").exists());
}
