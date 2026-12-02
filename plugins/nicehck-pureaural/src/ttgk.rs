use rigpanel_plugin_api::{
    AmplifierMode, CapabilityError, DigitalFilter, EqBand, EqCurve, FirmwareVersion, OutputGain,
    Setting,
};

pub(super) const REPORT_ID: u8 = 0x4b;
pub(super) const INPUT_REPORT_BYTES: u16 = 64;
const READ: u8 = 0x80;
const WRITE: u8 = 0x01;
pub(super) const EQ_FLASH_REPORT: [u8; 3] = [REPORT_ID, WRITE, 0x01];
pub(super) const MIC_GAIN: u8 = 0x02;
pub(super) const DAC_GAIN: u8 = 0x03;
const DAC_DONE: u8 = 0x04;
pub(super) const EQ: u8 = 0x09;
const EQ_DONE: u8 = 0x0a;
pub(super) const FILTER: u8 = 0x11;
pub(super) const CHANNEL_BALANCE: u8 = 0x16;
pub(super) const OUTPUT_GAIN: u8 = 0x19;
pub(super) const AMPLIFIER_MODE: u8 = 0x1d;
pub(super) const DEVICE_VOLUME: u8 = 0x85;
pub(super) const BAND_COUNT: usize = 10;
const PEAK: u8 = 2;
pub(super) const SAMPLE_RATE_HZ: u32 = 96_000;

// Numbered HID output report, followed by the read marker and version opcode.
pub(super) const VERSION_QUERY: [u8; 3] = query(0x0c);

pub(super) const fn query(opcode: u8) -> [u8; 3] {
    [REPORT_ID, READ, opcode]
}

pub(super) fn channel_query(channel: u8) -> [u8; 5] {
    [REPORT_ID, READ, CHANNEL_BALANCE, 4, channel]
}

pub(super) fn band_query(index: u8) -> [u8; 6] {
    [REPORT_ID, READ, EQ, 0, 0, index]
}

pub(super) fn is_reply(report: &[u8], opcode: u8) -> bool {
    report.starts_with(&query(opcode))
}

pub(super) fn is_channel_reply(report: &[u8], channel: u8) -> bool {
    is_reply(report, CHANNEL_BALANCE) && report.get(4) == Some(&channel)
}

pub(super) fn is_band_reply(report: &[u8], index: u8) -> bool {
    is_reply(report, EQ) && report.get(5) == Some(&index)
}

pub(super) fn read_byte(report: &[u8], opcode: u8) -> Option<u8> {
    let report = checked_reply(report, opcode)?;
    let length = match opcode {
        DEVICE_VOLUME => 2,
        OUTPUT_GAIN | AMPLIFIER_MODE | FILTER => 0,
        _ => return None,
    };
    (report[3] == length).then_some(report[4])
}

pub(super) fn read_db(report: &[u8], opcode: u8) -> Option<i8> {
    let report = checked_reply(report, opcode)?;
    if opcode != DAC_GAIN || report[3] != 2 {
        return None;
    }
    whole_db([report[4], report[5]]).filter(|gain| (-12..=8).contains(gain))
}

pub(super) fn read_mic_gain(report: &[u8]) -> Option<i8> {
    let report = checked_reply(report, MIC_GAIN)?;
    let gain = i16::from_le_bytes([report[4], report[5]]);
    if report[3] != 2 || gain % 128 != 0 {
        return None;
    }
    i8::try_from(gain / 128).ok()
}

pub(super) fn read_channel_db(report: &[u8], channel: u8) -> Option<i8> {
    if !matches!(channel, 0 | 1) || !is_channel_reply(report, channel) {
        return None;
    }
    let report = checked_reply(report, CHANNEL_BALANCE)?;
    if report[3] != 4 {
        return None;
    }
    whole_db([report[5], report[6]])
}

pub(super) fn read_balance(left_db: i8, right_db: i8) -> Option<i8> {
    match (left_db, right_db) {
        (-50..=0, 0) => Some(-left_db),
        (0, -50..=0) => Some(right_db),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BandReadback {
    pub(super) band: EqBand,
    pub(super) preset_index: u8,
    pub(super) preamp_db: i8,
    // Settle a retried read by comparing the returned filter words as well as
    // the rounded settings exposed to callers.
    filter_words: [u8; 27],
    reproducible: bool,
}

#[derive(Clone, Copy)]
pub(super) struct ActivePeq {
    preset_index: u8,
    reproducible: bool,
}

impl ActivePeq {
    pub(super) fn context(self) -> u64 {
        u64::from(self.preset_index)
    }

    pub(super) fn verifies_write(self, written: Self) -> bool {
        self.reproducible && self.preset_index == written.preset_index
    }
}

pub(super) fn read_band(report: &[u8], index: u8) -> Option<BandReadback> {
    if usize::from(index) >= BAND_COUNT || !is_band_reply(report, index) {
        return None;
    }
    let report = checked_reply(report, EQ)?;
    if report[3] != 0 {
        return None;
    }
    let band = EqBand {
        frequency_hz: u16::from_le_bytes([report[28], report[29]]),
        gain_cdb: q8_to_centi([report[32], report[33]]),
        q_centi: u16::try_from(q8_to_centi([report[30], report[31]])).ok()?,
    };
    let preset_index = report[36];
    let preamp_db = i8::from_le_bytes([report[35]]);
    let filter_words = *report[8..35].first_chunk::<27>()?;
    let reproducible = encode_band(&band, index, preset_index, preamp_db)
        .is_ok_and(|encoded| encoded[8..35] == filter_words);
    Some(BandReadback {
        band,
        preset_index,
        preamp_db,
        filter_words,
        reproducible,
    })
}

pub(super) fn finish_peq(
    bands: [BandReadback; BAND_COUNT],
    preamp_db: i8,
) -> Option<(EqCurve, ActivePeq)> {
    let preset_index = bands[0].preset_index;
    if bands
        .iter()
        .any(|band| band.preset_index != preset_index || band.preamp_db != preamp_db)
    {
        return None;
    }
    Some((
        EqCurve {
            bands: bands.map(|band| band.band),
            preamp_db,
        },
        ActivePeq {
            preset_index,
            reproducible: bands.iter().all(|band| band.reproducible),
        },
    ))
}

fn checked_reply(report: &[u8], opcode: u8) -> Option<&[u8; INPUT_REPORT_BYTES as usize]> {
    let report: &[u8; INPUT_REPORT_BYTES as usize] = report.try_into().ok()?;
    is_reply(report, opcode).then_some(report)
}

fn whole_db(bytes: [u8; 2]) -> Option<i8> {
    let value = i16::from_le_bytes(bytes);
    if value % 256 != 0 {
        return None;
    }
    i8::try_from(value / 256).ok()
}

fn q8_to_centi(bytes: [u8; 2]) -> i16 {
    let raw = i32::from(i16::from_le_bytes(bytes));
    ((raw * 100 + raw.signum() * 128) / 256) as i16
}

pub(super) fn encode_write(
    setting: &Setting,
    active_peq: Option<ActivePeq>,
) -> Result<Vec<Vec<u8>>, CapabilityError> {
    let reports = match setting {
        Setting::DeviceVolume(value @ 0..=100) => vec![encode_byte(DEVICE_VOLUME, *value)],
        Setting::OutputGain(gain) => vec![encode_byte(
            OUTPUT_GAIN,
            match gain {
                OutputGain::Low => 0,
                OutputGain::Medium => 1,
                OutputGain::High => 2,
            },
        )],
        Setting::AmplifierMode(mode) => vec![encode_byte(
            AMPLIFIER_MODE,
            match mode {
                AmplifierMode::ClassH => 0,
                AmplifierMode::ClassAb => 1,
            },
        )],
        Setting::DigitalFilter(filter) => vec![encode_byte(
            FILTER,
            match filter {
                DigitalFilter::FastLl => 1,
                DigitalFilter::FastPc => 2,
                DigitalFilter::SlowLl => 3,
                DigitalFilter::SlowPc => 4,
                DigitalFilter::NonOversampling => 5,
            },
        )],
        Setting::MicGainHalfDb(gain @ -24..=24) if gain % 3 == 0 => vec![
            encode_gain(MIC_GAIN, i16::from(*gain) * 128),
            vec![REPORT_ID, WRITE, DAC_DONE],
        ],
        Setting::ChannelBalance(balance @ -50..=50) => {
            let left = -(*balance).max(0);
            let right = (*balance).min(0);
            vec![encode_channel(0, left), encode_channel(1, right)]
        }
        Setting::Peq(curve) => {
            let active = active_peq
                .filter(|state| state.reproducible)
                .ok_or(CapabilityError::UnsafeWrite)?;
            encode_peq(curve, active.preset_index)?
        }
        _ => return Err(CapabilityError::ConstraintViolation),
    };
    Ok(reports)
}

fn encode_byte(opcode: u8, value: u8) -> Vec<u8> {
    vec![REPORT_ID, WRITE, opcode, 1, value]
}

fn encode_gain(opcode: u8, value_q8: i16) -> Vec<u8> {
    let bytes = value_q8.to_le_bytes();
    vec![REPORT_ID, WRITE, opcode, 2, bytes[0], bytes[1]]
}

fn encode_channel(channel: u8, value: i8) -> Vec<u8> {
    let bytes = (i16::from(value) * 256).to_le_bytes();
    vec![
        REPORT_ID,
        WRITE,
        CHANNEL_BALANCE,
        4,
        channel,
        bytes[0],
        bytes[1],
    ]
}

fn encode_peq(curve: &EqCurve, preset_index: u8) -> Result<Vec<Vec<u8>>, CapabilityError> {
    if !(-12..=8).contains(&curve.preamp_db) {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut reports = Vec::with_capacity(BAND_COUNT + 4);
    for (index, band) in (0u8..).zip(&curve.bands) {
        reports.push(encode_band(band, index, preset_index, curve.preamp_db)?.into());
    }
    reports.extend([
        vec![REPORT_ID, WRITE, EQ_DONE, 4, 0, 0, 255, 255],
        EQ_FLASH_REPORT.to_vec(),
        encode_gain(DAC_GAIN, i16::from(curve.preamp_db) * 256),
        vec![REPORT_ID, WRITE, DAC_DONE],
    ]);
    Ok(reports)
}

fn encode_band(
    band: &EqBand,
    index: u8,
    preset_index: u8,
    preamp_db: i8,
) -> Result<[u8; 37], CapabilityError> {
    let coefficients = band.peaking_biquad_q2_30(SAMPLE_RATE_HZ)?;
    let mut report = [0; 37];
    report[..6].copy_from_slice(&[REPORT_ID, WRITE, EQ, 33, 0, index]);
    for (coefficient, bytes) in coefficients
        .into_iter()
        .zip(report[8..28].as_chunks_mut::<4>().0)
    {
        *bytes = coefficient.to_le_bytes();
    }
    report[28..30].copy_from_slice(&band.frequency_hz.to_le_bytes());
    report[30..32].copy_from_slice(&centi_to_q8(i32::from(band.q_centi)).to_le_bytes());
    report[32..34].copy_from_slice(&centi_to_q8(i32::from(band.gain_cdb)).to_le_bytes());
    report[34] = PEAK;
    report[35] = preamp_db.to_le_bytes()[0];
    report[36] = preset_index;
    Ok(report)
}

fn centi_to_q8(value: i32) -> i16 {
    ((value * 256 + 50).div_euclid(100)) as i16
}

pub(super) fn is_version_reply(report: &[u8]) -> bool {
    report.starts_with(&VERSION_QUERY)
}

pub(super) fn decode_version(report: &[u8]) -> Option<FirmwareVersion> {
    if report.len() != usize::from(INPUT_REPORT_BYTES) {
        return None;
    }
    let (&declared_len, body) = report.strip_prefix(&VERSION_QUERY)?.split_first()?;
    // A zero length on the verified sample selects NUL-terminated text.
    let text = if declared_len == 0 {
        &body[..body.iter().position(|&byte| byte == 0)?]
    } else {
        body.get(..usize::from(declared_len))?
            .split(|&byte| byte == 0)
            .next()?
    };
    FirmwareVersion::parse(std::str::from_utf8(text).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_numbered_hid_version_reply_preserves_all_version_segments() {
        let mut report = [0; 64];
        report[..9].copy_from_slice(&[0x4b, 0x80, 0x0c, 5, b'0', b'.', b'1', b'0', 0]);
        assert_eq!(decode_version(&report).unwrap().as_str(), "0.10");
    }

    #[test]
    fn zero_declared_length_uses_the_nul_terminated_version() {
        let mut report = [0; 64];
        report[..9].copy_from_slice(&[0x4b, 0x80, 0x0c, 0, b'0', b'.', b'1', b'0', 0]);
        assert_eq!(decode_version(&report).unwrap().as_str(), "0.10");
    }

    #[test]
    fn a_truncated_windows_report_is_rejected_even_if_its_version_field_fits() {
        assert_eq!(
            decode_version(&[0x4b, 0x80, 0x0c, 3, b'0', b'.', b'5']),
            None
        );
    }

    #[test]
    fn unrelated_reports_do_not_end_a_version_wait() {
        assert!(is_version_reply(&[0x4b, 0x80, 0x0c]));
        for other in [[0x01, 0x80, 0x0c], [0x4b, 0x01, 0x0c], [0x4b, 0x80, 0x03]] {
            assert!(!is_version_reply(&other));
        }
    }

    #[test]
    fn an_empty_malformed_or_out_of_bounds_version_is_unknown() {
        let mut report = [0; 64];
        report[..8].copy_from_slice(&[0x4b, 0x80, 0x0c, 0, 0, b'.', b'5', 0]);
        assert_eq!(decode_version(&report), None);
        report[3] = 61;
        assert_eq!(decode_version(&report), None);
        report[3] = 3;
        report[5] = b'X';
        assert_eq!(decode_version(&report), None);
    }

    fn reply(opcode: u8, data: &[u8]) -> [u8; 64] {
        let mut report = [0; 64];
        report[..3].copy_from_slice(&[0x4b, 0x80, opcode]);
        report[3] = u8::try_from(data.len()).unwrap();
        report[4..4 + data.len()].copy_from_slice(data);
        report
    }

    fn band_reply(index: u8, preset_index: u8, offset: i8) -> [u8; 64] {
        let mut data = [0; 33];
        data[1] = index;
        data[24..26].copy_from_slice(&(100_u16 * (u16::from(index) + 1)).to_le_bytes());
        data[26..28].copy_from_slice(&333_i16.to_le_bytes());
        data[28..30].copy_from_slice(&(-385_i16).to_le_bytes());
        data[30] = 2;
        data[31] = offset.to_le_bytes()[0];
        data[32] = preset_index;
        let mut report = reply(0x09, &data);
        report[3] = 0;
        report
    }

    #[test]
    fn microphone_readback_preserves_the_measured_fractional_gain() {
        let report = reply(MIC_GAIN, &[0x80, 0xfe]);
        let half_db = read_mic_gain(&report).unwrap();
        assert_eq!(half_db, -3);
        let reports = encode_write(&Setting::MicGainHalfDb(half_db), None).unwrap();
        assert_eq!(reports[0], [0x4b, 1, MIC_GAIN, 2, 0x80, 0xfe]);
        assert_eq!(reports[1], [0x4b, 1, DAC_DONE]);
    }

    #[test]
    fn every_half_db_tick_is_readable_but_only_recoverable_mic_steps_can_be_written() {
        for ticks in -24_i8..=24 {
            let [lo, hi] = (i16::from(ticks) * 128).to_le_bytes();
            let gain = read_mic_gain(&reply(0x02, &[lo, hi])).unwrap();
            assert_eq!(gain, ticks);
            let output = encode_write(&Setting::MicGainHalfDb(gain), None);
            if ticks % 3 == 0 {
                assert_eq!(
                    output.unwrap(),
                    [vec![0x4b, 1, 2, 2, lo, hi], vec![0x4b, 1, 4]]
                );
            } else {
                assert_eq!(output, Err(CapabilityError::ConstraintViolation));
            }
        }
    }

    #[test]
    fn scalar_readback_accepts_zero_and_rejects_wrong_or_fractional_values() {
        assert_eq!(read_byte(&reply(0x85, &[0, 0]), 0x85), Some(0));
        assert_eq!(read_byte(&reply(0x85, &[0]), 0x85), None);
        assert_eq!(read_byte(&reply(0x85, &[0, 0])[..30], 0x85), None);

        let mut gain = reply(0x19, &[2]);
        gain[3] = 0;
        assert_eq!(read_byte(&gain, 0x19), Some(2));
        assert_eq!(read_byte(&gain, 0x85), None);

        assert_eq!(read_mic_gain(&reply(0x02, &[0, 0xfa])), Some(-12));
        assert_eq!(read_mic_gain(&reply(0x02, &[1, 0xfa])), None);
        assert_eq!(read_db(&reply(0x03, &[0, 0]), 0x03), Some(0));
        assert_eq!(read_db(&reply(0x03, &[]), 0x03), None);
        assert_eq!(read_db(&reply(0x03, &[0x80, 0xfe]), 0x03), None);
        assert_eq!(read_db(&reply(0x03, &[0, 9]), 0x03), None);
    }

    #[test]
    fn balance_readback_requires_both_matching_channels_and_reversible_attenuation() {
        let left = reply(0x16, &[0, 0, 0xfa, 0]);
        let right = reply(0x16, &[1, 0, 0, 0]);
        assert_eq!(read_channel_db(&left, 0), Some(-6));
        assert_eq!(read_channel_db(&left, 1), None);
        assert_eq!(read_channel_db(&right, 1), Some(0));
        assert_eq!(read_balance(-6, 0), Some(6));
        assert_eq!(read_balance(0, -6), Some(-6));
        assert_eq!(read_balance(0, 0), Some(0));
        assert_eq!(read_balance(-4, -6), None);
        assert_eq!(read_balance(1, 0), None);
        assert_eq!(read_balance(-51, 0), None);
    }

    #[test]
    fn peq_readback_requires_the_requested_index_and_one_consistent_preset() {
        let first = read_band(&band_reply(0, 4, 0), 0).unwrap();
        assert_eq!(first.band.frequency_hz, 100);
        assert_eq!(first.band.gain_cdb, -150);
        assert_eq!(first.band.q_centi, 130);
        assert_eq!(first.preset_index, 4);
        assert_eq!(first.preamp_db, 0);
        assert_eq!(read_band(&band_reply(0, 4, 0), 1), None);
        assert_eq!(read_band(&band_reply(10, 4, 0), 10), None);

        let bands = std::array::from_fn(|i| {
            let i = u8::try_from(i).unwrap();
            read_band(&band_reply(i, 4, 0), i).unwrap()
        });
        let (curve, active) = finish_peq(bands, 0).unwrap();
        assert_eq!(active.preset_index, 4);
        assert!(!active.reproducible);
        assert_eq!(curve.preamp_db, 0);
        assert_eq!(curve.bands[9].frequency_hz, 1000);
        assert!(finish_peq(bands, 1).is_none());

        let mut mixed = bands;
        mixed[9].preset_index = 5;
        assert!(finish_peq(mixed, 0).is_none());
    }

    #[test]
    fn scalar_reports_use_the_declared_values_and_keep_both_balance_channels() {
        let output = encode_write(&Setting::OutputGain(OutputGain::High), None).unwrap();
        assert_eq!(&output[0][..5], &[0x4b, 1, 0x19, 1, 2]);
        assert_eq!(output.len(), 1);

        let mic = encode_write(&Setting::MicGainHalfDb(-12), None).unwrap();
        assert_eq!(&mic[0][..6], &[0x4b, 1, 2, 2, 0, 0xfa]);
        assert_eq!(&mic[1][..3], &[0x4b, 1, 4]);
        assert_eq!(mic.len(), 2);

        for balance in [-38, 0, 19] {
            let reports = encode_write(&Setting::ChannelBalance(balance), None).unwrap();
            assert_eq!(reports.len(), 2);
            assert_eq!(&reports[0][..5], &[0x4b, 1, 0x16, 4, 0]);
            assert_eq!(&reports[1][..5], &[0x4b, 1, 0x16, 4, 1]);
            let left = whole_db([reports[0][5], reports[0][6]]).unwrap();
            let right = whole_db([reports[1][5], reports[1][6]]).unwrap();
            assert_eq!(read_balance(left, right), Some(balance));
        }
        assert!(encode_write(&Setting::DeviceVolume(101), None).is_err());
        assert!(encode_write(&Setting::MicGainHalfDb(-27), None).is_err());
        assert!(encode_write(&Setting::MicGainHalfDb(-2), None).is_err());
        assert!(encode_write(&Setting::ChannelBalance(51), None).is_err());
        assert!(encode_write(&Setting::ChannelBalance(i8::MIN), None).is_err());
    }

    fn curve_for_test() -> EqCurve {
        EqCurve {
            bands: std::array::from_fn(|index| EqBand {
                frequency_hz: 787 + u16::try_from(index).unwrap() * 400,
                gain_cdb: -237,
                q_centi: 133,
            }),
            preamp_db: -2,
        }
    }

    #[test]
    fn peq_encoding_is_preflighted_and_keeps_the_active_device_index() {
        let setting = Setting::Peq(curve_for_test());
        assert_eq!(
            encode_write(&setting, None).unwrap_err(),
            CapabilityError::UnsafeWrite
        );
        let active = ActivePeq {
            preset_index: 8,
            reproducible: true,
        };
        let mut unsuitable = active;
        unsuitable.reproducible = false;
        assert!(encode_write(&setting, Some(unsuitable)).is_err());

        let reports = encode_write(&setting, Some(active)).unwrap();
        assert_eq!(reports.len(), BAND_COUNT + 4);
        for (index, report) in (0u8..).zip(&reports[..BAND_COUNT]) {
            assert_eq!(&report[..6], &[0x4b, 1, 9, 33, 0, index]);
            let mut synthetic_readback = [0; 64];
            synthetic_readback[..report.len()].copy_from_slice(report);
            synthetic_readback[1] = 0x80;
            synthetic_readback[3] = 0;
            let band = read_band(&synthetic_readback, index).unwrap();
            assert_eq!(band.band, curve_for_test().bands[usize::from(index)]);
            assert_eq!(band.preamp_db, -2);
            assert_eq!(band.preset_index, 8);
        }
        assert_eq!(
            &reports[BAND_COUNT][..8],
            &[0x4b, 1, 0x0a, 4, 0, 0, 255, 255]
        );
        assert_eq!(&reports[BAND_COUNT + 1][..3], &[0x4b, 1, 1]);
        assert_eq!(&reports[BAND_COUNT + 2][..6], &[0x4b, 1, 3, 2, 0, 0xfe]);
        assert_eq!(&reports[BAND_COUNT + 3][..3], &[0x4b, 1, 4]);
    }

    #[test]
    fn peq_coefficients_are_signed_q30_and_never_silently_wrap() {
        let flat = EqBand {
            frequency_hz: 1000,
            gain_cdb: 0,
            q_centi: 100,
        };
        let report = encode_band(&flat, 0, 1, 0).unwrap();
        assert_eq!(&report[8..12], &(1_i32 << 30).to_le_bytes());
        let feedback_a1 = i32::from_le_bytes(report[20..24].try_into().unwrap());
        let feedforward_b1 = i32::from_le_bytes(report[12..16].try_into().unwrap());
        assert_eq!(feedforward_b1, -feedback_a1);

        let known = curve_for_test().bands[0];
        let report = encode_band(&known, 0, 8, 0).unwrap();
        let coefficients: Vec<_> = report[8..28]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(i32::from_le_bytes)
            .collect();
        assert_eq!(
            coefficients,
            [
                1_068_176_884,
                -2_098_089_311,
                1_032_698_811,
                2_098_089_311,
                -1_027_133_871
            ]
        );

        let mut curve = curve_for_test();
        curve.bands[9] = EqBand {
            frequency_hz: 6335,
            gain_cdb: 1200,
            q_centi: 20,
        };
        assert!(encode_band(&curve.bands[9], 9, 1, curve.preamp_db).is_ok());
        curve.bands[9].frequency_hz += 1;
        assert_eq!(
            encode_write(
                &Setting::Peq(curve),
                Some(ActivePeq {
                    preset_index: 1,
                    reproducible: true,
                }),
            ),
            Err(CapabilityError::UnsafeWrite)
        );
    }

    #[test]
    fn a_peq_snapshot_is_reproducible_only_if_it_keeps_every_q8_and_q30_word() {
        let curve = curve_for_test();
        let band = curve.bands[0];
        let encoded = encode_band(&band, 0, 9, curve.preamp_db).unwrap();
        let mut synthetic = [0; 64];
        synthetic[..encoded.len()].copy_from_slice(&encoded);
        synthetic[1] = READ;
        assert!(read_band(&synthetic, 0).is_none());
        synthetic[3] = 0;
        assert!(read_band(&synthetic, 0).unwrap().reproducible);

        synthetic[8] ^= 1;
        let changed_coefficient = read_band(&synthetic, 0).unwrap();
        assert_eq!(changed_coefficient.band, band);
        assert!(!changed_coefficient.reproducible);

        // This raw 8-bit-fraction gain rounds to -1.50 dB, which would
        // encode to -384, not back to the report's value of -385.
        let off_grid = read_band(&band_reply(0, 9, 0), 0).unwrap();
        assert_eq!(off_grid.band.gain_cdb, -150);
        assert!(!off_grid.reproducible);
    }
}
