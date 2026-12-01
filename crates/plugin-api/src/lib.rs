//! Compile-time contract for bundled device plugins. Not a shared-library ABI.

mod observation;
mod schema;
mod settings;
pub use observation::*;
pub use rigpanel_devices::UsbId;
pub use schema::*;
use serde::{Deserialize, Serialize};
pub use settings::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CapabilityId {
    #[serde(rename = "audio.endpoint_inventory")]
    AudioEndpointInventory,
    #[serde(rename = "device.firmware_version")]
    DeviceFirmwareVersion,
    #[serde(rename = "audio.device.volume")]
    AudioDeviceVolume,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadbackRule {
    Exact,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvidenceRef(pub &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    UsbTypeCAudioBox,
    UsbTypeC,
    Usb,
}

/// Physical form factor; never a declaration of control support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceCategory {
    DacAmp,
    AudioBox,
    Mouse,
    Keyboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        let d = self.descriptor(id)?;
        let mut rules = d.access.iter().filter(|(operation, _)| *operation == op);
        let &(_, class) = rules.next().ok_or(CapabilityError::UnsupportedOperation)?;
        if (op == Operation::Write && d.readback == ReadbackRule::Unavailable)
            || rules.next().is_some()
            || !matches!(
                (op, class),
                (Operation::Read, GrantClass::Inspect)
                    | (Operation::Write, GrantClass::Adjust | GrantClass::Onboard)
                    | (Operation::Invoke, GrantClass::SampleMic)
            )
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(class)
    }

    /// Data validation only; success is neither authorization nor an I/O path.
    pub fn validate_patch(&self, patch: &CanonicalPatch) -> Result<(), CapabilityError> {
        self.required_grant(patch.capability, Operation::Write)?;
        if patch.selector.is_some() {
            return Err(CapabilityError::ConstraintViolation);
        }
        self.descriptor(patch.capability)?
            .value
            .validate(&patch.value)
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
    inspect: fn() -> Result<Inspection, CapabilityError>,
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
            inspect,
        }
    }

    /// The only adapter callback; invoked in the explicitly authorized worker.
    pub fn inspect(&self) -> Result<Inspection, CapabilityError> {
        self.manifest
            .required_grant(self.inspect_capability, Operation::Read)?;
        let report = (self.inspect)()?;
        report.validate(&self.manifest, self.inspect_capability)?;
        Ok(report)
    }
}
