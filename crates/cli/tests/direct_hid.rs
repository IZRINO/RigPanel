#![cfg(windows)]

use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn pureaural_peq_trial_runs_the_packaged_v2_fixture() {
    let sandbox = tempfile::tempdir().unwrap();
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/examples");
    let result = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
        .env("LOCALAPPDATA", sandbox.path())
        .args(["plugin", "test"])
        .arg(examples.join("pureaural-peq-direct.rgp"))
        .arg("--fixture")
        .arg(examples.join("pureaural-peq-direct.fixture.json"))
        .arg("--trace")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("audio.eq.peq"));
    assert!(stdout.contains("device.firmware_version"));
    assert!(
        stderr.contains("HID Trace") && stderr.contains("4b8009000000"),
        "{stderr}"
    );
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
