//! Canonical settings exchanged between the engine and audio adapters.
use crate::{
    CapabilityError, CapabilityId, DPI_STAGE_FIELDS, FirmwareVersion, RAPID_TRIGGER_FIELDS,
    ReadbackRule, SettingValue, Unit, Value, ValueSpec,
};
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
    fn validate(&self) -> Result<(), CapabilityError> {
        if (20..=20_000).contains(&self.frequency_hz)
            && (-1200..=1200).contains(&self.gain_cdb)
            && (20..=1200).contains(&self.q_centi)
        {
            Ok(())
        } else {
            Err(CapabilityError::ConstraintViolation)
        }
    }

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

    /// Signed Q2.30 words in the order `b0, b1, b2, -a1, -a2`.
    /// Quantization rounds ties toward positive infinity. An overflow or
    /// a quantized pole on or outside the unit circle is an unsafe write.
    pub fn peaking_biquad_q2_30(&self, sample_rate_hz: u32) -> Result<[i32; 5], CapabilityError> {
        self.validate()?;
        if sample_rate_hz <= 2 * u32::from(self.frequency_hz) {
            return Err(CapabilityError::ConstraintViolation);
        }

        const SCALE: i32 = 1 << 30;
        let (b, a) = self.peaking_biquad(sample_rate_hz);
        let mut coefficients = [0; 5];
        for (word, coefficient) in coefficients
            .iter_mut()
            .zip([b[0], b[1], b[2], -a[1], -a[2]])
        {
            let rounded = (coefficient * f64::from(SCALE) + 0.5).floor();
            if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&rounded) {
                return Err(CapabilityError::UnsafeWrite);
            }
            *word = rounded as i32;
        }
        let scale = i64::from(SCALE);
        let a1 = i64::from(coefficients[3]);
        let a2 = i64::from(coefficients[4]);
        // Strict Jury stability conditions for 1 - a1*z^-1 - a2*z^-2.
        if scale - a1 - a2 <= 0 || scale + a1 - a2 <= 0 || scale + a2 <= 0 {
            return Err(CapabilityError::UnsafeWrite);
        }
        Ok(coefficients)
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
        if !(-12..=8).contains(&self.preamp_db) {
            return Err(CapabilityError::ConstraintViolation);
        }
        for band in &self.bands {
            band.validate()?;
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

    /// Precompute normalized biquad coefficients for batch frequency evaluation
    /// at `sample_rate_hz`.
    pub fn prepare(&self, sample_rate_hz: u32) -> PreparedEqCurve {
        PreparedEqCurve::new(self, sample_rate_hz)
    }
}

/// Precomputed 10-band peaking biquad coefficients at a fixed sample rate.
#[derive(Clone, Copy, Debug)]
pub struct PreparedEqCurve {
    bands: [([f64; 3], [f64; 3]); 10],
    preamp_db: f64,
    sample_rate_hz: u32,
}

impl PreparedEqCurve {
    pub fn new(curve: &EqCurve, sample_rate_hz: u32) -> Self {
        Self {
            bands: curve.bands.map(|band| band.peaking_biquad(sample_rate_hz)),
            preamp_db: f64::from(curve.preamp_db),
            sample_rate_hz,
        }
    }

    pub const fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Evaluate the combined 10-band magnitude response in dB with one `log10`.
    pub fn response_db(&self, frequency_hz: f64) -> f64 {
        let w = std::f64::consts::TAU * frequency_hz / f64::from(self.sample_rate_hz);
        let (sin, cos) = w.sin_cos();
        let sin2 = 2.0 * sin * cos;
        let cos2 = cos * cos - sin * sin;
        let mut prod = 1.0_f64;
        for &(b, a) in &self.bands {
            let re_b = b[0] + b[1] * cos + b[2] * cos2;
            let im_b = b[1] * sin + b[2] * sin2;
            let re_a = a[0] + a[1] * cos + a[2] * cos2;
            let im_a = a[1] * sin + a[2] * sin2;
            prod *= (re_b * re_b + im_b * im_b) / (re_a * re_a + im_a * im_a);
        }
        self.preamp_db + 10.0 * prod.log10()
    }

    /// Batch-evaluate `frequencies_hz` into `out_db` without allocating.
    pub fn response_db_batch(&self, frequencies_hz: &[f64], out_db: &mut [f64]) {
        assert_eq!(
            frequencies_hz.len(),
            out_db.len(),
            "frequency and output slices must have equal length"
        );
        for (&frequency_hz, slot) in frequencies_hz.iter().zip(out_db.iter_mut()) {
            *slot = self.response_db(frequency_hz);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    DeviceVolume(u8),
    DeviceMute(bool),
    OutputGain(OutputGain),
    AmplifierMode(AmplifierMode),
    DigitalFilter(DigitalFilter),
    MicGain(i8),
    /// Microphone gain measured in half-decibel units.
    MicGainHalfDb(i8),
    ChannelBalance(i8),
    Peq(EqCurve),
    Canonical {
        capability: CapabilityId,
        value: Value,
    },
}

impl Setting {
    pub fn capability(&self) -> CapabilityId {
        match self {
            Self::DeviceVolume(_) => CapabilityId::AudioDeviceVolume,
            Self::DeviceMute(_) => CapabilityId::AudioDeviceMute,
            Self::OutputGain(_) => CapabilityId::AudioOutputGain,
            Self::AmplifierMode(_) => CapabilityId::AudioAmplifierMode,
            Self::DigitalFilter(_) => CapabilityId::AudioDigitalFilter,
            Self::MicGain(_) | Self::MicGainHalfDb(_) => CapabilityId::AudioMicGain,
            Self::ChannelBalance(_) => CapabilityId::AudioChannelBalance,
            Self::Peq(_) => CapabilityId::AudioPeq,
            Self::Canonical { capability, .. } => *capability,
        }
    }

    pub fn to_value(&self) -> Value {
        use {AmplifierMode::*, DigitalFilter::*, OutputGain::*};
        let choice = match self {
            Self::DeviceVolume(volume) => return Value::Integer(i64::from(*volume)),
            Self::DeviceMute(mute) => return Value::Bool(*mute),
            Self::MicGain(db) | Self::ChannelBalance(db) => {
                return Value::Integer(i64::from(*db));
            }
            Self::MicGainHalfDb(ticks) => return Value::HalfDecibel(*ticks),
            Self::Peq(curve) => return Value::Peq(curve.clone()),
            Self::Canonical { value, .. } => return value.clone(),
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

    pub fn from_value(capability: CapabilityId, value: &Value) -> Result<Self, CapabilityError> {
        use CapabilityId::*;
        let in_range = |unit, number| {
            capability
                .integer_setting_limits(unit)
                .is_some_and(|(min, max)| (min..=max).contains(&number))
        };
        match (capability, value) {
            (AudioDeviceVolume, Value::Integer(percent)) if in_range(Unit::Percent, *percent) => {
                Ok(Self::DeviceVolume(
                    u8::try_from(*percent).map_err(|_| CapabilityError::ConstraintViolation)?,
                ))
            }
            (AudioDeviceMute, Value::Bool(mute)) => Ok(Self::DeviceMute(*mute)),
            (AudioMicGain, Value::Integer(db)) if in_range(Unit::Decibel, *db) => Ok(
                Self::MicGain(i8::try_from(*db).map_err(|_| CapabilityError::ConstraintViolation)?),
            ),
            (AudioMicGain, Value::HalfDecibel(ticks))
                if in_range(Unit::HalfDecibel, i64::from(*ticks)) =>
            {
                Ok(Self::MicGainHalfDb(*ticks))
            }
            (AudioChannelBalance, Value::Integer(balance)) if in_range(Unit::Percent, *balance) => {
                Ok(Self::ChannelBalance(
                    i8::try_from(*balance).map_err(|_| CapabilityError::ConstraintViolation)?,
                ))
            }
            (AudioOutputGain, Value::Choice(gain)) => Ok(Self::OutputGain(match gain.as_str() {
                "low" => OutputGain::Low,
                "medium" => OutputGain::Medium,
                "high" => OutputGain::High,
                _ => return Err(CapabilityError::ConstraintViolation),
            })),
            (AudioAmplifierMode, Value::Choice(mode)) => {
                Ok(Self::AmplifierMode(match mode.as_str() {
                    "class_h" => AmplifierMode::ClassH,
                    "class_ab" => AmplifierMode::ClassAb,
                    _ => return Err(CapabilityError::ConstraintViolation),
                }))
            }
            (AudioDigitalFilter, Value::Choice(filter)) => {
                Ok(Self::DigitalFilter(match filter.as_str() {
                    "fast_ll" => DigitalFilter::FastLl,
                    "fast_pc" => DigitalFilter::FastPc,
                    "slow_ll" => DigitalFilter::SlowLl,
                    "slow_pc" => DigitalFilter::SlowPc,
                    "non_oversampling" => DigitalFilter::NonOversampling,
                    _ => return Err(CapabilityError::ConstraintViolation),
                }))
            }
            (AudioPeq, Value::Peq(curve)) => {
                curve.validate()?;
                Ok(Self::Peq(curve.clone()))
            }
            (cap, value) if cap.is_v4_only() => {
                validate_v4_canonical_value(cap, value)?;
                Ok(Self::Canonical {
                    capability: cap,
                    value: value.clone(),
                })
            }
            _ if !capability.is_device_setting() => Err(CapabilityError::UnsupportedCapability),
            _ => Err(CapabilityError::ConstraintViolation),
        }
    }
}

fn parse_canonical_i64(text: &str) -> Option<i64> {
    if text.is_empty()
        || !text.bytes().all(|byte| byte.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return None;
    }
    text.parse().ok()
}

/// Parses a discrete `Choice` value declared for a numeric v4 physical
/// capability into its canonical numeric value (`Hz`, `ms`, `s`, or profile #).
pub fn parse_physical_choice(capability: CapabilityId, item: &str) -> Option<i64> {
    match capability {
        CapabilityId::MousePollingRate | CapabilityId::KeyboardPollingRate => {
            let digits = item.strip_suffix("hz").unwrap_or(item);
            let hz = parse_canonical_i64(digits)?;
            (125..=8000).contains(&hz).then_some(hz)
        }
        CapabilityId::MouseDebounce => {
            let digits = item.strip_suffix("ms").unwrap_or(item);
            let ms = parse_canonical_i64(digits)?;
            (0..=50).contains(&ms).then_some(ms)
        }
        CapabilityId::MouseBhopDelay => {
            let digits = item.strip_suffix("ms").unwrap_or(item);
            let ms = parse_canonical_i64(digits)?;
            (0..=1000).contains(&ms).then_some(ms)
        }
        CapabilityId::PowerSleepTimeout => {
            let seconds = if let Some(minutes) = item.strip_suffix('m') {
                parse_canonical_i64(minutes)?.checked_mul(60)?
            } else {
                parse_canonical_i64(item.strip_suffix('s').unwrap_or(item))?
            };
            (0..=7200).contains(&seconds).then_some(seconds)
        }
        CapabilityId::DeviceActiveProfile => {
            let digits = item.strip_prefix("profile_").unwrap_or(item);
            let index = parse_canonical_i64(digits)?;
            (1..=16).contains(&index).then_some(index)
        }
        _ => None,
    }
}

fn validate_v4_canonical_value(
    capability: CapabilityId,
    value: &Value,
) -> Result<(), CapabilityError> {
    use CapabilityId::*;
    let ok = match (capability, value) {
        (MouseMotionSync | MouseAngleSnap | MouseRippleControl | KeyboardSocd, Value::Bool(_)) => {
            true
        }
        (MouseLod | MouseSensorMode | LightingEffect | KeyboardSocd, Value::Choice(choice)) => {
            !choice.is_empty()
        }
        (
            MousePollingRate | MouseDebounce | MouseBhopDelay | PowerSleepTimeout
            | DeviceActiveProfile | KeyboardPollingRate,
            Value::Choice(choice),
        ) => parse_physical_choice(capability, choice).is_some(),
        (
            MousePollingRate | MouseDpiActive | MouseDebounce | MouseSensorAngle | MouseBhopDelay
            | PowerSleepTimeout | DeviceActiveProfile | KeyboardActuation | KeyboardDeadZone
            | KeyboardPollingRate,
            Value::Integer(number),
        ) => capability.any_integer_limit_contains(*number),
        (MouseDpiStage, Value::Record(_)) => {
            ValueSpec::Record(DPI_STAGE_FIELDS).validate(value).is_ok()
        }
        (KeyboardRapidTrigger, Value::Record(_)) => ValueSpec::Record(RAPID_TRIGGER_FIELDS)
            .validate(value)
            .is_ok(),
        (MouseRemap | KeyboardRemap, Value::TriggerBinding(binding)) => binding.validate().is_ok(),
        (MacroOnboard, Value::OnboardMacro(macro_ir)) => macro_ir.validate_standalone().is_ok(),
        _ => false,
    };
    ok.then_some(()).ok_or(CapabilityError::ConstraintViolation)
}

/// Compare a write target against its read-after-write observation under the
/// manifest's declared `ReadbackRule`.
pub fn readback_matches(
    rule: ReadbackRule,
    desired: &SettingValue,
    observed: &SettingValue,
) -> bool {
    match rule {
        ReadbackRule::Exact => observed == desired,
        ReadbackRule::Normalized => {
            if observed.key() != desired.key() {
                return false;
            }
            match (
                desired.key().capability(),
                desired.to_value(),
                observed.to_value(),
            ) {
                (
                    Some(CapabilityId::MacroOnboard),
                    Value::OnboardMacro(wanted),
                    Value::OnboardMacro(actual),
                ) => wanted.normalize() == actual.normalize(),
                (
                    Some(CapabilityId::MouseRemap | CapabilityId::KeyboardRemap),
                    Value::TriggerBinding(wanted),
                    Value::TriggerBinding(actual),
                ) => wanted == actual,
                _ => false,
            }
        }
        ReadbackRule::Unavailable => false,
    }
}

impl CapabilityId {
    pub const fn is_device_setting(self) -> bool {
        matches!(
            self,
            Self::AudioDeviceVolume
                | Self::AudioDeviceMute
                | Self::AudioOutputGain
                | Self::AudioAmplifierMode
                | Self::AudioDigitalFilter
                | Self::AudioMicGain
                | Self::AudioChannelBalance
                | Self::AudioPeq
        ) || self.is_v4_only()
    }

    pub(crate) const fn any_integer_limit_contains(self, value: i64) -> bool {
        let unit = match self {
            Self::MousePollingRate | Self::KeyboardPollingRate => Some(Unit::Hertz),
            Self::MouseDpiActive | Self::DeviceActiveProfile => Some(Unit::Count),
            Self::MouseDebounce | Self::MouseBhopDelay => Some(Unit::Millisecond),
            Self::MouseSensorAngle => Some(Unit::Degree),
            Self::PowerSleepTimeout => Some(Unit::Second),
            Self::KeyboardActuation | Self::KeyboardDeadZone => Some(Unit::Micrometer),
            _ => None,
        };
        let Some(unit) = unit else {
            return false;
        };
        match self.integer_setting_limits(unit) {
            Some((min, max)) => value >= min && value <= max,
            None => false,
        }
    }

    pub(crate) const fn integer_setting_limits(self, unit: Unit) -> Option<(i64, i64)> {
        match (self, unit) {
            (Self::AudioDeviceVolume, Unit::Percent) => Some((0, 100)),
            (Self::AudioMicGain, Unit::Decibel) => Some((-12, 12)),
            (Self::AudioMicGain, Unit::HalfDecibel) => Some((-24, 24)),
            (Self::AudioChannelBalance, Unit::Percent) => Some((-50, 50)),
            (Self::MousePollingRate, Unit::Hertz) => Some((125, 8000)),
            (Self::MouseDpiActive, Unit::Count) => Some((1, 8)),
            (Self::MouseDebounce, Unit::Millisecond) => Some((0, 50)),
            (Self::MouseSensorAngle, Unit::Degree) => Some((-30, 30)),
            (Self::MouseBhopDelay, Unit::Millisecond) => Some((0, 1000)),
            (Self::PowerSleepTimeout, Unit::Second) => Some((0, 7200)),
            (Self::DeviceActiveProfile, Unit::Count) => Some((1, 16)),
            (Self::KeyboardActuation, Unit::Micrometer) => Some((100, 4000)),
            (Self::KeyboardDeadZone, Unit::Micrometer) => Some((0, 2000)),
            (Self::KeyboardPollingRate, Unit::Hertz) => Some((125, 8000)),
            _ => None,
        }
    }
}

/// One already identified device connection in a supervised worker. No
/// authorization, settings storage, write retry or rollback lives in the adapter.
pub trait DeviceControl {
    fn binding(&self) -> [u64; 8];
    fn read(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError>;
    /// Polls the current target for a read-only telemetry observation.
    fn read_battery(&mut self) -> Result<crate::BatteryReading, CapabilityError> {
        Err(CapabilityError::UnsupportedCapability)
    }
    /// Read for a read-only batch. Any protocol-level confirmation must stay
    /// within the same connection and deadline, and must not send a write.
    fn read_in_batch(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        self.read(capability)
    }
    /// Read back a successfully sent setting; never replay the write.
    fn read_after_write(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        self.read(capability)
    }
    /// Optional context from the last successful read that must be unchanged
    /// for a write, even if the canonical setting compares equal.
    fn read_context(&self, _capability: CapabilityId) -> Option<u64> {
        None
    }
    /// Checks device-wide compatibility on the verified session.
    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        Ok(())
    }
    /// Version already read on this session, even if the version is not
    /// compatible with writing. This accessor performs no I/O.
    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        None
    }
    /// Checks whether a value can be re-encoded in the current read context
    /// without device I/O; device-wide compatibility is checked separately.
    fn check_write_encoding(&self, _setting: &Setting) -> Result<(), CapabilityError> {
        Ok(())
    }
    /// Checks encoding and hardware compatibility before any settings are sent.
    fn prepare_write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.check_write_encoding(setting)?;
        self.check_write_support()
    }
    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_gain_round_trips_without_changing_the_value_unit() {
        let capability = CapabilityId::AudioMicGain;
        for ticks in -24..=24 {
            let setting = Setting::MicGainHalfDb(ticks);
            let value = setting.to_value();
            assert_eq!(value, Value::HalfDecibel(ticks));
            assert_eq!(Setting::from_value(capability, &value), Ok(setting));
        }
        assert_eq!(Setting::MicGain(-3).to_value(), Value::Integer(-3));
        assert_eq!(
            Setting::from_value(capability, &Value::Integer(-3)),
            Ok(Setting::MicGain(-3))
        );
        for value in [
            Value::HalfDecibel(-25),
            Value::HalfDecibel(25),
            Value::Integer(13),
        ] {
            assert_eq!(
                Setting::from_value(capability, &value),
                Err(CapabilityError::ConstraintViolation)
            );
        }
        assert_eq!(
            Setting::from_value(CapabilityId::AudioChannelBalance, &Value::HalfDecibel(0)),
            Err(CapabilityError::ConstraintViolation)
        );
    }
}
