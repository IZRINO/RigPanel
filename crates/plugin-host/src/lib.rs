//! Supervises first-party device-control operations. This crate never opens an audio stream.
use std::{
    fmt, io,
    io::{Read, Write},
    process::ExitCode,
    time::Duration,
};

#[cfg(windows)]
mod windows;

const WORKER_ARG: &str = "--rigpanel-worker";
/// Maximum number of UTF-8 bytes in a control request.
pub const MAX_REQUEST_BYTES: usize = 4096;
/// Maximum number of UTF-8 bytes in any worker reply.
pub const MAX_REPLY_BYTES: usize = 4096;
const REQUEST_PREFIX: usize = 6;
const CONTROL_HEADER: usize = REQUEST_PREFIX + 2;
#[cfg(windows)]
const HEADER: usize = REQUEST_PREFIX + 3;

/// Stable non-zero slot in the embedding platform's first-party catalogue.
/// This is not a program name, filesystem path, or permission to load code.
pub type BuiltinPlugin = std::num::NonZeroU8;

#[derive(Debug)]
pub enum HostError {
    UnsupportedPlatform,
    Io(io::Error),
    Exited(Option<i32>),
    TimedOut,
    InvalidResponse,
    RequestTooLarge,
    ResponseTooLarge,
    OperationFailed,
    CleanupPending,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("device workers require Windows"),
            Self::Io(err) => write!(f, "worker supervision I/O: {err}"),
            Self::Exited(code) => write!(f, "worker exited unsuccessfully ({code:?})"),
            Self::TimedOut => f.write_str("worker timed out"),
            Self::InvalidResponse => f.write_str("worker reply did not match the protocol"),
            Self::RequestTooLarge => f.write_str("worker request exceeded the size limit"),
            Self::ResponseTooLarge => f.write_str("worker reply exceeded the size limit"),
            Self::OperationFailed => f.write_str("worker could not complete the operation"),
            Self::CleanupPending => f.write_str("worker termination has not been confirmed"),
        }
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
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
}

impl Operation {
    fn prefix(self) -> [u8; REQUEST_PREFIX] {
        let [version, op, target] = match self {
            Self::Discover => [b'1', 1, 0],
            Self::Health(slot) => [b'1', 2, slot.get()],
            Self::Inspect(slot) => [b'1', 3, slot.get()],
            Self::Control(slot) => [b'2', 4, slot.get()],
        };
        [b'R', b'G', b'P', version, op, target]
    }

    fn parse(prefix: &[u8; REQUEST_PREFIX]) -> Option<Self> {
        match *prefix {
            [b'R', b'G', b'P', b'1', 1, 0] => Some(Self::Discover),
            [b'R', b'G', b'P', b'1', 2, slot] => BuiltinPlugin::new(slot).map(Self::Health),
            [b'R', b'G', b'P', b'1', 3, slot] => BuiltinPlugin::new(slot).map(Self::Inspect),
            [b'R', b'G', b'P', b'2', 4, slot] => BuiltinPlugin::new(slot).map(Self::Control),
            _ => None,
        }
    }

    #[cfg(windows)]
    fn request(self, body: &str) -> Vec<u8> {
        let mut frame = Vec::with_capacity(if matches!(self, Self::Control(_)) {
            CONTROL_HEADER + body.len()
        } else {
            REQUEST_PREFIX
        });
        frame.extend_from_slice(&self.prefix());
        if matches!(self, Self::Control(_)) {
            frame.extend_from_slice(&(body.len() as u16).to_le_bytes());
            frame.extend_from_slice(body.as_bytes());
        }
        frame
    }
}

/// Synchronous IPC handshake only; it does not confirm hardware presence.
pub fn health_check(plugin: BuiltinPlugin, timeout: Duration) -> Result<(), HostError> {
    exchange(Operation::Health(plugin), "", timeout).map(drop)
}

/// Runs platform discovery, without activating a device plugin. Call off the UI thread.
pub fn discover(timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Discover, "", timeout)
}

/// Runs a built-in plugin's read-only inspection. Call off the UI thread.
pub fn inspect(plugin: BuiltinPlugin, timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Inspect(plugin), "", timeout)
}

/// Runs one control operation on an explicitly registered built-in plugin.
/// Call off the UI thread. The embedding platform authorizes the request.
pub fn control(plugin: BuiltinPlugin, body: &str, timeout: Duration) -> Result<String, HostError> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    exchange(Operation::Control(plugin), body, timeout)
}

fn exchange(op: Operation, body: &str, timeout: Duration) -> Result<String, HostError> {
    #[cfg(windows)]
    {
        let frame = windows::run(op, &op.request(body), timeout)?;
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
        let _ = (op, body, timeout);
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
fn read_request(reader: &mut impl Read, allow_control: bool) -> Option<(Operation, String)> {
    let mut prefix = [0; REQUEST_PREFIX];
    reader.read_exact(&mut prefix).ok()?;
    let operation = Operation::parse(&prefix)?;
    let body = if matches!(operation, Operation::Control(_)) {
        if !allow_control {
            return None;
        }
        let mut size = [0; CONTROL_HEADER - REQUEST_PREFIX];
        reader.read_exact(&mut size).ok()?;
        let size = u16::from_le_bytes(size) as usize;
        if size > MAX_REQUEST_BYTES {
            return None;
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()?
    } else {
        String::new()
    };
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
        inspect,
        None::<fn(BuiltinPlugin, &str) -> Result<String, String>>,
    )
}

/// Opt in to the control protocol in a worker that validates operation
/// permissions and device identity before dispatching control operations.
pub fn worker_entry_with_control(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: impl FnOnce(BuiltinPlugin) -> Result<String, String>,
    control: impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>,
) -> Option<ExitCode> {
    worker_entry_inner(discover, inspect, Some(control))
}

fn worker_entry_inner(
    discover: impl FnOnce() -> Result<String, String>,
    inspect: impl FnOnce(BuiltinPlugin) -> Result<String, String>,
    control: Option<impl FnOnce(BuiltinPlugin, &str) -> Result<String, String>>,
) -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return None;
    }
    if args.next().is_some() {
        return Some(ExitCode::FAILURE);
    }
    let handle = || -> Option<()> {
        let (operation, body) = read_request(&mut io::stdin().lock(), control.is_some())?;
        let result = match operation {
            Operation::Discover => discover(),
            Operation::Health(_) => Ok(String::new()),
            Operation::Inspect(plugin) => inspect(plugin),
            Operation::Control(plugin) => control?(plugin, &body),
        };
        let (code, text) = match &result {
            Ok(text) if text.len() <= MAX_REPLY_BYTES => (0, text.as_bytes()),
            Ok(_) => (2, &[][..]),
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
