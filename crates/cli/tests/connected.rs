//! Opt-in test on an attached H6 Air USB audio box. Uses a private temp grant store.
#![cfg(windows)]

use std::process::{Command, Output};

#[test]
#[ignore = "requires a USB-connected H6 Air audio box"]
fn first_launch_install_inspect_remove() {
    let data = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .env("LOCALAPPDATA", data.path())
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |out: Output| {
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let id = "sony.inzone-h6-air";
    let scan = ok(run(&["scan"]));
    assert!(scan.contains(id) && scan.contains("未安装"));
    assert!(!run(&["inspect", id]).status.success());
    ok(run(&["install", id]));
    assert!(ok(run(&["scan"])).contains("已安装"));
    let status = ok(run(&["inspect", id]));
    assert!(status.contains("音频盒") && status.contains("端点"));
    println!("{scan}\n{status}");
    ok(run(&["remove", id]));
    assert!(!run(&["inspect", id]).status.success());
}
