//! CLI developer commands run against packages and synthetic reports only.
#![cfg(windows)]

use std::{
    ffi::OsStr,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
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

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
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
    let write_archive = |source: &str| {
        let mut zip = zip::ZipWriter::new(File::create(&plugin).unwrap());
        zip.start_file("manifest.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("plugin.luau", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
        zip.finish().unwrap();
    };
    let check = || {
        cli(
            data.path(),
            &[
                OsStr::new("plugin"),
                OsStr::new("check"),
                plugin.as_os_str(),
            ],
        )
    };
    write_archive(&source);
    assert!(ok(check()).contains("example.pureaural-demo"));

    write_archive("return { read = function() end, encode = 'diagnostic-marker' }");
    let out = check();
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("InvalidDescriptor"), "{error}");
    assert!(!error.contains("diagnostic-marker"), "{error}");
}

#[test]
fn external_install_requires_the_reviewed_package_hash() {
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
    assert!(error.contains("--sha256"), "{error}");

    let stale = "0".repeat(64);
    let out = cli(
        data.path(),
        &[install, id, OsStr::new("--sha256"), OsStr::new(&stale)],
    );
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("指纹"), "{error}");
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
