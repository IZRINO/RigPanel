//! Developer watch behavior through the Windows CLI and real file notifications.
#![cfg(windows)]

use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS, SetFileShortNameW},
    System::Pipes::{PIPE_NOWAIT, PIPE_WAIT, SetNamedPipeHandleState},
};

#[path = "watch/console.rs"]
mod console;

const DEMO_PACKAGE: &str = include_str!("../../../plugins/examples/pureaural-demo.rgp.luau");
const DEMO_FIXTURE: &str = include_str!("../../../plugins/examples/pureaural-demo.fixture.json");

struct Watch {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Watch {
    fn start(root: &Path, package: &Path, flags: &[&str]) -> Self {
        let stdout = File::create(root.join("watch-stdout.txt")).unwrap();
        Self::start_with_stdout(root, package, flags, stdout.into())
    }

    fn start_with_stdout(root: &Path, package: &Path, flags: &[&str], output: Stdio) -> Self {
        let stderr = File::create(root.join("watch-stderr.txt")).unwrap();
        Self::start_with_streams(root, package, flags, output, stderr.into())
    }

    fn start_with_streams(
        root: &Path,
        package: &Path,
        flags: &[&str],
        output: Stdio,
        errors: Stdio,
    ) -> Self {
        let stdout = root.join("watch-stdout.txt");
        let stderr = root.join("watch-stderr.txt");
        let child = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .env("LOCALAPPDATA", root)
            .args(["plugin", "watch"])
            .arg(package)
            .args(flags)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .unwrap();
        Self {
            child,
            stdout,
            stderr,
        }
    }

    fn output(&self) -> (String, String) {
        let read = |path| String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
        (read(&self.stdout), read(&self.stderr))
    }

    fn wait_for(&mut self, condition: impl Fn(&str, &str) -> bool) -> (String, String) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let (stdout, stderr) = self.output();
            if condition(&stdout, &stderr) {
                return (stdout, stderr);
            }
            let status = self.child.try_wait().unwrap();
            assert!(
                status.is_none() && Instant::now() < deadline,
                "watch status: {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_exit(&mut self) -> i32 {
        self.exit_within(Duration::from_secs(20))
            .unwrap_or_else(|| {
                panic!("watch did not exit, {:?}", self.output());
            })
    }

    fn exit_within(&mut self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn full_pipe() -> (io::PipeReader, io::PipeWriter, usize) {
    let (reader, mut writer) = io::pipe().unwrap();
    fn set_mode(writer: &io::PipeWriter, mode: u32) {
        // SAFETY: a live pipe writer and a readable mode flag.
        let ok = unsafe {
            SetNamedPipeHandleState(
                writer.as_raw_handle(),
                &mode,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }
    set_mode(&writer, PIPE_NOWAIT);
    let mut written = 0;
    // A message can return zero when it does not entirely fit. Fill any
    // remaining capacity with progressively smaller writes down to one byte.
    for size in [1024, 64, 1] {
        loop {
            let count = writer.write(&[0; 1024][..size]).unwrap();
            written += count;
            assert!(written < 1024 * 1024, "test pipe did not fill");
            if count == 0 {
                break;
            }
        }
    }
    set_mode(&writer, PIPE_WAIT);
    assert!(written > 0);
    (reader, writer, written)
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn package(id: &str, script_prefix: &str) -> String {
    let source = DEMO_PACKAGE.replace("\r\n", "\n");
    let (manifest, script) = source.split_once("\n]]\n").unwrap();
    let manifest = manifest.replace("example.pureaural-demo", id);
    format!("{manifest}\n]]\n{script_prefix}\n{script}")
}

#[test]
fn watch_checks_immediately_and_ignores_unrelated_files_without_a_fixture() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    let first = package("test.first", r#"rigpanel.log("debug", "watch debug")"#);
    fs::write(&plugin, first).unwrap();

    let mut watch = Watch::start(data.path(), &plugin, &[]);
    watch.wait_for(|stdout, stderr| {
        stdout.contains("plugin_id: test.first") && stderr.contains("[debug] watch debug")
    });

    fs::write(data.path().join("other.rgp.luau"), DEMO_PACKAGE).unwrap();
    thread::sleep(Duration::from_millis(850));
    let (stdout, stderr) = watch.output();
    assert_eq!(stdout.matches("content_sha256:").count(), 1, "{stdout}");
    assert!(!stdout.contains("：通过"), "{stdout}");
    assert!(!stderr.contains("HID Trace"), "{stderr}");
}

#[test]
fn watch_with_a_fixture_checks_then_tests_changes_in_either_parent() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    fs::write(&plugin, package("test.first", "")).unwrap();
    let fixtures = data.path().join("fixtures");
    fs::create_dir(&fixtures).unwrap();
    let fixture = fixtures.join("offline.json");
    fs::write(&fixture, DEMO_FIXTURE).unwrap();

    let mut watch = Watch::start(
        data.path(),
        &plugin,
        &["--fixture", fixture.to_str().unwrap()],
    );
    watch.wait_for(|stdout, stderr| {
        stdout.matches("audio.output.gain：通过").count() == 1 && stderr.contains("HID Trace")
    });
    fs::write(
        &fixture,
        DEMO_FIXTURE.replacen("\"4b800c\"", "\"4b800d\"", 1),
    )
    .unwrap();
    watch.wait_for(|stdout, stderr| {
        stdout.contains("device.firmware_version：失败") && stderr.contains("diff offset=2")
    });
    fs::write(&fixture, DEMO_FIXTURE).unwrap();
    watch.wait_for(|stdout, _| stdout.matches("device.firmware_version：通过").count() == 2);

    let (before, stderr_before) = watch.output();
    fs::write(
        &plugin,
        package("test.broken", "error('broken watch check')"),
    )
    .unwrap();
    watch.wait_for(|_, stderr| stderr.contains("Luau 模块检查失败"));
    assert_eq!(watch.output().0, before);
    let trace_count = stderr_before.matches("HID Trace").count();
    assert_eq!(watch.output().1.matches("HID Trace").count(), trace_count);

    fs::write(&plugin, package("test.repaired", "")).unwrap();
    let (stdout, stderr) = watch.wait_for(|stdout, stderr| {
        stdout.matches("plugin_id: test.repaired").count() == 2
            && stdout.matches("device.firmware_version：通过").count() == 3
            && stderr.matches("HID Trace").count() == trace_count + 1
    });
    assert_eq!(stdout.matches("content_sha256:").count(), 4, "{stdout}");
    assert!(stderr.contains("broken watch check"), "{stderr}");
}

#[test]
fn watch_checks_and_retests_the_v3_preset_index() {
    let data = tempfile::tempdir().unwrap();
    let package = data.path().join("device.rgp");
    let fixture = data.path().join("direct.fixture.json");
    fs::write(
        &package,
        include_bytes!("../../../plugins/examples/pureaural-peq-direct.rgp"),
    )
    .unwrap();
    let original = include_str!("../../../plugins/examples/pureaural-peq-direct.fixture.json");
    fs::write(&fixture, original).unwrap();
    let mut watch = Watch::start(
        data.path(),
        &package,
        &["--fixture", fixture.to_str().unwrap(), "--no-trace"],
    );
    watch.wait_for(|stdout, _| {
        stdout.contains("  setting.peq_preset_index\n")
            && stdout.contains("setting.peq_preset_index：通过")
    });

    let mut changed: serde_json::Value = serde_json::from_str(original).unwrap();
    let custom = changed["cases"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|case| case["target"]["custom"] == "peq_preset_index")
        .unwrap();
    custom["before"]["integer"] = 8.into();
    fs::write(&fixture, serde_json::to_vec(&changed).unwrap()).unwrap();
    watch.wait_for(|stdout, _| stdout.contains("setting.peq_preset_index：失败（读取，"));
    fs::write(&fixture, original).unwrap();
    watch.wait_for(|stdout, _| stdout.matches("setting.peq_preset_index：通过").count() == 2);
}

#[test]
fn watch_no_trace_preserves_fixture_results_and_explicit_log_level() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    fs::write(
        &plugin,
        package(
            "test.quiet",
            r#"rigpanel.log("debug", "hidden"); rigpanel.log("warn", "shown")"#,
        ),
    )
    .unwrap();
    let fixture = data.path().join("offline.json");
    fs::write(&fixture, DEMO_FIXTURE).unwrap();
    let mut watch = Watch::start(
        data.path(),
        &plugin,
        &[
            "--fixture",
            fixture.to_str().unwrap(),
            "--no-trace",
            "--log-level",
            "warn",
        ],
    );
    let (stdout, stderr) = watch.wait_for(|stdout, _| stdout.contains("audio.output.gain：通过"));
    assert_eq!(stdout.matches("：通过").count(), 3, "{stdout}");
    // The module can be initialized more than once in a fixture run.
    assert!(stderr.contains("[warn] shown"), "{stderr}");
    assert!(
        !stderr.contains("[debug]") && !stderr.contains("HID Trace"),
        "{stderr}"
    );
}

#[test]
fn watch_coalesces_saves_through_atomic_replacement_and_recovers_after_removal() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("设备A.rgp.luau");
    let first = package("test.first", "");
    let second = package("test.second", "");
    let third = package("test.third", "");
    fs::write(&plugin, &first).unwrap();
    let selected = data.path().join("设备a.rgp.luau");

    let mut watch = Watch::start(data.path(), &selected, &[]);
    watch.wait_for(|stdout, _| stdout.contains("plugin_id: test.first"));
    fs::write(&plugin, second).unwrap();
    thread::sleep(Duration::from_millis(35));
    let swap = data.path().join("swap.tmp");
    fs::write(&swap, third).unwrap();
    fs::rename(&swap, &plugin).unwrap();
    watch.wait_for(|stdout, _| stdout.contains("plugin_id: test.third"));

    let removed = data.path().join("removed.tmp");
    fs::rename(&plugin, &removed).unwrap();
    watch.wait_for(|_, stderr| stderr.contains("无法读取插件文件或目录"));
    fs::rename(&removed, &plugin).unwrap();
    let (stdout, _) =
        watch.wait_for(|stdout, _| stdout.matches("plugin_id: test.third").count() == 2);
    assert_eq!(stdout.matches("content_sha256:").count(), 3, "{stdout}");
    assert!(!stdout.contains("test.second"), "{stdout}");
}

#[test]
fn watch_uses_the_frozen_pair_and_coalesces_changes_during_a_round() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    let fixture = data.path().join("offline.json");
    fs::write(
        &plugin,
        package("test.frozen", r#"rigpanel.log("debug", "frozen check")"#),
    )
    .unwrap();
    fs::write(&fixture, DEMO_FIXTURE).unwrap();

    let (reader, writer, padding) = full_pipe();
    let stdout = File::create(data.path().join("watch-stdout.txt")).unwrap();
    let mut watch = Watch::start_with_stdout(
        data.path(),
        &plugin,
        &["--fixture", fixture.to_str().unwrap(), "--no-trace"],
        writer.into(),
    );
    // A full stdout pipe holds the public check summary before the test step.
    // stderr proves the first snapshot's check completed while we make changes.
    watch.wait_for(|_, stderr| stderr.contains("[debug] frozen check"));
    fs::write(&plugin, "invalid intermediate package").unwrap();
    thread::sleep(Duration::from_millis(55));
    fs::write(
        &plugin,
        package(
            "test.reloaded",
            r#"rigpanel.log("debug", "reloaded check")"#,
        )
        .replace("local VERSION = 0x0c", "local VERSION = 0x0d"),
    )
    .unwrap();
    fs::write(&fixture, DEMO_FIXTURE.replace("4b800c", "4b800d")).unwrap();
    thread::sleep(Duration::from_millis(450));
    let (_, stderr) = watch.output();
    assert_eq!(
        stderr.matches("[debug] frozen check").count(),
        1,
        "{stderr}"
    );
    assert!(!stderr.contains("reloaded check"), "{stderr}");

    let drain = thread::spawn(move || {
        let mut reader = reader;
        let mut stdout = stdout;
        assert_eq!(
            io::copy(
                &mut io::Read::take(&mut reader, padding as u64),
                &mut io::sink()
            )
            .unwrap(),
            padding as u64
        );
        io::copy(&mut reader, &mut stdout).unwrap();
    });
    let (stdout, stderr) =
        watch.wait_for(|stdout, _| stdout.matches("audio.output.gain：通过").count() == 2);
    let versions: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("plugin_id: "))
        .collect();
    assert_eq!(
        versions,
        [
            "test.frozen",
            "test.frozen",
            "test.reloaded",
            "test.reloaded"
        ]
    );
    assert!(!stdout.contains("：失败"), "{stdout}\n{stderr}");
    drop(watch);
    drain.join().unwrap();
}

#[test]
fn watch_exits_one_for_invalid_arguments_and_a_lost_parent_listener() {
    let data = tempfile::tempdir().unwrap();
    let target = data.path().join("watched");
    fs::create_dir(&target).unwrap();
    let plugin = target.join("device.rgp.luau");
    fs::write(&plugin, DEMO_PACKAGE).unwrap();

    for flags in [
        &["--log-level", "DEBUG"][..],
        &["--fixture"][..],
        &["--trace"][..],
        &["--no-trace", "--no-trace"][..],
    ] {
        let mut watch = Watch::start(data.path(), &plugin, flags);
        assert_eq!(watch.wait_for_exit(), 1, "{:?}", watch.output());
        assert!(watch.output().0.is_empty());
    }

    let mut watch = Watch::start(data.path(), &plugin, &[]);
    watch.wait_for(|stdout, _| stdout.contains("content_sha256:"));
    fs::rename(&target, data.path().join("moved")).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(&plugin, DEMO_PACKAGE).unwrap();
    assert_eq!(watch.wait_for_exit(), 1, "{:?}", watch.output());
    assert!(watch.output().1.contains("插件文件监听失败"));
    assert_eq!(watch.output().0.matches("content_sha256:").count(), 1);
}

#[test]
fn watch_reports_listener_failure_without_hanging_on_full_stderr() {
    let data = tempfile::tempdir().unwrap();
    let target = data.path().join("watched");
    fs::create_dir(&target).unwrap();
    let plugin = target.join("device.rgp.luau");
    fs::write(&plugin, DEMO_PACKAGE).unwrap();

    let (_reader, writer, _) = full_pipe();
    let stdout = File::create(data.path().join("watch-stdout.txt")).unwrap();
    File::create(data.path().join("watch-stderr.txt")).unwrap();
    let mut watch =
        Watch::start_with_streams(data.path(), &plugin, &[], stdout.into(), writer.into());
    watch.wait_for(|stdout, _| stdout.contains("content_sha256:"));
    fs::rename(&target, data.path().join("moved")).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(&plugin, DEMO_PACKAGE).unwrap();
    assert_eq!(watch.exit_within(Duration::from_secs(2)), Some(1));
}

#[test]
fn watch_observes_changes_through_both_names_of_the_selected_fixture() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    fs::write(&plugin, DEMO_PACKAGE).unwrap();
    let fixture = data.path().join("long offline fixture.json");
    fs::write(&fixture, DEMO_FIXTURE).unwrap();
    let alias = "FIXTUR~1.JSN";
    let short = data.path().join(alias);
    {
        let file = std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&fixture)
            .unwrap();
        let alias: Vec<u16> = alias.encode_utf16().chain(Some(0)).collect();
        // SAFETY: this test owns the fixture and the short name is NUL-terminated.
        let assigned = unsafe { SetFileShortNameW(file.as_raw_handle(), alias.as_ptr()) };
        assert_ne!(assigned, 0, "{}", io::Error::last_os_error());
    }

    let mut watch = Watch::start(
        data.path(),
        &plugin,
        &["--fixture", short.to_str().unwrap(), "--no-trace"],
    );
    watch.wait_for(|stdout, _| stdout.contains("audio.output.gain：通过"));
    fs::write(&fixture, "invalid fixture written through the long name").unwrap();
    let (_, stderr) = watch.wait_for(|_, stderr| stderr.contains("夹具 JSON 格式"));
    assert!(!stderr.contains("插件文件监听失败"), "{stderr}");
    fs::write(&short, DEMO_FIXTURE).unwrap();
    let (stdout, _) =
        watch.wait_for(|stdout, _| stdout.matches("audio.output.gain：通过").count() == 2);
    assert_eq!(stdout.matches("content_sha256:").count(), 3);
}

#[test]
fn watch_ctrl_c_reaps_the_in_flight_worker_and_exits_zero() {
    let data = tempfile::tempdir().unwrap();
    let plugin = data.path().join("device.rgp.luau");
    fs::write(&plugin, package("test.in-flight", "while true do end")).unwrap();
    let mut watch = console::IsolatedWatch::start(data.path());
    let worker = watch.wait_for_worker();
    // A pending file change must not schedule another round after interruption.
    fs::write(&plugin, package("test.queued", "while true do end")).unwrap();
    watch.send_ctrl_c();
    assert_eq!(watch.exit_code(), 0);
    console::assert_exited(&worker);
}

#[test]
fn watch_ctrl_c_exits_even_when_the_stdout_pipe_is_full() {
    let marker = "test-output-blocked";
    if console::is_helper() {
        let data = std::env::current_dir().unwrap();
        let (_reader, writer, _) = full_pipe();
        File::create(data.join("watch-stdout.txt")).unwrap();
        let mut watch =
            Watch::start_with_stdout(&data, &data.join("device.rgp.luau"), &[], writer.into());
        console::ignore_ctrl_c();
        watch.wait_for(|_, stderr| stderr.contains("[debug] before stdout"));
        fs::write(data.join(marker), "").unwrap();
        assert_eq!(watch.wait_for_exit(), 0);
        return;
    }

    let data = tempfile::tempdir().unwrap();
    fs::write(
        data.path().join("device.rgp.luau"),
        package("test.blocked", r#"rigpanel.log("debug", "before stdout")"#),
    )
    .unwrap();
    let mut helper = console::IsolatedWatch::start_helper(
        data.path(),
        "watch_ctrl_c_exits_even_when_the_stdout_pipe_is_full",
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while !data.path().join(marker).exists() {
        assert!(
            Instant::now() < deadline,
            "stdout test did not reach its write"
        );
        thread::sleep(Duration::from_millis(20));
    }
    helper.send_ctrl_c();
    assert_eq!(helper.exit_code(), 0);
}
