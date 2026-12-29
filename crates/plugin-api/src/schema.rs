use crate::{CustomChoice, EqCurve, OnboardMacroIr, TriggerBindingValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DPI_STAGE_FIELDS: &[(&str, ValueSpec)] = &[
    (
        "x",
        ValueSpec::Integer {
            unit: Unit::Dpi,
            min: 1,
            max: 100_000,
            step: 1,
        },
    ),
    (
        "y",
        ValueSpec::Integer {
            unit: Unit::Dpi,
            min: 1,
            max: 100_000,
            step: 1,
        },
    ),
];

pub const RAPID_TRIGGER_FIELDS: &[(&str, ValueSpec)] = &[
    ("enabled", ValueSpec::Bool),
    ("continuous", ValueSpec::Bool),
    (
        "press_um",
        ValueSpec::Integer {
            unit: Unit::Micrometer,
            min: 10,
            max: 4_000,
            step: 1,
        },
    ),
    (
        "release_um",
        ValueSpec::Integer {
            unit: Unit::Micrometer,
            min: 10,
            max: 4_000,
            step: 1,
        },
    ),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Count,
    Permille,
    Percent,
    Decibel,
    HalfDecibel,
    Hertz,
    Millisecond,
    Second,
    Degree,
    Dpi,
    Micrometer,
}

impl Unit {
    pub const fn is_v3_custom_unit(self) -> bool {
        matches!(
            self,
            Self::Count | Self::Permille | Self::Percent | Self::Decibel
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityError {
    InvalidDescriptor,
    ConstraintViolation,
    PermissionDenied,
    TargetInvalid,
    TargetAmbiguous,
    UnsupportedFirmware,
    UnsafeWrite,
    Busy,
    ExternalChange,
    UnsupportedCapability,
    UnsupportedOperation,
    ReadbackMismatch,
    Unconfirmed,
    CleanupPending,
    EnumerationFailed,
    InvalidResponse,
    ResponseTooLarge,
    GrantUnavailable,
    UnsupportedPlatform,
    WorkerFailed,
    WorkerIo,
    WorkerExited,
    TimedOut,
    SettingsStorage,
    InvalidPreset,
    DuplicatePreset,
    PresetNotFound,
}

impl CapabilityError {
    /// Reads may report these per item once the transport proves no I/O was attempted.
    pub fn is_item_read_rejection(self) -> bool {
        matches!(
            self,
            Self::ConstraintViolation
                | Self::UnsupportedCapability
                | Self::UnsupportedOperation
                | Self::InvalidResponse
        )
    }
}

impl std::fmt::Display for CapabilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CapabilityError {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    Bool(bool),
    Integer(i64),
    /// Signed count of half-decibel ticks.
    HalfDecibel(i8),
    Choice(String),
    FirmwareVersion(String),
    Peq(EqCurve),
    TriggerBinding(TriggerBindingValue),
    OnboardMacro(OnboardMacroIr),
    Record(#[serde(deserialize_with = "unique_fields")] BTreeMap<String, Value>),
    List(Vec<Value>),
}

impl Value {
    pub fn as_dpi_stage(&self) -> Option<(i64, i64)> {
        if ValueSpec::Record(DPI_STAGE_FIELDS).validate(self).is_err() {
            return None;
        }
        let Self::Record(fields) = self else {
            return None;
        };
        match (fields.get("x"), fields.get("y")) {
            (Some(Self::Integer(x)), Some(Self::Integer(y))) => Some((*x, *y)),
            _ => None,
        }
    }
}

pub const FIRMWARE_VERSION: ValueSpec = ValueSpec::FirmwareVersion;

/// Dot-separated ASCII numeric fields, preserved as reported by the device.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct FirmwareVersion(String);

impl<'de> Deserialize<'de> for FirmwareVersion {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let version = String::deserialize(deserializer)?;
        if Self::is_valid(&version) {
            Ok(Self(version))
        } else {
            Err(serde::de::Error::custom("invalid firmware version"))
        }
    }
}

impl FirmwareVersion {
    pub fn parse(text: &str) -> Result<Self, CapabilityError> {
        if !Self::is_valid(text) {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(Self(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is_valid(text: &str) -> bool {
        text.len() <= 32
            && text
                .split('.')
                .all(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
    }
}

impl From<FirmwareVersion> for Value {
    fn from(version: FirmwareVersion) -> Self {
        Self::FirmwareVersion(version.0)
    }
}

impl TryFrom<&Value> for FirmwareVersion {
    type Error = CapabilityError;

    fn try_from(value: &Value) -> Result<Self, Self::Error> {
        let Value::FirmwareVersion(text) = value else {
            return Err(CapabilityError::ConstraintViolation);
        };
        Self::parse(text)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueSpec {
    Bool,
    Integer {
        unit: Unit,
        min: i64,
        max: i64,
        step: i64,
    },
    Choice(&'static [&'static str]),
    FirmwareVersion,
    Peq,
    TriggerBinding,
    OnboardMacro,
    Record(&'static [(&'static str, ValueSpec)]),
    List {
        item: &'static ValueSpec,
        max_items: u16,
    },
}

impl ValueSpec {
    pub const fn view(&self) -> ValueSpecView<'static> {
        match *self {
            Self::Bool => ValueSpecView::Bool,
            Self::Integer {
                unit,
                min,
                max,
                step,
            } => ValueSpecView::Integer {
                unit,
                min,
                max,
                step,
            },
            Self::Choice(items) => ValueSpecView::Choice(ChoiceValues::Bundled(items)),
            Self::FirmwareVersion => ValueSpecView::FirmwareVersion,
            Self::Peq => ValueSpecView::Peq,
            Self::TriggerBinding => ValueSpecView::TriggerBinding,
            Self::OnboardMacro => ValueSpecView::OnboardMacro,
            Self::Record(fields) => ValueSpecView::Record(fields),
            Self::List { item, max_items } => ValueSpecView::List { item, max_items },
        }
    }

    pub fn validate_descriptor(&self) -> Result<(), CapabilityError> {
        self.view().validate_descriptor()
    }

    pub fn validate(&self, value: &Value) -> Result<(), CapabilityError> {
        self.view().validate(value)
    }

    pub fn validate_reading(&self, value: &Value) -> Result<(), CapabilityError> {
        self.view().validate_reading(value)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ChoiceValues<'a> {
    Bundled(&'static [&'static str]),
    External(&'a [String]),
    Labeled(&'a [CustomChoice]),
}

impl<'a> ChoiceValues<'a> {
    pub fn items(self) -> impl Iterator<Item = &'a str> + Clone {
        let (bundled, external, labeled) = match self {
            Self::Bundled(items) => (items, &[][..], &[][..]),
            Self::External(items) => (&[][..], items, &[][..]),
            Self::Labeled(items) => (&[][..], &[][..], items),
        };
        bundled
            .iter()
            .copied()
            .chain(external.iter().map(String::as_str))
            .chain(labeled.iter().map(|item| item.id.as_str()))
    }
}

/// Borrow a value schema without allocating or extending a manifest's lifetime.
#[derive(Clone, Copy, Debug)]
pub enum ValueSpecView<'a> {
    Bool,
    Integer {
        unit: Unit,
        min: i64,
        max: i64,
        step: i64,
    },
    Choice(ChoiceValues<'a>),
    FirmwareVersion,
    Peq,
    TriggerBinding,
    OnboardMacro,
    Record(&'static [(&'static str, ValueSpec)]),
    List {
        item: &'static ValueSpec,
        max_items: u16,
    },
}

#[derive(Clone, Debug)]
pub enum OwnedValueSpec {
    Static(ValueSpec),
    Choice(Vec<String>),
}

impl OwnedValueSpec {
    pub fn view(&self) -> ValueSpecView<'_> {
        match self {
            Self::Static(spec) => spec.view(),
            Self::Choice(items) => ValueSpecView::Choice(ChoiceValues::External(items)),
        }
    }

    pub fn validate_descriptor(&self) -> Result<(), CapabilityError> {
        self.view().validate_descriptor()
    }

    pub fn validate(&self, value: &Value) -> Result<(), CapabilityError> {
        self.view().validate(value)
    }
}

impl From<ValueSpecView<'_>> for OwnedValueSpec {
    fn from(spec: ValueSpecView<'_>) -> Self {
        let spec = match spec {
            ValueSpecView::Bool => ValueSpec::Bool,
            ValueSpecView::Integer {
                unit,
                min,
                max,
                step,
            } => ValueSpec::Integer {
                unit,
                min,
                max,
                step,
            },
            ValueSpecView::Choice(ChoiceValues::Bundled(items)) => ValueSpec::Choice(items),
            ValueSpecView::Choice(items) => {
                return Self::Choice(items.items().map(str::to_owned).collect());
            }
            ValueSpecView::FirmwareVersion => ValueSpec::FirmwareVersion,
            ValueSpecView::Peq => ValueSpec::Peq,
            ValueSpecView::TriggerBinding => ValueSpec::TriggerBinding,
            ValueSpecView::OnboardMacro => ValueSpec::OnboardMacro,
            ValueSpecView::Record(fields) => ValueSpec::Record(fields),
            ValueSpecView::List { item, max_items } => ValueSpec::List { item, max_items },
        };
        Self::Static(spec)
    }
}

impl ValueSpecView<'_> {
    pub fn validate_descriptor(&self) -> Result<(), CapabilityError> {
        let valid = match self {
            Self::Bool
            | Self::FirmwareVersion
            | Self::Peq
            | Self::TriggerBinding
            | Self::OnboardMacro => true,
            Self::Integer { min, max, step, .. } => min <= max && *step > 0,
            Self::Choice(values) => {
                let items = values.items();
                items.clone().next().is_some()
                    && items.clone().enumerate().all(|(i, item)| {
                        !item.is_empty() && !items.clone().take(i).any(|other| other == item)
                    })
            }
            Self::Record(fields) => {
                for (i, (name, spec)) in fields.iter().enumerate() {
                    if name.is_empty() || fields[..i].iter().any(|(key, _)| key == name) {
                        return Err(CapabilityError::InvalidDescriptor);
                    }
                    spec.validate_descriptor()?;
                }
                true
            }
            Self::List { item, .. } => return item.validate_descriptor(),
        };
        valid
            .then_some(())
            .ok_or(CapabilityError::InvalidDescriptor)
    }

    pub fn validate(&self, value: &Value) -> Result<(), CapabilityError> {
        self.validate_value(value, true)
    }

    /// Accepts in-range half-decibel readings between writable steps.
    pub fn validate_reading(&self, value: &Value) -> Result<(), CapabilityError> {
        self.validate_value(value, false)
    }

    /// Last writable integer on the grid beginning at the declared minimum.
    pub fn last_writable_integer(&self) -> Option<i64> {
        let Self::Integer { min, max, step, .. } = *self else {
            return None;
        };
        self.validate_descriptor().ok()?;
        Some(max - integer_step_remainder(max, min, step))
    }

    fn validate_value(
        &self,
        value: &Value,
        check_half_decibel_step: bool,
    ) -> Result<(), CapabilityError> {
        self.validate_descriptor()?;
        self.accepts(value, check_half_decibel_step)
            .then_some(())
            .ok_or(CapabilityError::ConstraintViolation)
    }

    fn accepts(&self, value: &Value, check_half_decibel_step: bool) -> bool {
        match (self, value) {
            (Self::Bool, Value::Bool(_)) => true,
            (
                Self::Integer {
                    unit,
                    min,
                    max,
                    step,
                },
                value,
            ) => {
                let (number, check_step) = match (*unit, value) {
                    (Unit::HalfDecibel, Value::HalfDecibel(ticks)) => {
                        (i64::from(*ticks), check_half_decibel_step)
                    }
                    (unit, Value::Integer(number)) if unit != Unit::HalfDecibel => (*number, true),
                    _ => return false,
                };
                (*min..=*max).contains(&number)
                    && (!check_step || integer_step_remainder(number, *min, *step) == 0)
            }
            (Self::Choice(items), Value::Choice(s)) => items.items().any(|item| item == s),
            (Self::FirmwareVersion, Value::FirmwareVersion(text)) => {
                FirmwareVersion::is_valid(text)
            }
            (Self::Peq, Value::Peq(curve)) => curve.validate().is_ok(),
            (Self::TriggerBinding, Value::TriggerBinding(binding)) => binding.validate().is_ok(),
            (Self::OnboardMacro, Value::OnboardMacro(macro_ir)) => {
                macro_ir.validate_standalone().is_ok()
            }
            (Self::List { item, max_items }, Value::List(values)) => {
                values.len() <= usize::from(*max_items)
                    && values
                        .iter()
                        .all(|v| item.view().accepts(v, check_half_decibel_step))
            }
            (Self::Record(fields), Value::Record(values)) => {
                fields.len() == values.len()
                    && fields.iter().all(|(k, spec)| {
                        values
                            .get(*k)
                            .is_some_and(|v| spec.view().accepts(v, check_half_decibel_step))
                    })
            }
            _ => false,
        }
    }
}

fn integer_step_remainder(value: i64, min: i64, step: i64) -> i64 {
    // The full i64 domain can exceed i64::MAX in width. The remainder fits i64.
    ((i128::from(value) - i128::from(min)) % i128::from(step)) as i64
}

// BTreeMap's default deserializer silently overwrites duplicate keys.
fn unique_fields<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<BTreeMap<String, Value>, D::Error> {
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = BTreeMap<String, Value>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("distinct canonical field names")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, val)) = map.next_entry()? {
                if fields.insert(key, val).is_some() {
                    return Err(serde::de::Error::custom("duplicate field"));
                }
            }
            Ok(fields)
        }
    }
    de.deserialize_map(Fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_decibel_readings_may_be_off_grid_but_writes_must_match_the_step() {
        let half_db = ValueSpec::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 3,
        };
        let whole_db = ValueSpec::Integer {
            unit: Unit::Decibel,
            min: -12,
            max: 12,
            step: 3,
        };
        let invalid = Err(CapabilityError::ConstraintViolation);
        for ticks in [-24, -3, 0, 24] {
            let value = Value::HalfDecibel(ticks);
            assert_eq!(half_db.validate(&value), Ok(()));
            assert_eq!(half_db.validate_reading(&value), Ok(()));
        }
        assert_eq!(half_db.validate_reading(&Value::HalfDecibel(-2)), Ok(()));
        assert_eq!(half_db.validate(&Value::HalfDecibel(-2)), invalid);
        for value in [
            Value::HalfDecibel(-25),
            Value::HalfDecibel(25),
            Value::Integer(-3),
        ] {
            assert_eq!(half_db.validate(&value), invalid);
            assert_eq!(half_db.validate_reading(&value), invalid);
        }
        assert_eq!(whole_db.validate(&Value::Integer(-3)), Ok(()));
        assert_eq!(whole_db.validate(&Value::HalfDecibel(-3)), invalid);
        assert_eq!(whole_db.validate_reading(&Value::HalfDecibel(-3)), invalid);
        assert_eq!(whole_db.validate_reading(&Value::Integer(-2)), invalid);

        let invalid_spec = ValueSpec::Integer {
            unit: Unit::HalfDecibel,
            min: -24,
            max: 24,
            step: 0,
        };
        assert_eq!(
            invalid_spec.validate_reading(&Value::HalfDecibel(0)),
            Err(CapabilityError::InvalidDescriptor)
        );
    }
}
