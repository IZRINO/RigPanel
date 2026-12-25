//! External Luau device plugins.

pub mod adapter;
pub mod bytecode;
pub mod diagnostics;
mod direct;
pub mod fault_inject;
mod runtime;
pub mod transport;
mod vm_diagnostics;

#[cfg(test)]
mod q2_30_proptest;

pub use adapter::LuauControl;
pub use bytecode::BytecodeCache;
pub use direct::{ScopedDirectHidTransport, direct_hid_error};
pub use rigpanel_plugin_api::DEVICE_BUDGET;
pub use transport::{HidTransport, MockExchange, MockHidTransport, MockVerification, hid_error};
