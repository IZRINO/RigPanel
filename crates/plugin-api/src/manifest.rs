//! Data-only external manifests and a shared view of both declaration formats.

use crate::{
    AtomicUnit, CanonicalPatch, CapabilityDescriptor, CapabilityError, CapabilityId,
    CapabilityManifest, Connection, CustomSettingKey, DeviceCategory, EvidenceRef, ExternalSetting,
    GrantClass, MAX_CUSTOM_SETTING_GROUPS, MAX_CUSTOM_SETTINGS, Operation, OwnedValueSpec,
    PowerSource, ReadbackRule, Setting, TargetRole, Unit, UsbId, Value, ValueSpec, ValueSpecView,
};
use rigpanel_devices::HidCollection;
use serde::Deserialize;

pub const MAX_PLUGIN_ID_BYTES: usize = 80;
const MAX_HID_REPORT_BYTES: u16 = 4096;

/// IDs may be embedded in a grant filename. Exclude reserved Windows stems
/// even when followed by an extension.
pub fn valid_plugin_id(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or_default();
    !id.is_empty()
        && id.len() <= MAX_PLUGIN_ID_BYTES
        && !id.starts_with('.')
        && !id.ends_with('.')
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
        && !matches!(stem, "con" | "prn" | "aux" | "nul")
        && !matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMatch {
    pub vid: u16,
    pub pid: u16,
    pub connection: Connection,
}

impl ExternalMatch {
    pub const fn usb(self) -> UsbId {
        UsbId {
            vid: self.vid,
            pid: self.pid,
        }
    }

    pub fn validate(self) -> Result<(), CapabilityError> {
        if self.vid == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidCollectionSpec {
    pub interface: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub input_bytes: u16,
    pub output_bytes: u16,
    pub input_report_id: u8,
    pub output_report_id: u8,
}

impl From<HidCollectionSpec> for HidCollection {
    fn from(spec: HidCollectionSpec) -> Self {
        Self {
            interface_number: spec.interface,
            usage_page: spec.usage_page,
            usage: spec.usage,
            input_report_bytes: spec.input_bytes,
            output_report_bytes: spec.output_bytes,
            input_report_id: spec.input_report_id,
            output_report_id: spec.output_report_id,
        }
    }
}

impl HidCollectionSpec {
    pub fn validate(self) -> Result<(), CapabilityError> {
        if self.usage_page == 0
            || self.usage == 0
            || !(1..=MAX_HID_REPORT_BYTES).contains(&self.input_bytes)
            || !(1..=MAX_HID_REPORT_BYTES).contains(&self.output_bytes)
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "ManifestFields")]
pub struct ExternalManifest {
    pub schema_version: u16,
    pub grant_version: u16,
    pub version: Option<String>,
    pub plugin_id: String,
    pub device: String,
    pub short_name: String,
    pub category: DeviceCategory,
    pub power_source: PowerSource,
    pub matches: ExternalMatch,
    pub hid: HidCollectionSpec,
    pub eq_sample_rate_hz: Option<u32>,
    pub device_image: Option<String>,
    pub eq_presets: Option<String>,
    pub capabilities: Vec<ExternalCapability>,
    pub settings: Vec<ExternalSetting>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFields {
    schema_version: u16,
    grant_version: u16,
    version: Option<String>,
    plugin_id: String,
    device: String,
    short_name: String,
    category: DeviceCategory,
    power_source: PowerSource,
    #[serde(rename = "match")]
    matches: ExternalMatch,
    hid: HidCollectionSpec,
    eq_sample_rate_hz: Option<u32>,
    device_image: Option<String>,
    eq_presets: Option<String>,
    capabilities: Option<Vec<ExternalCapability>>,
    settings: Option<Vec<ExternalSetting>>,
}

impl TryFrom<ManifestFields> for ExternalManifest {
    type Error = CapabilityError;

    fn try_from(fields: ManifestFields) -> Result<Self, Self::Error> {
        // A present but empty settings field is still a v3 declaration.
        if fields.schema_version < 3 && (fields.settings.is_some() || fields.capabilities.is_none())
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(Self {
            schema_version: fields.schema_version,
            grant_version: fields.grant_version,
            version: fields.version,
            plugin_id: fields.plugin_id,
            device: fields.device,
            short_name: fields.short_name,
            category: fields.category,
            power_source: fields.power_source,
            matches: fields.matches,
            hid: fields.hid,
            eq_sample_rate_hz: fields.eq_sample_rate_hz,
            device_image: fields.device_image,
            eq_presets: fields.eq_presets,
            capabilities: fields.capabilities.unwrap_or_default(),
            settings: fields.settings.unwrap_or_default(),
        })
    }
}

impl ExternalManifest {
    pub const fn view(&self) -> ManifestView<'_> {
        ManifestView::External(self)
    }

    /// Validate all declarations even if a given capability will not be used
    /// during this call. Capabilities must retain their canonical meaning.
    pub fn validate(&self) -> Result<(), CapabilityError> {
        let supported_schema = match self.schema_version {
            1 => self.version.is_none() && self.device_image.is_none() && self.eq_presets.is_none(),
            2 | 3 => self
                .version
                .as_deref()
                .is_some_and(|version| version == version.trim() && valid_label(version)),
            _ => false,
        };
        if !supported_schema
            || self.grant_version == 0
            || !valid_plugin_id(&self.plugin_id)
            || !valid_label(&self.device)
            || !valid_label(&self.short_name)
            || self.eq_sample_rate_hz == Some(0)
            || self.schema_version < 3 && !self.settings.is_empty()
            || self.capabilities.is_empty() && self.settings.is_empty()
            || self.capabilities.len() > 9
            || self.settings.len() > MAX_CUSTOM_SETTINGS
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        self.matches.validate()?;
        self.hid.validate()?;
        for (index, capability) in self.capabilities.iter().enumerate() {
            if self.capabilities[..index]
                .iter()
                .any(|previous| previous.id == capability.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
            capability.validate()?;
            if capability.id == CapabilityId::PowerBattery
                && self.power_source != PowerSource::Battery
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        let mut groups = Vec::new();
        for (index, setting) in self.settings.iter().enumerate() {
            setting.validate()?;
            if self.settings[..index]
                .iter()
                .any(|previous| previous.id == setting.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
            if !groups.contains(&setting.group.as_str()) {
                groups.push(setting.group.as_str());
            }
        }
        if groups.len() > MAX_CUSTOM_SETTING_GROUPS {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }

    pub fn custom_setting(
        &self,
        key: &CustomSettingKey,
    ) -> Result<&ExternalSetting, CapabilityError> {
        key.validate()?;
        if self.plugin_id != key.plugin_id {
            return Err(CapabilityError::UnsupportedCapability);
        }
        self.validate()?;
        self.settings
            .iter()
            .find(|setting| setting.id == key.id)
            .ok_or(CapabilityError::UnsupportedCapability)
    }

    pub fn requires_encode(&self) -> bool {
        self.schema_version < 3
            || self.capabilities.iter().any(|capability| {
                capability
                    .access
                    .iter()
                    .any(|(op, _)| *op == Operation::Write)
            })
            || self
                .settings
                .iter()
                .any(|setting| setting.write_grant().is_some())
    }
}

fn valid_label(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "CapabilityFields")]
pub struct ExternalCapability {
    pub id: CapabilityId,
    value: OwnedValueSpec,
    access: &'static [(Operation, GrantClass)],
    readback: ReadbackRule,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ValueKind {
    Bool,
    Integer,
    Choice,
    FirmwareVersion,
    BatteryStatus,
    Peq,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Access {
    Read,
    Adjust,
    Onboard,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AccessField {
    Level(Access),
    Explicit(Vec<Access>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityFields {
    id: CapabilityId,
    #[serde(rename = "type")]
    kind: ValueKind,
    unit: Option<Unit>,
    min: Option<i64>,
    max: Option<i64>,
    step: Option<i64>,
    values: Option<Vec<String>>,
    access: AccessField,
    readback: ReadbackRule,
}

impl TryFrom<CapabilityFields> for ExternalCapability {
    type Error = CapabilityError;

    fn try_from(fields: CapabilityFields) -> Result<Self, Self::Error> {
        use ValueKind::*;
        let value = match (
            fields.kind,
            fields.unit,
            fields.min,
            fields.max,
            fields.step,
            fields.values,
        ) {
            (Bool, None, None, None, None, None) => OwnedValueSpec::Static(ValueSpec::Bool),
            (Integer, Some(unit), Some(min), Some(max), Some(step), None) => {
                OwnedValueSpec::Static(ValueSpec::Integer {
                    unit,
                    min,
                    max,
                    step,
                })
            }
            (Choice, None, None, None, None, Some(values)) if values.len() <= 5 => {
                OwnedValueSpec::Choice(values)
            }
            (FirmwareVersion, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::FirmwareVersion)
            }
            (BatteryStatus, None, None, None, None, None) => {
                OwnedValueSpec::Static(crate::BATTERY_STATUS)
            }
            (Peq, None, None, None, None, None) => OwnedValueSpec::Static(ValueSpec::Peq),
            _ => return Err(CapabilityError::InvalidDescriptor),
        };
        let level = match fields.access {
            AccessField::Level(level) => level,
            AccessField::Explicit(operations) => match operations.as_slice() {
                [Access::Read] => Access::Read,
                [Access::Read, Access::Adjust] | [Access::Adjust, Access::Read] => Access::Adjust,
                [Access::Read, Access::Onboard] | [Access::Onboard, Access::Read] => {
                    Access::Onboard
                }
                _ => return Err(CapabilityError::InvalidDescriptor),
            },
        };

        Ok(Self {
            id: fields.id,
            value,
            access: match level {
                Access::Read => &[(Operation::Read, GrantClass::Inspect)],
                Access::Adjust => &[
                    (Operation::Read, GrantClass::Inspect),
                    (Operation::Write, GrantClass::Adjust),
                ],
                Access::Onboard => &[
                    (Operation::Read, GrantClass::Inspect),
                    (Operation::Write, GrantClass::Onboard),
                ],
            },
            readback: fields.readback,
        })
    }
}

impl ExternalCapability {
    pub fn descriptor(&self) -> DescriptorView<'_> {
        DescriptorView {
            id: self.id,
            scope: TargetRole::PhysicalDevice,
            value: self.value.view(),
            access: self.access,
            atomic_unit: AtomicUnit::PhysicalDevice,
            readback: self.readback,
            evidence: None,
        }
    }

    fn validate(&self) -> Result<(), CapabilityError> {
        use CapabilityId::*;
        let spec = self.value.view();
        spec.validate_descriptor()?;
        let canonical = match (self.id, spec) {
            (DeviceFirmwareVersion, ValueSpecView::FirmwareVersion) => self.access.len() == 1,
            (PowerBattery, ValueSpecView::Record(_)) => {
                self.access.len() == 1 && self.readback == ReadbackRule::Exact
            }
            (AudioDeviceMute, ValueSpecView::Bool) | (AudioPeq, ValueSpecView::Peq) => true,
            (id, ValueSpecView::Integer { unit, min, max, .. }) => id
                .integer_setting_limits()
                .is_some_and(|(expected_unit, lower, upper)| {
                    unit == expected_unit && min >= lower && max <= upper
                }),
            (
                AudioOutputGain | AudioAmplifierMode | AudioDigitalFilter,
                ValueSpecView::Choice(values),
            ) => values
                .items()
                .all(|item| Setting::from_value(self.id, &Value::Choice(item.into())).is_ok()),
            _ => false,
        };
        if !canonical || (self.access.len() > 1 && self.readback != ReadbackRule::Exact) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum ManifestView<'a> {
    Bundled(&'a CapabilityManifest),
    External(&'a ExternalManifest),
}

impl<'a> From<&'a CapabilityManifest> for ManifestView<'a> {
    fn from(manifest: &'a CapabilityManifest) -> Self {
        manifest.view()
    }
}

impl<'a> From<&'a ExternalManifest> for ManifestView<'a> {
    fn from(manifest: &'a ExternalManifest) -> Self {
        manifest.view()
    }
}

impl<'a> ManifestView<'a> {
    pub fn plugin_id(self) -> &'a str {
        match self {
            Self::Bundled(manifest) => manifest.plugin_id,
            Self::External(manifest) => &manifest.plugin_id,
        }
    }

    pub fn device(self) -> &'a str {
        match self {
            Self::Bundled(manifest) => manifest.device,
            Self::External(manifest) => &manifest.device,
        }
    }

    pub fn short_name(self) -> &'a str {
        match self {
            Self::Bundled(manifest) => manifest.short_name,
            Self::External(manifest) => &manifest.short_name,
        }
    }

    pub fn category(self) -> DeviceCategory {
        match self {
            Self::Bundled(manifest) => manifest.category,
            Self::External(manifest) => manifest.category,
        }
    }

    pub fn power_source(self) -> PowerSource {
        match self {
            Self::Bundled(manifest) => manifest.power_source,
            Self::External(manifest) => manifest.power_source,
        }
    }

    pub fn usb(self) -> UsbId {
        match self {
            Self::Bundled(manifest) => manifest.matches.usb,
            Self::External(manifest) => manifest.matches.usb(),
        }
    }

    pub fn connection(self) -> Connection {
        match self {
            Self::Bundled(manifest) => manifest.matches.connection,
            Self::External(manifest) => manifest.matches.connection,
        }
    }

    pub fn grant_version(self) -> u16 {
        match self {
            Self::Bundled(manifest) => manifest.grant_version,
            Self::External(manifest) => manifest.grant_version,
        }
    }

    pub fn descriptors(self) -> impl Iterator<Item = DescriptorView<'a>> {
        let (bundled, external) = match self {
            Self::Bundled(manifest) => (manifest.capabilities, &[][..]),
            Self::External(manifest) => (&[][..], manifest.capabilities.as_slice()),
        };
        bundled
            .iter()
            .map(DescriptorView::from)
            .chain(external.iter().map(ExternalCapability::descriptor))
    }

    pub fn descriptor(self, id: CapabilityId) -> Result<DescriptorView<'a>, CapabilityError> {
        match self {
            Self::Bundled(manifest) => Ok(manifest.descriptor(id)?.into()),
            Self::External(manifest) => {
                manifest.validate()?;
                manifest
                    .capabilities
                    .iter()
                    .find(|capability| capability.id == id)
                    .map(ExternalCapability::descriptor)
                    .ok_or(CapabilityError::UnsupportedCapability)
            }
        }
    }

    pub fn required_grant(
        self,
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

    pub fn validate_patch(self, patch: &CanonicalPatch) -> Result<(), CapabilityError> {
        self.required_grant(patch.capability, Operation::Write)?;
        if patch.selector.is_some() {
            return Err(CapabilityError::ConstraintViolation);
        }
        self.descriptor(patch.capability)?
            .value
            .validate(&patch.value)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DescriptorView<'a> {
    pub id: CapabilityId,
    pub scope: TargetRole,
    pub value: ValueSpecView<'a>,
    pub access: &'static [(Operation, GrantClass)],
    pub atomic_unit: AtomicUnit,
    pub readback: ReadbackRule,
    pub evidence: Option<EvidenceRef>,
}

impl From<&CapabilityDescriptor> for DescriptorView<'_> {
    fn from(descriptor: &CapabilityDescriptor) -> Self {
        Self {
            id: descriptor.id,
            scope: descriptor.scope,
            value: descriptor.value.view(),
            access: descriptor.access,
            atomic_unit: descriptor.atomic_unit,
            readback: descriptor.readback,
            evidence: Some(descriptor.evidence),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OwnedCapabilityDescriptor {
    pub id: CapabilityId,
    pub scope: TargetRole,
    pub value: OwnedValueSpec,
    pub access: &'static [(Operation, GrantClass)],
    pub atomic_unit: AtomicUnit,
    pub readback: ReadbackRule,
    pub evidence: Option<EvidenceRef>,
}

impl From<DescriptorView<'_>> for OwnedCapabilityDescriptor {
    fn from(descriptor: DescriptorView<'_>) -> Self {
        Self {
            id: descriptor.id,
            scope: descriptor.scope,
            value: descriptor.value.into(),
            access: descriptor.access,
            atomic_unit: descriptor.atomic_unit,
            readback: descriptor.readback,
            evidence: descriptor.evidence,
        }
    }
}
