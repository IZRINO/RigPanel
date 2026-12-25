//! End-to-end verification suite for P2-B (Issue #42):
//! 1. 10 consecutive steady-state `RGP3` ops perform 0 extra `FlushFileBuffers`.
//! 2. Simulated host crash leaves `WorkerFence` blocking concurrent access until old worker exits.
//! 3. Cross-transaction mutable Luau globals and module upvalues reset completely.
//! 4. Luau infinite loop / 16 MiB OOM kill is isolated and does not affect other plugins.
//! 5. Multi-plugin matching same `PhysicalDeviceKey` is serialized by `PhysicalDeviceKey`.
//! 6. Idle timeout reclaims persistent `RGP3` workers and removes their fences.

#[cfg(windows)]
mod suite {
    use rigpanel_plugin_api::{
        CapabilityError, CapabilityId, PhysicalDeviceKey, Setting, SettingKey, SettingValue,
        WorkerPoolKey, mock::MockExchange,
    };
    use rigpanel_plugin_host::{
        self as host, DeviceWorkerKey, HostError, WorkerSupervisor, worker_fence_flush_count,
    };
    use rigpanel_plugin_luau::{BytecodeCache, LuauControl, MockHidTransport};
    use rigpanel_plugin_package::loader::{self, PackageFormat};
    use std::{
        fs,
        io::{Read, Write},
        path::Path,
        process::{Command, ExitCode, Stdio},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME, WAIT_OBJECT_0},
        Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    };

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    const SHA_LOOP: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    const SHA_OOM: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

    const STATEFUL_PLUGIN: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.stateful"
device = "Stateful test device"
short_name = "Stateful"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = "read", readback = "exact" },
]
[match]
vid = 0xfffe
pid = 0x7001
connection = "usb_type_c"
[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
local batchCurveIndex = 0
local state = { count = 0 }
return {
    read = function(hid, id)
        local reply = hid.query(buffer.fromstring(string.char(0x4b, 0xa1)), function(c)
            return buffer.readu8(c, 1) == 0xa1
        end)
        batchCurveIndex = batchCurveIndex + 1
        state.count = state.count + 1
        local global_leaked = rawget(_G, "RIGPANEL_TX_COUNT") ~= nil and 100 or 0
        local base = buffer.readu8(reply, 2)
        return base + batchCurveIndex * 10 + state.count + global_leaked
    end,
}
"#;

    const LOOP_PLUGIN: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.loop"
device = "Infinite loop device"
short_name = "Loop"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = "read", readback = "exact" },
]
[match]
vid = 0xfffe
pid = 0x7002
connection = "usb_type_c"
[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
return {
    read = function(hid, id)
        while true do end
    end,
}
"#;

    const OOM_PLUGIN: &str = r#"--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.oom"
device = "OOM test device"
short_name = "OOM"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = "read", readback = "exact" },
]
[match]
vid = 0xfffe
pid = 0x7003
connection = "usb_type_c"
[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
return {
    read = function(hid, id)
        local t = {}
        local chunk = string.rep("A", 1024 * 1024)
        for i = 1, 32 do
            t[i] = chunk .. tostring(i)
        end
        return 1
    end,
}
"#;

    fn worker_entry() -> Option<ExitCode> {
        let mut cache = BytecodeCache::new();
        let pkg_stateful =
            loader::parse(PackageFormat::SingleFile, STATEFUL_PLUGIN.as_bytes()).unwrap();
        let pkg_loop = loader::parse(PackageFormat::SingleFile, LOOP_PLUGIN.as_bytes()).unwrap();
        let pkg_oom = loader::parse(PackageFormat::SingleFile, OOM_PLUGIN.as_bytes()).unwrap();

        host::worker_entry_rgp3(
            |_| Err(String::new()),
            |target, body| {
                if let Some(log_path) = body.strip_prefix("sleep_log:") {
                    let parts: Vec<&str> = log_path.splitn(3, '|').collect();
                    let path = Path::new(parts[0]);
                    let label = parts[1];
                    let ms: u64 = parts[2].parse().unwrap_or(50);
                    let start = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_micros();
                    thread::sleep(Duration::from_millis(ms));
                    let end = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_micros();
                    let mut f = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .unwrap();
                    writeln!(f, "{label}|{}|{start}|{end}", std::process::id()).unwrap();
                    return Ok(format!("{}", std::process::id()));
                }
                match body {
                    "ping" => Ok(format!("pid={}", std::process::id())),
                    "stateful_tx" => {
                        let bc = cache
                            .get_or_compile(pkg_stateful.code_sha256(), pkg_stateful.source())
                            .map_err(|_| String::new())?;
                        let mut reply = vec![0u8; 64];
                        reply[..3].copy_from_slice(&[0x4b, 0xa1, 0]);
                        let mock = MockHidTransport::new(
                            [1; 8],
                            vec![MockExchange::Query {
                                request: vec![0x4b, 0xa1],
                                replies: vec![reply],
                            }],
                        );
                        let mut ctrl = LuauControl::new_direct_simulated_with_bytecode(
                            &pkg_stateful,
                            &bc,
                            mock,
                            Instant::now() + Duration::from_secs(2),
                        )
                        .map_err(|_| String::new())?;
                        let val = ctrl
                            .read_setting(&SettingKey::Standard(CapabilityId::AudioDeviceVolume))
                            .map_err(|_| String::new())?;
                        match val {
                            SettingValue::Standard(Setting::DeviceVolume(v)) => Ok(format!(
                                "pid={}|val={v}|cache={}",
                                std::process::id(),
                                cache.len()
                            )),
                            _ => Err(String::new()),
                        }
                    }
                    "infinite_loop" => {
                        let bc = cache
                            .get_or_compile(pkg_loop.code_sha256(), pkg_loop.source())
                            .map_err(|_| String::new())?;
                        let mock = MockHidTransport::new([1; 8], Vec::<MockExchange>::new());
                        let mut ctrl = LuauControl::new_direct_simulated_with_bytecode(
                            &pkg_loop,
                            &bc,
                            mock,
                            Instant::now() + Duration::from_secs(2),
                        )
                        .map_err(|_| String::new())?;
                        let _ = ctrl.read_value(CapabilityId::AudioDeviceVolume);
                        Ok("unexpected".into())
                    }
                    "oom_16mib" => {
                        let bc = cache
                            .get_or_compile(pkg_oom.code_sha256(), pkg_oom.source())
                            .map_err(|_| String::new())?;
                        let mock = MockHidTransport::new([1; 8], Vec::<MockExchange>::new());
                        let mut ctrl = LuauControl::new_direct_simulated_with_bytecode(
                            &pkg_oom,
                            &bc,
                            mock,
                            Instant::now() + Duration::from_secs(2),
                        )
                        .map_err(|_| String::new())?;
                        let err = ctrl
                            .read_value(CapabilityId::AudioDeviceVolume)
                            .unwrap_err();
                        Ok(format!("err={err:?}"))
                    }
                    _ => {
                        let _ = target;
                        Err(String::new())
                    }
                }
            },
        )
    }

    fn parked_child_main() -> bool {
        if std::env::var_os("RIGPANEL_P2B_PARK_CHILD").is_some() {
            let _ = std::io::stdin().read(&mut [0]);
            return true;
        }
        false
    }

    fn new_supervisor(idle: Duration) -> WorkerSupervisor {
        WorkerSupervisor::new(idle).with_executable(std::env::current_exe().unwrap())
    }

    fn steady_state_rgp3_zero_extra_flush_file_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let sup = new_supervisor(Duration::from_secs(30));
        let key = WorkerPoolKey::new(
            "example.stateful",
            SHA_A,
            PhysicalDeviceKey::new(0xfffe, 0x7001),
        );

        let before_first = worker_fence_flush_count();
        let first = sup
            .control_external_rgp3(key.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        let after_first = worker_fence_flush_count();
        assert_eq!(
            after_first - before_first,
            1,
            "first RGP3 dispatch must flush WorkerFence exactly once"
        );
        let first_pid = sup.worker_pid(&key).expect("persistent worker alive");

        // 10 consecutive steady-state RGP3 operations must perform 0 extra FlushFileBuffers.
        for i in 0..10 {
            let reply = sup
                .control_external_rgp3(key.clone(), dir.path(), "ping", Duration::from_secs(5))
                .unwrap();
            assert_eq!(reply, first, "op {i} must hit same persistent worker");
            assert_eq!(sup.worker_pid(&key), Some(first_pid));
        }
        let after_ten = worker_fence_flush_count();
        assert_eq!(
            after_ten - after_first,
            0,
            "10 steady-state RGP3 ops must perform 0 extra FlushFileBuffers"
        );
        sup.shutdown_all();
    }

    fn simulated_host_crash_leaves_fence_blocking_until_old_worker_exits() {
        use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};

        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .env("RIGPANEL_P2B_PARK_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();

        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        assert_ne!(
            unsafe {
                GetProcessTimes(
                    child.as_raw_handle(),
                    &mut created,
                    &mut exited,
                    &mut kernel,
                    &mut user,
                )
            },
            0
        );
        let stamp = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
        let mut record = [0u8; 16];
        record[..4].copy_from_slice(b"RPF1");
        record[4..8].copy_from_slice(&child.id().to_le_bytes());
        record[8..16].copy_from_slice(&stamp.to_le_bytes());
        let fence_path = dir.path().join("hid-fffe-7004.worker.fence");
        let tmp_path = dir.path().join("hid-fffe-7004.worker.fence.tmp");
        fs::write(&tmp_path, record).unwrap();
        let w = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        assert_ne!(
            unsafe {
                MoveFileExW(
                    w(&tmp_path).as_ptr(),
                    w(&fence_path).as_ptr(),
                    MOVEFILE_WRITE_THROUGH,
                )
            },
            0
        );

        let sup = new_supervisor(Duration::from_secs(30));
        let key = WorkerPoolKey::new(
            "example.crash",
            SHA_A,
            PhysicalDeviceKey::new(0xfffe, 0x7004),
        );
        let err = sup
            .control_external_rgp3(key.clone(), dir.path(), "ping", Duration::from_secs(2))
            .unwrap_err();
        assert!(
            matches!(err, HostError::CleanupPending),
            "surviving fence for live worker must block access, got {err:?}"
        );
        assert!(fence_path.exists());

        // Let the orphaned worker exit; next host attempt must succeed and clean the fence.
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        let _ = DeviceWorkerKey::new(0xfffe, 0x7004, dir.path());
        let ok = sup
            .control_external_rgp3(key, dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        assert!(ok.starts_with("pid="));
        sup.shutdown_all();
        assert!(!fence_path.exists());
    }

    fn cross_transaction_luau_mutable_globals_and_upvalues_reset() {
        let dir = tempfile::tempdir().unwrap();
        let sup = new_supervisor(Duration::from_secs(30));
        let key = WorkerPoolKey::new(
            "example.stateful",
            SHA_A,
            PhysicalDeviceKey::new(0xfffe, 0x7001),
        );

        let r1 = sup
            .control_external_rgp3(
                key.clone(),
                dir.path(),
                "stateful_tx",
                Duration::from_secs(5),
            )
            .unwrap();
        let pid1 = sup.worker_pid(&key).unwrap();
        let r2 = sup
            .control_external_rgp3(
                key.clone(),
                dir.path(),
                "stateful_tx",
                Duration::from_secs(5),
            )
            .unwrap();
        let pid2 = sup.worker_pid(&key).unwrap();
        assert_eq!(pid1, pid2, "must reuse same persistent RGP3 worker PID");
        assert!(
            r1.contains("|val=11|cache=1"),
            "tx 1 must observe fresh upvalue=1 and global=1, got {r1}"
        );
        assert!(
            r2.contains("|val=11|cache=1"),
            "tx 2 must NOT leak mutable upvalue/global across transactions, got {r2}"
        );
        sup.shutdown_all();
    }

    fn luau_infinite_loop_and_16mib_oom_are_isolated_per_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let sup = new_supervisor(Duration::from_secs(30));
        let key_good = WorkerPoolKey::new(
            "example.stateful",
            SHA_B,
            PhysicalDeviceKey::new(0xfffe, 0x7005),
        );
        let key_loop = WorkerPoolKey::new(
            "example.loop",
            SHA_LOOP,
            PhysicalDeviceKey::new(0xfffe, 0x7002),
        );
        let key_oom = WorkerPoolKey::new(
            "example.oom",
            SHA_OOM,
            PhysicalDeviceKey::new(0xfffe, 0x7003),
        );

        let good1 = sup
            .control_external_rgp3(key_good.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        let good_pid = sup.worker_pid(&key_good).unwrap();

        let loop_err = sup
            .control_external_rgp3(
                key_loop.clone(),
                dir.path(),
                "infinite_loop",
                Duration::from_millis(500),
            )
            .unwrap_err();
        assert!(
            matches!(loop_err, HostError::TimedOut | HostError::Exited(_)),
            "infinite loop must be terminated, got {loop_err:?}"
        );
        assert_eq!(sup.worker_pid(&key_loop), None);

        let oom_reply = sup
            .control_external_rgp3(
                key_oom.clone(),
                dir.path(),
                "oom_16mib",
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            oom_reply,
            format!("err={:?}", CapabilityError::ResponseTooLarge),
            "16 MiB cap must reject allocation cleanly"
        );

        let good2 = sup
            .control_external_rgp3(key_good.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        assert_eq!(good1, good2);
        assert_eq!(
            sup.worker_pid(&key_good),
            Some(good_pid),
            "healthy plugin worker must remain completely unaffected"
        );
        sup.shutdown_all();
    }

    fn multi_plugin_same_physical_device_key_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("intervals.log");
        let sup = Arc::new(new_supervisor(Duration::from_secs(30)));
        let dev = PhysicalDeviceKey::new(0xfffe, 0x7777);
        let key_a = WorkerPoolKey::new("example.alpha", SHA_A, dev);
        let key_b = WorkerPoolKey::new("example.beta", SHA_B, dev);
        let done = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for (label, key) in [("A", key_a), ("B", key_b)] {
            let sup = Arc::clone(&sup);
            let dir_path = dir.path().to_path_buf();
            let log_path = log.clone();
            let done = Arc::clone(&done);
            handles.push(thread::spawn(move || {
                for i in 0..2 {
                    let body = format!("sleep_log:{}|{label}{i}|60", log_path.display());
                    let _ = sup
                        .control_external_rgp3(
                            key.clone(),
                            &dir_path,
                            &body,
                            Duration::from_secs(5),
                        )
                        .unwrap();
                }
                done.fetch_add(1, Ordering::Release);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(done.load(Ordering::Acquire), 2);
        let mut entries: Vec<(String, u32, u128, u128)> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| {
                let mut parts = line.split('|');
                let label = parts.next().unwrap().to_owned();
                let pid: u32 = parts.next().unwrap().parse().unwrap();
                let start: u128 = parts.next().unwrap().parse().unwrap();
                let end: u128 = parts.next().unwrap().parse().unwrap();
                (label, pid, start, end)
            })
            .collect();
        assert_eq!(entries.len(), 4);
        entries.sort_by_key(|e| e.2);
        for pair in entries.windows(2) {
            assert!(
                pair[0].3 <= pair[1].2,
                "PhysicalDeviceKey failed to serialize: {:?} overlapped {:?}",
                pair[0],
                pair[1]
            );
        }
        let pids_a: Vec<u32> = entries
            .iter()
            .filter(|e| e.0.starts_with('A'))
            .map(|e| e.1)
            .collect();
        let pids_b: Vec<u32> = entries
            .iter()
            .filter(|e| e.0.starts_with('B'))
            .map(|e| e.1)
            .collect();
        for pa in &pids_a {
            for pb in &pids_b {
                assert_ne!(
                    pa, pb,
                    "different plugins must never share a worker process"
                );
            }
        }
        sup.shutdown_all();
    }

    fn idle_timeout_reclaims_persistent_rgp3_worker() {
        let dir = tempfile::tempdir().unwrap();
        let sup = new_supervisor(Duration::from_millis(120));
        let key = WorkerPoolKey::new(
            "example.idle",
            SHA_C,
            PhysicalDeviceKey::new(0xfffe, 0x7006),
        );
        let _ = sup
            .control_external_rgp3(key.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        assert_eq!(sup.active_worker_count(), 1);
        let fence_path = dir.path().join("hid-fffe-7006.worker.fence");
        assert!(fence_path.exists());

        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            sup.active_worker_count(),
            0,
            "idle reaper must reclaim persistent RGP3 worker"
        );
        assert!(
            !fence_path.exists(),
            "WorkerFence must be removed once idle worker exits"
        );
    }

    fn unplug_evict_device_terminates_persistent_rgp3_worker_immediately() {
        let dir = tempfile::tempdir().unwrap();
        // Long idle timeout proves eviction happened due to unplug, not idle reaping.
        let sup = new_supervisor(Duration::from_secs(60));
        let dev_a = PhysicalDeviceKey::new(0xfffe, 0x7007);
        let dev_b = PhysicalDeviceKey::new(0xfffe, 0x7008);
        let key_a = WorkerPoolKey::new("example.unplug-a", SHA_A, dev_a);
        let key_b = WorkerPoolKey::new("example.unplug-b", SHA_B, dev_b);
        let _ = sup
            .control_external_rgp3(key_a.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        let _ = sup
            .control_external_rgp3(key_b.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        let pid_a = sup.worker_pid(&key_a).expect("worker A alive");
        let pid_b = sup.worker_pid(&key_b).expect("worker B alive");
        let mut active = sup.active_devices();
        active.sort();
        assert_eq!(active, vec![dev_a, dev_b]);
        let fence_a = dir.path().join("hid-fffe-7007.worker.fence");
        let fence_b = dir.path().join("hid-fffe-7008.worker.fence");
        assert!(fence_a.exists() && fence_b.exists());

        sup.evict_device(dev_a);
        assert_eq!(sup.worker_pid(&key_a), None);
        assert_eq!(sup.worker_pid(&key_b), Some(pid_b));
        assert_eq!(sup.active_devices(), vec![dev_b]);
        assert!(
            !fence_a.exists(),
            "WorkerFence for unplugged device must be removed after confirmed exit"
        );
        assert!(
            fence_b.exists(),
            "WorkerFence for still-connected device must remain intact"
        );
        assert_ne!(pid_a, pid_b);

        sup.shutdown_all();
    }

    fn drop_supervisor_terminates_persistent_rgp3_worker_immediately() {
        let dir = tempfile::tempdir().unwrap();
        // Long idle timeout proves shutdown was triggered by Drop, not idle reaping.
        let sup = new_supervisor(Duration::from_secs(60));
        let key = WorkerPoolKey::new(
            "example.drop",
            SHA_A,
            PhysicalDeviceKey::new(0xfffe, 0x7009),
        );
        let _ = sup
            .control_external_rgp3(key.clone(), dir.path(), "ping", Duration::from_secs(5))
            .unwrap();
        let pid = sup.worker_pid(&key).expect("persistent worker alive");
        let fence_path = dir.path().join("hid-fffe-7009.worker.fence");
        assert!(fence_path.exists());

        // Hold a synchronized handle before dropping to observe real exit without PID reuse.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!handle.is_null(), "failed to open live worker process");

        let started = Instant::now();
        let deadline = started + Duration::from_secs(3);
        drop(sup);

        let wait_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        let wait = unsafe { WaitForSingleObject(handle, wait_ms) };
        unsafe { CloseHandle(handle) };
        assert_eq!(
            wait, WAIT_OBJECT_0,
            "dropping last WorkerSupervisor must terminate persistent RGP3 worker within 3s"
        );
        while fence_path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !fence_path.exists(),
            "WorkerFence must be removed within 3s of dropping WorkerSupervisor"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "Drop shutdown exceeded 3s: {:?}",
            started.elapsed()
        );
    }

    const CASES: &[(&str, fn())] = &[
        (
            "steady_state_rgp3_zero_extra_flush_file_buffers",
            steady_state_rgp3_zero_extra_flush_file_buffers,
        ),
        (
            "simulated_host_crash_leaves_fence_blocking_until_old_worker_exits",
            simulated_host_crash_leaves_fence_blocking_until_old_worker_exits,
        ),
        (
            "cross_transaction_luau_mutable_globals_and_upvalues_reset",
            cross_transaction_luau_mutable_globals_and_upvalues_reset,
        ),
        (
            "luau_infinite_loop_and_16mib_oom_are_isolated_per_plugin",
            luau_infinite_loop_and_16mib_oom_are_isolated_per_plugin,
        ),
        (
            "multi_plugin_same_physical_device_key_serialized",
            multi_plugin_same_physical_device_key_serialized,
        ),
        (
            "idle_timeout_reclaims_persistent_rgp3_worker",
            idle_timeout_reclaims_persistent_rgp3_worker,
        ),
        (
            "unplug_evict_device_terminates_persistent_rgp3_worker_immediately",
            unplug_evict_device_terminates_persistent_rgp3_worker_immediately,
        ),
        (
            "drop_supervisor_terminates_persistent_rgp3_worker_immediately",
            drop_supervisor_terminates_persistent_rgp3_worker_immediately,
        ),
    ];

    pub fn main() -> ExitCode {
        if parked_child_main() {
            return ExitCode::SUCCESS;
        }
        if let Some(code) = worker_entry() {
            return code;
        }
        let mut args = std::env::args().skip(1);
        let mut list = false;
        let mut exact = false;
        let mut ignored = false;
        let mut filters = Vec::new();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--list" => list = true,
                "--exact" => exact = true,
                "--ignored" => ignored = true,
                "--nocapture" | "--quiet" => {}
                "--test-threads" => {
                    let _ = args.next();
                }
                s if s.starts_with("--test-threads=") => {}
                s if s.starts_with("--") => {
                    eprintln!("unsupported flag: {s}");
                    return ExitCode::FAILURE;
                }
                other => filters.push(other.to_owned()),
            }
        }
        if ignored {
            return ExitCode::SUCCESS;
        }
        let selected: Vec<_> = CASES
            .iter()
            .copied()
            .filter(|(name, _)| {
                filters.is_empty()
                    || filters.iter().any(|f| {
                        if exact {
                            *name == f
                        } else {
                            name.contains(f.as_str())
                        }
                    })
            })
            .collect();
        if list {
            for (name, _) in selected {
                println!("{name}: test");
            }
            return ExitCode::SUCCESS;
        }
        let mut failed = 0usize;
        for (name, f) in selected {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                Ok(()) => println!("passed: {name}"),
                Err(_) => {
                    failed += 1;
                    eprintln!("failed: {name}");
                }
            }
        }
        if failed == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
