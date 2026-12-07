//! Check the same synthetic byte vectors consumed by CLI/RGP0 against the bundled codec.
use super::{decode_amplifier_mode, decode_filter, decode_output_gain, supported_firmware, ttgk};
use rigpanel_plugin_api::{CapabilityId, FirmwareVersion, Setting, Value};
use serde_json::Value as Json;
use std::slice::Iter;

fn bytes(hex: &Json) -> Vec<u8> {
    hex::decode(hex.as_str().unwrap()).unwrap()
}

fn query(step: &Json, request: &[u8], matches: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let exchange = &step["query"];
    assert_eq!(bytes(&exchange["request"]), request);
    exchange["replies"]
        .as_array()
        .unwrap()
        .iter()
        .map(bytes)
        .find(|reply| matches(reply))
        .expect("at least one reply accepted by the bundled grammar")
}

fn firmware(step: &Json) -> FirmwareVersion {
    let report = query(step, &ttgk::VERSION_QUERY, ttgk::is_version_reply);
    ttgk::decode_version(&report).unwrap()
}

fn scalar_opcode(key: CapabilityId) -> u8 {
    match key {
        CapabilityId::AudioDeviceVolume => ttgk::DEVICE_VOLUME,
        CapabilityId::AudioOutputGain => ttgk::OUTPUT_GAIN,
        CapabilityId::AudioAmplifierMode => ttgk::AMPLIFIER_MODE,
        CapabilityId::AudioDigitalFilter => ttgk::FILTER,
        CapabilityId::AudioMicGain => ttgk::MIC_GAIN,
        _ => panic!("not a single-query scalar: {key:?}"),
    }
}

fn read(key: CapabilityId, steps: &mut Iter<'_, Json>) -> Setting {
    use CapabilityId::*;
    if key == AudioChannelBalance {
        let mut channel = |channel| {
            let report = query(
                steps.next().unwrap(),
                &ttgk::channel_query(channel),
                |reply| ttgk::is_channel_reply(reply, channel),
            );
            ttgk::read_channel_db(&report, channel).unwrap()
        };
        let (left, right) = (channel(0), channel(1));
        return Setting::ChannelBalance(ttgk::read_balance(left, right).unwrap());
    }
    let opcode = scalar_opcode(key);
    let report = query(steps.next().unwrap(), &ttgk::query(opcode), |reply| {
        ttgk::is_reply(reply, opcode)
    });
    match key {
        AudioDeviceVolume => Setting::DeviceVolume(ttgk::read_byte(&report, opcode).unwrap()),
        AudioOutputGain => Setting::OutputGain(decode_output_gain(&report).unwrap()),
        AudioAmplifierMode => Setting::AmplifierMode(
            decode_amplifier_mode(ttgk::read_byte(&report, opcode).unwrap()).unwrap(),
        ),
        AudioDigitalFilter => Setting::DigitalFilter(
            decode_filter(ttgk::read_byte(&report, opcode).unwrap()).unwrap(),
        ),
        AudioMicGain => Setting::MicGainHalfDb(ttgk::read_mic_gain(&report).unwrap()),
        _ => unreachable!(),
    }
}

#[test]
fn candidate_scalar_fixtures_match_bundled_codec_byte_for_byte() {
    for (name, fixture) in [
        ("change", include_str!("../candidate/fixture.json")),
        ("restore", include_str!("../candidate/fixture-restore.json")),
    ] {
        let fixture: Json = serde_json::from_str(fixture).unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let key: CapabilityId = case["target"]["standard"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            let before: Value = serde_json::from_value(case["before"].clone()).unwrap();
            let mut steps = case["exchanges"].as_array().unwrap().iter();
            if key == CapabilityId::DeviceFirmwareVersion {
                assert_eq!(Value::from(firmware(steps.next().unwrap())), before);
                assert_eq!(Value::from(firmware(&case["inspect_exchanges"][0])), before);
            } else {
                assert_eq!(read(key, &mut steps).to_value(), before, "{name} {key:?}");
                assert!(supported_firmware(&firmware(steps.next().unwrap())));
                let expected: Value = serde_json::from_value(case["write"].clone()).unwrap();
                let desired = Setting::from_value(key, &expected).unwrap();
                for frame in ttgk::encode_write(&desired, None).unwrap() {
                    let send = &steps.next().unwrap()["send"];
                    assert_eq!(bytes(&send["request"]), frame, "{name} {key:?}");
                }
                if let Some(timeout) = steps.as_slice()[0].get("clean_input_timeout") {
                    assert_eq!(bytes(&timeout["request"]), ttgk::query(scalar_opcode(key)));
                    steps.next().unwrap();
                    assert_eq!(read(key, &mut steps), desired);
                }
                assert_eq!(read(key, &mut steps), desired, "{name} {key:?}");
            }
            assert!(steps.next().is_none(), "{name} {key:?}: extra exchanges");
        }
    }
}
