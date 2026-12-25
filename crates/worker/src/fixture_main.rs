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

mod offline;
#[allow(dead_code)]
mod scoped;

const SCRATCH: &str = "scoped-worker-fixture";
const SCRIPT: &str = "sessions.json";
const TIMELINE: &str = "timeline.jsonl";
const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];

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
    let mut cache = BytecodeCache::new();
    if let Some(code) = host::worker_entry_rgp3(
        |_| Err(String::new()),
        |target, text| dispatch(target, text, &mut cache),
    ) {
        return code;
    }
    if let Some(code) = host::worker_entry_dedicated(
        || Err(String::new()),
        |_| Err(String::new()),
        |target, text| dispatch(target, text, &mut cache),
        offline::offline_worker,
        offline::offline_fault_inject_worker,
    ) {
        return code;
    }
    ExitCode::FAILURE
}
