//! Isolated Compile-Once `RGP0` op 9 (`CompileMacro`) handler.
//!
//! Runs strictly inside a short-lived single-process Windows Job Object with
//! zero HID handles, zero filesystem/network access, and zero device locks.

use rigpanel_plugin_host::{HostError, MAX_REPLY_BYTES, protocol::macro_wire::MacroCompileReply};
use rigpanel_plugin_luau::{
    MAX_MACRO_COMPILE_TIMEOUT, MAX_MACRO_SOURCE_BYTES, MacroCompileError, compile_macro_luau,
};

pub(crate) fn compile_macro_worker(body: &[u8]) -> Result<String, HostError> {
    if body.len() > MAX_MACRO_SOURCE_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    let source = std::str::from_utf8(body).map_err(|_| HostError::InvalidResponse)?;
    let reply = match compile_macro_luau(source, MAX_MACRO_COMPILE_TIMEOUT) {
        Ok(program) => MacroCompileReply::Ok { program },
        Err(MacroCompileError::TimedOut) => MacroCompileReply::TimedOut,
        Err(MacroCompileError::MemoryLimitExceeded) => MacroCompileReply::MemoryLimitExceeded,
        Err(MacroCompileError::OutputTooLarge) => MacroCompileReply::OutputTooLarge,
        Err(MacroCompileError::SourceTooLarge) => return Err(HostError::RequestTooLarge),
        Err(_) => MacroCompileReply::Failed,
    };
    let json = serde_json::to_string(&reply).map_err(|_| HostError::InvalidResponse)?;
    if json.len() > MAX_REPLY_BYTES {
        return Err(HostError::ResponseTooLarge);
    }
    Ok(json)
}
