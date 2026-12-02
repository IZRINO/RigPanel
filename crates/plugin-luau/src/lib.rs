//! External Luau device plugins.

pub mod adapter;
pub mod loader;
mod resources;
mod runtime;
pub mod transport;

pub use adapter::LuauControl;
pub use transport::{HidTransport, MockExchange, MockHidTransport, hid_error};

/// Maximum shared deadline for Luau initialization and device callbacks.
pub const DEVICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(3400);
