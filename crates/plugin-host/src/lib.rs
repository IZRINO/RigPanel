//! Supervises bounded control-plane operations. This crate never opens a device.
use rigpanel_plugin_api::valid_plugin_id;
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

#[cfg(windows)]
mod windows;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Discover,
    Health(BuiltinPlugin),
    Inspect(BuiltinPlugin),
    Control(BuiltinPlugin),
    InspectExternal,
    ControlExternal,
    Offline,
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
            _ => None,
        }
    }

    fn length_bytes(self) -> usize {
        match self {
            Self::Control(_) | Self::InspectExternal | Self::ControlExternal => 2,
            Self::Offline => 4,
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

    fn exchange(self, op: Operation, body: &[u8], timeout: Duration) -> Result<String, HostError> {
        exchange_with_executable(op, body, timeout, None, None, Some(self))
    }
}

/// Upload only inert package/fixture bytes to a worker that opted into this route.
pub fn offline(body: &[u8], timeout: Duration) -> Result<String, HostError> {
    offline_with_executable(body, timeout, None, None)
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
        Operation::Offline => MAX_OFFLINE_REQUEST_BYTES,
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
    )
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

fn worker_entry_inner(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: Option<impl FnOnce(BuiltinPlugin) -> Result<String, String>>,
    control: Option<impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>>,
    inspect_external: Option<impl FnOnce(ExternalTarget<'_>) -> Result<String, String>>,
    control_external: Option<impl FnOnce(ExternalTarget<'_>, &str) -> Result<String, String>>,
    offline: Option<impl FnOnce(&[u8]) -> Result<String, HostError>>,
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
