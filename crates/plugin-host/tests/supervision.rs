#[cfg(windows)]
mod suite {
    use rigpanel_plugin_host::{
        BuiltinPlugin, HostError, control, discover, health_check, inspect, worker_entry_with,
        worker_entry_with_control,
    };
    use std::{
        fs,
        io::{self, Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::PathBuf,
        process::{Command, ExitCode, Stdio},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    const PLUGIN: BuiltinPlugin = BuiltinPlugin::new(1).unwrap();
    const SECOND: BuiltinPlugin = BuiltinPlugin::new(2).unwrap();
    const CASE: &str = "RIGPANEL_TEST_HOST_CASE";
    const MARKER: &str = "RIGPANEL_TEST_HOST_MARKER";
    const PLAIN: Duration = Duration::from_secs(5);

    fn worker(case: &str) -> ExitCode {
        if let Some(reply) = match case {
            "control-wrong-reply-version" => Some(&b"RGP1\x04\x02\0\0\0"[..]),
            "control-wrong-reply-op" => Some(&b"RGP2\x03\x02\0\0\0"[..]),
            "control-wrong-reply-slot" => Some(&b"RGP2\x04\x01\0\0\0"[..]),
            "control-bad-reply-status" => Some(&b"RGP2\x04\x02\x01\x01\0x"[..]),
            "control-short-reply" => Some(&b"RGP2\x04\x02\0\x01\0"[..]),
            "control-invalid-reply-utf8" => Some(&b"RGP2\x04\x02\0\x01\0\xff"[..]),
            "control-trailing-reply" => Some(&b"RGP2\x04\x02\0\0\0x"[..]),
            "control-too-large-reply" => Some(&b"RGP2\x04\x02\0\x01\x10"[..]),
            _ => None,
        } {
            io::stdin().read_to_end(&mut Vec::new()).unwrap();
            io::stdout().write_all(reply).unwrap();
            return ExitCode::SUCCESS;
        }
        if case == "control-no-stdin" {
            fs::write(
                std::env::var_os(MARKER).unwrap(),
                std::process::id().to_string(),
            )
            .unwrap();
            thread::sleep(Duration::from_secs(8));
            return ExitCode::FAILURE;
        }
        if case == "control" {
            return worker_entry_with_control(
                || Ok("discovered".into()),
                |_| Ok("inspected".into()),
                |slot, request| {
                    assert_eq!(slot, SECOND);
                    match request {
                        "private" => Err("private validation detail".into()),
                        "too-large" => Ok("é".repeat(2049)),
                        _ => Ok(request.into()),
                    }
                },
            )
            .unwrap();
        }
        if matches!(
            case,
            "hang"
                | "bad-version"
                | "flood"
                | "wrong-operation"
                | "wrong-slot"
                | "invalid-utf8"
                | "host-exit"
        ) {
            let mut request = Vec::new();
            io::stdin().read_to_end(&mut request).unwrap();
            fs::write(
                std::env::var_os(MARKER).unwrap(),
                std::process::id().to_string(),
            )
            .unwrap();
            match case {
                "bad-version" => {
                    io::stdout().write_all(b"RGP0\x03\x01\x00\x00\x00").unwrap();
                    io::stdout().flush().unwrap();
                }
                "wrong-operation" => {
                    io::stdout().write_all(b"RGP1\x01\x00\x00\x00\x00").unwrap();
                    return ExitCode::SUCCESS;
                }
                "wrong-slot" => {
                    io::stdout().write_all(b"RGP1\x03\x01\x00\x00\x00").unwrap();
                    return ExitCode::SUCCESS;
                }
                "invalid-utf8" => {
                    io::stdout()
                        .write_all(b"RGP1\x03\x01\x00\x01\x00\xff")
                        .unwrap();
                    return ExitCode::SUCCESS;
                }
                "flood" => {
                    let mut output = request;
                    output.extend_from_slice(&[0, 0, 16]); // claims exactly 4096 bytes
                    output.resize(500_000, b'x');
                    let _ = io::stdout().write_all(&output);
                    return ExitCode::SUCCESS;
                }
                _ => {}
            }
            // Finite deliberately: an unimplemented supervisor should fail, not wedge CI.
            thread::sleep(Duration::from_secs(8));
            return ExitCode::FAILURE;
        }
        worker_entry_with(
            || Ok("device-list".into()),
            |plugin| {
                if plugin == SECOND {
                    return Ok("second device".into());
                }
                assert_eq!(plugin, PLUGIN);
                match case {
                    "panic" => panic!("simulated plugin panic"),
                    "private-error" => Err("secret-serial-number-not-for-ipc".into()),
                    "boundary" => Ok("é".repeat(2048)), // exactly 4096 UTF-8 bytes
                    "too-large" => Ok("x".repeat(4097)),
                    "multibyte-too-large" => Ok("é".repeat(2048) + "x"),
                    "child-limit" => {
                        let child = Command::new(std::env::current_exe().unwrap())
                            .arg("descendant")
                            .status();
                        if child.is_ok_and(|s| s.success()) {
                            return Ok("unexpected descendant".into());
                        }
                        Ok("contained".into())
                    }
                    _ => Ok("read-only status".into()),
                }
            },
        )
        .unwrap()
    }

    fn process_ended(pid: u32) -> bool {
        // Safety: open only the test worker's PID, with wait-only access.
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(ERROR_INVALID_PARAMETER as i32));
            return true;
        }
        // Safety: a successful OpenProcess transfers handle ownership to us.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    fn run_case(case: &str) {
        match case {
            "control-wrong-reply-version"
            | "control-wrong-reply-op"
            | "control-wrong-reply-slot"
            | "control-bad-reply-status"
            | "control-short-reply"
            | "control-invalid-reply-utf8"
            | "control-trailing-reply" => assert!(matches!(
                control(SECOND, "", PLAIN),
                Err(HostError::InvalidResponse)
            )),
            "control-too-large-reply" => assert!(matches!(
                control(SECOND, "", PLAIN),
                Err(HostError::ResponseTooLarge)
            )),
            "control" => {
                let boundary = "é".repeat(2048);
                assert_eq!(control(SECOND, &boundary, PLAIN).unwrap(), boundary);
                assert!(matches!(
                    control(SECOND, &("é".repeat(2048) + "x"), PLAIN),
                    Err(HostError::RequestTooLarge)
                ));
                assert!(matches!(
                    control(SECOND, "private", PLAIN),
                    Err(HostError::OperationFailed)
                ));
                assert!(matches!(
                    control(SECOND, "too-large", PLAIN),
                    Err(HostError::ResponseTooLarge)
                ));
                assert_eq!(inspect(SECOND, PLAIN).unwrap(), "inspected");
            }
            "control-no-stdin" => {
                let start = Instant::now();
                let error = control(SECOND, &"x".repeat(4096), Duration::from_millis(650));
                assert!(matches!(error, Err(HostError::TimedOut)));
                assert!(start.elapsed() < Duration::from_secs(4));
                let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
                let pid: u32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
                assert!(process_ended(pid), "control left its worker alive");
            }
            "normal" => {
                assert_eq!(discover(PLAIN).unwrap(), "device-list");
                assert_eq!(inspect(PLUGIN, PLAIN).unwrap(), "read-only status");
                assert_eq!(inspect(SECOND, PLAIN).unwrap(), "second device");
            }
            "panic" => assert!(matches!(inspect(PLUGIN, PLAIN), Err(HostError::Exited(_)))),
            "hang" | "bad-version" | "flood" => {
                let start = Instant::now();
                let timeout = if case == "hang" {
                    Duration::from_millis(650)
                } else {
                    PLAIN
                };
                let error = inspect(PLUGIN, timeout).unwrap_err();
                assert!(
                    matches!(
                        (case, &error),
                        ("hang", HostError::TimedOut)
                            | ("bad-version", HostError::InvalidResponse)
                            | ("flood", HostError::ResponseTooLarge)
                    ),
                    "unexpected {case} result: {error:?}"
                );
                assert!(start.elapsed() < Duration::from_secs(4));
                let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
                let pid: u32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
                assert!(process_ended(pid), "{case} left its worker alive");
            }
            "host-exit" => {
                let _ = inspect(PLUGIN, Duration::from_secs(20));
            }
            "wrong-operation" | "invalid-utf8" => assert!(matches!(
                inspect(PLUGIN, PLAIN),
                Err(HostError::InvalidResponse)
            )),
            "wrong-slot" => assert!(matches!(
                inspect(SECOND, PLAIN),
                Err(HostError::InvalidResponse)
            )),
            "private-error" => assert!(matches!(
                inspect(PLUGIN, PLAIN),
                Err(HostError::OperationFailed)
            )),
            "too-large" | "multibyte-too-large" => assert!(matches!(
                inspect(PLUGIN, PLAIN),
                Err(HostError::ResponseTooLarge)
            )),
            "boundary" => assert_eq!(inspect(PLUGIN, PLAIN).unwrap(), "é".repeat(2048)),
            "child-limit" => assert_eq!(inspect(PLUGIN, PLAIN).unwrap(), "contained"),
            _ => panic!("unknown test case"),
        }
    }

    struct Marker(PathBuf);

    impl Marker {
        fn unique(label: &str) -> Self {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "rigpanel-test-worker-{}-{label}-{timestamp}.pid",
                std::process::id()
            )))
        }
    }

    impl Drop for Marker {
        fn drop(&mut self) {
            if self.0.exists() {
                fs::remove_file(&self.0).unwrap();
            }
        }
    }

    fn rejects_request(case: &str, frame: &[u8]) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--rigpanel-worker")
            .env(CASE, case)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(frame).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }

    pub fn main() -> ExitCode {
        let case = std::env::var(CASE).unwrap_or_default();
        let arg = std::env::args().nth(1);
        if arg.as_deref() == Some("--rigpanel-worker") {
            return worker(&case);
        }
        if arg.as_deref() == Some("client-case") {
            run_case(&case);
            return ExitCode::SUCCESS;
        }
        if arg.as_deref() == Some("descendant") {
            return ExitCode::SUCCESS;
        }
        for scenario in [
            "normal",
            "panic",
            "hang",
            "bad-version",
            "wrong-operation",
            "wrong-slot",
            "invalid-utf8",
            "flood",
            "private-error",
            "boundary",
            "too-large",
            "multibyte-too-large",
            "child-limit",
            "control",
            "control-no-stdin",
            "control-wrong-reply-version",
            "control-wrong-reply-op",
            "control-wrong-reply-slot",
            "control-bad-reply-status",
            "control-short-reply",
            "control-invalid-reply-utf8",
            "control-trailing-reply",
            "control-too-large-reply",
        ] {
            let marker = Marker::unique(scenario);
            let result = Command::new(std::env::current_exe().unwrap())
                .arg("client-case")
                .env(CASE, scenario)
                .env(MARKER, &marker.0)
                .status()
                .unwrap();
            assert!(result.success(), "{scenario} failed");
            health_check(PLUGIN, PLAIN)
                .expect("host can start a healthy worker after the scenario");
            println!("passed: {scenario}");
        }
        for frame in [
            &b"RGP2\x04\x00\0\0"[..],       // zero slot
            &b"RGP2\x03\x02\0\0"[..],       // wrong operation
            &b"RGP2\x04\x02\x01\x10"[..],   // declared body too large
            &b"RGP2\x04\x02\x01\0"[..],     // truncated body
            &b"RGP2\x04\x02\x01\0\xff"[..], // invalid UTF-8
            &b"RGP2\x04\x02\0\0x"[..],      // trailing data
            &b"RGP1\x03\x02x"[..],          // legacy trailing data
        ] {
            rejects_request("control", frame);
        }
        rejects_request("normal", b"RGP2\x04\x02\0\0");
        println!("passed: malformed requests");
        let marker = Marker::unique("host-exit");
        let mut host = Command::new(std::env::current_exe().unwrap())
            .arg("client-case")
            .env(CASE, "host-exit")
            .env(MARKER, &marker.0)
            .spawn()
            .unwrap();
        let start = Instant::now();
        let pid = loop {
            if let Some(pid) = fs::read_to_string(&marker.0)
                .ok()
                .and_then(|s| s.parse().ok())
            {
                break Some(pid);
            }
            if start.elapsed() > PLAIN {
                break None;
            }
            thread::sleep(Duration::from_millis(10));
        };
        host.kill().unwrap();
        host.wait().unwrap();
        let pid = pid.expect("test worker did not start");
        let start = Instant::now();
        while !process_ended(pid) && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(process_ended(pid), "worker survived host termination");
        println!("passed: host-exit");
        ExitCode::SUCCESS
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
