#[cfg(windows)]
mod suite {
    use rigpanel_plugin_host::{
        BuiltinPlugin, HostError, discover, health_check, inspect, worker_entry_with,
    };
    use std::{
        fs,
        io::{self, Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::PathBuf,
        process::{Command, ExitCode},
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
