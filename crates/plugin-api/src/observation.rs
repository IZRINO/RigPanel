use crate::{
    CapabilityError, CapabilityId, CapabilityManifest, ManifestView, Selector, Unit, Value,
    ValueSpec,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    IncompleteInventory,
    Disconnected,
    ControlCollectionUnverified,
    ControlCollectionAmbiguous,
    InvalidReadback,
    NoResponse,
    ReadFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    Known(Value),
    Unknown(Reason),
    Unavailable(Reason),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedState {
    pub capability: CapabilityId,
    #[serde(deserialize_with = "Option::deserialize")]
    pub selector: Option<Selector>,
    pub result: Observation,
}

/// One observation per physical device in this scan, never a binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inspection {
    pub total: usize,
    pub observations: Vec<ObservedState>,
}

pub const MAX_DISPLAY_DEVICES: usize = 16;

impl Inspection {
    pub fn validate(
        &self,
        manifest: &CapabilityManifest,
        expected: CapabilityId,
    ) -> Result<(), CapabilityError> {
        self.validate_view(manifest.view(), expected)
    }

    pub fn validate_view(
        &self,
        manifest: ManifestView<'_>,
        expected: CapabilityId,
    ) -> Result<(), CapabilityError> {
        let d = manifest.descriptor(expected)?;
        if self.total == 0 || self.observations.len() != self.total.min(MAX_DISPLAY_DEVICES) {
            return Err(CapabilityError::InvalidResponse);
        }
        for state in &self.observations {
            if state.capability != expected || state.selector.is_some() {
                return Err(CapabilityError::InvalidResponse);
            }
            match (expected, &state.result) {
                (_, Observation::Known(value)) => d.value.validate(value)?,
                (
                    CapabilityId::AudioEndpointInventory,
                    Observation::Unknown(Reason::IncompleteInventory),
                )
                | (
                    CapabilityId::DeviceFirmwareVersion,
                    Observation::Unknown(
                        Reason::ControlCollectionUnverified
                        | Reason::ControlCollectionAmbiguous
                        | Reason::InvalidReadback
                        | Reason::NoResponse
                        | Reason::ReadFailed,
                    ),
                )
                | (_, Observation::Unavailable(Reason::Disconnected)) => {}
                _ => return Err(CapabilityError::InvalidResponse),
            }
        }
        Ok(())
    }
}

// Representation of a count, not a claim about a device limit.
const COUNT: ValueSpec = ValueSpec::Integer {
    unit: Unit::Count,
    min: 0,
    max: u32::MAX as i64,
    step: 1,
};
pub const ENDPOINT_COUNTS: ValueSpec =
    ValueSpec::Record(&[("playback", COUNT), ("capture", COUNT)]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointCounts {
    pub playback: u32,
    pub capture: u32,
}

impl From<EndpointCounts> for Value {
    fn from(counts: EndpointCounts) -> Self {
        Value::Record(
            [
                ("playback".into(), Value::Integer(counts.playback.into())),
                ("capture".into(), Value::Integer(counts.capture.into())),
            ]
            .into(),
        )
    }
}

impl TryFrom<&Value> for EndpointCounts {
    type Error = CapabilityError;
    fn try_from(value: &Value) -> Result<Self, Self::Error> {
        let Value::Record(fields) = value else {
            return Err(CapabilityError::ConstraintViolation);
        };
        let count = |key: &str| {
            match fields.get(key) {
                Some(Value::Integer(n)) => u32::try_from(*n).ok(),
                _ => None,
            }
            .ok_or(CapabilityError::ConstraintViolation)
        };
        if fields.len() != 2 {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(Self {
            playback: count("playback")?,
            capture: count("capture")?,
        })
    }
}
