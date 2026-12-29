//! Canonical contract for device plugins and their statically read manifests.

mod custom;
pub mod diagnostics;
pub mod fault_report;
mod identity;
mod input;
mod macro_ir;
mod manifest;
pub mod mock;
mod model;
mod observation;
mod schema;
mod settings;
pub use custom::*;
pub use identity::{
    GrantIdentity, LogicalDeviceId, PhysicalDeviceKey, SessionBinding, WorkerPoolKey,
};
pub use input::*;
pub use macro_ir::*;
pub use manifest::*;
pub use model::*;
pub use observation::*;
pub use rigpanel_devices::UsbId;
pub use schema::*;
use serde::{Deserialize, Serialize};
pub use settings::*;

/// Maximum shared deadline for Luau initialization and device callbacks.
pub const DEVICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(3400);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum CapabilityId {
    #[serde(rename = "audio.endpoint_inventory")]
    AudioEndpointInventory,
    #[serde(rename = "device.firmware_version")]
    DeviceFirmwareVersion,
    #[serde(rename = "power.battery")]
    PowerBattery,
    #[serde(rename = "audio.device.volume")]
    AudioDeviceVolume,
    #[serde(rename = "audio.device.mute")]
    AudioDeviceMute,
    #[serde(rename = "audio.output.gain")]
    AudioOutputGain,
    #[serde(rename = "audio.amplifier.mode")]
    AudioAmplifierMode,
    #[serde(rename = "audio.digital_filter")]
    AudioDigitalFilter,
    #[serde(rename = "audio.mic.gain")]
    AudioMicGain,
    #[serde(rename = "audio.channel_balance")]
    AudioChannelBalance,
    #[serde(rename = "audio.eq.peq")]
    AudioPeq,
    // Vocabulary, not declarations of device support.
    #[serde(rename = "audio.output.volume")]
    AudioOutputVolume,
    #[serde(rename = "audio.mic.test")]
    AudioMicTest,
    // Manifest v4 peripheral capabilities (evidence-driven).
    #[serde(rename = "mouse.dpi.stage")]
    MouseDpiStage,
    #[serde(rename = "mouse.dpi.active")]
    MouseDpiActive,
    #[serde(rename = "mouse.polling_rate")]
    MousePollingRate,
    #[serde(rename = "mouse.lod")]
    MouseLod,
    #[serde(rename = "mouse.debounce")]
    MouseDebounce,
    #[serde(rename = "mouse.remap")]
    MouseRemap,
    #[serde(rename = "mouse.motion_sync")]
    MouseMotionSync,
    #[serde(rename = "mouse.angle_snap")]
    MouseAngleSnap,
    #[serde(rename = "mouse.ripple_control")]
    MouseRippleControl,
    #[serde(rename = "mouse.sensor_angle")]
    MouseSensorAngle,
    #[serde(rename = "mouse.sensor_mode")]
    MouseSensorMode,
    #[serde(rename = "mouse.bhop_delay")]
    MouseBhopDelay,
    #[serde(rename = "keyboard.actuation")]
    KeyboardActuation,
    #[serde(rename = "keyboard.rapid_trigger")]
    KeyboardRapidTrigger,
    #[serde(rename = "keyboard.dead_zone")]
    KeyboardDeadZone,
    #[serde(rename = "keyboard.socd")]
    KeyboardSocd,
    #[serde(rename = "keyboard.polling_rate")]
    KeyboardPollingRate,
    #[serde(rename = "keyboard.remap")]
    KeyboardRemap,
    #[serde(rename = "power.sleep_timeout")]
    PowerSleepTimeout,
    #[serde(rename = "device.active_profile")]
    DeviceActiveProfile,
    #[serde(rename = "lighting.effect")]
    LightingEffect,
    #[serde(rename = "macro.onboard")]
    MacroOnboard,
}

impl CapabilityId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AudioEndpointInventory => "audio.endpoint_inventory",
            Self::DeviceFirmwareVersion => "device.firmware_version",
            Self::PowerBattery => "power.battery",
            Self::AudioDeviceVolume => "audio.device.volume",
            Self::AudioDeviceMute => "audio.device.mute",
            Self::AudioOutputGain => "audio.output.gain",
            Self::AudioAmplifierMode => "audio.amplifier.mode",
            Self::AudioDigitalFilter => "audio.digital_filter",
            Self::AudioMicGain => "audio.mic.gain",
            Self::AudioChannelBalance => "audio.channel_balance",
            Self::AudioPeq => "audio.eq.peq",
            Self::AudioOutputVolume => "audio.output.volume",
            Self::AudioMicTest => "audio.mic.test",
            Self::MouseDpiStage => "mouse.dpi.stage",
            Self::MouseDpiActive => "mouse.dpi.active",
            Self::MousePollingRate => "mouse.polling_rate",
            Self::MouseLod => "mouse.lod",
            Self::MouseDebounce => "mouse.debounce",
            Self::MouseRemap => "mouse.remap",
            Self::MouseMotionSync => "mouse.motion_sync",
            Self::MouseAngleSnap => "mouse.angle_snap",
            Self::MouseRippleControl => "mouse.ripple_control",
            Self::MouseSensorAngle => "mouse.sensor_angle",
            Self::MouseSensorMode => "mouse.sensor_mode",
            Self::MouseBhopDelay => "mouse.bhop_delay",
            Self::KeyboardActuation => "keyboard.actuation",
            Self::KeyboardRapidTrigger => "keyboard.rapid_trigger",
            Self::KeyboardDeadZone => "keyboard.dead_zone",
            Self::KeyboardSocd => "keyboard.socd",
            Self::KeyboardPollingRate => "keyboard.polling_rate",
            Self::KeyboardRemap => "keyboard.remap",
            Self::PowerSleepTimeout => "power.sleep_timeout",
            Self::DeviceActiveProfile => "device.active_profile",
            Self::LightingEffect => "lighting.effect",
            Self::MacroOnboard => "macro.onboard",
        }
    }

    pub const fn is_v4_only(self) -> bool {
        matches!(
            self,
            Self::MouseDpiStage
                | Self::MouseDpiActive
                | Self::MousePollingRate
                | Self::MouseLod
                | Self::MouseDebounce
                | Self::MouseRemap
                | Self::MouseMotionSync
                | Self::MouseAngleSnap
                | Self::MouseRippleControl
                | Self::MouseSensorAngle
                | Self::MouseSensorMode
                | Self::MouseBhopDelay
                | Self::KeyboardActuation
                | Self::KeyboardRapidTrigger
                | Self::KeyboardDeadZone
                | Self::KeyboardSocd
                | Self::KeyboardPollingRate
                | Self::KeyboardRemap
                | Self::PowerSleepTimeout
                | Self::DeviceActiveProfile
                | Self::LightingEffect
                | Self::MacroOnboard
        )
    }
}

impl std::str::FromStr for CapabilityId {
    type Err = CapabilityError;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        use serde::de::value::{Error, StrDeserializer};
        Self::deserialize(StrDeserializer::<Error>::new(id))
            .map_err(|_| CapabilityError::UnsupportedCapability)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Read,
    Write,
    Invoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantClass {
    Inspect,
    Adjust,
    Onboard,
    SampleMic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetRole {
    PhysicalDevice,
    PlaybackEndpoint,
    CaptureEndpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicUnit {
    PhysicalDevice,
    Endpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadbackRule {
    Exact,
    Unavailable,
    Normalized,
    SlotDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvidenceRef(pub &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    UsbTypeCAudioBox,
    #[serde(rename = "usb_type_c")]
    UsbTypeC,
    Usb,
    #[serde(rename = "wireless_24g")]
    Wireless24g,
    Ble,
}

impl Connection {
    pub const fn is_v4_only(self) -> bool {
        matches!(self, Self::Wireless24g | Self::Ble)
    }
}

/// Physical form factor; never a declaration of control support.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceCategory {
    DacAmp,
    AudioBox,
    Mouse,
    Keyboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSource {
    WiredOnly,
    Battery,
}

pub struct CapabilityDescriptor {
    pub id: CapabilityId,
    pub scope: TargetRole,
    pub value: ValueSpec,
    pub access: &'static [(Operation, GrantClass)],
    pub atomic_unit: AtomicUnit,
    pub readback: ReadbackRule,
    pub evidence: EvidenceRef,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selector {
    Band(u16),
    Stage(u16),
    Key(u16),
    Layer(u16),
    Slot(u16),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalPatch {
    pub capability: CapabilityId,
    pub selector: Option<Selector>,
    pub value: Value,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionId {
    Start,
    Stop,
}

/// Add typed arguments only when a canonical action needs them. No raw payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandArgs {
    None,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalCommand {
    pub capability: CapabilityId,
    pub action: ActionId,
    pub args: CommandArgs,
}
