//! Trusted report checks for third-party code targeting the verified TTGK HID
//! collection. Keep the command grammar in this model's adapter.
use crate::{CONTROL, USB, control::decode_output_gain, ttgk};
use rigpanel_devices::HidCollection;
use rigpanel_plugin_api::{CapabilityId, ExternalHidPolicy, Setting, UsbId, Value};

use crate::control::supported_firmware;

pub const POLICY: ExternalHidPolicy = ExternalHidPolicy {
    matches_collection: supports_collection,
    read_request,
    matches_report,
    decode_read,
    supports_write,
    supported_firmware,
    permits_write,
};

pub fn supports_collection(usb: UsbId, collection: HidCollection) -> bool {
    usb == USB && collection == CONTROL
}

pub fn read_request(capability: CapabilityId) -> Option<Vec<u8>> {
    Some(
        match capability {
            CapabilityId::DeviceFirmwareVersion => ttgk::VERSION_QUERY,
            CapabilityId::AudioDeviceVolume => ttgk::query(ttgk::DEVICE_VOLUME),
            CapabilityId::AudioOutputGain => ttgk::query(ttgk::OUTPUT_GAIN),
            _ => return None,
        }
        .to_vec(),
    )
}

fn supports_write(capability: CapabilityId) -> bool {
    matches!(
        capability,
        CapabilityId::AudioDeviceVolume | CapabilityId::AudioOutputGain
    )
}

pub fn decode_read(capability: CapabilityId, reply: &[u8]) -> Option<Value> {
    Some(match capability {
        CapabilityId::DeviceFirmwareVersion => ttgk::decode_version(reply)?.into(),
        CapabilityId::AudioDeviceVolume => {
            let volume = ttgk::read_byte(reply, ttgk::DEVICE_VOLUME)?;
            (volume <= 100).then_some(Setting::DeviceVolume(volume).to_value())?
        }
        CapabilityId::AudioOutputGain => Setting::OutputGain(decode_output_gain(reply)?).to_value(),
        _ => return None,
    })
}

/// Accept abbreviated Windows reports or their exact zero-padded equivalents.
pub fn matches_report(actual: &[u8], expected: &[u8]) -> bool {
    actual.len() <= usize::from(CONTROL.output_report_bytes)
        && actual
            .strip_prefix(expected)
            .is_some_and(|tail| tail.iter().all(|&byte| byte == 0))
}

pub fn permits_write(setting: &Setting, frames: &[Vec<u8>]) -> bool {
    if !supports_write(setting.capability()) {
        return false;
    }
    ttgk::encode_write(setting, None).is_ok_and(|expected| {
        frames.len() == expected.len()
            && frames
                .iter()
                .zip(expected)
                .all(|(frame, expected)| matches_report(frame, &expected))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_plugin_api::{CapabilityId::*, DigitalFilter, FirmwareVersion, OutputGain};

    const USB_MODEL: UsbId = UsbId {
        vid: 0x3302,
        pid: 0x4322,
    };
    const DEVICE_REPORTS: HidCollection = HidCollection {
        interface_number: 0,
        usage_page: 0x000c,
        usage: 1,
        input_report_bytes: 64,
        output_report_bytes: 64,
        input_report_id: 0x4b,
        output_report_id: 0x4b,
    };

    fn report(prefix: &[u8]) -> [u8; 64] {
        let mut report = [0; 64];
        report[..prefix.len()].copy_from_slice(prefix);
        report
    }

    #[test]
    fn shareable_target_requires_the_exact_verified_usb_and_hid_collection() {
        assert!(supports_collection(USB_MODEL, DEVICE_REPORTS));
        for other_usb in [
            UsbId {
                vid: 0x3303,
                ..USB_MODEL
            },
            UsbId {
                pid: 0x4323,
                ..USB_MODEL
            },
        ] {
            assert!(!supports_collection(other_usb, DEVICE_REPORTS));
        }
        for other_collection in [
            HidCollection {
                interface_number: 1,
                ..DEVICE_REPORTS
            },
            HidCollection {
                usage_page: 0x0001,
                ..DEVICE_REPORTS
            },
            HidCollection {
                usage: 2,
                ..DEVICE_REPORTS
            },
            HidCollection {
                input_report_bytes: 63,
                ..DEVICE_REPORTS
            },
            HidCollection {
                output_report_bytes: 65,
                ..DEVICE_REPORTS
            },
            HidCollection {
                input_report_id: 1,
                ..DEVICE_REPORTS
            },
            HidCollection {
                output_report_id: 1,
                ..DEVICE_REPORTS
            },
        ] {
            assert!(!supports_collection(USB_MODEL, other_collection));
        }
    }

    #[test]
    fn shareable_queries_match_only_the_known_capability_and_zero_padding() {
        let known_queries = [
            (DeviceFirmwareVersion, [0x4b, 0x80, 0x0c]),
            (AudioDeviceVolume, [0x4b, 0x80, 0x85]),
            (AudioOutputGain, [0x4b, 0x80, 0x19]),
        ];
        for (id, query) in known_queries {
            let allowed = read_request(id).unwrap();
            assert_eq!(allowed, query);
            assert!(matches_report(&query, &allowed));
            assert!(matches_report(&report(&query), &allowed));
            assert!(!matches_report(&query[..2], &allowed));
            let mut extended = [0; 65];
            extended[..3].copy_from_slice(&query);
            assert!(!matches_report(&extended, &allowed));
            let mut with_payload = report(&query);
            with_payload[63] = 1;
            assert!(!matches_report(&with_payload, &allowed));
            assert!(!matches_report(&[1, query[1], query[2]], &allowed));
            assert!(!matches_report(&[query[0], 1, query[2]], &allowed));
            assert!(!matches_report(&[query[0], query[1], 1], &allowed));
            for (other_id, other_query) in known_queries {
                if id != other_id {
                    assert!(!matches_report(&other_query, &allowed));
                }
            }
        }
        for id in [AudioDigitalFilter, AudioPeq, AudioDeviceMute] {
            assert_eq!(read_request(id), None);
        }
    }

    #[test]
    fn shareable_write_requires_exact_frames_for_the_selected_setting() {
        let volume = Setting::DeviceVolume(42);
        let gain = Setting::OutputGain(OutputGain::High);
        let volume_report = vec![0x4b, 0x01, 0x85, 1, 42];
        let gain_report = vec![0x4b, 0x01, 0x19, 1, 2];
        assert!(permits_write(&volume, std::slice::from_ref(&volume_report)));
        assert!(permits_write(&gain, &[report(&gain_report).to_vec()]));
        assert!(!permits_write(&gain, std::slice::from_ref(&volume_report)));
        assert!(!permits_write(&volume, &[gain_report]));
        assert!(!permits_write(&volume, &[]));
        assert!(!permits_write(
            &volume,
            &[volume_report.clone(), volume_report]
        ));
        for frame in [
            vec![0x4b, 0x01, 0x85, 1, 43],
            vec![0x4b, 0x01, 0x85, 2, 42],
            vec![0x4b, 0x01, 0x85, 1, 42, 1],
            vec![0x4b, 0x01, 0x01],
        ] {
            assert!(!permits_write(&volume, &[frame]));
        }
        assert!(!permits_write(
            &Setting::DeviceVolume(101),
            &[vec![0x4b, 0x01, 0x85, 1, 101]]
        ));
        assert!(!permits_write(
            &Setting::DigitalFilter(DigitalFilter::FastLl),
            &[vec![0x4b, 0x01, 0x11, 1, 1]]
        ));
    }

    #[test]
    fn shareable_readback_requires_independently_verified_values() {
        let volume = report(&[0x4b, 0x80, 0x85, 2, 42]);
        assert_eq!(
            decode_read(AudioDeviceVolume, &volume),
            Some(Value::Integer(42))
        );
        assert_eq!(decode_read(AudioOutputGain, &volume), None);
        assert_eq!(decode_read(AudioDeviceVolume, &volume[..8]), None);
        assert_eq!(
            decode_read(AudioDeviceVolume, &report(&[0x4b, 0x80, 0x85, 2, 101])),
            None
        );
        assert_eq!(
            decode_read(AudioDeviceVolume, &report(&[0x4b, 0x80, 0x85, 1, 42])),
            None
        );
        for (raw, name) in [(0, "low"), (1, "medium"), (2, "high")] {
            let gain = report(&[0x4b, 0x80, 0x19, 0, raw]);
            assert_eq!(
                decode_read(AudioOutputGain, &gain),
                Some(Value::Choice(name.into()))
            );
        }
        assert_eq!(
            decode_read(AudioOutputGain, &report(&[0x4b, 0x80, 0x19, 0, 3])),
            None
        );
        for (raw, expected, writable) in [(b'5', "0.5", true), (b'6', "0.6", false)] {
            let reply = report(&[0x4b, 0x80, 0x0c, 0, b'0', b'.', raw]);
            let value = decode_read(DeviceFirmwareVersion, &reply).unwrap();
            let version = FirmwareVersion::try_from(&value).unwrap();
            assert_eq!(version.as_str(), expected);
            assert_eq!(supported_firmware(&version), writable);
        }
        for malformed in [
            report(&[0x4b, 0x80, 0x0c, 0, b'0', b'.', b'X']),
            report(&[0x4b, 0x80, 0x0c, 61, b'0', b'.', b'5']),
        ] {
            assert_eq!(decode_read(DeviceFirmwareVersion, &malformed), None);
        }
    }
}
