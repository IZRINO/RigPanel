//! Typed async peripheral push events and 1-to-N receiver sub-device descriptors
//! for Manifest v4 (`on_report` and `sub_device_probe`).

use crate::{
    BatteryReading, CanonicalInputId, CapabilityError, ExternalManifest, LogicalDeviceId,
    model::valid_single_line_text,
};
use serde::{Deserialize, Serialize};

pub const MAX_PUSH_EVENTS_PER_REPORT: usize = 8;
pub const MAX_SUB_DEVICES_PER_PROBE: usize = 8;
const MAX_MODE_LABEL_BYTES: usize = 16;
const MAX_SUB_DEVICE_NAME_BYTES: usize = 64;

/// Typed telemetry notifications emitted from a pure single-transaction `on_report`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TelemetryEvent {
    Battery(BatteryReading),
    BatteryPercent {
        percent: u8,
    },
    Charging {
        charging: bool,
    },
    PowerSaving {
        enabled: bool,
    },
    WirelessConnected {
        connected: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    DpiActive {
        stage: u16,
    },
    PollingRate {
        hz: u32,
    },
    ActiveProfile {
        index: u16,
    },
    Socd {
        enabled: bool,
    },
}

impl TelemetryEvent {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        match self {
            Self::Battery(reading) => {
                if reading.percent() > 100 {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::BatteryPercent { percent } => {
                if *percent > 100 {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::Charging { .. } | Self::PowerSaving { .. } | Self::Socd { .. } => {}
            Self::WirelessConnected { mode, .. } => {
                if let Some(mode) = mode.as_deref()
                    && (!valid_single_line_text(mode, MAX_MODE_LABEL_BYTES)
                        || !mode
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
                {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::DpiActive { stage } => {
                if !(1..=16).contains(stage) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::PollingRate { hz } => {
                if !(1..=32_000).contains(hz) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::ActiveProfile { index } => {
                if !(1..=16).contains(index) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
        }
        Ok(())
    }
}

/// Typed push event returned by Manifest v4 `plugin.on_report(ctx, report)`.
/// Raw `VK_*` codes and undeclared vendor inputs are strictly rejected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PeripheralPushPayload {
    Telemetry(TelemetryEvent),
    VendorInput {
        input: CanonicalInputId,
        pressed: bool,
    },
}

impl PeripheralPushPayload {
    pub fn validate(&self, manifest: &ExternalManifest) -> Result<(), CapabilityError> {
        match self {
            Self::Telemetry(event) => event.validate(),
            Self::VendorInput { input, .. } => {
                if !CanonicalInputId::is_valid(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
                let declared = manifest
                    .input_surface
                    .as_ref()
                    .and_then(|surface| surface.trigger(input))
                    .is_some();
                if !declared {
                    return Err(CapabilityError::ConstraintViolation);
                }
                Ok(())
            }
        }
    }
}

/// Sub-device descriptor returned by Manifest v4 `plugin.sub_device_probe(hid, ctx)`
/// for a `MatchRole::Receiver` match with `sub_device_probe = true`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubDeviceDescriptor {
    pub slot: u16,
    pub logical_device: LogicalDeviceId,
    pub display_name: String,
    #[serde(default)]
    pub online: bool,
}

impl SubDeviceDescriptor {
    pub fn validate(&self, expected_plugin_id: &str) -> Result<(), CapabilityError> {
        self.logical_device.validate()?;
        if self.logical_device.plugin_id != expected_plugin_id
            || !valid_single_line_text(&self.display_name, MAX_SUB_DEVICE_NAME_BYTES)
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

pub fn validate_sub_device_list(
    items: &[SubDeviceDescriptor],
    expected_plugin_id: &str,
) -> Result<(), CapabilityError> {
    if items.len() > MAX_SUB_DEVICES_PER_PROBE {
        return Err(CapabilityError::ConstraintViolation);
    }
    for (idx, item) in items.iter().enumerate() {
        item.validate(expected_plugin_id)?;
        if items[..idx]
            .iter()
            .any(|prev| prev.slot == item.slot || prev.logical_device == item.logical_device)
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
    }
    Ok(())
}
