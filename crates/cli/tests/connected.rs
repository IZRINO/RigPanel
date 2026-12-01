//! Opt-in USB device checks. Each uses a private temp grant store.
#![cfg(windows)]

use std::{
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
#[ignore = "requires a USB-connected H6 Air audio box"]
fn first_launch_install_inspect_remove() {
    let data = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| cli(data.path(), args);
    let id = "sony.inzone-h6-air";
    let scan = ok(run(&["scan"]));
    assert!(scan.contains(id) && scan.contains("未安装"));
    assert!(!run(&["inspect", id]).status.success());
    ok(run(&["install", id]));
    assert!(ok(run(&["scan"])).contains("已安装"));
    let status = ok(run(&["inspect", id]));
    assert!(status.contains("音频盒") && status.contains("播放") && status.contains("麦克风"));
    assert!(status.contains("此结果不代表声音或麦克风正常。"));
    println!("{scan}\n{status}");
    ok(run(&["remove", id]));
    assert!(!run(&["inspect", id]).status.success());
}

#[test]
#[ignore = "requires one USB-connected NICEHCK PureAural with known firmware 0.5"]
fn pureaural_first_launch_install_inspect_remove() {
    let data = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| cli(data.path(), args);
    let id = "nicehck.pureaural";
    let scan = ok(run(&["scan"]));
    assert!(
        scan.lines()
            .any(|line| line == "nicehck.pureaural | NICEHCK PureAural | USB-C | 在线 | 未安装"),
        "{scan}"
    );
    assert!(!data.path().join("RigPanel").exists());

    let assert_denied = || {
        let denied = run(&["inspect", id]);
        assert!(!denied.status.success() && denied.stdout.is_empty());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("未开启这项权限"));
    };
    assert_denied();
    ok(run(&["install", id]));
    let scan_installed = ok(run(&["scan"]));
    assert!(
        scan_installed
            .lines()
            .any(|line| line == "nicehck.pureaural | NICEHCK PureAural | USB-C | 在线 | 已安装"),
        "{scan_installed}"
    );
    let status = ok(run(&["inspect", id]));
    assert_eq!(status.trim_end(), "设备 1：固件版本 0.5。");
    ok(run(&["remove", id]));
    assert_denied();
    println!("{scan}\n{status}");
}

#[test]
#[ignore = "requires one USB-connected NICEHCK PureAural; performs settings queries only"]
fn pureaural_reads_seven_settings_with_separate_permission() {
    let data = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| cli(data.path(), args);
    let id = "nicehck.pureaural";
    assert!(!run(&["grant-read", id]).status.success());
    ok(run(&["install", id]));
    assert!(!run(&["settings", id]).status.success());
    ok(run(&["grant-read", id]));
    let status = ok(run(&["settings", id]));
    for label in [
        "设备音量",
        "输出增益",
        "功放模式",
        "数字滤波器",
        "麦克风增益",
        "左右声道平衡",
    ] {
        assert!(
            status
                .lines()
                .any(|line| line.starts_with(&format!("{label}：")))
        );
    }
    assert!(
        status
            .lines()
            .any(|line| line.starts_with("均衡器：10 段，全局增益 ")),
        "{status}"
    );
    assert_eq!(status.lines().count(), 7);
    ok(run(&["remove", id]));
    assert!(!run(&["settings", id]).status.success());
    ok(run(&["install", id]));
    assert!(!run(&["settings", id]).status.success());
    ok(run(&["remove", id]));
    println!("{status}");
}
