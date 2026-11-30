//! Canonical settings exchanged between the engine and audio adapters.
use crate::{CapabilityError, CapabilityId, Value};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputGain {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmplifierMode {
    ClassH,
    ClassAb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DigitalFilter {
    FastLl,
    FastPc,
    SlowLl,
    SlowPc,
    NonOversampling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EqBand {
    pub frequency_hz: u16,
    pub gain_cdb: i16,
    pub q_centi: u16,
}

impl EqBand {
    /// Normalized coefficients of a parametric peak. The input band and sample
    /// rate must already be valid for the device.
    pub fn peaking_biquad(&self, sample_rate_hz: u32) -> ([f64; 3], [f64; 3]) {
        let w = std::f64::consts::TAU * f64::from(self.frequency_hz) / f64::from(sample_rate_hz);
        let amplitude = 10_f64.powf(f64::from(self.gain_cdb) / 4000.);
        let alpha = w.sin() / (2. * f64::from(self.q_centi) / 100.);
        let center = -2. * w.cos();
        let a0 = 1. + alpha / amplitude;
        (
            [
                (1. + alpha * amplitude) / a0,
                center / a0,
                (1. - alpha * amplitude) / a0,
            ],
            [1., center / a0, (1. - alpha / amplitude) / a0],
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EqCurve {
    pub bands: [EqBand; 10],
    pub preamp_db: i8,
}

impl EqCurve {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !(-12..=8).contains(&self.preamp_db)
            || self.bands.iter().any(|band| {
                !(20..=20_000).contains(&band.frequency_hz)
                    || !(-1200..=1200).contains(&band.gain_cdb)
                    || !(20..=1200).contains(&band.q_centi)
            })
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(())
    }

    pub fn response_db(&self, frequency_hz: f64, sample_rate_hz: u32) -> f64 {
        let w = std::f64::consts::TAU * frequency_hz / f64::from(sample_rate_hz);
        let (sin, cos) = w.sin_cos();
        let (sin2, cos2) = (2. * w).sin_cos();
        let magnitude_squared = |[first, second, third]: [f64; 3]| {
            (first + second * cos + third * cos2).powi(2) + (second * sin + third * sin2).powi(2)
        };
        self.bands
            .iter()
            .fold(f64::from(self.preamp_db), |db, band| {
                let (b, a) = band.peaking_biquad(sample_rate_hz);
                db + 10. * (magnitude_squared(b) / magnitude_squared(a)).log10()
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    DeviceVolume(u8),
    OutputGain(OutputGain),
    AmplifierMode(AmplifierMode),
    DigitalFilter(DigitalFilter),
    MicGain(i8),
    ChannelBalance(i8),
    Peq(EqCurve),
}

impl Setting {
    pub fn capability(&self) -> CapabilityId {
        match self {
            Self::DeviceVolume(_) => CapabilityId::AudioDeviceVolume,
            Self::OutputGain(_) => CapabilityId::AudioOutputGain,
            Self::AmplifierMode(_) => CapabilityId::AudioAmplifierMode,
            Self::DigitalFilter(_) => CapabilityId::AudioDigitalFilter,
            Self::MicGain(_) => CapabilityId::AudioMicGain,
            Self::ChannelBalance(_) => CapabilityId::AudioChannelBalance,
            Self::Peq(_) => CapabilityId::AudioPeq,
        }
    }

    pub fn to_value(&self) -> Value {
        use {AmplifierMode::*, DigitalFilter::*, OutputGain::*};
        let choice = match self {
            Self::DeviceVolume(volume) => return Value::Integer(i64::from(*volume)),
            Self::MicGain(db) | Self::ChannelBalance(db) => return Value::Integer(i64::from(*db)),
            Self::Peq(curve) => return Value::Peq(curve.clone()),
            Self::OutputGain(Low) => "low",
            Self::OutputGain(Medium) => "medium",
            Self::OutputGain(High) => "high",
            Self::AmplifierMode(ClassH) => "class_h",
            Self::AmplifierMode(ClassAb) => "class_ab",
            Self::DigitalFilter(FastLl) => "fast_ll",
            Self::DigitalFilter(FastPc) => "fast_pc",
            Self::DigitalFilter(SlowLl) => "slow_ll",
            Self::DigitalFilter(SlowPc) => "slow_pc",
            Self::DigitalFilter(NonOversampling) => "non_oversampling",
        };
        Value::Choice(choice.into())
    }
}

/// One already identified device connection in a supervised worker. No
/// authorization, settings storage, retry or rollback lives in the adapter.
pub trait DeviceControl {
    fn binding(&self) -> [u64; 8];
    fn read(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError>;
    /// Optional context from the last successful read that must be unchanged
    /// for a write, even if the canonical setting compares equal.
    fn read_context(&self, _capability: CapabilityId) -> Option<u64> {
        None
    }
    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        Ok(())
    }
    /// Checks encoding and hardware compatibility before any settings are sent.
    fn prepare_write(&mut self, _setting: &Setting) -> Result<(), CapabilityError> {
        Ok(())
    }
    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError>;
}
