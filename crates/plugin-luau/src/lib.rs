//! External Luau device plugins.

pub mod adapter;
pub mod bytecode;
pub mod diagnostics;
mod direct;
pub mod fault_inject;
pub mod macro_compiler;
mod runtime;
pub mod transport;
pub mod v4_hooks;
mod vm_diagnostics;

#[cfg(test)]
mod q2_30_proptest;

pub use adapter::LuauControl;
pub use bytecode::BytecodeCache;
pub use direct::{ScopedDirectHidTransport, direct_hid_error};
pub use macro_compiler::{
    MACRO_LUAU_MEMORY_LIMIT, MAX_MACRO_COMPILE_TIMEOUT, MAX_MACRO_OUTPUT_BYTES,
    MAX_MACRO_SOURCE_BYTES, MacroCompileError, compile_macro_luau,
};
pub use rigpanel_plugin_api::DEVICE_BUDGET;
pub use transport::{HidTransport, MockExchange, MockHidTransport, MockVerification, hid_error};
pub use v4_hooks::{ReportContext, invoke_on_report, invoke_sub_device_probe};
