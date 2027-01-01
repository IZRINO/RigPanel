//! Concrete [`MacroCompileBackend`] delegating Compile-Once `*.macro.luau`
//! evaluation to the isolated `rigpanel-worker.exe` Job-Object sandbox.
//! Keeps `rigpanel-platform` strictly zero-`mlua`.

use super::{MAX_MACRO_SOURCE_BYTES, MacroCompileBackend, MacroCompileError};
use crate::PlatformContext;
use rigpanel_plugin_api::MacroProgram;
use rigpanel_plugin_host::{self as host, HostError};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Compiles `*.macro.luau` scripts through a short-lived `rigpanel-worker.exe`
/// process without pulling `mlua` into `rigpanel-platform`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkerMacroCompiler {
    executable: Option<PathBuf>,
}

impl WorkerMacroCompiler {
    /// Resolve the sibling `rigpanel-worker.exe` binary on each compile.
    pub fn new() -> Self {
        Self { executable: None }
    }

    /// Use an explicit worker executable path (for isolated hosts and tests).
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: Some(executable.into()),
        }
    }

    /// Construct a compiler honoring any worker executable configured on `ctx`.
    pub fn from_context(ctx: &PlatformContext) -> Self {
        match ctx.macro_worker_executable() {
            Some(path) => Self::with_executable(path.to_path_buf()),
            None => Self::new(),
        }
    }

    pub fn executable(&self) -> Option<&Path> {
        self.executable.as_deref()
    }
}

impl MacroCompileBackend for WorkerMacroCompiler {
    fn compile_luau(
        &self,
        source: &str,
        timeout: Duration,
    ) -> Result<MacroProgram, MacroCompileError> {
        if source.is_empty() {
            return Err(MacroCompileError::new("macro source must not be empty"));
        }
        if source.len() > MAX_MACRO_SOURCE_BYTES {
            return Err(MacroCompileError::new(format!(
                "macro source exceeds {} byte compile limit ({} bytes)",
                MAX_MACRO_SOURCE_BYTES,
                source.len()
            )));
        }
        let result = match self.executable.as_deref() {
            Some(worker) => host::compile_macro_luau_with_executable(worker, source, timeout),
            None => host::compile_macro_luau(source, timeout),
        };
        result.map_err(map_compile_host_error)
    }
}

/// Compile a `*.macro.luau` script off the UI thread using `ctx`'s configured
/// worker executable (or sibling `rigpanel-worker.exe` in production).
pub fn compile_macro_with(
    ctx: &PlatformContext,
    source: &str,
    timeout: Duration,
) -> Result<MacroProgram, MacroCompileError> {
    WorkerMacroCompiler::from_context(ctx).compile_luau(source, timeout)
}

fn map_compile_host_error(err: HostError) -> MacroCompileError {
    match err {
        HostError::BeforeDispatch(inner) => map_compile_host_error(*inner),
        HostError::TimedOut => MacroCompileError::timed_out("macro script compilation timed out"),
        HostError::RequestTooLarge => MacroCompileError::new(format!(
            "macro source exceeds {MAX_MACRO_SOURCE_BYTES} byte compile limit"
        )),
        HostError::ResponseTooLarge => MacroCompileError::new(format!(
            "compiled macro IR exceeds {} byte reply limit",
            host::MAX_REPLY_BYTES
        )),
        HostError::OperationFailed => {
            MacroCompileError::new("macro script compilation failed or exceeded sandbox limits")
        }
        HostError::UnsupportedPlatform => {
            MacroCompileError::new("macro compilation requires Windows")
        }
        HostError::InvalidResponse => {
            MacroCompileError::new("worker returned invalid macro IR response")
        }
        HostError::Cancelled
        | HostError::CleanupPending
        | HostError::Exited(_)
        | HostError::Io(_) => MacroCompileError::new(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_source_limit_matches_worker_request_budget() {
        assert_eq!(MAX_MACRO_SOURCE_BYTES, host::MAX_REQUEST_BYTES);
        assert_eq!(MAX_MACRO_SOURCE_BYTES, 32 * 1024);
    }

    #[test]
    fn compiler_rejects_empty_and_oversized_sources_before_spawning() {
        let missing = PathBuf::from(r"C:\nonexistent\rigpanel-worker.exe");
        let compiler = WorkerMacroCompiler::with_executable(&missing);

        let empty_err = compiler
            .compile_luau("", Duration::from_secs(1))
            .unwrap_err();
        assert!(!empty_err.timed_out);
        assert!(empty_err.message.contains("empty"));

        let oversized = "a".repeat(MAX_MACRO_SOURCE_BYTES + 1);
        let size_err = compiler
            .compile_luau(&oversized, Duration::from_secs(1))
            .unwrap_err();
        assert!(!size_err.timed_out);
        assert!(size_err.message.contains("exceeds"));
    }

    #[test]
    fn host_error_mapping_preserves_timeout_and_bounds() {
        let timed_out = map_compile_host_error(HostError::TimedOut);
        assert!(timed_out.timed_out);

        let nested = map_compile_host_error(HostError::BeforeDispatch(Box::new(
            HostError::RequestTooLarge,
        )));
        assert!(!nested.timed_out);
        assert!(nested.message.contains("32768"));

        let reply = map_compile_host_error(HostError::ResponseTooLarge);
        assert!(!reply.timed_out);
        assert!(reply.message.contains("reply limit"));
    }
}
