//! Supervises bounded control-plane operations. This crate never opens a device.
use rigpanel_plugin_api::{MacroProgram, valid_plugin_id};
use std::{
    fmt, io,
    io::{Read, Write},
    path::Path,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub mod protocol;
pub mod rgp3;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::pipe::{ReportPushSender, WorkerPipeClient};
#[cfg(windows)]
pub use windows::supervisor::{DEFAULT_IDLE_TIMEOUT, ReportPushHandler, WorkerSupervisor};
#[cfg(windows)]
pub use windows::worker_fence::worker_fence_flush_count;

#[cfg(not(windows))]
pub fn worker_fence_flush_count() -> u64 {
    0
}

pub const WORKER_BINARY_NAME: &str = "rigpanel-worker.exe";

/// Resolve the standalone `rigpanel-worker.exe` sibling binary.
///
/// Production builds strictly require `<current_exe_dir>/rigpanel-worker.exe`.
/// When invoked from a Cargo test/bench binary placed inside `target/{profile}/deps/`,
/// fall back to `target/{profile}/rigpanel-worker.exe`.
pub fn resolve_worker_executable() -> Result<std::path::PathBuf, HostError> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing executable directory"))?;
    let sibling = dir.join(WORKER_BINARY_NAME);
    if sibling.is_file() {
        return Ok(sibling);
    }
    // Cargo legacy test/bench layout: target/{profile}/deps/<bin>.exe
    if dir.file_name().is_some_and(|name| name == "deps")
        && let Some(parent) = dir.parent()
    {
        let target_bin = parent.join(WORKER_BINARY_NAME);
        if target_bin.is_file() {
            return Ok(target_bin);
        }
    }
    // Cargo 1.101+ test/bench layout: target/{profile}/build/<pkg>/<hash>/out/<bin>.exe
    if dir.file_name().is_some_and(|name| name == "out")
        && let Some(profile_dir) = dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .and_then(Path::parent)
        && dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == "build")
    {
        let target_bin = profile_dir.join(WORKER_BINARY_NAME);
        if target_bin.is_file() {
            return Ok(target_bin);
        }
    }
    Err(HostError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!("missing sibling {WORKER_BINARY_NAME}"),
    )))
}

const WORKER_ARG: &str = "--rigpanel-worker";
/// Maximum body size of any RGP1 or RGP2 request, including external routing fields.
pub const MAX_REQUEST_BYTES: usize = 32 * 1024;
/// Maximum number of UTF-8 bytes in any worker reply.
pub const MAX_REPLY_BYTES: usize = 32 * 1024;
/// Separate offline-only upload budget. It can never dispatch device operations.
pub const MAX_OFFLINE_REQUEST_BYTES: usize = 5 * 1024 * 1024;
const REQUEST_PREFIX: usize = 6;
const SHA256_HEX_BYTES: usize = 64;
#[cfg(windows)]
const HEADER: usize = REQUEST_PREFIX + 3;

const FIRST_ALLOCATABLE_SLOT: u8 = 3;

/// Permanent non-zero slot in the embedding platform's catalogue.
/// Slots `1` and `2` are permanently retired and cannot be constructed or dispatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinPlugin(std::num::NonZeroU8);

impl BuiltinPlugin {
    pub const fn new(slot: u8) -> Option<Self> {
        if slot < FIRST_ALLOCATABLE_SLOT {
            return None;
        }
        match std::num::NonZeroU8::new(slot) {
            Some(slot) => Some(Self(slot)),
            None => None,
        }
    }

    pub const fn get(self) -> u8 {
        self.0.get()
    }
}

/// External routing accepts a validated logical ID and content fingerprint only.
#[derive(Clone, Copy, Debug)]
pub struct ExternalTarget<'a> {
    plugin_id: &'a str,
    expected_sha256: &'a str,
}

impl<'a> ExternalTarget<'a> {
    pub fn new(plugin_id: &'a str, expected_sha256: &'a str) -> Result<Self, HostError> {
        if !valid_plugin_id(plugin_id)
            || expected_sha256.len() != SHA256_HEX_BYTES
            || !expected_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(HostError::InvalidResponse);
        }
        Ok(Self {
            plugin_id,
            expected_sha256,
        })
    }

    pub fn plugin_id(self) -> &'a str {
        self.plugin_id
    }

    pub fn expected_sha256(self) -> &'a str {
        self.expected_sha256
    }

    fn encode(self, text: &str) -> Result<Vec<u8>, HostError> {
        let routing_bytes = 1 + self.plugin_id.len() + SHA256_HEX_BYTES;
        if text.len() > MAX_REQUEST_BYTES - routing_bytes {
            return Err(HostError::RequestTooLarge);
        }
        let mut bytes = Vec::with_capacity(routing_bytes + text.len());
        bytes.push(self.plugin_id.len() as u8);
        bytes.extend_from_slice(self.plugin_id.as_bytes());
        bytes.extend_from_slice(self.expected_sha256.as_bytes());
        bytes.extend_from_slice(text.as_bytes());
        Ok(bytes)
    }

    fn decode(bytes: &'a [u8]) -> Option<(Self, &'a str)> {
        let (&id_bytes, bytes) = bytes.split_first()?;
        let (id, rest) = bytes.split_at_checked(usize::from(id_bytes))?;
        let (sha256, text) = rest.split_at_checked(SHA256_HEX_BYTES)?;
        Some((
            Self::new(
                std::str::from_utf8(id).ok()?,
                std::str::from_utf8(sha256).ok()?,
            )
            .ok()?,
            std::str::from_utf8(text).ok()?,
        ))
    }
}

#[derive(Debug)]
pub enum HostError {
    UnsupportedPlatform,
    Io(io::Error),
    Exited(Option<i32>),
    TimedOut,
    Cancelled,
    InvalidResponse,
    RequestTooLarge,
    ResponseTooLarge,
    OperationFailed,
    CleanupPending,
    /// The host proved this device request never reached the dispatch point.
    BeforeDispatch(Box<HostError>),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("device workers require Windows"),
            Self::Io(err) => write!(f, "worker supervision I/O: {err}"),
            Self::Exited(code) => write!(f, "worker exited unsuccessfully ({code:?})"),
            Self::TimedOut => f.write_str("worker timed out"),
            Self::Cancelled => f.write_str("offline worker cancelled"),
            Self::InvalidResponse => f.write_str("worker reply did not match the protocol"),
            Self::RequestTooLarge => f.write_str("worker request exceeded the size limit"),
            Self::ResponseTooLarge => f.write_str("worker reply exceeded the size limit"),
            Self::OperationFailed => f.write_str("worker could not complete the operation"),
            Self::CleanupPending => f.write_str("worker termination has not been confirmed"),
            Self::BeforeDispatch(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::BeforeDispatch(error) => error.source(),
            _ => None,
        }
    }
}

impl From<io::Error> for HostError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Discover,
    Health(BuiltinPlugin),
    Inspect(BuiltinPlugin),
    Control(BuiltinPlugin),
    InspectExternal,
    ControlExternal,
    Offline,
    OfflineFaultInject,
    CompileMacro,
}

impl Operation {
    fn prefix(self) -> [u8; REQUEST_PREFIX] {
        let [version, op, target] = match self {
            Self::Discover => [b'1', 1, 0],
            Self::Health(slot) => [b'1', 2, slot.get()],
            Self::Inspect(slot) => [b'1', 3, slot.get()],
            Self::Control(slot) => [b'2', 4, slot.get()],
            Self::InspectExternal => [b'1', 5, 0],
            Self::ControlExternal => [b'2', 6, 0],
            Self::Offline => [b'0', 7, 0],
            Self::OfflineFaultInject => [b'0', 8, 0],
            Self::CompileMacro => [b'0', 9, 0],
        };
        [b'R', b'G', b'P', version, op, target]
    }

    fn parse(prefix: &[u8; REQUEST_PREFIX]) -> Option<Self> {
        match *prefix {
            [b'R', b'G', b'P', b'1', 1, 0] => Some(Self::Discover),
            [b'R', b'G', b'P', b'1', 2, slot] => BuiltinPlugin::new(slot).map(Self::Health),
            [b'R', b'G', b'P', b'1', 3, slot] => BuiltinPlugin::new(slot).map(Self::Inspect),
            [b'R', b'G', b'P', b'2', 4, slot] => BuiltinPlugin::new(slot).map(Self::Control),
            [b'R', b'G', b'P', b'1', 5, 0] => Some(Self::InspectExternal),
            [b'R', b'G', b'P', b'2', 6, 0] => Some(Self::ControlExternal),
            [b'R', b'G', b'P', b'0', 7, 0] => Some(Self::Offline),
            [b'R', b'G', b'P', b'0', 8, 0] => Some(Self::OfflineFaultInject),
            [b'R', b'G', b'P', b'0', 9, 0] => Some(Self::CompileMacro),
            _ => None,
        }
    }

    fn length_bytes(self) -> usize {
        match self {
            Self::Control(_)
            | Self::InspectExternal
            | Self::ControlExternal
            | Self::CompileMacro => 2,
            Self::Offline | Self::OfflineFaultInject => 4,
            _ => 0,
        }
    }

    #[cfg(windows)]
    fn request(self, body: &[u8]) -> Vec<u8> {
        let length = self.length_bytes();
        let mut frame = Vec::with_capacity(REQUEST_PREFIX + length + body.len());
        frame.extend_from_slice(&self.prefix());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes()[..length]);
        frame.extend_from_slice(body);
        frame
    }
}

/// Synchronous IPC handshake only; it does not confirm hardware presence.
pub fn health_check(plugin: BuiltinPlugin, timeout: Duration) -> Result<(), HostError> {
    exchange(Operation::Health(plugin), &[], timeout).map(drop)
}

/// Runs platform discovery, without activating a device plugin. Call off the UI thread.
pub fn discover(timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Discover, &[], timeout)
}

/// Runs a built-in plugin's read-only inspection. Call off the UI thread.
pub fn inspect(plugin: BuiltinPlugin, timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Inspect(plugin), &[], timeout)
}

/// Runs one control operation on an explicitly registered built-in plugin.
/// Call off the UI thread. The embedding platform authorizes the request.
pub fn control(plugin: BuiltinPlugin, body: &str, timeout: Duration) -> Result<String, HostError> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    exchange(Operation::Control(plugin), body.as_bytes(), timeout)
}

pub fn inspect_external(
    target: ExternalTarget<'_>,
    timeout: Duration,
) -> Result<String, HostError> {
    exchange(Operation::InspectExternal, &target.encode("")?, timeout)
}

pub fn control_external(
    target: ExternalTarget<'_>,
    body: &str,
    timeout: Duration,
) -> Result<String, HostError> {
    exchange(Operation::ControlExternal, &target.encode(body)?, timeout)
}

#[cfg(feature = "test-fixtures")]
pub fn health_check_with_worker(
    executable: &Path,
    plugin: BuiltinPlugin,
    timeout: Duration,
) -> Result<(), HostError> {
    exchange_with_executable(
        Operation::Health(plugin),
        &[],
        timeout,
        Some(executable),
        None,
        None,
    )
    .map(drop)
}

#[cfg(feature = "test-fixtures")]
pub fn discover_with_worker(executable: &Path, timeout: Duration) -> Result<String, HostError> {
    exchange_with_executable(
        Operation::Discover,
        &[],
        timeout,
        Some(executable),
        None,
        None,
    )
}

#[cfg(feature = "test-fixtures")]
pub fn inspect_with_worker(
    executable: &Path,
    plugin: BuiltinPlugin,
    timeout: Duration,
) -> Result<String, HostError> {
    exchange_with_executable(
        Operation::Inspect(plugin),
        &[],
        timeout,
        Some(executable),
        None,
        None,
    )
}

#[cfg(feature = "test-fixtures")]
pub fn control_with_worker(
    executable: &Path,
    plugin: BuiltinPlugin,
    body: &str,
    timeout: Duration,
) -> Result<String, HostError> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    exchange_with_executable(
        Operation::Control(plugin),
        body.as_bytes(),
        timeout,
        Some(executable),
        None,
        None,
    )
}

#[cfg(feature = "test-fixtures")]
pub fn inspect_external_with_worker(
    executable: &Path,
    target: ExternalTarget<'_>,
    timeout: Duration,
) -> Result<String, HostError> {
    exchange_with_executable(
        Operation::InspectExternal,
        &target.encode("")?,
        timeout,
        Some(executable),
        None,
        None,
    )
}

#[cfg(feature = "test-fixtures")]
pub fn control_external_with_worker(
    executable: &Path,
    target: ExternalTarget<'_>,
    body: &str,
    timeout: Duration,
) -> Result<String, HostError> {
    exchange_with_executable(
        Operation::ControlExternal,
        &target.encode(body)?,
        timeout,
        Some(executable),
        None,
        None,
    )
}

/// Supervises hardware workers for a USB model. The embedding platform supplies
/// the same private lock directory across all routes that can touch the model.
#[derive(Clone, Copy)]
pub struct DeviceWorkerKey<'a> {
    #[cfg(windows)]
    vid: u16,
    #[cfg(windows)]
    pid: u16,
    #[cfg(windows)]
    locks_directory: &'a Path,
    #[cfg(not(windows))]
    _locks_directory: &'a Path,
}

impl<'a> DeviceWorkerKey<'a> {
    pub fn new(vid: u16, pid: u16, locks_directory: &'a Path) -> Self {
        #[cfg(windows)]
        {
            Self {
                vid,
                pid,
                locks_directory,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (vid, pid);
            Self {
                _locks_directory: locks_directory,
            }
        }
    }

    pub fn inspect(self, plugin: BuiltinPlugin, timeout: Duration) -> Result<String, HostError> {
        self.exchange(Operation::Inspect(plugin), &[], timeout)
    }

    pub fn control(
        self,
        plugin: BuiltinPlugin,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        if body.len() > MAX_REQUEST_BYTES {
            return Err(HostError::RequestTooLarge);
        }
        self.exchange(Operation::Control(plugin), body.as_bytes(), timeout)
    }

    pub fn inspect_external(
        self,
        target: ExternalTarget<'_>,
        timeout: Duration,
    ) -> Result<String, HostError> {
        self.exchange(Operation::InspectExternal, &target.encode("")?, timeout)
    }

    pub fn control_external(
        self,
        target: ExternalTarget<'_>,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        self.exchange(Operation::ControlExternal, &target.encode(body)?, timeout)
    }

    #[cfg(feature = "test-fixtures")]
    pub fn inspect_with_worker(
        self,
        executable: &Path,
        plugin: BuiltinPlugin,
        timeout: Duration,
    ) -> Result<String, HostError> {
        exchange_with_executable(
            Operation::Inspect(plugin),
            &[],
            timeout,
            Some(executable),
            None,
            Some(self),
        )
    }

    #[cfg(feature = "test-fixtures")]
    pub fn control_with_worker(
        self,
        executable: &Path,
        plugin: BuiltinPlugin,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        if body.len() > MAX_REQUEST_BYTES {
            return Err(HostError::RequestTooLarge);
        }
        exchange_with_executable(
            Operation::Control(plugin),
            body.as_bytes(),
            timeout,
            Some(executable),
            None,
            Some(self),
        )
    }

    #[cfg(feature = "test-fixtures")]
    pub fn inspect_external_with_worker(
        self,
        executable: &Path,
        target: ExternalTarget<'_>,
        timeout: Duration,
    ) -> Result<String, HostError> {
        exchange_with_executable(
            Operation::InspectExternal,
            &target.encode("")?,
            timeout,
            Some(executable),
            None,
            Some(self),
        )
    }

    #[cfg(feature = "test-fixtures")]
    pub fn control_external_with_worker(
        self,
        executable: &Path,
        target: ExternalTarget<'_>,
        body: &str,
        timeout: Duration,
    ) -> Result<String, HostError> {
        exchange_with_executable(
            Operation::ControlExternal,
            &target.encode(body)?,
            timeout,
            Some(executable),
            None,
            Some(self),
        )
    }

    fn exchange(self, op: Operation, body: &[u8], timeout: Duration) -> Result<String, HostError> {
        exchange_with_executable(op, body, timeout, None, None, Some(self))
    }
}

/// Upload only inert package/fixture bytes to a worker that opted into this route.
pub fn offline(body: &[u8], timeout: Duration) -> Result<String, HostError> {
    offline_with_executable(body, timeout, None, None)
}

/// Upload inert package/fixture bytes for isolated fault-injection replay.
pub fn offline_fault_inject(body: &[u8], timeout: Duration) -> Result<String, HostError> {
    if body.len() > MAX_OFFLINE_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    exchange_with_executable(
        Operation::OfflineFaultInject,
        body,
        timeout,
        None,
        None,
        None,
    )
}

/// Compile a `*.macro.luau` script inside a short-lived, Job-Object-sandboxed
/// `rigpanel-worker.exe` pure-compute process and return the validated [`MacroProgram`].
pub fn compile_macro_luau(source: &str, timeout: Duration) -> Result<MacroProgram, HostError> {
    compile_macro_luau_inner(None, source, timeout)
}

/// Compile a `*.macro.luau` script using an explicit worker executable path
/// (used by integration tests and isolated hosts).
pub fn compile_macro_luau_with_executable(
    worker: &Path,
    source: &str,
    timeout: Duration,
) -> Result<MacroProgram, HostError> {
    compile_macro_luau_inner(Some(worker), source, timeout)
}

fn compile_macro_luau_inner(
    executable: Option<&Path>,
    source: &str,
    timeout: Duration,
) -> Result<MacroProgram, HostError> {
    if source.len() > MAX_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    let reply = exchange_with_executable(
        Operation::CompileMacro,
        source.as_bytes(),
        timeout,
        executable,
        None,
        None,
    )?;
    let decoded: protocol::macro_wire::MacroCompileReply =
        serde_json::from_str(&reply).map_err(|_| HostError::InvalidResponse)?;
    match decoded {
        protocol::macro_wire::MacroCompileReply::Ok { program } => {
            program.validate().map_err(|_| HostError::InvalidResponse)?;
            Ok(program)
        }
        protocol::macro_wire::MacroCompileReply::TimedOut => Err(HostError::TimedOut),
        protocol::macro_wire::MacroCompileReply::OutputTooLarge => Err(HostError::ResponseTooLarge),
        protocol::macro_wire::MacroCompileReply::MemoryLimitExceeded
        | protocol::macro_wire::MacroCompileReply::Failed => Err(HostError::OperationFailed),
    }
}

/// A monotonic stop signal shared by the offline scheduler and the supervisor.
#[derive(Clone, Default)]
pub struct OfflineCancellation(Arc<AtomicBool>);

impl OfflineCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Returns `Cancelled` only when no worker was started or its exit is confirmed.
pub fn offline_cancellable(
    body: &[u8],
    timeout: Duration,
    cancellation: &OfflineCancellation,
) -> Result<String, HostError> {
    offline_with_executable(body, timeout, None, Some(cancellation))
}

/// Exercise the real offline route from an integration test executable whose
/// test harness cannot also act as the worker. No device route accepts this override.
#[cfg(feature = "test-fixtures")]
pub fn offline_with_worker(
    executable: &Path,
    body: &[u8],
    timeout: Duration,
) -> Result<String, HostError> {
    offline_with_executable(body, timeout, Some(executable), None)
}

#[cfg(feature = "test-fixtures")]
pub fn offline_cancellable_with_worker(
    executable: &Path,
    body: &[u8],
    timeout: Duration,
    cancellation: &OfflineCancellation,
) -> Result<String, HostError> {
    offline_with_executable(body, timeout, Some(executable), Some(cancellation))
}

fn offline_with_executable(
    body: &[u8],
    timeout: Duration,
    executable: Option<&Path>,
    cancellation: Option<&OfflineCancellation>,
) -> Result<String, HostError> {
    if body.len() > MAX_OFFLINE_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    exchange_with_executable(
        Operation::Offline,
        body,
        timeout,
        executable,
        cancellation,
        None,
    )
}

fn exchange(op: Operation, body: &[u8], timeout: Duration) -> Result<String, HostError> {
    exchange_with_executable(op, body, timeout, None, None, None)
}

fn exchange_with_executable(
    op: Operation,
    body: &[u8],
    timeout: Duration,
    executable: Option<&Path>,
    cancellation: Option<&OfflineCancellation>,
    device: Option<DeviceWorkerKey<'_>>,
) -> Result<String, HostError> {
    #[cfg(windows)]
    {
        let frame = windows::run(
            op,
            &op.request(body),
            timeout,
            executable,
            cancellation,
            device,
        )?;
        if reply_length(op, &frame)? != Some(frame.len()) {
            return Err(HostError::InvalidResponse);
        }
        match frame[6] {
            0 => {
                String::from_utf8(frame[HEADER..].to_vec()).map_err(|_| HostError::InvalidResponse)
            }
            1 => Err(HostError::OperationFailed),
            2 => Err(HostError::ResponseTooLarge),
            _ => Err(HostError::InvalidResponse),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (op, body, timeout, executable, cancellation, device);
        Err(HostError::UnsupportedPlatform)
    }
}

/// Checks each arriving fragment, including data sent before a worker hangs.
#[cfg(windows)]
fn reply_length(operation: Operation, frame: &[u8]) -> Result<Option<usize>, HostError> {
    let expected = operation.prefix();
    let prefix = frame.len().min(expected.len());
    if frame[..prefix] != expected[..prefix] {
        return Err(HostError::InvalidResponse);
    }
    if frame.len() < HEADER {
        return Ok(None);
    }
    let status = frame[6];
    let size = u16::from_le_bytes([frame[7], frame[8]]) as usize;
    if size > MAX_REPLY_BYTES {
        return Err(HostError::ResponseTooLarge);
    }
    if status > 2
        || ((status != 0 || matches!(operation, Operation::Health(_))) && size != 0)
        || frame.len() > HEADER + size
    {
        return Err(HostError::InvalidResponse);
    }
    Ok(Some(HEADER + size))
}

// Reject trailing bytes before dispatch and only allocate a bounded body.
fn read_request(
    reader: &mut impl Read,
    accepts: impl FnOnce(Operation) -> bool,
) -> Option<(Operation, Vec<u8>)> {
    let mut prefix = [0; REQUEST_PREFIX];
    reader.read_exact(&mut prefix).ok()?;
    let operation = Operation::parse(&prefix)?;
    if !accepts(operation) {
        return None;
    }
    let mut size = [0; 4];
    reader
        .read_exact(&mut size[..operation.length_bytes()])
        .ok()?;
    let size = u32::from_le_bytes(size) as usize;
    let limit = match operation {
        Operation::Offline | Operation::OfflineFaultInject => MAX_OFFLINE_REQUEST_BYTES,
        _ => MAX_REQUEST_BYTES,
    };
    if size > limit {
        return None;
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).ok()?;
    if reader.read(&mut [0]).ok()? != 0 {
        return None;
    }
    Some((operation, body))
}

/// Minimal embedding for a health-check-only executable.
pub fn worker_entry() -> Option<ExitCode> {
    worker_entry_with(|| Err(String::new()), |_| Err(String::new()))
}

/// Call first in `main`, before initializing device libraries, a UI, or a stdout logger.
/// Only a validated, bounded request dispatches to a callback. Callback errors stay private.
pub fn worker_entry_with(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: impl FnOnce(BuiltinPlugin) -> Result<String, String>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        Some(inspect),
        None::<fn(BuiltinPlugin, &str) -> Result<String, String>>,
        None::<fn(ExternalTarget<'_>) -> Result<String, String>>,
        None::<fn(ExternalTarget<'_>, &str) -> Result<String, String>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

/// Opt in to the control protocol in a worker that validates operation
/// permissions and device identity before dispatching control operations.
pub fn worker_entry_with_control(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: impl FnOnce(BuiltinPlugin) -> Result<String, String>,
    control: impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        Some(inspect),
        Some(control),
        None::<fn(ExternalTarget<'_>) -> Result<String, String>>,
        None::<fn(ExternalTarget<'_>, &str) -> Result<String, String>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

/// Opt in to external routing in a single-worker Windows Job. The embedding
/// platform must revalidate the fingerprint, grants and binding evidence
/// before allowing hardware access.
pub fn worker_entry_with_routes(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: impl FnOnce(BuiltinPlugin) -> Result<String, String>,
    control: impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>,
    inspect_external: impl FnOnce(ExternalTarget<'_>) -> Result<String, String>,
    control_external: impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>,
    offline: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        Some(inspect),
        Some(control),
        Some(inspect_external),
        Some(control_external),
        offline,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

/// Entry point with built-in inspect/control/health routes disabled.
/// Keeps `Discover`, `InspectExternal`, `ControlExternal`, and `Offline` active.
pub fn worker_entry_external_only(
    discover: impl FnOnce() -> Result<String, String>,
    inspect_external: impl FnOnce(ExternalTarget<'_>) -> Result<String, String>,
    control_external: impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>,
    offline: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        None::<fn(BuiltinPlugin) -> Result<String, String>>,
        None::<fn(BuiltinPlugin, &str) -> Result<String, String>>,
        Some(inspect_external),
        Some(control_external),
        offline,
        None::<fn(&[u8]) -> Result<String, HostError>>,
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

/// Full entry point for the dedicated `rigpanel-worker.exe` binary, adding
/// `RGP0` op 8 (`OfflineFaultInject`) without altering legacy call sites.
pub fn worker_entry_dedicated(
    discover: impl FnOnce() -> Result<String, String>,
    inspect_external: impl FnOnce(ExternalTarget<'_>) -> Result<String, String>,
    control_external: impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>,
    offline: impl FnOnce(&[u8]) -> Result<String, HostError>,
    offline_fault_inject: impl FnOnce(&[u8]) -> Result<String, HostError>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        None::<fn(BuiltinPlugin) -> Result<String, String>>,
        None::<fn(BuiltinPlugin, &str) -> Result<String, String>>,
        Some(inspect_external),
        Some(control_external),
        Some(offline),
        Some(offline_fault_inject),
        None::<fn(&[u8]) -> Result<String, HostError>>,
    )
}

/// Full entry point for `rigpanel-worker.exe` including `RGP0` op 9
/// (`CompileMacro`) for Compile-Once pure-compute Luau macro compilation.
pub fn worker_entry_dedicated_with_macro(
    discover: impl FnOnce() -> Result<String, String>,
    inspect_external: impl FnOnce(ExternalTarget<'_>) -> Result<String, String>,
    control_external: impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>,
    offline: impl FnOnce(&[u8]) -> Result<String, HostError>,
    offline_fault_inject: impl FnOnce(&[u8]) -> Result<String, HostError>,
    compile_macro: impl FnOnce(&[u8]) -> Result<String, HostError>,
) -> Option<ExitCode> {
    worker_entry_inner(
        discover,
        None::<fn(BuiltinPlugin) -> Result<String, String>>,
        None::<fn(BuiltinPlugin, &str) -> Result<String, String>>,
        Some(inspect_external),
        Some(control_external),
        Some(offline),
        Some(offline_fault_inject),
        Some(compile_macro),
    )
}

/// Public check for the dedicated worker binary serving `RGP3` persistent pipes.
pub fn verify_worker_job() -> bool {
    has_worker_job()
}

/// Serve persistent `RGP3` requests over the Overlapped Named Pipe named on the
/// command line (`--rigpanel-worker-pipe <pipe>`). Pins the first validated
/// `(plugin_id, expected_sha256)` so one worker process never serves two plugins.
#[cfg(windows)]
pub fn worker_entry_rgp3(
    inspect_external: impl FnMut(ExternalTarget<'_>) -> Result<String, String>,
    control_external: impl FnMut(ExternalTarget<'_>, &str) -> Result<String, String>,
) -> Option<ExitCode> {
    worker_entry_rgp3_v4(
        inspect_external,
        control_external,
        |_, _, _| Err(HostError::InvalidResponse),
        |_, _, _| Err(HostError::InvalidResponse),
        |_, _| Err(HostError::InvalidResponse),
        || {},
    )
}

/// Serve persistent `RGP3` requests including Manifest v4 async `ReportPush`
/// streaming (`SubscribeReports` / `UnsubscribeReports`) and `ProbeSubDevices`.
/// Invokes `on_exit` on every exit path so background Interrupt-IN pump threads
/// stop and join before process exit.
#[cfg(windows)]
pub fn worker_entry_rgp3_v4(
    mut inspect_external: impl FnMut(ExternalTarget<'_>) -> Result<String, String>,
    mut control_external: impl FnMut(ExternalTarget<'_>, &str) -> Result<String, String>,
    mut probe_sub_devices: impl FnMut(
        ExternalTarget<'_>,
        &str,
        &ReportPushSender,
    ) -> Result<String, HostError>,
    mut subscribe_reports: impl FnMut(
        ExternalTarget<'_>,
        &str,
        &ReportPushSender,
    ) -> Result<String, HostError>,
    mut unsubscribe_reports: impl FnMut(ExternalTarget<'_>, &str) -> Result<String, HostError>,
    mut on_exit: impl FnMut(),
) -> Option<ExitCode> {
    use rgp3::{
        RGP3_ERR_INVALID_REQUEST, RGP3_ERR_OPERATION_FAILED, RGP3_ERR_RESPONSE_TOO_LARGE,
        Rgp3MsgType, WORKER_PIPE_ARG,
    };
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_PIPE_ARG)) {
        return None;
    }
    let Some(pipe_name) = args.next().and_then(|s| s.into_string().ok()) else {
        return Some(ExitCode::FAILURE);
    };
    if args.next().is_some() || !has_worker_job() {
        return Some(ExitCode::FAILURE);
    }
    let Ok(client) = WorkerPipeClient::connect(&pipe_name) else {
        return Some(ExitCode::FAILURE);
    };
    let push_sender = client.push_sender();
    let mut pinned: Option<(String, String)> = None;
    let code = loop {
        let idle_deadline = std::time::Instant::now() + Duration::from_secs(300);
        let Ok((hdr, payload)) = client.recv_request(idle_deadline) else {
            break ExitCode::FAILURE;
        };
        let reply_deadline = std::time::Instant::now() + Duration::from_secs(4);
        match hdr.msg_type {
            Rgp3MsgType::Hello => {
                if !payload.is_empty() {
                    let _ = client.send_reply(
                        Rgp3MsgType::Error,
                        RGP3_ERR_INVALID_REQUEST,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    );
                    break ExitCode::FAILURE;
                }
                if client
                    .send_reply(
                        Rgp3MsgType::Hello,
                        0,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    )
                    .is_err()
                {
                    break ExitCode::FAILURE;
                }
            }
            Rgp3MsgType::Shutdown => {
                break ExitCode::SUCCESS;
            }
            Rgp3MsgType::InspectExternal
            | Rgp3MsgType::ControlExternal
            | Rgp3MsgType::ProbeSubDevices
            | Rgp3MsgType::SubscribeReports
            | Rgp3MsgType::UnsubscribeReports => {
                let Some((target, text)) = ExternalTarget::decode(&payload) else {
                    let _ = client.send_reply(
                        Rgp3MsgType::Error,
                        RGP3_ERR_INVALID_REQUEST,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    );
                    break ExitCode::FAILURE;
                };
                if let Some((ref pid, ref sha)) = pinned {
                    if target.plugin_id() != pid || target.expected_sha256() != sha {
                        let _ = client.send_reply(
                            Rgp3MsgType::Error,
                            RGP3_ERR_INVALID_REQUEST,
                            hdr.seq_id,
                            hdr.subdevice_slot,
                            &[],
                            reply_deadline,
                        );
                        break ExitCode::FAILURE;
                    }
                } else {
                    pinned = Some((
                        target.plugin_id().to_owned(),
                        target.expected_sha256().to_owned(),
                    ));
                }
                let result = match hdr.msg_type {
                    Rgp3MsgType::InspectExternal => {
                        if !text.is_empty() {
                            Err(HostError::InvalidResponse)
                        } else {
                            inspect_external(target).map_err(|_| HostError::OperationFailed)
                        }
                    }
                    Rgp3MsgType::ControlExternal => {
                        control_external(target, text).map_err(|_| HostError::OperationFailed)
                    }
                    Rgp3MsgType::ProbeSubDevices => probe_sub_devices(target, text, &push_sender),
                    Rgp3MsgType::SubscribeReports => subscribe_reports(target, text, &push_sender),
                    Rgp3MsgType::UnsubscribeReports => unsubscribe_reports(target, text),
                    _ => unreachable!(),
                };
                let sent = match result {
                    Ok(reply) if reply.len() <= MAX_REPLY_BYTES => client.send_reply(
                        hdr.msg_type,
                        0,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        reply.as_bytes(),
                        reply_deadline,
                    ),
                    Ok(_) | Err(HostError::ResponseTooLarge) => client.send_reply(
                        Rgp3MsgType::Error,
                        RGP3_ERR_RESPONSE_TOO_LARGE,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    ),
                    Err(HostError::InvalidResponse) => client.send_reply(
                        Rgp3MsgType::Error,
                        RGP3_ERR_INVALID_REQUEST,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    ),
                    Err(_) => client.send_reply(
                        Rgp3MsgType::Error,
                        RGP3_ERR_OPERATION_FAILED,
                        hdr.seq_id,
                        hdr.subdevice_slot,
                        &[],
                        reply_deadline,
                    ),
                };
                if sent.is_err() {
                    break ExitCode::FAILURE;
                }
            }
            Rgp3MsgType::Error | Rgp3MsgType::ReportPush => {
                break ExitCode::FAILURE;
            }
        }
    };
    on_exit();
    Some(code)
}

#[cfg(not(windows))]
pub fn worker_entry_rgp3(
    _inspect_external: impl FnMut(ExternalTarget<'_>) -> Result<String, String>,
    _control_external: impl FnMut(ExternalTarget<'_>, &str) -> Result<String, String>,
) -> Option<ExitCode> {
    None
}

fn has_worker_job() -> bool {
    #[cfg(windows)]
    {
        windows::has_worker_job()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_entry_inner(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: Option<impl FnOnce(BuiltinPlugin) -> Result<String, String>>,
    control: Option<impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>>,
    inspect_external: Option<impl FnOnce(ExternalTarget<'_>) -> Result<String, String>>,
    control_external: Option<impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>>,
    offline: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
    offline_fault_inject: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
    compile_macro: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
) -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return None;
    }
    if args.next().is_some() {
        return Some(ExitCode::FAILURE);
    }
    let handle = || -> Option<()> {
        let (operation, body) =
            read_request(&mut io::stdin().lock(), |operation| match operation {
                Operation::Health(_) | Operation::Inspect(_) => inspect.is_some(),
                Operation::Control(_) => control.is_some(),
                Operation::InspectExternal => inspect_external.is_some() && has_worker_job(),
                Operation::ControlExternal => control_external.is_some() && has_worker_job(),
                Operation::Offline => offline.is_some() && has_worker_job(),
                Operation::OfflineFaultInject => offline_fault_inject.is_some() && has_worker_job(),
                Operation::CompileMacro => compile_macro.is_some() && has_worker_job(),
                Operation::Discover => true,
            })?;
        let private =
            |result: Result<String, String>| result.map_err(|_| HostError::OperationFailed);
        let result = match operation {
            Operation::Discover => private(discover()),
            Operation::Health(_) => Ok(String::new()),
            Operation::Inspect(plugin) => private(inspect?(plugin)),
            Operation::Control(plugin) => {
                private(control?(plugin, std::str::from_utf8(&body).ok()?))
            }
            Operation::InspectExternal => {
                let (target, text) = ExternalTarget::decode(&body)?;
                if !text.is_empty() {
                    return None;
                }
                private(inspect_external?(target))
            }
            Operation::ControlExternal => {
                let (target, text) = ExternalTarget::decode(&body)?;
                private(control_external?(target, text))
            }
            Operation::Offline => offline?(&body),
            Operation::OfflineFaultInject => offline_fault_inject?(&body),
            Operation::CompileMacro => compile_macro?(&body),
        };
        let (code, text) = match &result {
            Ok(text) if text.len() <= MAX_REPLY_BYTES => (0, text.as_bytes()),
            Ok(_) | Err(HostError::ResponseTooLarge) => (2, &[][..]),
            Err(_) => (1, &[][..]),
        };
        let mut writer = io::stdout().lock();
        writer.write_all(&operation.prefix()).ok()?;
        writer.write_all(&[code]).ok()?;
        writer.write_all(&(text.len() as u16).to_le_bytes()).ok()?;
        writer.write_all(text).ok()?;
        writer.flush().ok()
    };
    Some(if handle().is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_compile_macro_preserves_existing_prefixes() {
        let slot = BuiltinPlugin::new(3).unwrap();
        let cases = [
            (Operation::Discover, *b"RGP1\x01\x00", 0),
            (Operation::Health(slot), *b"RGP1\x02\x03", 0),
            (Operation::Inspect(slot), *b"RGP1\x03\x03", 0),
            (Operation::Control(slot), *b"RGP2\x04\x03", 2),
            (Operation::InspectExternal, *b"RGP1\x05\x00", 2),
            (Operation::ControlExternal, *b"RGP2\x06\x00", 2),
            (Operation::Offline, *b"RGP0\x07\x00", 4),
            (Operation::OfflineFaultInject, *b"RGP0\x08\x00", 4),
            (Operation::CompileMacro, *b"RGP0\x09\x00", 2),
        ];
        for (op, expected_prefix, expected_len_bytes) in cases {
            assert_eq!(op.prefix(), expected_prefix);
            assert_eq!(Operation::parse(&expected_prefix), Some(op));
            assert_eq!(op.length_bytes(), expected_len_bytes);
        }
    }

    #[test]
    fn compile_macro_rejects_oversized_source_and_zero_timeout_before_spawn() {
        let huge = " ".repeat(MAX_REQUEST_BYTES + 1);
        assert!(matches!(
            compile_macro_luau(&huge, Duration::from_secs(1)),
            Err(HostError::RequestTooLarge)
        ));
        assert!(matches!(
            compile_macro_luau("return {}", Duration::ZERO),
            Err(HostError::TimedOut)
        ));
    }
}
