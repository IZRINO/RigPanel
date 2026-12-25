#[cfg(windows)]
mod suite {
    use rigpanel_plugin_host::{
        BuiltinPlugin, DeviceWorkerKey, ExternalTarget, HostError, MAX_OFFLINE_REQUEST_BYTES,
        MAX_REPLY_BYTES, MAX_REQUEST_BYTES, OfflineCancellation, control_external_with_worker,
        control_with_worker, discover_with_worker, health_check_with_worker,
        inspect_external_with_worker, inspect_with_worker, offline_cancellable_with_worker,
        offline_with_worker, worker_entry_with, worker_entry_with_control,
        worker_entry_with_routes,
    };

    fn self_exe() -> PathBuf {
        std::env::current_exe().unwrap()
    }
    fn health_check(plugin: BuiltinPlugin, timeout: Duration) -> Result<(), HostError> {
        health_check_with_worker(&self_exe(), plugin, timeout)
    }
    fn discover(timeout: Duration) -> Result<String, HostError> {
        discover_with_worker(&self_exe(), timeout)
    }
    fn inspect(plugin: BuiltinPlugin, timeout: Duration) -> Result<String, HostError> {
        inspect_with_worker(&self_exe(), plugin, timeout)
    }
    fn control(plugin: BuiltinPlugin, body: &str, timeout: Duration) -> Result<String, HostError> {
        control_with_worker(&self_exe(), plugin, body, timeout)
    }
    fn inspect_external(
        target: ExternalTarget<'_>,
        timeout: Duration,
    ) -> Result<String, HostError> {
        inspect_external_with_worker(&self_exe(), target, timeout)
    }
    fn control_external(
        target: ExternalTarget<'_>,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        control_external_with_worker(&self_exe(), target, body, timeout)
    }
    fn offline(body: &[u8], timeout: Duration) -> Result<String, HostError> {
        offline_with_worker(&self_exe(), body, timeout)
    }
    fn offline_cancellable(
        body: &[u8],
        timeout: Duration,
        cancellation: &OfflineCancellation,
    ) -> Result<String, HostError> {
        offline_cancellable_with_worker(&self_exe(), body, timeout, cancellation)
    }
    use std::{
        fs::{self, OpenOptions},
        io::{self, Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::PathBuf,
        process::{Command, ExitCode, Output, Stdio},
        ptr, thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        },
    };

    const PLUGIN: BuiltinPlugin = BuiltinPlugin::new(3).unwrap();
    const SECOND: BuiltinPlugin = BuiltinPlugin::new(4).unwrap();
    const CASE: &str = "RIGPANEL_TEST_HOST_CASE";
    const MARKER: &str = "RIGPANEL_TEST_HOST_MARKER";
    const PLAIN: Duration = Duration::from_secs(5);
    const ID: &str = "example.dac";
    const HASH: &str = "072c49bf23f38412c450cb125e861ebb68cea367f76325ed19f707bc66a6857b";

    fn worker(case: &str) -> ExitCode {
        if case == "model-fence" {
            let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
            writeln!(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&marker)
                    .unwrap(),
                "{}",
                std::process::id(),
            )
            .unwrap();
            return worker_entry_with_routes(
                || Ok("discovered".into()),
                |_| Ok("inspected".into()),
                |_, body| {
                    if body == "hold" {
                        let start = Instant::now();
                        let release = marker.with_extension("release");
                        while !release.exists() && start.elapsed() < PLAIN {
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                    Ok("controlled".into())
                },
                |_| Ok("external inspection".into()),
                |_, _| Ok("external control".into()),
                Some(|_: &[u8]| Ok("offline".into())),
            )
            .unwrap();
        }
        if matches!(
            case,
            "routes"
                | "direct-external"
                | "offline-result-too-large"
                | "offline-timeout"
                | "offline-cancel"
                | "offline-exit"
        ) {
            return worker_entry_with_routes(
                || Ok("discovered".into()),
                |_| Ok("inspected".into()),
                |_, _| Ok("controlled".into()),
                |target| {
                    assert_eq!((target.plugin_id(), target.expected_sha256()), (ID, HASH));
                    Ok("external inspection".into())
                },
                |target, body| {
                    assert_eq!((target.plugin_id(), target.expected_sha256()), (ID, HASH));
                    Ok(body.into())
                },
                Some(|body: &[u8]| match case {
                    "direct-external" => {
                        assert_eq!(body, b"fixture");
                        Ok("external test callback ran".into())
                    }
                    "offline-result-too-large" => Err(HostError::ResponseTooLarge),
                    "offline-timeout" | "offline-cancel" => {
                        fs::write(
                            std::env::var_os(MARKER).unwrap(),
                            std::process::id().to_string(),
                        )
                        .unwrap();
                        thread::sleep(Duration::from_secs(8));
                        unreachable!("the supervisor should have terminated this worker")
                    }
                    "offline-exit" => std::process::exit(13),
                    _ => {
                        assert_eq!(body.len(), MAX_OFFLINE_REQUEST_BYTES);
                        assert!(body.iter().all(|&byte| byte == 0xff));
                        Ok("offline".into())
                    }
                }),
            )
            .unwrap();
        }
        if let Some(reply) = match case {
            "control-wrong-reply-version" => Some(&b"RGP1\x04\x04\0\0\0"[..]),
            "control-wrong-reply-op" => Some(&b"RGP2\x03\x04\0\0\0"[..]),
            "control-wrong-reply-slot" => Some(&b"RGP2\x04\x03\0\0\0"[..]),
            "control-bad-reply-status" => Some(&b"RGP2\x04\x04\x01\x01\0x"[..]),
            "control-short-reply" => Some(&b"RGP2\x04\x04\0\x01\0"[..]),
            "control-invalid-reply-utf8" => Some(&b"RGP2\x04\x04\0\x01\0\xff"[..]),
            "control-trailing-reply" => Some(&b"RGP2\x04\x04\0\0\0x"[..]),
            "control-too-large-reply" => Some(&b"RGP2\x04\x04\0\x01\x80"[..]),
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
                        "too-large" => Ok("é".repeat(MAX_REPLY_BYTES / 2 + 1)),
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
                    io::stdout().write_all(b"RGP1\x03\x03\x00\x00\x00").unwrap();
                    return ExitCode::SUCCESS;
                }
                "invalid-utf8" => {
                    io::stdout()
                        .write_all(b"RGP1\x03\x03\x00\x01\x00\xff")
                        .unwrap();
                    return ExitCode::SUCCESS;
                }
                "flood" => {
                    let mut output = request;
                    output.push(0);
                    output.extend_from_slice(&(MAX_REPLY_BYTES as u16).to_le_bytes());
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
                    "boundary" => Ok("é".repeat(MAX_REPLY_BYTES / 2)),
                    "too-large" => Ok("x".repeat(MAX_REPLY_BYTES + 1)),
                    "multibyte-too-large" => Ok("é".repeat(MAX_REPLY_BYTES / 2) + "x"),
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
            "model-fence" => {
                let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
                let locks = marker.with_extension("locks");
                let separate_locks = marker.with_extension("other-locks");
                let release = marker.with_extension("release");
                let model = DeviceWorkerKey::new(0xfffe, std::process::id() as u16, &locks);
                let other = DeviceWorkerKey::new(0xfffd, std::process::id() as u16, &locks);
                let same_model =
                    DeviceWorkerKey::new(0xfffe, std::process::id() as u16, &separate_locks);
                let target = ExternalTarget::new(ID, HASH).unwrap();
                thread::scope(|scope| {
                    let first = scope
                        .spawn(|| model.control_with_worker(&self_exe(), PLUGIN, "hold", PLAIN));
                    let start = Instant::now();
                    while !marker.exists() {
                        assert!(start.elapsed() < PLAIN, "the first worker did not start");
                        thread::sleep(Duration::from_millis(10));
                    }
                    assert!(matches!(
                        model.inspect_with_worker(&self_exe(), SECOND, PLAIN),
                        Err(HostError::CleanupPending)
                    ));
                    assert!(matches!(
                        model.control_external_with_worker(
                            &self_exe(),
                            target,
                            "same model",
                            PLAIN
                        ),
                        Err(HostError::CleanupPending)
                    ));
                    assert!(matches!(
                        model.inspect_external_with_worker(&self_exe(), target, PLAIN),
                        Err(HostError::CleanupPending)
                    ));
                    assert!(matches!(
                        same_model.inspect_with_worker(&self_exe(), SECOND, PLAIN),
                        Err(HostError::CleanupPending)
                    ));
                    assert_eq!(
                        other
                            .inspect_with_worker(&self_exe(), SECOND, PLAIN)
                            .unwrap(),
                        "inspected"
                    );
                    let spawns = fs::read_to_string(&marker).unwrap().lines().count();
                    assert_eq!(spawns, 2, "a competing call spawned a worker");
                    fs::write(&release, []).unwrap();
                    assert_eq!(first.join().unwrap().unwrap(), "controlled");
                });
                assert_eq!(
                    model
                        .inspect_external_with_worker(&self_exe(), target, PLAIN)
                        .unwrap(),
                    "external inspection"
                );
                assert_eq!(offline(b"", PLAIN).unwrap(), "offline");
                fs::remove_file(release).unwrap();
                for dir in [locks, separate_locks] {
                    for entry in fs::read_dir(&dir).unwrap() {
                        fs::remove_file(entry.unwrap().path()).unwrap();
                    }
                    fs::remove_dir(dir).unwrap();
                }
            }
            "offline-result-too-large" => assert!(matches!(
                offline(b"", PLAIN),
                Err(HostError::ResponseTooLarge)
            )),
            "offline-timeout" => {
                let error = offline(b"", Duration::from_millis(650)).unwrap_err();
                assert!(matches!(error, HostError::TimedOut));
                let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
                let pid: u32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
                assert!(process_ended(pid), "offline worker survived timeout");
            }
            "offline-cancel" => {
                let marker = PathBuf::from(std::env::var_os(MARKER).unwrap());
                let already_cancelled = OfflineCancellation::default();
                already_cancelled.cancel();
                assert!(matches!(
                    offline_cancellable(b"", PLAIN, &already_cancelled),
                    Err(HostError::Cancelled)
                ));
                assert!(!marker.exists(), "a cancelled round reached the worker");

                let cancellation = OfflineCancellation::default();
                thread::scope(|scope| {
                    let client = scope.spawn(|| offline_cancellable(b"", PLAIN, &cancellation));
                    let start = Instant::now();
                    let pid = loop {
                        if let Ok(pid) = fs::read_to_string(&marker)
                            && let Ok(pid) = pid.parse()
                        {
                            break pid;
                        }
                        assert!(
                            start.elapsed() < PLAIN,
                            "worker did not enter the offline route"
                        );
                        thread::sleep(Duration::from_millis(10));
                    };
                    cancellation.cancel();
                    assert!(matches!(client.join().unwrap(), Err(HostError::Cancelled)));
                    assert!(process_ended(pid), "cancelled worker is still running");
                });
            }
            "offline-exit" => assert!(matches!(
                offline(b"", PLAIN),
                Err(HostError::Exited(Some(13)))
            )),
            "routes" => {
                let target = ExternalTarget::new(ID, HASH).unwrap();
                assert_eq!(
                    inspect_external(target, PLAIN).unwrap(),
                    "external inspection"
                );
                let limit = MAX_REQUEST_BYTES - 1 - ID.len() - 64;
                let body = "x".repeat(limit);
                assert_eq!(control_external(target, &body, PLAIN).unwrap(), body);
                assert!(matches!(
                    control_external(target, &(body + "x"), PLAIN),
                    Err(HostError::RequestTooLarge)
                ));
                assert_eq!(
                    offline(&vec![0xff; MAX_OFFLINE_REQUEST_BYTES], PLAIN).unwrap(),
                    "offline"
                );
                assert!(matches!(
                    offline(&vec![0xff; MAX_OFFLINE_REQUEST_BYTES + 1], PLAIN),
                    Err(HostError::RequestTooLarge)
                ));
                for bad_id in [
                    "../outside",
                    r"C:\outside",
                    "vendor/other",
                    "Vendor.DAC",
                    "nul.txt",
                ] {
                    assert!(ExternalTarget::new(bad_id, HASH).is_err());
                }
                for bad_hash in ["", "bad", &"A".repeat(64), &"g".repeat(64)] {
                    assert!(ExternalTarget::new(ID, bad_hash).is_err());
                }
            }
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
                let boundary = "é".repeat(MAX_REQUEST_BYTES / 2);
                assert_eq!(control(SECOND, &boundary, PLAIN).unwrap(), boundary);
                assert!(matches!(
                    control(SECOND, &(boundary + "x"), PLAIN),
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
                let error = control(
                    SECOND,
                    &"x".repeat(MAX_REQUEST_BYTES),
                    Duration::from_millis(650),
                );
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
            "boundary" => assert_eq!(
                inspect(PLUGIN, PLAIN).unwrap(),
                "é".repeat(MAX_REPLY_BYTES / 2)
            ),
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

    fn direct_worker(case: &str, frame: &[u8], job: Option<&OwnedHandle>) -> Output {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--rigpanel-worker")
            .env(CASE, case)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(job) = job {
            // SAFETY: both owning handles are live. No request has been sent.
            assert_ne!(
                unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) },
                0,
                "{}",
                io::Error::last_os_error()
            );
        }
        child.stdin.take().unwrap().write_all(frame).unwrap();
        child.wait_with_output().unwrap()
    }

    fn rejects_request(case: &str, frame: &[u8], job: Option<&OwnedHandle>) {
        let output = direct_worker(case, frame, job);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }

    fn job_with_process_limit(active_process_limit: u32) -> OwnedHandle {
        // SAFETY: default security with an unnamed job handle owned by the test.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        // SAFETY: CreateJobObjectW succeeded and returned ownership to us.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
                ActiveProcessLimit: active_process_limit,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the structure and length correspond to the queried job information class.
        assert_ne!(
            unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )
            },
            0,
            "{}",
            io::Error::last_os_error()
        );
        job
    }

    fn external_request(prefix: &[u8; 6], body: &str) -> Vec<u8> {
        let mut frame = prefix.to_vec();
        let routing_size = 1 + ID.len() + HASH.len();
        frame.extend_from_slice(&(u16::try_from(routing_size + body.len()).unwrap()).to_le_bytes());
        frame.push(u8::try_from(ID.len()).unwrap());
        frame.extend_from_slice(ID.as_bytes());
        frame.extend_from_slice(HASH.as_bytes());
        frame.extend_from_slice(body.as_bytes());
        frame
    }

    fn rejects_external_without_single_worker_job() {
        // Force the immediate Job to have the wrong process limit even when
        // Cargo or CI has already put this test runner in an outer job.
        let job = job_with_process_limit(2);
        let inspect = external_request(b"RGP1\x05\0", "");
        let control = external_request(b"RGP2\x06\0", "validated request fixture");
        let offline = b"RGP0\x07\0\x07\0\0\0fixture";
        for frame in [&inspect[..], &control, offline] {
            let output = direct_worker("direct-external", frame, Some(&job));
            assert!(
                !output.status.success() && output.stdout.is_empty(),
                "worker dispatched outside a single-worker Job"
            );
        }

        let output = direct_worker("direct-external", b"RGP1\x03\x03", Some(&job));
        assert!(
            output.status.success(),
            "built-in inspection must still dispatch"
        );
        assert_eq!(&output.stdout[..6], b"RGP1\x03\x03");
    }

    fn retired_slots_one_and_two_cannot_be_constructed_or_dispatched() {
        assert!(BuiltinPlugin::new(0).is_none());
        assert!(BuiltinPlugin::new(1).is_none());
        assert!(BuiltinPlugin::new(2).is_none());
        assert_eq!(BuiltinPlugin::new(3).map(BuiltinPlugin::get), Some(3));

        // Legacy Health, Inspect, and Control frames for retired slots 1 and 2
        // must fail before invoking any inspect or control route, while Discover stays active.
        for frame in [
            &b"RGP1\x02\x01"[..],     // Health(1)
            &b"RGP1\x02\x02"[..],     // Health(2)
            &b"RGP1\x03\x01"[..],     // Inspect(1)
            &b"RGP1\x03\x02"[..],     // Inspect(2)
            &b"RGP2\x04\x01\0\0"[..], // Control(1)
            &b"RGP2\x04\x02\0\0"[..], // Control(2)
        ] {
            rejects_request("control", frame, None);
        }
        let discover = direct_worker("normal", b"RGP1\x01\x00", None);
        assert!(discover.status.success());
        assert_eq!(discover.stdout, b"RGP1\x01\x00\0\x0b\0device-list");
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
            "offline-result-too-large",
            "offline-timeout",
            "offline-cancel",
            "offline-exit",
            "routes",
            "model-fence",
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
        retired_slots_one_and_two_cannot_be_constructed_or_dispatched();
        println!("passed: retired slots 1 and 2");
        for frame in [
            &b"RGP2\x04\x00\0\0"[..],       // zero slot
            &b"RGP2\x03\x04\0\0"[..],       // wrong operation
            &b"RGP2\x04\x04\x01\x80"[..],   // declared body too large
            &b"RGP2\x04\x04\x01\0"[..],     // truncated body
            &b"RGP2\x04\x04\x01\0\xff"[..], // invalid UTF-8
            &b"RGP2\x04\x04\0\0x"[..],      // trailing data
            &b"RGP1\x03\x04x"[..],          // legacy trailing data
        ] {
            rejects_request("control", frame, None);
        }
        rejects_request("normal", b"RGP2\x04\x04\0\0", None);
        let job = job_with_process_limit(1);
        for frame in [
            &b"RGP1\x05\0\x01\0\0"[..],     // empty external identity
            &b"RGP2\x06\0\x01\x80"[..],     // external request too large
            &b"RGP0\x07\0\x01\0\x50\0"[..], // offline request too large
            &b"RGP0\x07\0\x01\0\0\0"[..],   // offline truncated body
            &b"RGP0\x07\0\0\0\0\0x"[..],    // offline trailing bytes
        ] {
            rejects_request("routes", frame, Some(&job));
        }
        rejects_request("control", b"RGP0\x07\0\0\0\0\0", Some(&job)); // route not enabled
        println!("passed: malformed requests");
        rejects_external_without_single_worker_job();
        println!("passed: external worker Job required");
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
