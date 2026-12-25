//! Explicit identity keys separating worker pooling, physical-device
//! serialization, and authorization identity.

use crate::UsbId;

/// Physical USB model identity used to serialize writes and hardware access
/// across all plugins matching the same physical device.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PhysicalDeviceKey {
    pub vid: u16,
    pub pid: u16,
}

impl PhysicalDeviceKey {
    pub const fn new(vid: u16, pid: u16) -> Self {
        Self { vid, pid }
    }

    pub const fn from_usb(usb: UsbId) -> Self {
        Self {
            vid: usb.vid,
            pid: usb.pid,
        }
    }

    pub const fn usb(self) -> UsbId {
        UsbId {
            vid: self.vid,
            pid: self.pid,
        }
    }
}

/// Worker-process reuse identity. Enforces strict single-plugin-per-process
/// isolation: two plugins or two package digests never share a worker process.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WorkerPoolKey {
    pub plugin_id: String,
    pub content_sha256: String,
    pub device: PhysicalDeviceKey,
}

impl WorkerPoolKey {
    pub fn new(
        plugin_id: impl Into<String>,
        content_sha256: impl Into<String>,
        device: PhysicalDeviceKey,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            content_sha256: content_sha256.into(),
            device,
        }
    }
}

/// Authorization identity binding consent records to a specific plugin package
/// digest and grant schema version.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GrantIdentity {
    pub plugin_id: String,
    pub content_sha256: String,
    pub grant_version: u16,
}

impl GrantIdentity {
    pub fn new(
        plugin_id: impl Into<String>,
        content_sha256: impl Into<String>,
        grant_version: u16,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            content_sha256: content_sha256.into(),
            grant_version,
        }
    }
}
