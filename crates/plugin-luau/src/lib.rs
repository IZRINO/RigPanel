//! External Luau device plugins.

pub mod adapter;
pub mod diagnostics;
mod direct;
pub mod fault_inject;
pub mod loader;
mod resources;
mod runtime;
pub mod transport;
mod vm_diagnostics;

#[cfg(test)]
mod q2_30_proptest;

pub use adapter::LuauControl;
pub use direct::{ScopedDirectHidTransport, direct_hid_error};
pub use transport::{HidTransport, MockExchange, MockHidTransport, MockVerification, hid_error};

/// Maximum shared deadline for Luau initialization and device callbacks.
pub const DEVICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(3400);
