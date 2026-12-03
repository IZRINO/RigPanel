//! Canonical contract for device plugins and their statically read manifests.

mod custom;
mod manifest;
mod observation;
mod schema;
mod settings;
pub use custom::*;
pub use manifest::*;
pub use observation::*;
pub use rigpanel_devices::UsbId;
pub use schema::*;
use serde::{Deserialize, Serialize};
pub use settings::*;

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
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadbackRule {
    Exact,
    Unavailable,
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

pub struct MatchRule {
    pub usb: UsbId,
    pub connection: Connection,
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

pub struct CapabilityManifest {
    pub plugin_id: &'static str,
    pub device: &'static str,
    pub short_name: &'static str,
    pub category: DeviceCategory,
    pub power_source: PowerSource,
    /// Optional bundled PNG/WebP filename within the plugin ID's asset directory.
    pub image_asset: Option<&'static str>,
    pub matches: MatchRule,
    pub schema_version: u16,
    /// Increment when capabilities expand; an old grant must not authorize them.
    pub grant_version: u16,
    pub capabilities: &'static [CapabilityDescriptor],
}

impl CapabilityManifest {
    pub const fn view(&self) -> ManifestView<'_> {
        ManifestView::Bundled(self)
    }

    pub fn descriptor(&self, id: CapabilityId) -> Result<&CapabilityDescriptor, CapabilityError> {
        if self.schema_version != 1 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let mut matches = self.capabilities.iter().filter(|d| d.id == id);
        let d = matches
            .next()
            .ok_or(CapabilityError::UnsupportedCapability)?;
        if matches.next().is_some() {
            return Err(CapabilityError::InvalidDescriptor);
        }
        d.value.validate_descriptor()?;
        Ok(d)
    }

    pub fn required_grant(
        &self,
        id: CapabilityId,
        op: Operation,
    ) -> Result<GrantClass, CapabilityError> {
        self.view().required_grant(id, op)
    }

    /// Data validation only; success is neither authorization nor an I/O path.
    pub fn validate_patch(&self, patch: &CanonicalPatch) -> Result<(), CapabilityError> {
        self.view().validate_patch(patch)
    }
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

pub struct BundledPlugin {
    pub manifest: CapabilityManifest,
    pub inspect_capability: CapabilityId,
    pub controls: Option<BundledControl>,
    inspect: fn() -> Result<Inspection, CapabilityError>,
}

pub type OpenDevice =
    fn(Option<[u64; 8]>, std::time::Duration) -> Result<Box<dyn DeviceControl>, CapabilityError>;

#[derive(Clone, Copy)]
pub struct BundledControl {
    pub grant_version: u16,
    /// Fixed settings and write scopes covered by this version's consent.
    pub scopes: &'static [(CapabilityId, GrantClass)],
    pub eq_sample_rate_hz: Option<u32>,
    pub open: OpenDevice,
    pub external_hid: Option<ExternalHidPolicy>,
}

/// Protocol checks supplied by reviewed native code, never by the package.
#[derive(Clone, Copy)]
pub struct ExternalHidPolicy {
    pub matches_collection: fn(UsbId, rigpanel_devices::HidCollection) -> bool,
    pub read_request: fn(CapabilityId) -> Option<Vec<u8>>,
    pub matches_report: fn(&[u8], &[u8]) -> bool,
    pub decode_read: fn(CapabilityId, &[u8]) -> Option<Value>,
    pub supports_write: fn(CapabilityId) -> bool,
    pub supported_firmware: fn(&FirmwareVersion) -> bool,
    pub permits_write: fn(&Setting, &[Vec<u8>]) -> bool,
}

impl BundledPlugin {
    pub const fn new(
        manifest: CapabilityManifest,
        inspect_capability: CapabilityId,
        inspect: fn() -> Result<Inspection, CapabilityError>,
    ) -> Self {
        Self {
            manifest,
            inspect_capability,
            controls: None,
            inspect,
        }
    }

    pub const fn with_controls(mut self, controls: BundledControl) -> Self {
        self.controls = Some(controls);
        self
    }

    /// Invoked in the explicitly authorized inspection worker.
    pub fn inspect(&self) -> Result<Inspection, CapabilityError> {
        self.manifest
            .required_grant(self.inspect_capability, Operation::Read)?;
        let report = (self.inspect)()?;
        report.validate(&self.manifest, self.inspect_capability)?;
        Ok(report)
    }
}
