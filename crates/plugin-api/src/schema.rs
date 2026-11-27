use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unit {
    Count,
    Permille,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityError {
    InvalidDescriptor,
    ConstraintViolation,
    PermissionDenied,
    TargetInvalid,
    TargetAmbiguous,
    UnsupportedCapability,
    UnsupportedOperation,
    ReadbackMismatch,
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
    Choice(String),
    Record(#[serde(deserialize_with = "unique_fields")] BTreeMap<String, Value>),
    List(Vec<Value>),
}

#[derive(Clone, Copy, Debug)]
pub enum ValueSpec {
    Bool,
    Integer {
        unit: Unit,
        min: i64,
        max: i64,
        step: i64,
    },
    Choice(&'static [&'static str]),
    Record(&'static [(&'static str, ValueSpec)]),
    List {
        item: &'static ValueSpec,
        max_items: u16,
    },
}

impl ValueSpec {
    pub fn validate_descriptor(&self) -> Result<(), CapabilityError> {
        let valid = match self {
            Self::Bool => true,
            Self::Integer { min, max, step, .. } => min <= max && *step > 0,
            Self::Choice(items) => {
                !items.is_empty()
                    && items
                        .iter()
                        .enumerate()
                        .all(|(i, s)| !s.is_empty() && !items[..i].contains(s))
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
        self.validate_descriptor()?;
        self.accepts(value)
            .then_some(())
            .ok_or(CapabilityError::ConstraintViolation)
    }

    fn accepts(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Bool, Value::Bool(_)) => true,
            (Self::Integer { min, max, step, .. }, Value::Integer(n)) => {
                n >= min && n <= max && (i128::from(*n) - i128::from(*min)) % i128::from(*step) == 0
            }
            (Self::Choice(items), Value::Choice(s)) => items.contains(&s.as_str()),
            (Self::List { item, max_items }, Value::List(values)) => {
                values.len() <= usize::from(*max_items) && values.iter().all(|v| item.accepts(v))
            }
            (Self::Record(fields), Value::Record(values)) => {
                fields.len() == values.len()
                    && fields
                        .iter()
                        .all(|(k, spec)| values.get(*k).is_some_and(|v| spec.accepts(v)))
            }
            _ => false,
        }
    }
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
