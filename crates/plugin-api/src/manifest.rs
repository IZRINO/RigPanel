//! Data-only external plugin manifests and capability views.

use crate::model::valid_model_element_id;
use crate::{
    AtomicUnit, CanonicalPatch, CapabilityDescriptor, CapabilityError, CapabilityId, Connection,
    CustomSettingKey, DPI_STAGE_FIELDS, DeviceCategory, DeviceModelSpec, EvidenceRef,
    ExternalSetting, GrantClass, InputSurfaceSpec, MAX_CUSTOM_CHOICE_VALUES_V3,
    MAX_CUSTOM_CHOICE_VALUES_V4, MAX_CUSTOM_SETTING_GROUPS, MAX_CUSTOM_SETTING_GROUPS_V4,
    MAX_CUSTOM_SETTINGS, MAX_CUSTOM_SETTINGS_V4, MAX_MODEL_HOTSPOTS, ModelHotspot,
    OnboardMacroSpec, Operation, OwnedValueSpec, PatchSelector, PowerSource, RAPID_TRIGGER_FIELDS,
    ReadbackRule, SelectorKind, Setting, TargetRole, Unit, UsbId, Value, ValueSpec, ValueSpecView,
    parse_physical_choice,
};
use rigpanel_devices::HidCollection;
use serde::Deserialize;

pub const MAX_PLUGIN_ID_BYTES: usize = 80;
pub const MAX_CAPABILITIES_V3: usize = 9;
pub const MAX_CAPABILITIES_V4: usize = 64;
pub const MAX_MATCHES_V4: usize = 16;
pub const MAX_HID_COLLECTIONS_V4: usize = 4;
const MAX_CAPABILITY_CHOICE_VALUES_V3: usize = 5;
const MAX_CAPABILITY_CHOICE_VALUES_V4: usize = 32;
const MAX_COLLECTION_REPORT_IDS: usize = 32;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchRole {
    #[default]
    Direct,
    Receiver,
}

impl MatchRole {
    pub const fn is_direct(&self) -> bool {
        matches!(self, Self::Direct)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMatch {
    pub vid: u16,
    pub pid: u16,
    pub connection: Connection,
    #[serde(default, skip_serializing_if = "MatchRole::is_direct")]
    pub role: MatchRole,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sub_device_probe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_report_id: Option<u8>,
}

impl ExternalMatch {
    pub const fn new(vid: u16, pid: u16, connection: Connection) -> Self {
        Self {
            vid,
            pid,
            connection,
            role: MatchRole::Direct,
            sub_device_probe: false,
            control_report_id: None,
        }
    }

    pub const fn usb(self) -> UsbId {
        UsbId {
            vid: self.vid,
            pid: self.pid,
        }
    }

    pub const fn has_v4_fields(self) -> bool {
        self.connection.is_v4_only()
            || !self.role.is_direct()
            || self.sub_device_probe
            || self.control_report_id.is_some()
    }

    pub fn validate(self) -> Result<(), CapabilityError> {
        if self.vid == 0 || (self.sub_device_probe && self.role != MatchRole::Receiver) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidCollectionRole {
    Control,
    EventPush,
    Auxiliary,
}

/// Named top-level HID collection descriptor for Manifest v4 multi-collection
/// disambiguation and read-only vendor event-push channels.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "NamedHidCollectionFields")]
pub struct NamedHidCollection {
    pub alias: String,
    pub role: HidCollectionRole,
    pub interface: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub input_bytes: u16,
    pub output_bytes: u16,
    pub feature_bytes: u16,
    pub input_report_id: u8,
    pub output_report_id: u8,
    pub feature_report_id: u8,
    pub input_report_ids: Vec<u8>,
    pub output_report_ids: Vec<u8>,
    pub feature_report_ids: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedHidCollectionFields {
    alias: String,
    role: HidCollectionRole,
    interface: u8,
    usage_page: u16,
    usage: u16,
    #[serde(default)]
    input_bytes: u16,
    #[serde(default)]
    output_bytes: u16,
    #[serde(default)]
    feature_bytes: u16,
    #[serde(default)]
    input_report_id: Option<u8>,
    #[serde(default)]
    output_report_id: Option<u8>,
    #[serde(default)]
    feature_report_id: Option<u8>,
    #[serde(default)]
    input_report_ids: Vec<u8>,
    #[serde(default)]
    output_report_ids: Vec<u8>,
    #[serde(default)]
    feature_report_ids: Vec<u8>,
}

fn resolve_report_ids(
    bytes: u16,
    singular: Option<u8>,
    plural: Vec<u8>,
) -> Result<(u8, Vec<u8>), CapabilityError> {
    if singular.is_some() && !plural.is_empty() {
        return Err(CapabilityError::InvalidDescriptor);
    }
    if bytes == 0 && (singular.is_some_and(|id| id != 0) || !plural.is_empty()) {
        return Err(CapabilityError::InvalidDescriptor);
    }
    if plural.is_empty() {
        Ok((singular.unwrap_or(0), Vec::new()))
    } else {
        Ok((plural[0], plural))
    }
}

fn validate_report_ids(bytes: u16, singular: u8, plural: &[u8]) -> Result<(), CapabilityError> {
    if plural.len() > MAX_COLLECTION_REPORT_IDS {
        return Err(CapabilityError::InvalidDescriptor);
    }
    if bytes == 0 && (singular != 0 || !plural.is_empty()) {
        return Err(CapabilityError::InvalidDescriptor);
    }
    if plural.len() > 1 && plural.contains(&0) {
        return Err(CapabilityError::InvalidDescriptor);
    }
    for (index, id) in plural.iter().enumerate() {
        if plural[..index].contains(id) {
            return Err(CapabilityError::InvalidDescriptor);
        }
    }
    Ok(())
}

fn effective_report_ids(bytes: u16, singular: u8, plural: &[u8]) -> Vec<u8> {
    if bytes == 0 {
        return Vec::new();
    }
    if plural.is_empty() {
        vec![singular]
    } else {
        let mut ids = plural.to_vec();
        ids.sort_unstable();
        ids
    }
}

impl TryFrom<NamedHidCollectionFields> for NamedHidCollection {
    type Error = CapabilityError;

    fn try_from(fields: NamedHidCollectionFields) -> Result<Self, Self::Error> {
        let (input_report_id, input_report_ids) = resolve_report_ids(
            fields.input_bytes,
            fields.input_report_id,
            fields.input_report_ids,
        )?;
        let (output_report_id, output_report_ids) = resolve_report_ids(
            fields.output_bytes,
            fields.output_report_id,
            fields.output_report_ids,
        )?;
        let (feature_report_id, feature_report_ids) = resolve_report_ids(
            fields.feature_bytes,
            fields.feature_report_id,
            fields.feature_report_ids,
        )?;
        let collection = Self {
            alias: fields.alias,
            role: fields.role,
            interface: fields.interface,
            usage_page: fields.usage_page,
            usage: fields.usage,
            input_bytes: fields.input_bytes,
            output_bytes: fields.output_bytes,
            feature_bytes: fields.feature_bytes,
            input_report_id,
            output_report_id,
            feature_report_id,
            input_report_ids,
            output_report_ids,
            feature_report_ids,
        };
        collection.validate()?;
        Ok(collection)
    }
}

const fn is_os_exclusive_hid_tlc(usage_page: u16, usage: u16) -> bool {
    usage_page == 0x0001 && matches!(usage, 0x0002 | 0x0006)
}

pub type HidCollectionDescriptorKey = (u8, u16, u16, u16, u16, u16, Vec<u8>, Vec<u8>, Vec<u8>);

impl NamedHidCollection {
    pub fn effective_input_report_ids(&self) -> Vec<u8> {
        effective_report_ids(
            self.input_bytes,
            self.input_report_id,
            &self.input_report_ids,
        )
    }

    pub fn effective_output_report_ids(&self) -> Vec<u8> {
        effective_report_ids(
            self.output_bytes,
            self.output_report_id,
            &self.output_report_ids,
        )
    }

    pub fn effective_feature_report_ids(&self) -> Vec<u8> {
        effective_report_ids(
            self.feature_bytes,
            self.feature_report_id,
            &self.feature_report_ids,
        )
    }

    pub fn descriptor_key(&self) -> HidCollectionDescriptorKey {
        (
            self.interface,
            self.usage_page,
            self.usage,
            self.input_bytes,
            self.output_bytes,
            self.feature_bytes,
            self.effective_input_report_ids(),
            self.effective_output_report_ids(),
            self.effective_feature_report_ids(),
        )
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_element_id(&self.alias)
            || self.usage_page == 0
            || self.usage == 0
            || is_os_exclusive_hid_tlc(self.usage_page, self.usage)
            || self.input_bytes > MAX_HID_REPORT_BYTES
            || self.output_bytes > MAX_HID_REPORT_BYTES
            || self.feature_bytes > MAX_HID_REPORT_BYTES
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        validate_report_ids(
            self.input_bytes,
            self.input_report_id,
            &self.input_report_ids,
        )?;
        validate_report_ids(
            self.output_bytes,
            self.output_report_id,
            &self.output_report_ids,
        )?;
        validate_report_ids(
            self.feature_bytes,
            self.feature_report_id,
            &self.feature_report_ids,
        )?;
        let valid_lengths = match self.role {
            HidCollectionRole::Control => self.input_bytes >= 1 && self.output_bytes >= 1,
            HidCollectionRole::EventPush => self.input_bytes >= 1 && self.output_bytes == 0,
            HidCollectionRole::Auxiliary => {
                self.input_bytes >= 1 || self.output_bytes >= 1 || self.feature_bytes >= 1
            }
        };
        if !valid_lengths {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }

    pub fn to_hid_collection_spec(&self) -> Option<HidCollectionSpec> {
        (self.input_bytes >= 1
            && self.output_bytes >= 1
            && self.input_report_ids.len() <= 1
            && self.output_report_ids.len() <= 1)
            .then_some(HidCollectionSpec {
                interface: self.interface,
                usage_page: self.usage_page,
                usage: self.usage,
                input_bytes: self.input_bytes,
                output_bytes: self.output_bytes,
                input_report_id: self.input_report_id,
                output_report_id: self.output_report_id,
            })
    }

    pub fn to_hid_collection(&self) -> Option<HidCollection> {
        self.to_hid_collection_spec().map(Into::into)
    }

    pub fn to_hid_collection_matcher(&self) -> rigpanel_devices::HidCollectionMatcher {
        rigpanel_devices::HidCollectionMatcher {
            interface_number: self.interface,
            usage_page: self.usage_page,
            usage: self.usage,
            input_report_bytes: self.input_bytes,
            output_report_bytes: self.output_bytes,
            feature_report_bytes: self.feature_bytes,
            input_report_id: self.input_report_id,
            output_report_id: self.output_report_id,
            feature_report_id: self.feature_report_id,
            input_report_ids: self.input_report_ids.clone(),
            output_report_ids: self.output_report_ids.clone(),
            feature_report_ids: self.feature_report_ids.clone(),
            role: match self.role {
                HidCollectionRole::Control => rigpanel_devices::HidCollectionRole::Control,
                HidCollectionRole::EventPush => rigpanel_devices::HidCollectionRole::EventPush,
                HidCollectionRole::Auxiliary => rigpanel_devices::HidCollectionRole::Auxiliary,
            },
        }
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
    matches: Vec<ExternalMatch>,
    pub hid: HidCollectionSpec,
    pub hid_collections: Vec<NamedHidCollection>,
    pub eq_sample_rate_hz: Option<u32>,
    pub device_image: Option<String>,
    pub device_model: Option<DeviceModelSpec>,
    pub model_hotspots: Vec<ModelHotspot>,
    pub input_surface: Option<InputSurfaceSpec>,
    pub onboard_macro: Option<OnboardMacroSpec>,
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
    single_match: Option<ExternalMatch>,
    matches: Option<Vec<ExternalMatch>>,
    hid: Option<HidCollectionSpec>,
    hid_collections: Option<Vec<NamedHidCollection>>,
    eq_sample_rate_hz: Option<u32>,
    device_image: Option<String>,
    device_model: Option<DeviceModelSpec>,
    model_hotspots: Option<Vec<ModelHotspot>>,
    input_surface: Option<InputSurfaceSpec>,
    onboard_macro: Option<OnboardMacroSpec>,
    eq_presets: Option<String>,
    capabilities: Option<Vec<ExternalCapability>>,
    settings: Option<Vec<ExternalSetting>>,
}

impl TryFrom<ManifestFields> for ExternalManifest {
    type Error = CapabilityError;

    fn try_from(fields: ManifestFields) -> Result<Self, Self::Error> {
        // Present-but-empty v3/v4 declarations remain rejected on frozen schemas.
        if fields.schema_version < 3
            && (fields.settings.is_some()
                || fields.capabilities.is_none()
                || fields.device_model.is_some()
                || fields.model_hotspots.is_some())
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if fields.schema_version < 4
            && (fields.matches.is_some()
                || fields.hid_collections.is_some()
                || fields.input_surface.is_some()
                || fields.onboard_macro.is_some())
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let matches = match (fields.single_match, fields.matches) {
            (Some(single), None) => vec![single],
            (None, Some(multi)) if fields.schema_version >= 4 && !multi.is_empty() => multi,
            _ => return Err(CapabilityError::InvalidDescriptor),
        };
        let (hid, hid_collections) = match (fields.hid, fields.hid_collections) {
            (Some(single), None) => (single, Vec::new()),
            (None, Some(collections)) if fields.schema_version >= 4 && !collections.is_empty() => {
                let primary = collections
                    .iter()
                    .find(|collection| collection.role == HidCollectionRole::Control)
                    .and_then(NamedHidCollection::to_hid_collection_spec)
                    .ok_or(CapabilityError::InvalidDescriptor)?;
                (primary, collections)
            }
            _ => return Err(CapabilityError::InvalidDescriptor),
        };
        Ok(Self {
            schema_version: fields.schema_version,
            grant_version: fields.grant_version,
            version: fields.version,
            plugin_id: fields.plugin_id,
            device: fields.device,
            short_name: fields.short_name,
            category: fields.category,
            power_source: fields.power_source,
            matches,
            hid,
            hid_collections,
            eq_sample_rate_hz: fields.eq_sample_rate_hz,
            device_image: fields.device_image,
            device_model: fields.device_model,
            model_hotspots: fields.model_hotspots.unwrap_or_default(),
            input_surface: fields.input_surface,
            onboard_macro: fields.onboard_macro,
            eq_presets: fields.eq_presets,
            capabilities: fields.capabilities.unwrap_or_default(),
            settings: fields.settings.unwrap_or_default(),
        })
    }
}

/// Shared match-list validation for both package manifests and source indexes.
pub fn validate_external_matches(
    schema_version: u16,
    matches: &[ExternalMatch],
) -> Result<(), CapabilityError> {
    if matches.is_empty() || matches.len() > MAX_MATCHES_V4 {
        return Err(CapabilityError::InvalidDescriptor);
    }
    if schema_version < 4 && (matches.len() != 1 || matches[0].has_v4_fields()) {
        return Err(CapabilityError::InvalidDescriptor);
    }
    for (index, item) in matches.iter().enumerate() {
        item.validate()?;
        if matches[..index].iter().any(|prev| {
            prev.vid == item.vid && prev.pid == item.pid && prev.connection == item.connection
        }) {
            return Err(CapabilityError::InvalidDescriptor);
        }
    }
    Ok(())
}

impl ExternalManifest {
    pub fn primary_match(&self) -> ExternalMatch {
        self.matches[0]
    }

    pub fn all_matches(&self) -> &[ExternalMatch] {
        &self.matches
    }

    pub fn usb_matches(&self) -> impl Iterator<Item = ExternalMatch> + '_ {
        self.matches
            .iter()
            .copied()
            .filter(|item| item.connection != Connection::Ble)
    }

    pub fn find_usb_match(&self, usb: UsbId) -> Option<ExternalMatch> {
        self.usb_matches().find(|item| item.usb() == usb)
    }

    pub fn hid_collection(&self, alias: &str) -> Option<&NamedHidCollection> {
        self.hid_collections
            .iter()
            .find(|collection| collection.alias == alias)
    }

    /// Validate all declarations even if a given capability will not be used
    /// during this call. Capabilities must retain their canonical meaning.
    pub fn validate(&self) -> Result<(), CapabilityError> {
        let supported_schema = match self.schema_version {
            1 => self.version.is_none() && self.device_image.is_none() && self.eq_presets.is_none(),
            2..=4 => self
                .version
                .as_deref()
                .is_some_and(|version| version == version.trim() && valid_label(version)),
            _ => false,
        };
        let is_v4 = self.schema_version >= 4;
        let max_capabilities = if is_v4 {
            MAX_CAPABILITIES_V4
        } else {
            MAX_CAPABILITIES_V3
        };
        let max_settings = if is_v4 {
            MAX_CUSTOM_SETTINGS_V4
        } else {
            MAX_CUSTOM_SETTINGS
        };
        let max_groups = if is_v4 {
            MAX_CUSTOM_SETTING_GROUPS_V4
        } else {
            MAX_CUSTOM_SETTING_GROUPS
        };
        let max_custom_choices = if is_v4 {
            MAX_CUSTOM_CHOICE_VALUES_V4
        } else {
            MAX_CUSTOM_CHOICE_VALUES_V3
        };
        if !supported_schema
            || self.grant_version == 0
            || !valid_plugin_id(&self.plugin_id)
            || !valid_label(&self.device)
            || !valid_label(&self.short_name)
            || self.eq_sample_rate_hz == Some(0)
            || self.schema_version < 3
                && (!self.settings.is_empty()
                    || self.device_model.is_some()
                    || !self.model_hotspots.is_empty())
            || !is_v4
                && (!self.hid_collections.is_empty()
                    || self.input_surface.is_some()
                    || self.onboard_macro.is_some())
            || self.capabilities.is_empty() && self.settings.is_empty()
            || self.capabilities.len() > max_capabilities
            || self.settings.len() > max_settings
            || (self.device_model.is_none() && !self.model_hotspots.is_empty())
            || self.model_hotspots.len() > MAX_MODEL_HOTSPOTS
            || self.hid_collections.len() > MAX_HID_COLLECTIONS_V4
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        validate_external_matches(self.schema_version, &self.matches)?;
        self.hid.validate()?;
        if is_v4 && is_os_exclusive_hid_tlc(self.hid.usage_page, self.hid.usage) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if !self.hid_collections.is_empty() {
            let mut has_control = false;
            for (index, collection) in self.hid_collections.iter().enumerate() {
                collection.validate()?;
                if collection.role == HidCollectionRole::Control {
                    has_control = true;
                }
                if self.hid_collections[..index].iter().any(|prev| {
                    prev.alias == collection.alias
                        || prev.descriptor_key() == collection.descriptor_key()
                }) {
                    return Err(CapabilityError::InvalidDescriptor);
                }
            }
            if !has_control {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        if let Some(surface) = &self.input_surface {
            surface.validate()?;
        }
        if let Some(macro_spec) = &self.onboard_macro {
            macro_spec.validate()?;
        }
        for (index, capability) in self.capabilities.iter().enumerate() {
            if self.capabilities[..index]
                .iter()
                .any(|previous| previous.id == capability.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
            capability.validate(
                is_v4,
                self.onboard_macro.as_ref(),
                self.input_surface.is_some(),
            )?;
            if capability.id == CapabilityId::PowerBattery
                && self.power_source != PowerSource::Battery
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        let mut groups = Vec::new();
        for (index, setting) in self.settings.iter().enumerate() {
            setting.validate()?;
            if setting.options().len() > max_custom_choices
                || setting.readback() != ReadbackRule::Exact
                || !is_v4
                    && setting
                        .integer_unit()
                        .is_some_and(|u| !u.is_v3_custom_unit())
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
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
        if groups.len() > max_groups {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if let Some(model) = &self.device_model {
            model.validate()?;
        }
        for (index, hotspot) in self.model_hotspots.iter().enumerate() {
            hotspot.validate()?;
            if self.model_hotspots[..index]
                .iter()
                .any(|previous| previous.id == hotspot.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
            let target_declared = if let Some(setting_id) = hotspot.target.strip_prefix("setting.")
            {
                self.settings.iter().any(|setting| setting.id == setting_id)
            } else {
                hotspot
                    .target
                    .parse::<CapabilityId>()
                    .ok()
                    .is_some_and(|cap_id| self.capabilities.iter().any(|cap| cap.id == cap_id))
            };
            if !target_declared {
                return Err(CapabilityError::InvalidDescriptor);
            }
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

    pub fn descriptors(&self) -> impl Iterator<Item = DescriptorView<'_>> {
        self.capabilities.iter().map(ExternalCapability::descriptor)
    }

    pub fn descriptor(&self, id: CapabilityId) -> Result<DescriptorView<'_>, CapabilityError> {
        self.validate()?;
        self.capabilities
            .iter()
            .find(|capability| capability.id == id)
            .map(ExternalCapability::descriptor)
            .ok_or(CapabilityError::UnsupportedCapability)
    }

    /// Returns the manifest-declared readback rule for a setting key.
    /// Custom settings always require `ReadbackRule::Exact`.
    pub fn readback_rule(&self, key: &crate::SettingKey) -> ReadbackRule {
        key.capability()
            .and_then(|id| self.descriptor(id).ok())
            .map_or(ReadbackRule::Exact, |descriptor| descriptor.readback)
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

    /// Validate a capability selector for read or write operations.
    pub fn validate_selector(
        &self,
        capability: CapabilityId,
        selector: Option<&PatchSelector>,
        for_write: bool,
    ) -> Result<(), CapabilityError> {
        let entry = self
            .capabilities
            .iter()
            .find(|item| item.id == capability)
            .ok_or(CapabilityError::UnsupportedCapability)?;
        if self.schema_version < 4 {
            return if selector.is_some() {
                Err(CapabilityError::ConstraintViolation)
            } else {
                Ok(())
            };
        }
        match (entry.selector, selector) {
            (None, None) => Ok(()),
            (Some(expected), Some(actual)) if expected == actual.kind() => {
                actual.validate()?;
                match actual {
                    PatchSelector::Trigger { input, .. } => {
                        let trigger = self
                            .input_surface
                            .as_ref()
                            .and_then(|surface| surface.trigger(input))
                            .ok_or(CapabilityError::ConstraintViolation)?;
                        if for_write && !trigger.remappable {
                            return Err(CapabilityError::ConstraintViolation);
                        }
                    }
                    PatchSelector::MacroSlot { slot, .. } => {
                        if let Some(macro_spec) = &self.onboard_macro
                            && *slot >= macro_spec.max_slots
                        {
                            return Err(CapabilityError::ConstraintViolation);
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
            _ => Err(CapabilityError::ConstraintViolation),
        }
    }

    pub fn validate_patch(&self, patch: &CanonicalPatch) -> Result<(), CapabilityError> {
        self.required_grant(patch.capability, Operation::Write)?;
        self.validate_selector(patch.capability, patch.selector.as_ref(), true)?;
        if patch.capability == CapabilityId::MacroOnboard
            && let Value::OnboardMacro(macro_ir) = &patch.value
        {
            let macro_spec = self
                .onboard_macro
                .as_ref()
                .ok_or(CapabilityError::InvalidDescriptor)?;
            return macro_ir.validate_against(macro_spec);
        }
        self.descriptor(patch.capability)?
            .value
            .validate(&patch.value)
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
    pub selector: Option<SelectorKind>,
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
    DpiStage,
    RapidTrigger,
    TriggerBinding,
    OnboardMacro,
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
    selector: Option<SelectorKind>,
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
            (Choice, None, None, None, None, Some(values))
                if values.len() <= MAX_CAPABILITY_CHOICE_VALUES_V4 =>
            {
                OwnedValueSpec::Choice(values)
            }
            (FirmwareVersion, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::FirmwareVersion)
            }
            (BatteryStatus, None, None, None, None, None) => {
                OwnedValueSpec::Static(crate::BATTERY_STATUS)
            }
            (Peq, None, None, None, None, None) => OwnedValueSpec::Static(ValueSpec::Peq),
            (DpiStage, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::Record(DPI_STAGE_FIELDS))
            }
            (RapidTrigger, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::Record(RAPID_TRIGGER_FIELDS))
            }
            (TriggerBinding, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::TriggerBinding)
            }
            (OnboardMacro, None, None, None, None, None) => {
                OwnedValueSpec::Static(ValueSpec::OnboardMacro)
            }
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
            selector: fields.selector,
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

    fn validate(
        &self,
        is_v4: bool,
        onboard_macro: Option<&OnboardMacroSpec>,
        has_input_surface: bool,
    ) -> Result<(), CapabilityError> {
        use CapabilityId::*;
        let spec = self.value.view();
        spec.validate_descriptor()?;
        if !is_v4 && (self.id.is_v4_only() || self.selector.is_some()) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let max_choices = if is_v4 {
            MAX_CAPABILITY_CHOICE_VALUES_V4
        } else {
            MAX_CAPABILITY_CHOICE_VALUES_V3
        };
        if let ValueSpecView::Choice(values) = spec
            && values.items().count() > max_choices
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let canonical = match (self.id, spec) {
            (DeviceFirmwareVersion, ValueSpecView::FirmwareVersion) => self.access.len() == 1,
            (PowerBattery, ValueSpecView::Record(fields)) => {
                matches!(crate::BATTERY_STATUS, ValueSpec::Record(expected) if fields == expected)
                    && self.access.len() == 1
                    && self.readback == ReadbackRule::Exact
            }
            (AudioDeviceMute, ValueSpecView::Bool) | (AudioPeq, ValueSpecView::Peq) => true,
            (
                MouseMotionSync | MouseAngleSnap | MouseRippleControl | KeyboardSocd,
                ValueSpecView::Bool,
            ) => true,
            (KeyboardSocd, ValueSpecView::Choice(_)) => true,
            (MouseLod | MouseSensorMode | LightingEffect, ValueSpecView::Choice(_)) => true,
            (
                MousePollingRate | MouseDebounce | MouseBhopDelay | PowerSleepTimeout
                | DeviceActiveProfile | KeyboardPollingRate,
                ValueSpecView::Choice(values),
            ) => {
                let mut seen = Vec::new();
                values.items().all(|item| {
                    parse_physical_choice(self.id, item).is_some_and(|number| {
                        let unique = !seen.contains(&number);
                        seen.push(number);
                        unique
                    })
                })
            }
            (MouseDpiStage, ValueSpecView::Record(fields)) => {
                fields == DPI_STAGE_FIELDS && self.selector == Some(SelectorKind::Stage)
            }
            (KeyboardRapidTrigger, ValueSpecView::Record(fields)) => fields == RAPID_TRIGGER_FIELDS,
            (MouseRemap | KeyboardRemap, ValueSpecView::TriggerBinding) => {
                has_input_surface && self.selector == Some(SelectorKind::Trigger)
            }
            (MacroOnboard, ValueSpecView::OnboardMacro) => {
                onboard_macro.is_some() && self.selector == Some(SelectorKind::MacroSlot)
            }
            (id, ValueSpecView::Integer { unit, min, max, .. }) => id
                .integer_setting_limits(unit)
                .is_some_and(|(lower, upper)| min >= lower && max <= upper),
            (
                AudioOutputGain | AudioAmplifierMode | AudioDigitalFilter,
                ValueSpecView::Choice(values),
            ) => values
                .items()
                .all(|item| Setting::from_value(self.id, &Value::Choice(item.into())).is_ok()),
            _ => false,
        };
        let valid_readback = if is_v4 {
            match self.id {
                MacroOnboard => {
                    self.access.len() == 1 && self.readback == ReadbackRule::Exact
                        || self.access.len() > 1
                            && matches!(
                                self.readback,
                                ReadbackRule::Exact | ReadbackRule::Normalized
                            )
                            && onboard_macro.is_some_and(|spec| spec.readback == self.readback)
                }
                _ => {
                    self.access.len() == 1 && self.readback != ReadbackRule::Normalized
                        || self.access.len() > 1 && self.readback == ReadbackRule::Exact
                }
            }
        } else {
            (self.access.len() == 1 && self.readback != ReadbackRule::Normalized)
                || (self.access.len() > 1 && self.readback == ReadbackRule::Exact)
        };
        if !canonical || !valid_readback {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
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
