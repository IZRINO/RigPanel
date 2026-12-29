//! Settings confined to the device page and the declaring plugin.

use crate::{
    CapabilityError, CapabilityId, ChoiceValues, GrantClass, PatchSelector, ReadbackRule, Setting,
    Unit, Value, ValueSpecView, valid_plugin_id,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub const MAX_CUSTOM_SETTING_ID_BYTES: usize = 32;
pub const MAX_CUSTOM_SETTINGS: usize = 8;
pub const MAX_CUSTOM_SETTING_GROUPS: usize = 4;
pub const MAX_CUSTOM_SETTINGS_V4: usize = 64;
pub const MAX_CUSTOM_SETTING_GROUPS_V4: usize = 16;
pub const MAX_CUSTOM_CHOICE_VALUES_V3: usize = 8;
pub const MAX_CUSTOM_CHOICE_VALUES_V4: usize = 32;

pub fn valid_custom_setting_id(id: &str) -> bool {
    if id.len() > MAX_CUSTOM_SETTING_ID_BYTES {
        return false;
    }
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomSettingKey {
    pub plugin_id: String,
    pub id: String,
}

impl CustomSettingKey {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if valid_plugin_id(&self.plugin_id) && valid_custom_setting_id(&self.id) {
            Ok(())
        } else {
            Err(CapabilityError::UnsupportedCapability)
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKey {
    Standard(CapabilityId),
    Indexed {
        capability: CapabilityId,
        selector: PatchSelector,
    },
    Custom(CustomSettingKey),
}

impl SettingKey {
    pub fn standard_with_selector(
        capability: CapabilityId,
        selector: Option<PatchSelector>,
    ) -> Self {
        match selector {
            None => Self::Standard(capability),
            Some(selector) => Self::Indexed {
                capability,
                selector,
            },
        }
    }

    pub fn capability(&self) -> Option<CapabilityId> {
        match self {
            Self::Standard(id) => Some(*id),
            Self::Indexed { capability, .. } => Some(*capability),
            Self::Custom(_) => None,
        }
    }

    pub fn selector(&self) -> Option<&PatchSelector> {
        match self {
            Self::Indexed { selector, .. } => Some(selector),
            Self::Standard(_) | Self::Custom(_) => None,
        }
    }

    /// The callback has only the local key. The host retains the plugin identity.
    pub fn luau_name(&self) -> Cow<'_, str> {
        match self {
            Self::Standard(id) => id.as_str().into(),
            Self::Indexed { capability, .. } => capability.as_str().into(),
            Self::Custom(key) => format!("setting.{}", key.id).into(),
        }
    }

    pub fn display_name(&self) -> Cow<'_, str> {
        match self {
            Self::Indexed {
                capability,
                selector,
            } => {
                let suffix = match selector {
                    PatchSelector::Profile { index } => format!("profile:{index}"),
                    PatchSelector::Trigger {
                        input,
                        profile,
                        layer,
                    } => match (profile, layer) {
                        (None, None) => format!("trigger:{}", input.as_str()),
                        (Some(profile), None) => format!("trigger:{}@p{profile}", input.as_str()),
                        (None, Some(layer)) => format!("trigger:{}@l{layer}", input.as_str()),
                        (Some(profile), Some(layer)) => {
                            format!("trigger:{}@p{profile}/l{layer}", input.as_str())
                        }
                    },
                    PatchSelector::MacroSlot { slot, profile } => match profile {
                        None => format!("macro_slot:{slot}"),
                        Some(profile) => format!("macro_slot:{slot}@p{profile}"),
                    },
                    PatchSelector::Band { index } => format!("band:{index}"),
                    PatchSelector::Stage { index } => format!("stage:{index}"),
                    PatchSelector::Layer { index } => format!("layer:{index}"),
                };
                format!("{}[{suffix}]", capability.as_str()).into()
            }
            other => other.luau_name(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomValue {
    Bool(bool),
    Integer(i32),
    Choice(String),
}

impl CustomValue {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Bool(value) => Value::Bool(*value),
            Self::Integer(value) => Value::Integer(i64::from(*value)),
            Self::Choice(value) => Value::Choice(value.clone()),
        }
    }
}

impl TryFrom<Value> for CustomValue {
    type Error = CapabilityError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Bool(value) => Ok(Self::Bool(value)),
            Value::Integer(value) => i32::try_from(value)
                .map(Self::Integer)
                .map_err(|_| CapabilityError::ConstraintViolation),
            Value::Choice(value) => Ok(Self::Choice(value)),
            _ => Err(CapabilityError::ConstraintViolation),
        }
    }
}

impl TryFrom<&Value> for CustomValue {
    type Error = CapabilityError;

    fn try_from(value: &Value) -> Result<Self, Self::Error> {
        match value {
            Value::Bool(value) => Ok(Self::Bool(*value)),
            Value::Integer(value) => i32::try_from(*value)
                .map(Self::Integer)
                .map_err(|_| CapabilityError::ConstraintViolation),
            Value::Choice(value) => Ok(Self::Choice(value.clone())),
            _ => Err(CapabilityError::ConstraintViolation),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingValue {
    Standard(Setting),
    Indexed {
        selector: PatchSelector,
        setting: Setting,
    },
    Custom {
        key: CustomSettingKey,
        value: CustomValue,
    },
}

impl SettingValue {
    /// Construct a typed `SettingValue` from a `SettingKey` and raw `Value`.
    pub fn from_key_and_value(key: &SettingKey, value: &Value) -> Result<Self, CapabilityError> {
        match key {
            SettingKey::Standard(id) => Ok(Self::Standard(Setting::from_value(*id, value)?)),
            SettingKey::Indexed {
                capability,
                selector,
            } => Ok(Self::Indexed {
                selector: selector.clone(),
                setting: Setting::from_value(*capability, value)?,
            }),
            SettingKey::Custom(key) => Ok(Self::Custom {
                key: key.clone(),
                value: CustomValue::try_from(value)?,
            }),
        }
    }

    pub fn key(&self) -> SettingKey {
        match self {
            Self::Standard(setting) => SettingKey::Standard(setting.capability()),
            Self::Indexed { selector, setting } => SettingKey::Indexed {
                capability: setting.capability(),
                selector: selector.clone(),
            },
            Self::Custom { key, .. } => SettingKey::Custom(key.clone()),
        }
    }

    pub fn selector(&self) -> Option<&PatchSelector> {
        match self {
            Self::Indexed { selector, .. } => Some(selector),
            Self::Standard(_) | Self::Custom { .. } => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Standard(setting) | Self::Indexed { setting, .. } => setting.to_value(),
            Self::Custom { value, .. } => value.to_value(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomChoice {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "SettingFields")]
pub struct ExternalSetting {
    pub id: String,
    pub label: String,
    pub group: String,
    value: CustomValueSpec,
    write_grant: Option<GrantClass>,
    readback: ReadbackRule,
}

#[derive(Clone, Debug)]
enum CustomValueSpec {
    Bool,
    Integer {
        unit: Unit,
        min: i32,
        max: i32,
        step: i32,
    },
    Choice(Vec<CustomChoice>),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CustomKind {
    Bool,
    Integer,
    Choice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CustomAccess {
    Read,
    Adjust,
    Onboard,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingFields {
    id: String,
    label: String,
    group: String,
    #[serde(rename = "type")]
    kind: CustomKind,
    min: Option<i32>,
    max: Option<i32>,
    step: Option<i32>,
    unit: Option<Unit>,
    values: Option<Vec<CustomChoice>>,
    access: CustomAccess,
    readback: ReadbackRule,
}

impl TryFrom<SettingFields> for ExternalSetting {
    type Error = CapabilityError;

    fn try_from(fields: SettingFields) -> Result<Self, Self::Error> {
        let value = match (
            fields.kind,
            fields.unit,
            fields.min,
            fields.max,
            fields.step,
            fields.values,
        ) {
            (CustomKind::Bool, None, None, None, None, None) => CustomValueSpec::Bool,
            (CustomKind::Integer, unit, Some(min), Some(max), Some(step), None)
                if unit != Some(Unit::HalfDecibel) =>
            {
                CustomValueSpec::Integer {
                    unit: unit.unwrap_or(Unit::Count),
                    min,
                    max,
                    step,
                }
            }
            (CustomKind::Choice, None, None, None, None, Some(values))
                if values.len() <= MAX_CUSTOM_CHOICE_VALUES_V4 =>
            {
                CustomValueSpec::Choice(values)
            }
            _ => return Err(CapabilityError::InvalidDescriptor),
        };
        if fields.readback != ReadbackRule::Exact {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let setting = Self {
            id: fields.id,
            label: fields.label,
            group: fields.group,
            value,
            write_grant: match fields.access {
                CustomAccess::Read => None,
                CustomAccess::Adjust => Some(GrantClass::Adjust),
                CustomAccess::Onboard => Some(GrantClass::Onboard),
            },
            readback: fields.readback,
        };
        setting.validate()?;
        Ok(setting)
    }
}

impl ExternalSetting {
    pub fn options(&self) -> &[CustomChoice] {
        match &self.value {
            CustomValueSpec::Choice(values) => values,
            _ => &[],
        }
    }

    pub fn integer_unit(&self) -> Option<Unit> {
        match self.value {
            CustomValueSpec::Integer { unit, .. } => Some(unit),
            _ => None,
        }
    }

    pub fn value_spec(&self) -> ValueSpecView<'_> {
        match &self.value {
            CustomValueSpec::Bool => ValueSpecView::Bool,
            CustomValueSpec::Integer {
                unit,
                min,
                max,
                step,
            } => ValueSpecView::Integer {
                unit: *unit,
                min: i64::from(*min),
                max: i64::from(*max),
                step: i64::from(*step),
            },
            CustomValueSpec::Choice(values) => ValueSpecView::Choice(ChoiceValues::Labeled(values)),
        }
    }

    pub fn validate_value(&self, value: &CustomValue) -> Result<(), CapabilityError> {
        self.value_spec().validate(&value.to_value())
    }

    pub fn write_grant(&self) -> Option<GrantClass> {
        self.write_grant
    }

    pub fn readback(&self) -> ReadbackRule {
        self.readback
    }

    pub(crate) fn validate(&self) -> Result<(), CapabilityError> {
        if self.readback != ReadbackRule::Exact
            || !valid_custom_setting_id(&self.id)
            || !valid_setting_text(&self.label)
            || !valid_setting_text(&self.group)
            || self.options().iter().any(|option| {
                !valid_custom_setting_id(&option.id) || !valid_setting_text(&option.label)
            })
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        self.value_spec().validate_descriptor()
    }
}

fn valid_setting_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text == text.trim()
        && !text.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
}
