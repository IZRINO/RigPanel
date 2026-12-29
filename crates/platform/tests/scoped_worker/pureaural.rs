use super::suite::{Session, Target, exercise_hid, sent_setting_reports};
use rigpanel_devices::{HidCollection, UsbId};
use rigpanel_platform::{
    ApplyResult, ControlPermissions, Controls, PureAuralCandidateFixture, SessionBinding,
    controls_direct, inspect_direct,
    plugin_management::{PluginPermissions, preview_import},
};
use rigpanel_plugin_api::mock::MockExchange;
use rigpanel_plugin_api::{
    AmplifierMode, CapabilityError, CapabilityId, DigitalFilter, FirmwareVersion, Observation,
    OutputGain, Setting, Value,
};
use rigpanel_plugin_package::loader;
use std::{fs, path::Path};

#[path = "peq.rs"]
mod peq;

const ID: &str = "nicehck.pureaural";
const FILE: &str = "nicehck.pureaural.rgp";
const MIC: CapabilityId = CapabilityId::AudioMicGain;
const READ: ControlPermissions = ControlPermissions {
    read: true,
    adjust: false,
    onboard: false,
};
const ADJUST: ControlPermissions = ControlPermissions {
    adjust: true,
    ..READ
};

#[derive(Clone)]
struct Sample {
    setting: Setting,
    replies: &'static [&'static str],
    writes: &'static [&'static str],
}

impl Sample {
    const fn new(
        setting: Setting,
        replies: &'static [&'static str],
        writes: &'static [&'static str],
    ) -> Self {
        Self {
            setting,
            replies,
            writes,
        }
    }

    fn reads(&self) -> Vec<MockExchange> {
        let id = self.setting.capability();
        self.replies
            .iter()
            .map(|reply| {
                let reply = report(reply);
                let request = if id == CapabilityId::AudioChannelBalance {
                    reply[..5].to_vec()
                } else {
                    reply[..3].to_vec()
                };
                match &self.setting {
                    Setting::DeviceVolume(value) => {
                        assert_eq!(request, [0x4b, 0x80, 0x85]);
                        assert_eq!(&reply[..5], [0x4b, 0x80, 0x85, 2, *value]);
                    }
                    Setting::OutputGain(gain) => {
                        let expected = match gain {
                            OutputGain::Low => 0,
                            OutputGain::Medium => 1,
                            OutputGain::High => 2,
                        };
                        assert_eq!(request, [0x4b, 0x80, 0x19]);
                        assert_eq!(&reply[..5], [0x4b, 0x80, 0x19, 0, expected]);
                    }
                    _ => {}
                }
                MockExchange::Query {
                    request,
                    replies: vec![reply],
                }
            })
            .collect()
    }

    fn clean_timeout(&self) -> MockExchange {
        let query: [MockExchange; 1] = self.reads().try_into().unwrap();
        let [MockExchange::Query { request, .. }] = query else {
            panic!("expected one scalar query");
        };
        MockExchange::CleanInputTimeout { request }
    }

    fn sends(&self) -> Vec<MockExchange> {
        let frames: Vec<_> = self
            .writes
            .iter()
            .map(|report| hex::decode(report).unwrap())
            .collect();
        match &self.setting {
            Setting::DeviceVolume(value) => assert_eq!(frames, [vec![0x4b, 0x01, 0x85, 1, *value]]),
            Setting::OutputGain(gain) => {
                let expected = match gain {
                    OutputGain::Low => 0,
                    OutputGain::Medium => 1,
                    OutputGain::High => 2,
                };
                assert_eq!(frames, [vec![0x4b, 0x01, 0x19, 1, expected]]);
            }
            _ => {}
        }
        let count = frames.len();
        frames
            .into_iter()
            .enumerate()
            .map(|(index, request)| MockExchange::TimedSend {
                request,
                // As in the bundled adapter, the last frame has no extra delay.
                after_ms: if index + 1 == count { 0 } else { 20 },
            })
            .collect()
    }
}

// Model-level synthetic values. Prefixes and setting reports are the bundled
// ttgk.rs grammar; sequencing is control.rs. See the December 1 and 2
// PureAural development records for the scalar write and restoration evidence.
const BASE: [Sample; 6] = [
    Sample::new(Setting::DeviceVolume(100), &["4b80850264"], &["4b01850164"]),
    Sample::new(
        Setting::OutputGain(OutputGain::Low),
        &["4b80190000"],
        &["4b01190100"],
    ),
    Sample::new(
        Setting::AmplifierMode(AmplifierMode::ClassAb),
        &["4b801d0001"],
        &["4b011d0101"],
    ),
    Sample::new(
        Setting::DigitalFilter(DigitalFilter::FastLl),
        &["4b80110001"],
        &["4b01110101"],
    ),
    Sample::new(
        Setting::MicGainHalfDb(0),
        &["4b8002020000"],
        &["4b0102020000", "4b0104"],
    ),
    Sample::new(
        Setting::ChannelBalance(0),
        &["4b801604000000", "4b801604010000"],
        &["4b011604000000", "4b011604010000"],
    ),
];

const CHANGED: [Sample; 6] = [
    Sample::new(Setting::DeviceVolume(98), &["4b80850262"], &["4b01850162"]),
    Sample::new(
        Setting::OutputGain(OutputGain::Medium),
        &["4b80190001"],
        &["4b01190101"],
    ),
    Sample::new(
        Setting::AmplifierMode(AmplifierMode::ClassH),
        &["4b801d0000"],
        &["4b011d0100"],
    ),
    Sample::new(
        Setting::DigitalFilter(DigitalFilter::NonOversampling),
        &["4b80110005"],
        &["4b01110105"],
    ),
    Sample::new(
        Setting::MicGainHalfDb(-3),
        &["4b80020280fe"],
        &["4b01020280fe", "4b0104"],
    ),
    Sample::new(
        Setting::ChannelBalance(1),
        &["4b8016040000ff", "4b801604010000"],
        &["4b0116040000ff", "4b011604010000"],
    ),
];

const OFF_GRID_MIC: Sample = Sample::new(Setting::MicGainHalfDb(-1), &["4b80020280ff"], &[]);

struct FakeRegisters {
    // (opcode, reply length byte, current value)
    scalars: [(u8, u8, u8); 4],
    mic: [u8; 2],
    channels: [[u8; 2]; 2],
}

impl FakeRegisters {
    fn at_baseline() -> Self {
        Self {
            scalars: [(0x85, 2, 100), (0x19, 0, 0), (0x1d, 0, 1), (0x11, 0, 1)],
            mic: [0; 2],
            channels: [[0; 2]; 2],
        }
    }

    fn accept_commit(&mut self, data: &Path) {
        // Consume the immediately preceding successful exercise's actual
        // output, never the requested Setting or its expected reply.
        for sent in sent_setting_reports(data) {
            self.accept(&sent);
        }
    }

    fn accept(&mut self, sent: &[u8]) {
        match sent {
            [0x4b, 0x01, opcode, 1, value] => {
                let register = self
                    .scalars
                    .iter_mut()
                    .find(|register| register.0 == *opcode)
                    .expect("known byte setting");
                register.2 = *value;
            }
            [0x4b, 0x01, 0x02, 2, low, high] => self.mic = [*low, *high],
            [0x4b, 0x01, 0x04] => {} // DAC_DONE is checked separately in the timeline.
            [0x4b, 0x01, 0x16, 4, channel @ 0..=1, low, high] => {
                self.channels[usize::from(*channel)] = [*low, *high];
            }
            _ => panic!("unexpected setting report {sent:02x?}"),
        }
    }

    fn reads(&self) -> Vec<MockExchange> {
        let query = |request: &[u8], data: &[u8]| {
            let mut reply = request.to_vec();
            reply.extend_from_slice(data);
            reply.resize(64, 0);
            MockExchange::Query {
                request: request.to_vec(),
                replies: vec![reply],
            }
        };
        let mut exchanges: Vec<_> = self
            .scalars
            .iter()
            .map(|&(opcode, length, value)| query(&[0x4b, 0x80, opcode], &[length, value]))
            .collect();
        exchanges.push(query(&[0x4b, 0x80, 0x02], &[2, self.mic[0], self.mic[1]]));
        exchanges.extend(
            (0..=1)
                .zip(&self.channels)
                .map(|(channel, gain)| query(&[0x4b, 0x80, 0x16, 4, channel], gain)),
        );
        exchanges
    }
}

fn report(hex: &str) -> Vec<u8> {
    let mut reply = hex::decode(hex).unwrap();
    assert!(reply.len() <= 64);
    reply.resize(64, 0);
    reply
}

fn firmware_request() -> Vec<u8> {
    hex::decode("4b800c").unwrap()
}

fn firmware(text: &str, declared: u8) -> MockExchange {
    let request = firmware_request();
    let mut reply = request.clone();
    reply.push(declared);
    reply.extend_from_slice(text.as_bytes());
    reply.resize(64, 0);
    assert!(FirmwareVersion::parse(text).is_ok());
    assert_eq!(&reply[..4], [0x4b, 0x80, 0x0c, declared]);
    MockExchange::Query {
        request,
        replies: vec![reply],
    }
}

fn compatible() -> MockExchange {
    firmware("0.5", 0)
}

fn session(target: Target, exchanges: Vec<MockExchange>) -> Session {
    Session { target, exchanges }
}

fn authorize(candidate: &PureAuralCandidateFixture, inspect: bool, settings: ControlPermissions) {
    candidate
        .grant(PluginPermissions {
            inspect,
            settings,
            background_battery: false,
        })
        .unwrap();
}

fn read_batch(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    profile: &[Sample; 6],
    probe: Option<MockExchange>,
    writable: bool,
) -> Controls {
    read_batch_using(
        data,
        candidate,
        profile,
        profile.iter().flat_map(Sample::reads).collect(),
        probe,
        writable,
    )
}

fn read_batch_using(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    profile: &[Sample; 6],
    mut steps: Vec<MockExchange>,
    probe: Option<MockExchange>,
    writable: bool,
) -> Controls {
    if let Some(probe) = probe {
        steps.insert(1, probe);
    }
    let peq = peq::PilotCurve::baseline();
    steps.extend(peq.reads());
    steps.extend(peq.bands());
    let read = exercise_hid(data, &[session(Target::Discover, steps)], || {
        candidate.read().unwrap()
    });
    let mut expected: Vec<_> = profile
        .iter()
        .map(|sample| (sample.setting.capability(), Ok(sample.setting.clone())))
        .collect();
    expected.push((CapabilityId::AudioPeq, Ok(peq.setting)));
    assert_eq!(read.readings, expected);
    let expected_writable: Vec<_> = profile
        .iter()
        .filter(|sample| writable && !sample.writes.is_empty())
        .map(|sample| sample.setting.capability())
        .collect();
    assert_eq!(read.writable, expected_writable);
    assert!(read.firmware.is_none());
    peq::assert_index(&read, 7);
    assert_eq!(read.eq_sample_rate_hz, Some(96_000));
    read
}

fn snapshot(value: &Sample, probe: MockExchange) -> Session {
    let mut exchanges = value.reads();
    exchanges.push(probe);
    session(Target::Bound, exchanges)
}

fn commit(before: &Sample, after: &Sample, readback: Vec<MockExchange>) -> Session {
    let mut exchanges = before.reads();
    exchanges.push(compatible());
    exchanges.extend(after.sends());
    exchanges.extend(readback);
    session(Target::Bound, exchanges)
}

fn submit(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    binding: &SessionBinding,
    before: &Sample,
    after: &Sample,
    readback: Vec<MockExchange>,
) -> ApplyResult {
    exercise_hid(
        data,
        &[
            snapshot(before, compatible()),
            commit(before, after, readback),
        ],
        || candidate.apply(binding, before.setting.clone(), after.setting.clone()),
    )
    .unwrap()
}

fn confirmed_readback(sample: &Sample) -> Vec<MockExchange> {
    if matches!(
        sample.setting.capability(),
        CapabilityId::AudioAmplifierMode | MIC
    ) {
        // The bundled post-write path confirms two readings only after a timeout.
        let mut exchanges = vec![sample.clean_timeout()];
        exchanges.extend(sample.reads());
        exchanges.extend(sample.reads());
        exchanges
    } else {
        sample.reads()
    }
}

fn verify_scopes(data: &Path, candidate: &PureAuralCandidateFixture) {
    authorize(candidate, true, ControlPermissions::default());
    for (text, declared) in [("0.5", 3), ("0.10", 0), ("0.10.2", 6)] {
        exercise_hid(
            data,
            &[session(Target::Discover, vec![firmware(text, declared)])],
            || {
                let inspected = candidate.inspect().unwrap();
                assert_eq!(inspected.total, 1);
                assert_eq!(
                    inspected.observations[0].result,
                    Observation::Known(Value::FirmwareVersion(text.into()))
                );
                assert!(matches!(
                    candidate.read(),
                    Err(CapabilityError::PermissionDenied)
                ));
            },
        );
    }
    authorize(candidate, false, READ);
    let mut batch = FakeRegisters::at_baseline().reads();
    let amplifier = batch[2].clone();
    batch.splice(
        2..3,
        [BASE[2].clean_timeout(), amplifier.clone(), amplifier],
    );
    read_batch_using(data, candidate, &BASE, batch, None, false);
    exercise_hid(data, &[], || {
        assert_eq!(candidate.inspect(), Err(CapabilityError::PermissionDenied));
    });
}

fn verify_changes(data: &Path, candidate: &PureAuralCandidateFixture) -> Controls {
    authorize(candidate, false, ADJUST);
    let baseline = BASE;
    let mut device = FakeRegisters::at_baseline();
    let read_device = |device: &FakeRegisters, expected: &[Sample; 6]| {
        read_batch_using(
            data,
            candidate,
            expected,
            device.reads(),
            Some(compatible()),
            true,
        )
    };
    let mut read = read_device(&device, &baseline);
    for (index, selected) in CHANGED.iter().enumerate() {
        let original = &baseline[index];
        assert_eq!(
            submit(
                data,
                candidate,
                &read.binding,
                original,
                selected,
                confirmed_readback(selected),
            ),
            ApplyResult::Applied,
            "{:?}",
            selected.setting,
        );
        // Independently read registers updated from the actual output and
        // compare the exact target as well as the other five baseline values.
        device.accept_commit(data);
        let mut profile = baseline.clone();
        profile[index] = selected.clone();
        read = read_device(&device, &profile);
        assert_eq!(
            submit(
                data,
                candidate,
                &read.binding,
                selected,
                original,
                confirmed_readback(original),
            ),
            ApplyResult::Applied,
            "{:?}",
            original.setting,
        );
        device.accept_commit(data);
        read = read_device(&device, &baseline);
    }
    read
}

fn verify_snapshot_and_firmware(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    read: &Controls,
) {
    let before = &BASE[0];
    let changed = &CHANGED[0];
    let apply = |next: &Sample| {
        candidate.apply(&read.binding, before.setting.clone(), next.setting.clone())
    };
    assert_eq!(
        exercise_hid(data, &[snapshot(before, compatible())], || apply(before)),
        Ok(ApplyResult::AlreadySet)
    );
    assert_eq!(
        exercise_hid(data, &[snapshot(changed, compatible())], || apply(changed)),
        Err(CapabilityError::ExternalChange)
    );
    assert_eq!(
        exercise_hid(
            data,
            &[
                snapshot(before, compatible()),
                session(Target::Bound, changed.reads()),
            ],
            || apply(changed),
        ),
        Err(CapabilityError::ExternalChange)
    );

    let other_firmware = || firmware("0.6", 3);
    let read_only = read_batch(data, candidate, &BASE, Some(other_firmware()), false);
    assert_eq!(
        exercise_hid(data, &[snapshot(before, other_firmware())], || {
            candidate.apply(
                &read_only.binding,
                before.setting.clone(),
                changed.setting.clone(),
            )
        }),
        Err(CapabilityError::UnsupportedFirmware)
    );

    // The pinned snapshot's success is not authority for the commit handle.
    // A precise different version (including its leading zero) and a failed
    // probe both prevent the first setting report.
    assert_eq!(
        exercise_hid(
            data,
            &[
                snapshot(before, compatible()),
                snapshot(before, firmware("0.05", 4)),
            ],
            || apply(changed),
        ),
        Err(CapabilityError::UnsupportedFirmware)
    );
    let malformed = report("4b800c03302e58"); // "0.X" is not a version.
    assert!(FirmwareVersion::parse("0.X").is_err());
    let bad_version = || MockExchange::Query {
        request: firmware_request(),
        replies: vec![malformed.clone()],
    };
    assert_eq!(
        exercise_hid(
            data,
            &[
                snapshot(before, compatible()),
                snapshot(before, bad_version()),
            ],
            || apply(changed),
        ),
        Err(CapabilityError::UnsupportedFirmware)
    );
    read_batch(data, candidate, &BASE, Some(bad_version()), false);

    let no_response = MockExchange::Query {
        request: firmware_request(),
        replies: Vec::new(),
    };
    assert_eq!(
        exercise_hid(
            data,
            &[
                snapshot(before, compatible()),
                snapshot(before, no_response),
            ],
            || apply(changed),
        ),
        Ok(ApplyResult::Unconfirmed)
    );
}

fn verify_model_locks(data: &Path, candidate: &PureAuralCandidateFixture, read: &Controls) {
    let locks = data.join("RigPanel/locks");
    fs::create_dir_all(&locks).unwrap();
    let baseline = &BASE[0];
    let desired = &CHANGED[0];

    let host_lock = fs::File::create(locks.join("nicehck.pureaural.host.lock")).unwrap();
    host_lock.try_lock().unwrap();
    assert_eq!(
        exercise_hid(data, &[], || {
            candidate.apply(
                &read.binding,
                baseline.setting.clone(),
                desired.setting.clone(),
            )
        }),
        Err(CapabilityError::Busy)
    );
    drop(host_lock);

    let worker_lock = fs::File::create(locks.join("nicehck.pureaural.worker.lock")).unwrap();
    worker_lock.try_lock().unwrap();
    assert_eq!(
        exercise_hid(data, &[], || {
            candidate.apply(
                &read.binding,
                baseline.setting.clone(),
                desired.setting.clone(),
            )
        }),
        Err(CapabilityError::Busy)
    );
    drop(worker_lock);
}

fn verify_unconfirmed_and_off_grid(data: &Path, candidate: &PureAuralCandidateFixture) {
    let baseline = &BASE[4];
    let desired = &CHANGED[4];
    let read = read_batch(data, candidate, &BASE, Some(compatible()), true);
    assert_eq!(
        exercise_hid(data, &[], || {
            candidate.apply(
                &read.binding,
                baseline.setting.clone(),
                OFF_GRID_MIC.setting,
            )
        }),
        Err(CapabilityError::ConstraintViolation)
    );

    let mut mismatched = vec![desired.clean_timeout()];
    mismatched.extend(desired.reads());
    mismatched.extend(OFF_GRID_MIC.reads());
    assert_eq!(
        submit(
            data,
            candidate,
            &read.binding,
            baseline,
            desired,
            mismatched
        ),
        ApplyResult::Unconfirmed,
    );
    assert_eq!(
        exercise_hid(data, &[], || {
            candidate.apply(
                &read.binding,
                baseline.setting.clone(),
                desired.setting.clone(),
            )
        }),
        Err(CapabilityError::TargetInvalid)
    );

    let mut profile = BASE;
    profile[4] = OFF_GRID_MIC;
    let fresh = read_batch(data, candidate, &profile, Some(compatible()), true);
    assert_eq!(fresh.readings[4], (MIC, Ok(Setting::MicGainHalfDb(-1))));
    assert_eq!(
        exercise_hid(data, &[snapshot(&OFF_GRID_MIC, compatible())], || {
            candidate.apply(
                &fresh.binding,
                OFF_GRID_MIC.setting,
                baseline.setting.clone(),
            )
        }),
        Err(CapabilityError::UnsafeWrite)
    );
}

pub(super) fn exercise_candidate(data: &Path) {
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/nicehck-pureaural/candidate")
        .join(FILE);
    let original = loader::load(&candidate).unwrap();
    assert_eq!(original.manifest().plugin_id, ID);
    assert_eq!(original.manifest().schema_version, 3);
    let declared = original.manifest();
    assert_eq!(
        declared.primary_match().usb(),
        UsbId {
            vid: 0x3302,
            pid: 0x4322,
        }
    );
    assert_eq!(
        HidCollection::from(declared.hid),
        HidCollection {
            interface_number: 0,
            usage_page: 0x000c,
            usage: 1,
            input_report_bytes: 64,
            output_report_bytes: 64,
            input_report_id: 0x4b,
            output_report_id: 0x4b,
        }
    );
    assert!(matches!(
        preview_import(&candidate),
        Ok(ref preview) if preview.summary().plugin_id == ID
    ));

    // Legacy bundled grant files on disk must never authorize or alter external PureAural.
    let grants = data.join("RigPanel/grants");
    fs::create_dir_all(&grants).unwrap();
    let legacy_grants: Vec<(&str, Vec<u8>)> = [
        ("nicehck.pureaural.v1.enabled", b"1\n".to_vec()),
        (
            "nicehck.pureaural.controls.v2.read.enabled",
            b"1\n".to_vec(),
        ),
        (
            "nicehck.pureaural.controls.v2.adjust.enabled",
            b"1\n".to_vec(),
        ),
        (
            "nicehck.pureaural.controls.v2.onboard.enabled",
            b"1\n".to_vec(),
        ),
        ("nicehck.pureaural.controls.v2.all.enabled", b"1\n".to_vec()),
        ("sony.inzone-h6-air.v1.enabled", b"1\n".to_vec()),
    ]
    .into_iter()
    .collect();
    for (name, bytes) in &legacy_grants {
        fs::write(grants.join(name), bytes).unwrap();
    }

    let imported = preview_import(&candidate).unwrap();
    rigpanel_platform::plugin_management::commit_import(&imported).unwrap();
    let candidate = PureAuralCandidateFixture::load().unwrap();
    exercise_hid(data, &[], || {
        let sha = original.content_sha256();
        assert!(matches!(
            controls_direct(ID, sha),
            Err(CapabilityError::PermissionDenied)
        ));
        assert_eq!(
            inspect_direct(ID, sha),
            Err(CapabilityError::PermissionDenied)
        );
        assert!(matches!(
            candidate.read(),
            Err(CapabilityError::PermissionDenied)
        ));
        assert_eq!(candidate.inspect(), Err(CapabilityError::PermissionDenied));
    });
    for (name, bytes) in &legacy_grants {
        assert_eq!(
            fs::read(grants.join(name)).unwrap(),
            *bytes,
            "legacy grant file {name} was altered"
        );
    }

    verify_scopes(data, &candidate);
    let read = verify_changes(data, &candidate);
    verify_model_locks(data, &candidate, &read);
    verify_snapshot_and_firmware(data, &candidate, &read);
    verify_unconfirmed_and_off_grid(data, &candidate);
    peq::exercise(data, &candidate);
}
