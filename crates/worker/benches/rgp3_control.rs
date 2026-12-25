//! Criterion benchmark for persistent `RGP3` single-transaction
//! `CompareAndCommit` software control-plane latency over Overlapped Named Pipe
//! with cached Luau bytecode and fresh sandboxed VM reset per transaction.

#[cfg(windows)]
mod bench {
    use criterion::{Criterion, criterion_group};
    use rigpanel_plugin_api::{
        CapabilityId, Operation, PhysicalDeviceKey, Setting, SettingKey, SettingValue,
        WorkerPoolKey, mock::MockExchange,
    };
    use rigpanel_plugin_host::{
        self as host, WorkerSupervisor, protocol::scoped_wire::ApplyResult,
    };
    use rigpanel_plugin_luau::{BytecodeCache, LuauControl, MockHidTransport};
    use rigpanel_plugin_package::loader::{self, PackageFormat};
    use std::{
        hint::black_box,
        path::Path,
        time::{Duration, Instant},
    };

    const DEMO_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn demo_compare_and_commit_exchanges() -> Vec<MockExchange> {
        let mut before = vec![0u8; 64];
        before[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 0x02, 20]);
        let mut fw = vec![0u8; 64];
        fw[..7].copy_from_slice(&[0x4b, 0x80, 0x0c, 0x00, b'0', b'.', b'5']);
        let mut after = vec![0u8; 64];
        after[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 0x02, 25]);
        vec![
            MockExchange::Query {
                request: vec![0x4b, 0x80, 0x85],
                replies: vec![before],
            },
            MockExchange::Query {
                request: vec![0x4b, 0x80, 0x0c],
                replies: vec![fw],
            },
            MockExchange::Send {
                request: vec![0x4b, 0x01, 0x85, 0x01, 25],
            },
            MockExchange::Query {
                request: vec![0x4b, 0x80, 0x85],
                replies: vec![after],
            },
        ]
    }

    pub fn maybe_run_worker() -> Option<std::process::ExitCode> {
        let demo_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/examples/pureaural-demo.rgp.luau");
        let demo_bytes = std::fs::read(&demo_path).expect("read pureaural demo");
        let package =
            loader::parse(PackageFormat::SingleFile, &demo_bytes).expect("parse pureaural demo");
        let exchanges = demo_compare_and_commit_exchanges();
        let mut cache = BytecodeCache::new();
        let key = SettingKey::Standard(CapabilityId::AudioDeviceVolume);
        let expected = SettingValue::Standard(Setting::DeviceVolume(20));
        let desired = SettingValue::Standard(Setting::DeviceVolume(25));

        host::worker_entry_rgp3(
            |_| Err(String::new()),
            |_target, body| {
                if body != "compare_and_commit" {
                    return Err(String::new());
                }
                let bytecode = cache
                    .get_or_compile(package.code_sha256(), package.source())
                    .map_err(|_| String::new())?;
                let deadline = Instant::now() + rigpanel_plugin_api::DEVICE_BUDGET;
                let mock = MockHidTransport::new([1; 8], exchanges.clone());
                let mut device = LuauControl::new_direct_simulated_with_bytecode(
                    &package, &bytecode, mock, deadline,
                )
                .map_err(|_| String::new())?;
                let current = device.read_setting(&key).map_err(|_| String::new())?;
                package
                    .manifest()
                    .descriptor(CapabilityId::AudioDeviceVolume)
                    .map_err(|_| String::new())?
                    .value
                    .validate_reading(&current.to_value())
                    .map_err(|_| String::new())?;
                if current != expected {
                    return Err(String::new());
                }
                device
                    .check_setting_write_support(&key)
                    .map_err(|_| String::new())?;
                device
                    .prepare_direct_setting_write(&current, &desired)
                    .map_err(|_| String::new())?;
                device
                    .write_setting_with_preflight(&desired, &|| Ok(()))
                    .map_err(|_| String::new())?;
                let verified = device
                    .read_setting_after_write(&key)
                    .map_err(|_| String::new())?;
                if verified != desired {
                    return Err(String::new());
                }
                let _ = Operation::Write;
                serde_json::to_string(&ApplyResult::Applied).map_err(|_| String::new())
            },
        )
    }

    fn bench_rgp3_compare_and_commit(c: &mut Criterion) {
        let dir = tempfile::tempdir().expect("bench tempdir");
        let supervisor = WorkerSupervisor::new(Duration::from_secs(30))
            .with_executable(std::env::current_exe().expect("current_exe"));
        let pool_key = WorkerPoolKey::new(
            "example.pureaural-demo",
            DEMO_SHA,
            PhysicalDeviceKey::new(0x3302, 0x4322),
        );
        // Warm up persistent worker + WorkerFence + Luau BytecodeCache before timing steady state.
        let warmup = supervisor
            .control_external_rgp3(
                pool_key.clone(),
                dir.path(),
                "compare_and_commit",
                Duration::from_secs(5),
            )
            .expect("warmup CompareAndCommit");
        assert_eq!(warmup, "\"applied\"");

        let mut group = c.benchmark_group("rgp3_control");
        group.sample_size(100);
        group.bench_function("rgp3_persistent_compare_and_commit_mock_hid", |b| {
            b.iter(|| {
                let reply = supervisor
                    .control_external_rgp3(
                        black_box(pool_key.clone()),
                        black_box(dir.path()),
                        black_box("compare_and_commit"),
                        Duration::from_secs(5),
                    )
                    .expect("RGP3 CompareAndCommit");
                assert_eq!(reply, "\"applied\"");
            });
        });
        group.finish();
        supervisor.shutdown_all();
    }

    criterion_group!(benches, bench_rgp3_compare_and_commit);
    pub fn run() {
        benches();
        Criterion::default().configure_from_args().final_summary();
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    if let Some(code) = bench::maybe_run_worker() {
        return code;
    }
    bench::run();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() {}
