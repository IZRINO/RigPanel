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
/// Maximum number of UTF-8 bytes returned by one discovery or inspection.
pub const MAX_REPLY_BYTES: usize = 4096;
#[cfg(windows)]
const HEADER: usize = 9;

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
}

impl Operation {
    fn request(self) -> [u8; 6] {
        let [op, target] = match self {
            Self::Discover => [1, 0],
            Self::Health(slot) => [2, slot.get()],
            Self::Inspect(slot) => [3, slot.get()],
        };
        [b'R', b'G', b'P', b'1', op, target]
    }

    fn parse(request: &[u8]) -> Option<Self> {
        match request.strip_prefix(b"RGP1")? {
            [1, 0] => Some(Self::Discover),
            [2, slot] => BuiltinPlugin::new(*slot).map(Self::Health),
            [3, slot] => BuiltinPlugin::new(*slot).map(Self::Inspect),
            _ => None,
        }
    }
}

/// Synchronous IPC handshake only; it does not confirm hardware presence.
pub fn health_check(plugin: BuiltinPlugin, timeout: Duration) -> Result<(), HostError> {
    exchange(Operation::Health(plugin), timeout).map(drop)
}

/// Runs platform discovery, without activating a device plugin. Call off the UI thread.
pub fn discover(timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Discover, timeout)
}

/// Runs a built-in plugin's read-only inspection. Call off the UI thread.
pub fn inspect(plugin: BuiltinPlugin, timeout: Duration) -> Result<String, HostError> {
    exchange(Operation::Inspect(plugin), timeout)
}

fn exchange(op: Operation, timeout: Duration) -> Result<String, HostError> {
    #[cfg(windows)]
    {
        let frame = windows::run(op, timeout)?;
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
        let _ = (op, timeout);
        Err(HostError::UnsupportedPlatform)
    }
}

/// Checks each arriving fragment, including data sent before a worker hangs.
#[cfg(windows)]
fn reply_length(operation: Operation, frame: &[u8]) -> Result<Option<usize>, HostError> {
    let request = operation.request();
    let prefix = frame.len().min(request.len());
    if frame[..prefix] != request[..prefix] {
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
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return None;
    }
    if args.next().is_some() {
        return Some(ExitCode::FAILURE);
    }
    let handle = || -> Option<()> {
        // A valid request is six bytes plus EOF. Never consume unbounded caller input.
        let mut request = Vec::new();
        io::stdin().lock().take(7).read_to_end(&mut request).ok()?;
        let operation = Operation::parse(&request)?;
        let result = match operation {
            Operation::Discover => discover(),
            Operation::Health(_) => Ok(String::new()),
            Operation::Inspect(plugin) => inspect(plugin),
        };
        let (code, text) = match &result {
            Ok(text) if text.len() <= MAX_REPLY_BYTES => (0, text.as_bytes()),
            Ok(_) => (2, &[][..]),
            Err(_) => (1, &[][..]),
        };
        let mut writer = io::stdout().lock();
        writer.write_all(&request).ok()?;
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
