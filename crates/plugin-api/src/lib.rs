//! Compile-time contract for bundled device plugins. Not a shared-library ABI.

pub use rigpanel_devices::UsbId;

pub struct Manifest {
    pub id: &'static str,
    pub name: &'static str,
    pub device: &'static str,
    pub connection: &'static str,
    pub usb: UsbId,
    /// Increment when capabilities expand; an old grant must not authorize them.
    pub grant_version: u16,
}

pub struct BundledPlugin {
    pub manifest: Manifest,
    /// Invoked only in an explicitly authorized, supervised worker.
    pub inspect: fn() -> Result<String, String>,
}
