//! Opt-in USB device checks. Each uses a private temp grant store.
#![cfg(windows)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
        .env("LOCALAPPDATA", data)
        .args(args)
        .output()
        .unwrap()
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "requires one USB-connected NICEHCK PureAural; checks empty discovery then imported scan without writing grants"]
fn pureaural_external_discovery_requires_import_and_direct_authorization() {
    let data = tempfile::tempdir().unwrap();
    let empty_scan = ok(cli(data.path(), &["scan"]));
    assert!(
        empty_scan.contains("未发现已导入的设备插件。"),
        "{empty_scan}"
    );
    assert!(!data.path().join("RigPanel").exists());

    let plugins = data.path().join("RigPanel/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp");
    fs::copy(&candidate, plugins.join("nicehck.pureaural.rgp")).unwrap();

    let scan = ok(cli(data.path(), &["scan"]));
    assert!(
        scan.lines()
            .any(|line| line == "nicehck.pureaural | NICEHCK PureAural | USB-C | 在线 | 未授权"),
        "{scan}"
    );
    let denied = cli(
        data.path(),
        &[
            "inspect",
            "nicehck.pureaural",
            "--direct-hid",
            "--sha256",
            "7d3b414df882bb6d754ff161ab10a58b7a21d0ae8fbb6ce387424ac2895cae25",
        ],
    );
    assert!(!denied.status.success() && denied.stdout.is_empty());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("未开启这项权限"));
}
