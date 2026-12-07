use crate::{CONTROL, PLUGIN, USB, ttgk};
use rigpanel_devices::{HidQueryError, HidSession, open_hid};
use rigpanel_plugin_api::{
    AmplifierMode, CapabilityError, CapabilityId, DeviceControl, DigitalFilter, FirmwareVersion,
    Operation, OutputGain, Setting,
};
use std::time::Duration;

struct PureAuralControl {
    session: HidSession,
    active_peq: Option<ttgk::ActivePeq>,
    written_peq: Option<ttgk::ActivePeq>,
    firmware: Option<FirmwareVersion>,
    prepared: Option<PreparedWrite>,
}

struct PreparedWrite {
    setting: Setting,
    reports: Vec<Vec<u8>>,
}

#[derive(PartialEq, Eq)]
struct PeqSnapshot {
    bands: [ttgk::BandReadback; ttgk::BAND_COUNT],
    preamp_db: i8,
}

/// Open the verified collection in the authorized, supervised control worker.
pub fn open_control(
    target: Option<[u64; 8]>,
    timeout: Duration,
) -> Result<impl DeviceControl, CapabilityError> {
    Ok(PureAuralControl {
        session: open_hid(USB, CONTROL, target, timeout).map_err(hid_error)?,
        active_peq: None,
        written_peq: None,
        firmware: None,
        prepared: None,
    })
}

impl DeviceControl for PureAuralControl {
    fn binding(&self) -> [u64; 8] {
        self.session.binding()
    }

    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        match capability {
            CapabilityId::AudioPeq => self.active_peq.map(ttgk::ActivePeq::context),
            _ => None,
        }
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        if self.firmware.is_none() {
            let report = self
                .session
                .query(&ttgk::VERSION_QUERY, ttgk::is_version_reply)
                .map_err(hid_error)?;
            let version = ttgk::decode_version(&report).ok_or(CapabilityError::InvalidResponse)?;
            self.firmware = Some(version);
        }
        self.firmware
            .as_ref()
            .is_some_and(supported_firmware)
            .then_some(())
            .ok_or(CapabilityError::UnsupportedFirmware)
    }

    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        self.firmware.as_ref()
    }

    fn read(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        self.prepared = None;
        PLUGIN
            .manifest
            .required_grant(capability, Operation::Read)?;
        if capability == CapabilityId::AudioPeq {
            self.active_peq = None;
        }

        let (setting, active_peq) = match capability {
            CapabilityId::AudioDeviceVolume => (
                Setting::DeviceVolume(self.read_byte(ttgk::DEVICE_VOLUME)?),
                None,
            ),
            CapabilityId::AudioOutputGain => (
                Setting::OutputGain(
                    decode_output_gain(&self.query(ttgk::OUTPUT_GAIN)?)
                        .ok_or(CapabilityError::InvalidResponse)?,
                ),
                None,
            ),
            CapabilityId::AudioAmplifierMode => (
                Setting::AmplifierMode(decode_amplifier_mode(
                    self.read_byte(ttgk::AMPLIFIER_MODE)?,
                )?),
                None,
            ),
            CapabilityId::AudioDigitalFilter => (
                Setting::DigitalFilter(decode_filter(self.read_byte(ttgk::FILTER)?)?),
                None,
            ),
            CapabilityId::AudioMicGain => (
                Setting::MicGainHalfDb(
                    ttgk::read_mic_gain(&self.query(ttgk::MIC_GAIN)?)
                        .ok_or(CapabilityError::InvalidResponse)?,
                ),
                None,
            ),
            CapabilityId::AudioChannelBalance => {
                let left = self.read_channel_db(0)?;
                let right = self.read_channel_db(1)?;
                (
                    Setting::ChannelBalance(
                        ttgk::read_balance(left, right).ok_or(CapabilityError::InvalidResponse)?,
                    ),
                    None,
                )
            }
            CapabilityId::AudioPeq => {
                let (curve, active) = self.read_peq()?;
                (Setting::Peq(curve), Some(active))
            }
            _ => return Err(CapabilityError::UnsupportedCapability),
        };

        PLUGIN
            .manifest
            .descriptor(capability)?
            .value
            .validate_reading(&setting.to_value())
            .map_err(|_| CapabilityError::InvalidResponse)?;
        if let Some(active) = active_peq {
            if self
                .written_peq
                .is_some_and(|written| !active.verifies_write(written))
            {
                return Err(CapabilityError::InvalidResponse);
            }
            self.written_peq = None;
            self.active_peq = Some(active);
        }
        Ok(setting)
    }

    fn read_in_batch(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        if capability == CapabilityId::AudioPeq {
            return self.read(capability);
        }
        confirm_scalar_read(|| self.read(capability))
    }

    fn read_after_write(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        confirm_write_readback(capability, || self.read(capability))
    }

    fn check_write_encoding(&self, setting: &Setting) -> Result<(), CapabilityError> {
        self.encode_setting(setting).map(drop)
    }

    fn prepare_write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.prepared = None;
        let reports = self.encode_setting(setting)?;
        self.check_write_support()?;

        self.prepared = Some(PreparedWrite {
            setting: setting.clone(),
            reports,
        });
        Ok(())
    }

    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        let prepared = self.prepared.take().ok_or(CapabilityError::UnsafeWrite)?;
        if &prepared.setting != setting {
            return Err(CapabilityError::UnsafeWrite);
        }
        if matches!(setting, Setting::Peq(_)) {
            self.written_peq = Some(self.active_peq.take().ok_or(CapabilityError::UnsafeWrite)?);
        }
        send_reports(
            &mut self.session,
            &prepared.reports,
            |session, report| session.send(report).map_err(hid_error),
            |session| confirm_peq_snapshot(|retry| query_dac_gain(session, retry)).map(drop),
        )
    }
}

impl PureAuralControl {
    fn encode_setting(&self, setting: &Setting) -> Result<Vec<Vec<u8>>, CapabilityError> {
        let capability = setting.capability();
        PLUGIN
            .manifest
            .required_grant(capability, Operation::Write)?;
        PLUGIN
            .manifest
            .descriptor(capability)?
            .value
            .validate(&setting.to_value())?;
        ttgk::encode_write(setting, self.active_peq)
    }

    fn read_byte(&mut self, opcode: u8) -> Result<u8, CapabilityError> {
        let report = self.query(opcode)?;
        ttgk::read_byte(&report, opcode).ok_or(CapabilityError::InvalidResponse)
    }

    fn query(&mut self, opcode: u8) -> Result<Vec<u8>, CapabilityError> {
        self.session
            .query(&ttgk::query(opcode), |report| {
                ttgk::is_reply(report, opcode)
            })
            .map_err(hid_error)
    }

    fn read_channel_db(&mut self, channel: u8) -> Result<i8, CapabilityError> {
        let report = self
            .session
            .query(&ttgk::channel_query(channel), |report| {
                ttgk::is_channel_reply(report, channel)
            })
            .map_err(hid_error)?;
        ttgk::read_channel_db(&report, channel).ok_or(CapabilityError::InvalidResponse)
    }

    fn read_peq(
        &mut self,
    ) -> Result<(rigpanel_plugin_api::EqCurve, ttgk::ActivePeq), CapabilityError> {
        let snapshot =
            confirm_peq_snapshot(|retry_available| self.read_peq_snapshot(retry_available))?;
        ttgk::finish_peq(snapshot.bands, snapshot.preamp_db).ok_or(CapabilityError::InvalidResponse)
    }

    fn read_peq_snapshot(
        &mut self,
        retry_available: &mut bool,
    ) -> Result<PeqSnapshot, CapabilityError> {
        let mut bands = [None; ttgk::BAND_COUNT];
        for (index, band) in (0u8..).zip(bands.iter_mut()) {
            let request = ttgk::band_query(index);
            let report = query_peq(retry_available, || {
                self.session
                    .query(&request, |report| ttgk::is_band_reply(report, index))
            })?;
            *band = Some(ttgk::read_band(&report, index).ok_or(CapabilityError::InvalidResponse)?);
        }
        let preamp_db = query_dac_gain(&mut self.session, retry_available)?;
        Ok(PeqSnapshot {
            bands: bands.map(|band| band.expect("every PEQ band was read")),
            preamp_db,
        })
    }
}

fn send_reports<T>(
    transport: &mut T,
    reports: &[Vec<u8>],
    mut send: impl FnMut(&mut T, &[u8]) -> Result<(), CapabilityError>,
    mut wait_after_flash: impl FnMut(&mut T) -> Result<(), CapabilityError>,
) -> Result<(), CapabilityError> {
    for (index, report) in reports.iter().enumerate() {
        send(transport, report)?;
        if index + 1 < reports.len() {
            // The vendor's send queue spaces reports within one operation.
            std::thread::sleep(Duration::from_millis(20));
        }
        if report.starts_with(&ttgk::EQ_FLASH_REPORT) {
            // The Flash request can still occupy the device after HID send completes.
            wait_after_flash(transport)?;
        }
    }
    Ok(())
}

fn query_dac_gain(
    session: &mut HidSession,
    retry_available: &mut bool,
) -> Result<i8, CapabilityError> {
    let request = ttgk::query(ttgk::DAC_GAIN);
    let report = query_peq(retry_available, || {
        session.query(&request, |report| ttgk::is_reply(report, ttgk::DAC_GAIN))
    })?;
    ttgk::read_db(&report, ttgk::DAC_GAIN).ok_or(CapabilityError::InvalidResponse)
}

fn query_peq<T>(
    retry_available: &mut bool,
    mut query: impl FnMut() -> Result<T, HidQueryError>,
) -> Result<T, CapabilityError> {
    match query() {
        Err(HidQueryError::Timeout) if *retry_available => {
            *retry_available = false;
            query()
        }
        result => result,
    }
    .map_err(hid_error)
}

fn confirm_peq_snapshot<T: Eq>(
    mut read: impl FnMut(&mut bool) -> Result<T, CapabilityError>,
) -> Result<T, CapabilityError> {
    let mut retry_available = true;
    let snapshot = read(&mut retry_available)?;
    // The device echoes the opcode and band index but no transaction ID.
    // A late response to a reissued query needs a second complete snapshot.
    if !retry_available && read(&mut retry_available)? != snapshot {
        return Err(CapabilityError::ReadbackMismatch);
    }
    Ok(snapshot)
}

fn confirm_scalar_read(
    mut read: impl FnMut() -> Result<Setting, CapabilityError>,
) -> Result<Setting, CapabilityError> {
    match read() {
        Err(CapabilityError::TimedOut) => {
            let snapshot = read()?;
            // TTGK has no transaction ID. Confirm the whole value (both
            // channels for balance) without reissuing any failed query.
            if read()? != snapshot {
                return Err(CapabilityError::ReadbackMismatch);
            }
            Ok(snapshot)
        }
        result => result,
    }
}

fn confirm_write_readback(
    capability: CapabilityId,
    mut read: impl FnMut() -> Result<Setting, CapabilityError>,
) -> Result<Setting, CapabilityError> {
    // These changes can drop the first query even when the write took effect.
    if matches!(
        capability,
        CapabilityId::AudioAmplifierMode | CapabilityId::AudioMicGain
    ) {
        return confirm_scalar_read(read);
    }
    read()
}

pub fn supported_firmware(version: &FirmwareVersion) -> bool {
    version.as_str() == "0.5"
}

pub(super) fn decode_output_gain(report: &[u8]) -> Option<OutputGain> {
    match ttgk::read_byte(report, ttgk::OUTPUT_GAIN)? {
        0 => Some(OutputGain::Low),
        1 => Some(OutputGain::Medium),
        2 => Some(OutputGain::High),
        _ => None,
    }
}

fn decode_amplifier_mode(value: u8) -> Result<AmplifierMode, CapabilityError> {
    match value {
        0 => Ok(AmplifierMode::ClassH),
        1 => Ok(AmplifierMode::ClassAb),
        _ => Err(CapabilityError::InvalidResponse),
    }
}

fn decode_filter(value: u8) -> Result<DigitalFilter, CapabilityError> {
    match value {
        1 => Ok(DigitalFilter::FastLl),
        2 => Ok(DigitalFilter::FastPc),
        3 => Ok(DigitalFilter::SlowLl),
        4 => Ok(DigitalFilter::SlowPc),
        5 => Ok(DigitalFilter::NonOversampling),
        _ => Err(CapabilityError::InvalidResponse),
    }
}

fn hid_error(error: HidQueryError) -> CapabilityError {
    match error {
        HidQueryError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
        HidQueryError::NoMatchingCollection | HidQueryError::Disconnected => {
            CapabilityError::TargetInvalid
        }
        HidQueryError::AmbiguousCollection => CapabilityError::TargetAmbiguous,
        HidQueryError::Timeout => CapabilityError::TimedOut,
        HidQueryError::InvalidReport => CapabilityError::InvalidResponse,
        HidQueryError::Windows { .. } => CapabilityError::WorkerIo,
    }
}

#[cfg(test)]
#[path = "candidate_parity_tests.rs"]
mod candidate_parity_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peq_waits_for_the_device_to_answer_before_sending_dac_gain_after_flash() {
        let reports = [
            vec![0x4b, 1, 1, 0],
            vec![0x4b, 1, 3, 2, 0, 0xfd],
            vec![0x4b, 1, 4],
        ];
        let mut events = Vec::new();
        send_reports(
            &mut events,
            &reports,
            |events, report| {
                events.push(report[2]);
                Ok(())
            },
            |events| {
                events.push(0x80);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(events, [1, 0x80, 3, 4]);

        events.clear();
        assert_eq!(
            send_reports(
                &mut events,
                &reports,
                |events, report| {
                    events.push(report[2]);
                    Ok(())
                },
                |_| Err(CapabilityError::TimedOut),
            ),
            Err(CapabilityError::TimedOut)
        );
        assert_eq!(events, [1]);
    }

    #[test]
    fn microphone_post_write_timeout_can_be_confirmed_by_two_matching_reads() {
        let expected = Setting::MicGainHalfDb(-3);
        let mut reads = [
            Err(CapabilityError::TimedOut),
            Ok(expected.clone()),
            Ok(expected.clone()),
        ]
        .into_iter();
        assert_eq!(
            confirm_write_readback(CapabilityId::AudioMicGain, || {
                reads.next().expect("only the prescribed reads")
            }),
            Ok(expected)
        );
        assert_eq!(reads.next(), None);
    }

    #[test]
    fn scalar_batch_read_accepts_a_timed_out_mic_only_after_two_matching_reads() {
        let value = Setting::MicGainHalfDb(0);
        let mut reads = [
            Err(CapabilityError::TimedOut),
            Ok(value.clone()),
            Ok(value.clone()),
        ]
        .into_iter();
        assert_eq!(
            confirm_scalar_read(|| reads.next().expect("at most three reads")),
            Ok(value)
        );
        assert_eq!(reads.next(), None);
    }

    #[test]
    fn scalar_batch_read_rejects_an_unconfirmed_or_disconnected_device() {
        for (reads, expected) in [
            (
                vec![
                    Err(CapabilityError::TimedOut),
                    Ok(Setting::ChannelBalance(-1)),
                    Ok(Setting::ChannelBalance(1)),
                ],
                CapabilityError::ReadbackMismatch,
            ),
            (
                vec![
                    Err(CapabilityError::TimedOut),
                    Err(CapabilityError::TimedOut),
                ],
                CapabilityError::TimedOut,
            ),
            (
                vec![
                    Err(CapabilityError::TimedOut),
                    Ok(Setting::ChannelBalance(0)),
                    Err(CapabilityError::TimedOut),
                ],
                CapabilityError::TimedOut,
            ),
            (
                vec![Err(CapabilityError::TargetInvalid)],
                CapabilityError::TargetInvalid,
            ),
        ] {
            let mut reads = reads.into_iter();
            assert_eq!(
                confirm_scalar_read(|| reads.next().expect("only the prescribed reads")),
                Err(expected)
            );
            assert_eq!(reads.next(), None);
        }
    }

    #[test]
    fn one_peq_timeout_budget_covers_every_query_and_only_timeouts() {
        let mut retry_available = true;
        let mut attempts = 0;
        let observed = query_peq(&mut retry_available, || {
            attempts += 1;
            if attempts == 1 {
                Err(HidQueryError::Timeout)
            } else {
                Ok(42)
            }
        });
        assert_eq!(observed, Ok(42));
        assert!(!retry_available);
        assert_eq!(
            query_peq(&mut retry_available, || {
                attempts += 1;
                Err::<u8, _>(HidQueryError::Timeout)
            }),
            Err(CapabilityError::TimedOut)
        );
        assert_eq!(attempts, 3);

        retry_available = true;
        assert_eq!(
            query_peq(&mut retry_available, || {
                attempts += 1;
                Err::<u8, _>(HidQueryError::InvalidReport)
            }),
            Err(CapabilityError::InvalidResponse)
        );
        assert_eq!(attempts, 4);
        assert!(retry_available);
    }

    #[test]
    fn a_peq_snapshot_after_a_timeout_must_be_confirmed_without_another_retry() {
        for (confirmed, expected) in [(10, Ok(10)), (20, Err(CapabilityError::ReadbackMismatch))] {
            let mut reads = 0;
            assert_eq!(
                confirm_peq_snapshot(|retry_available| {
                    reads += 1;
                    if reads == 1 {
                        assert!(*retry_available);
                        *retry_available = false;
                        Ok(10)
                    } else {
                        assert!(!*retry_available);
                        Ok(confirmed)
                    }
                }),
                expected
            );
            assert_eq!(reads, 2);
        }

        let mut reads = 0;
        assert_eq!(
            confirm_peq_snapshot(|retry_available| {
                reads += 1;
                assert!(*retry_available);
                Ok(10)
            }),
            Ok(10)
        );
        assert_eq!(reads, 1);
    }
}
