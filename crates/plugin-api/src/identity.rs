//! Explicit five-key identity model separating logical device identity,
//! physical-device serialization, session binding, worker pooling, and
//! authorization identity.

use crate::model::valid_single_line_text;
use crate::{CapabilityError, UsbId, valid_plugin_id};
use serde::{Deserialize, Serialize};

const MAX_DISCRIMINATOR_BYTES: usize = 64;

/// Logical peripheral identity shared across wired USB, 2.4G receiver, and BLE
/// modes of the same physical product (plus optional sub-device discriminator
/// such as a receiver `(cid, mid)` pair).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogicalDeviceId {
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discriminator: Option<String>,
}

impl LogicalDeviceId {
    pub fn new(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            discriminator: None,
        }
    }

    pub fn with_discriminator(
        plugin_id: impl Into<String>,
        discriminator: impl Into<String>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            discriminator: Some(discriminator.into()),
        }
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_plugin_id(&self.plugin_id) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if let Some(discriminator) = self.discriminator.as_deref()
            && (!valid_single_line_text(discriminator, MAX_DISCRIMINATOR_BYTES)
                || discriminator.len() > MAX_DISCRIMINATOR_BYTES
                || discriminator
                    .chars()
                    .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '\\' | ':')))
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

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

/// Ephemeral attachment proof binding an open control session to one physical
/// connection generation and optional receiver sub-device identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AttachmentProof {
    raw: [u64; 8],
    sub_device: Option<String>,
}

impl AttachmentProof {
    pub const fn from_raw(raw: [u64; 8]) -> Self {
        Self {
            raw,
            sub_device: None,
        }
    }

    pub fn with_sub_device(raw: [u64; 8], sub_device: impl Into<String>) -> Self {
        Self {
            raw,
            sub_device: Some(sub_device.into()),
        }
    }

    pub const fn as_raw(&self) -> [u64; 8] {
        self.raw
    }

    pub fn sub_device(&self) -> Option<&str> {
        self.sub_device.as_deref()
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
/// digest, grant schema version, and optional receiver sub-device logical ID.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantIdentity {
    pub plugin_id: String,
    pub content_sha256: String,
    pub grant_version: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_device: Option<LogicalDeviceId>,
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
            logical_device: None,
        }
    }

    pub fn for_logical_device(
        plugin_id: impl Into<String>,
        content_sha256: impl Into<String>,
        grant_version: u16,
        logical_device: LogicalDeviceId,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            content_sha256: content_sha256.into(),
            grant_version,
            logical_device: Some(logical_device),
        }
    }
}
