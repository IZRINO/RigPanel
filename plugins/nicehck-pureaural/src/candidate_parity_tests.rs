//! Check the same synthetic byte vectors consumed by CLI/RGP0 against the bundled codec.
use super::{
    PeqSnapshot, decode_amplifier_mode, decode_filter, decode_output_gain, supported_firmware, ttgk,
};
use rigpanel_plugin_api::{CapabilityId, FirmwareVersion, Setting, Value};
use serde_json::Value as Json;
use std::slice::Iter;

const CHANGE: &str = include_str!("../candidate/fixture.json");
const RESTORE: &str = include_str!("../candidate/fixture-restore.json");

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

fn band(steps: &mut Iter<'_, Json>, index: u8) -> ttgk::BandReadback {
    let reply = query(steps.next().unwrap(), &ttgk::band_query(index), |r| {
        ttgk::is_band_reply(r, index)
    });
    ttgk::read_band(&reply, index).unwrap()
}

fn dac(steps: &mut Iter<'_, Json>) -> i8 {
    let reply = query(steps.next().unwrap(), &ttgk::query(ttgk::DAC_GAIN), |r| {
        ttgk::is_reply(r, ttgk::DAC_GAIN)
    });
    ttgk::read_db(&reply, ttgk::DAC_GAIN).unwrap()
}

// The change fixture exercises one clean timeout per PEQ phase. The inverse
// fixture uses the ordinary, single-read path. Both use literal golden reports.
fn take_timeout(steps: &mut Iter<'_, Json>, expected: &[u8]) -> bool {
    if let Some(timeout) = steps.as_slice()[0].get("clean_input_timeout") {
        assert_eq!(bytes(&timeout["request"]), expected);
        steps.next();
        return true;
    }
    false
}

fn read_peq(steps: &mut Iter<'_, Json>) -> (Setting, ttgk::ActivePeq) {
    let retried = take_timeout(steps, &ttgk::band_query(0));
    let mut read = || PeqSnapshot {
        bands: std::array::from_fn(|i| band(steps, i.try_into().unwrap())),
        preamp_db: dac(steps),
    };
    let snapshot = read();
    if retried {
        assert!(snapshot == read(), "inconsistent confirmation snapshot");
    }
    let (curve, context) = ttgk::finish_peq(snapshot.bands, snapshot.preamp_db).unwrap();
    (Setting::Peq(curve), context)
}

fn check_peq(case: &Json, steps: &mut Iter<'_, Json>, index: u64) {
    let (before, active) = read_peq(steps);
    assert_eq!(active.context(), index);
    assert_eq!(
        before.to_value(),
        serde_json::from_value(case["before"].clone()).unwrap()
    );
    assert!(supported_firmware(&firmware(steps.next().unwrap())));
    let wanted = serde_json::from_value(case["write"].clone()).unwrap();
    let setting = Setting::from_value(CapabilityId::AudioPeq, &wanted).unwrap();
    let frames = ttgk::encode_write(&setting, Some(active)).unwrap();
    assert_eq!(frames.len(), 14);
    for (i, frame) in frames.iter().enumerate() {
        let send = &steps.next().unwrap()["send"];
        assert_eq!(bytes(&send["request"]), *frame, "PEQ frame {i}");
        assert_eq!(
            send["after_ms"].as_u64(),
            Some(if i == 13 { 0 } else { 20 })
        );
        if frame == &ttgk::EQ_FLASH_REPORT {
            let retried = take_timeout(steps, &ttgk::query(ttgk::DAC_GAIN));
            let ready = dac(steps);
            if retried {
                assert_eq!(ready, dac(steps));
            }
        }
    }
    let (after, readback) = read_peq(steps);
    assert_eq!(after, setting);
    assert!(readback.verifies_write(active));
}

#[test]
fn candidate_fixtures_match_bundled_codec_byte_for_byte() {
    for (name, fixture) in [("change", CHANGE), ("restore", RESTORE)] {
        let fixture: Json = serde_json::from_str(fixture).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        let index_case = cases
            .iter()
            .find(|case| case["target"]["custom"] == "peq_preset_index")
            .unwrap();
        let index = index_case["before"]["integer"].as_u64().unwrap();
        let mut steps = index_case["exchanges"].as_array().unwrap().iter();
        for i in 0..10 {
            assert_eq!(u64::from(band(&mut steps, i).preset_index), index);
        }
        assert!(steps.next().is_none());
        for case in cases
            .iter()
            .filter(|case| case["target"].get("standard").is_some())
        {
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
            } else if key == CapabilityId::AudioPeq {
                check_peq(case, &mut steps, index);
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

#[test]
fn restore_fixture_returns_each_changed_setting_to_its_original_value() {
    let change: Json = serde_json::from_str(CHANGE).unwrap();
    let restore: Json = serde_json::from_str(RESTORE).unwrap();
    let cases = restore["cases"].as_array().unwrap();
    for forward in change["cases"].as_array().unwrap() {
        let target = &forward["target"];
        let inverse = cases.iter().find(|case| &case["target"] == target).unwrap();
        if let Some(wanted) = forward.get("write") {
            assert_eq!(&inverse["before"], wanted, "{target}");
            assert_eq!(inverse["write"], forward["before"], "{target}");
        } else {
            assert_eq!(inverse["before"], forward["before"], "{target}");
            assert_eq!(inverse.get("write"), None, "{target}");
        }
    }
}
