//! Test-only synthetic HID fixture worker (`rigpanel-worker-fixture.exe`).
//! Built exclusively with `--features test-fixtures` and never shipped in releases.

use rigpanel_devices::DirectHidTarget;
use rigpanel_plugin_api::{CapabilityError, diagnostics::ExchangeKind, mock::MockExchange};
use rigpanel_plugin_host as host;
use rigpanel_plugin_luau::{BytecodeCache, LuauControl, MockHidTransport};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

mod macro_compile;
mod offline;
#[allow(dead_code)]
mod scoped;
#[allow(dead_code)]
mod v4_runtime;

const SCRATCH: &str = "scoped-worker-fixture";
const SCRIPT: &str = "sessions.json";
const PUSH_SCRIPT: &str = "push_events.json";
const PROBE_SCRIPT: &str = "probe_sessions.json";
const TIMELINE: &str = "timeline.jsonl";
const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];

#[derive(Deserialize)]
struct PushFixture {
    alias: String,
    #[serde(default)]
    subdevice_slot: u16,
    reports: Vec<String>,
}

#[derive(Deserialize)]
struct ProbeFixture {
    exchanges: Vec<MockExchange>,
}

fn hex_decode(text: &str) -> Result<Vec<u8>, host::HostError> {
    let (pairs, rem) = text.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err(host::HostError::InvalidResponse);
    }
    let digit = |b| char::from(b).to_digit(16).map(|n| n as u8);
    pairs
        .iter()
        .map(|&[hi, lo]| digit(hi).zip(digit(lo)).map(|(h, l)| (h << 4) | l))
        .collect::<Option<Vec<_>>>()
        .ok_or(host::HostError::InvalidResponse)
}

#[derive(Deserialize)]
enum Target {
    Either,
    Discover,
    Bound,
    Expected([u64; 8]),
}

#[derive(Deserialize)]
struct Session {
    target: Target,
    exchanges: Vec<MockExchange>,
}

#[derive(Serialize)]
struct Timeline {
    pid: u32,
    reports: Vec<(ExchangeKind, String)>,
    complete: bool,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn test_data() -> PathBuf {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"));
    assert!(path.is_absolute() && path.join(SCRATCH).is_file());
    path
}

fn timeline_len(data: &Path) -> usize {
    fs::read_to_string(data.join(TIMELINE))
        .unwrap_or_default()
        .lines()
        .count()
}

fn open_mock_session(
    data: &Path,
    binding: Option<[u64; 8]>,
) -> Result<MockHidTransport, CapabilityError> {
    let script: Vec<Session> = serde_json::from_slice(
        &fs::read(data.join(SCRIPT)).map_err(|_| CapabilityError::WorkerIo)?,
    )
    .map_err(|_| CapabilityError::InvalidResponse)?;
    let session = script
        .into_iter()
        .nth(timeline_len(data))
        .ok_or(CapabilityError::InvalidResponse)?;
    match session.target {
        Target::Either => assert!(binding.is_none() || binding == Some(BINDING)),
        Target::Discover => assert_eq!(binding, None),
        Target::Bound => assert_eq!(binding, Some(BINDING)),
        Target::Expected(expected) => assert_eq!(binding, Some(expected)),
    }
    let data = data.to_path_buf();
    Ok(
        MockHidTransport::new(BINDING, session.exchanges).observe_session(
            move |outputs, complete| {
                let mut output = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(data.join(TIMELINE))
                    .unwrap();
                let reports = outputs
                    .into_iter()
                    .map(|(kind, bytes)| (kind, hex_encode(&bytes)))
                    .collect();
                serde_json::to_writer(
                    &mut output,
                    &Timeline {
                        pid: std::process::id(),
                        reports,
                        complete,
                    },
                )
                .unwrap();
                use std::io::Write;
                writeln!(output).unwrap();
            },
        ),
    )
}

fn dispatch(
    target: host::ExternalTarget<'_>,
    text: &str,
    cache: &mut BytecodeCache,
) -> Result<String, String> {
    let data = test_data();
    let grants = data.join("RigPanel").join("grants");
    let plugins = data.join("RigPanel").join("plugins");
    scoped::worker_using(
        &grants,
        &plugins,
        target,
        text,
        cache,
        |package, bytecode, target_spec, deadline| {
            let binding = match target_spec {
                DirectHidTarget::Bound(binding) => Some(binding),
                DirectHidTarget::Topology([binding]) => Some(*binding),
                DirectHidTarget::Discover | DirectHidTarget::Topology(_) => None,
            };
            let mock = open_mock_session(&data, binding)?;
            LuauControl::new_direct_simulated_with_bytecode(package, bytecode, mock, deadline)
        },
    )
    .map_err(|_| String::new())
}

fn main() -> ExitCode {
    let cache = std::cell::RefCell::new(BytecodeCache::new());
    let v4_state = std::cell::RefCell::new(v4_runtime::WorkerV4State::default());
    if let Some(code) = host::worker_entry_rgp3_v4(
        |_| Err(String::new()),
        |target, text| dispatch(target, text, &mut cache.borrow_mut()),
        |target, text, _| {
            let data = test_data();
            let grants = data.join("RigPanel").join("grants");
            let plugins = data.join("RigPanel").join("plugins");
            let req: host::rgp3::ProbeSubDevicesRequest =
                serde_json::from_str(text).map_err(|_| host::HostError::InvalidResponse)?;
            let usb = rigpanel_plugin_api::UsbId {
                vid: req.usb.0,
                pid: req.usb.1,
            };
            let scan = rigpanel_plugin_package::loader::scan_control_plane(&plugins)
                .map_err(|_| host::HostError::OperationFailed)?;
            let pkg = scan
                .packages
                .into_iter()
                .find(|p| p.manifest().plugin_id == target.plugin_id())
                .ok_or(host::HostError::OperationFailed)?;
            if pkg.content_sha256() != target.expected_sha256() {
                return Err(host::HostError::OperationFailed);
            }
            let (generation, perms) = host::protocol::grant_reader::current_direct(
                &grants,
                pkg.manifest(),
                pkg.content_sha256(),
            )
            .map_err(|_| host::HostError::OperationFailed)?;
            if generation != req.generation || !perms.settings.read {
                return Err(host::HostError::OperationFailed);
            }
            let fixtures: Vec<ProbeFixture> = serde_json::from_slice(
                &fs::read(data.join(PROBE_SCRIPT)).map_err(|_| host::HostError::OperationFailed)?,
            )
            .map_err(|_| host::HostError::InvalidResponse)?;
            let first = fixtures
                .into_iter()
                .next()
                .ok_or(host::HostError::OperationFailed)?;
            let mut cache_guard = cache.borrow_mut();
            let bytecode = cache_guard
                .get_or_compile(pkg.code_sha256(), pkg.source())
                .map_err(|_| host::HostError::OperationFailed)?;
            let mut transport = MockHidTransport::new(BINDING, first.exchanges);
            let resp = v4_runtime::probe_sub_devices_using(
                &pkg,
                &bytecode,
                &mut transport,
                usb,
                std::time::Instant::now() + rigpanel_plugin_api::DEVICE_BUDGET,
            )
            .map_err(|_| host::HostError::OperationFailed)?;
            serde_json::to_string(&resp).map_err(|_| host::HostError::InvalidResponse)
        },
        |target, text, sender| {
            let data = test_data();
            let grants = data.join("RigPanel").join("grants");
            let plugins = data.join("RigPanel").join("plugins");
            let req: host::rgp3::SubscribeReportsRequest =
                serde_json::from_str(text).map_err(|_| host::HostError::InvalidResponse)?;
            let usb = rigpanel_plugin_api::UsbId {
                vid: req.usb.0,
                pid: req.usb.1,
            };
            let scan = rigpanel_plugin_package::loader::scan_control_plane(&plugins)
                .map_err(|_| host::HostError::OperationFailed)?;
            let pkg = scan
                .packages
                .into_iter()
                .find(|p| p.manifest().plugin_id == target.plugin_id())
                .ok_or(host::HostError::OperationFailed)?;
            if pkg.content_sha256() != target.expected_sha256() {
                return Err(host::HostError::OperationFailed);
            }
            let (generation, perms) = host::protocol::grant_reader::current_direct(
                &grants,
                pkg.manifest(),
                pkg.content_sha256(),
            )
            .map_err(|_| host::HostError::OperationFailed)?;
            if generation != req.generation || !perms.settings.read {
                return Err(host::HostError::OperationFailed);
            }
            let fixtures: Vec<PushFixture> = serde_json::from_slice(
                &fs::read(data.join(PUSH_SCRIPT)).map_err(|_| host::HostError::OperationFailed)?,
            )
            .map_err(|_| host::HostError::InvalidResponse)?;
            let Some(item) = fixtures.into_iter().find(|f| f.alias == req.alias) else {
                return Err(host::HostError::InvalidResponse);
            };
            let reports = item
                .reports
                .iter()
                .map(|h| hex_decode(h))
                .collect::<Result<Vec<_>, _>>()?;
            let bytecode = cache
                .borrow_mut()
                .get_or_compile(pkg.code_sha256(), pkg.source())
                .map_err(|_| host::HostError::OperationFailed)?
                .to_vec();
            v4_state.borrow_mut().spawn_mock_pump(
                req.alias,
                pkg,
                bytecode,
                usb,
                BINDING,
                item.subdevice_slot,
                reports,
                sender.clone(),
            )?;
            Ok(r#"{"subscribed":true}"#.to_owned())
        },
        |_, text| v4_state.borrow_mut().handle_unsubscribe(text),
        || v4_state.borrow_mut().shutdown_all(),
    ) {
        return code;
    }
    if let Some(code) = host::worker_entry_dedicated_with_macro(
        || Err(String::new()),
        |_| Err(String::new()),
        |target, text| dispatch(target, text, &mut cache.borrow_mut()),
        offline::offline_worker,
        offline::offline_fault_inject_worker,
        macro_compile::compile_macro_worker,
    ) {
        return code;
    }
    ExitCode::FAILURE
}
