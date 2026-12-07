use super::*;
use rigpanel_plugin_api::{CustomSettingKey, CustomValue};

// Previously accepted model-level bytes. The trial's independent Python
// coefficients and these 64-byte replies never call the candidate's encoder.
const TRIAL: &str = include_str!("../../../../plugins/examples/pureaural-peq-direct.fixture.json");
const PEQ: CapabilityId = CapabilityId::AudioPeq;
const ACTIVE: u8 = 169; // Exercise an unsigned target different from the trial's 7.
const THROUGH_FLASH: usize = 24; // 11 reads + firmware + 10 bands + EQ_DONE + Flash.
const THROUGH_DAC_DONE: usize = THROUGH_FLASH + 3; // readiness + DAC gain + DAC_DONE.
const ALL: ControlPermissions = ControlPermissions {
    onboard: true,
    ..ADJUST
};

#[derive(Clone)]
struct Registers {
    bands: [Vec<u8>; 10],
    dac: Vec<u8>,
}

pub(super) struct PilotCurve {
    pub(super) setting: Setting,
    registers: Registers,
}

impl PilotCurve {
    fn trial(changed: bool, index: u8) -> Self {
        let fixture: serde_json::Value = serde_json::from_str(TRIAL).unwrap();
        let case = &fixture["cases"][0];
        assert_eq!(case["target"]["standard"], "audio.eq.peq");
        let exchanges = case["exchanges"].as_array().unwrap();
        let phase = if changed {
            &exchanges[1 + exchanges
                .iter()
                .rposition(|step| step.get("send").is_some())
                .unwrap()..]
        } else {
            &exchanges[..exchanges
                .iter()
                .position(|step| step.get("send").is_some())
                .unwrap()]
        };
        let mut replies = phase
            .iter()
            .filter_map(|step| step.get("query"))
            .map(|q| hex::decode(q["replies"][0].as_str().unwrap()).unwrap());
        let bands = std::array::from_fn(|i| {
            let mut reply = replies.next().unwrap();
            assert_eq!(reply.len(), 64);
            assert_eq!(&reply[..6], &[0x4b, 0x80, 9, 0, 0, i as u8]);
            assert_eq!(reply[36], 7);
            reply[36] = index;
            reply
        });
        let dac = replies.next().unwrap();
        assert_eq!(&dac[..4], &[0x4b, 0x80, 3, 2]);
        Self {
            setting: serde_json::from_value(case[if changed { "write" } else { "before" }].clone())
                .unwrap(),
            registers: Registers { bands, dac },
        }
    }

    pub(super) fn baseline() -> Self {
        Self::trial(false, 7)
    }

    pub(super) fn bands(&self) -> Vec<MockExchange> {
        self.registers.bands()
    }

    pub(super) fn reads(&self) -> Vec<MockExchange> {
        self.registers.reads()
    }
}

fn query(prefix: &[u8], reply: &[u8]) -> MockExchange {
    MockExchange::Query {
        request: prefix.to_vec(),
        replies: vec![reply.to_vec()],
    }
}

fn timeout(request: &[u8]) -> MockExchange {
    MockExchange::CleanInputTimeout {
        request: request.to_vec(),
    }
}

fn send(request: Vec<u8>, after_ms: u8) -> MockExchange {
    MockExchange::TimedSend { request, after_ms }
}

impl Registers {
    fn bands(&self) -> Vec<MockExchange> {
        self.bands
            .iter()
            .map(|reply| query(&reply[..6], reply))
            .collect()
    }

    fn gain(&self) -> MockExchange {
        query(&[0x4b, 0x80, 3], &self.dac)
    }

    fn reads(&self) -> Vec<MockExchange> {
        let mut reads = self.bands();
        reads.push(self.gain());
        reads
    }

    fn snapshot(&self, retry: bool) -> Vec<MockExchange> {
        let mut reads = Vec::new();
        if retry {
            reads.push(timeout(&self.bands[0][..6]));
            reads.extend(self.reads());
        }
        reads.extend(self.reads());
        reads
    }

    fn flash_plan(&self) -> Vec<MockExchange> {
        let mut plan: Vec<_> = self
            .bands
            .iter()
            .map(|reply| {
                let mut frame = reply[..37].to_vec();
                frame[..4].copy_from_slice(&[0x4b, 1, 9, 33]);
                send(frame, 20)
            })
            .collect();
        plan.push(send(hex::decode("4b010a040000ffff").unwrap(), 20));
        plan.push(send(hex::decode("4b0101").unwrap(), 20));
        plan
    }

    // Independent readback after the worker exits uses only the reports it
    // actually issued. The DAC register changes exclusively on its own write.
    fn accept(&mut self, frame: &[u8], scalars: &mut FakeRegisters) {
        match frame {
            [0x4b, 1, 9, 33, 0, index @ 0..=9, ..] if frame.len() == 37 => {
                self.bands[usize::from(*index)][4..37].copy_from_slice(&frame[4..]);
            }
            [0x4b, 1, 3, 2, lo, hi] => self.dac[4..6].copy_from_slice(&[*lo, *hi]),
            [0x4b, 1, 10, 4, 0, 0, 255, 255] | [0x4b, 1, 1] => {}
            frame => scalars.accept(frame),
        }
    }
}

pub(super) fn assert_index(read: &Controls, index: u8) {
    let key = CustomSettingKey {
        plugin_id: ID.into(),
        id: "peq_preset_index".into(),
    };
    assert_eq!(
        read.custom_readings,
        [(key.clone(), Ok(CustomValue::Integer(index.into())))]
    );
    assert!(!read.can_write_custom(&key));
}

fn fresh(before: &Registers, retry: bool, probe: MockExchange) -> Session {
    let mut steps = before.snapshot(retry);
    steps.push(probe);
    assert_eq!(steps.len(), if retry { 24 } else { 12 });
    session(Target::Bound, steps)
}

fn transaction(before: &Registers, after: &Registers, retry: bool) -> Session {
    let mut commit = fresh(before, retry, compatible());
    commit.exchanges.extend(after.flash_plan());
    if retry {
        commit.exchanges.push(timeout(&[0x4b, 0x80, 3]));
        commit.exchanges.push(before.gain());
    }
    commit.exchanges.push(before.gain());
    let mut gain = after.dac[..6].to_vec();
    gain[1] = 1;
    commit.exchanges.push(send(gain, 20));
    commit
        .exchanges
        .push(send(hex::decode("4b0104").unwrap(), 0));
    commit.exchanges.extend(after.snapshot(retry));
    assert_eq!(commit.exchanges.len(), if retry { 64 } else { 38 });
    commit
}

fn batch(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    scalars: &FakeRegisters,
    registers: &Registers,
    expected: &PilotCurve,
) -> Controls {
    let mut steps = scalars.reads();
    steps.insert(1, compatible());
    steps.extend(registers.reads());
    steps.extend(registers.bands());
    let read = exercise_hid(data, &[session(Target::Discover, steps)], || {
        candidate.read()
    })
    .unwrap();
    let mut readings = BASE
        .iter()
        .map(|s| (s.setting.capability(), Ok(s.setting.clone())))
        .collect::<Vec<_>>();
    readings.push((PEQ, Ok(expected.setting.clone())));
    assert_eq!(read.readings, readings);
    assert_eq!(
        read.writable,
        readings.into_iter().map(|(key, _)| key).collect::<Vec<_>>()
    );
    assert_index(&read, ACTIVE);
    assert_eq!(read.eq_sample_rate_hz, Some(96_000));
    assert!(read.firmware.is_none());
    read
}

pub(super) fn exercise(data: &Path, candidate: &PureAuralCandidateFixture) {
    authorize(candidate, false, ALL);
    let original = PilotCurve::trial(false, ACTIVE);
    let changed = PilotCurve::trial(true, ACTIVE);
    let mut device = original.registers.clone();
    let mut scalars = FakeRegisters::at_baseline();
    let mut read = batch(data, candidate, &scalars, &device, &original);
    for (before, after, retry) in [(&original, &changed, true), (&changed, &original, false)] {
        let result = exercise_hid(
            data,
            &[
                fresh(&device, retry, compatible()),
                transaction(&device, &after.registers, retry),
            ],
            || candidate.apply(&read.binding, before.setting.clone(), after.setting.clone()),
        );
        assert_eq!(result, Ok(ApplyResult::Applied));
        for frame in sent_setting_reports(data) {
            device.accept(&frame, &mut scalars);
        }
        let next = batch(data, candidate, &scalars, &device, after);
        assert_eq!(next.readings[..6], read.readings[..6]);
        assert_eq!(next.custom_readings, read.custom_readings);
        assert_eq!(
            exercise_hid(data, &[fresh(&device, false, compatible())], || {
                candidate.apply(&next.binding, after.setting.clone(), after.setting.clone())
            }),
            Ok(ApplyResult::AlreadySet)
        );
        read = next;
    }
    refusals(data, candidate, &read.binding, &original, &changed);
    interruptions(data, candidate, &original, &changed);
}

fn refusals(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    binding: &SessionBinding,
    before: &PilotCurve,
    after: &PilotCurve,
) {
    let apply =
        |desired: &Setting| candidate.apply(binding, before.setting.clone(), desired.clone());
    for probe in [
        firmware("0.6", 3),
        query(&firmware_request(), &report("4b800c03302e58")), // matched "0.X"
    ] {
        assert_eq!(
            exercise_hid(
                data,
                &[
                    fresh(&before.registers, false, compatible()),
                    fresh(&before.registers, false, probe),
                ],
                || apply(&after.setting)
            ),
            Err(CapabilityError::UnsupportedFirmware)
        );
    }
    let mut overflow = after.setting.clone();
    let Setting::Peq(curve) = &mut overflow else {
        unreachable!()
    };
    curve.bands[9] = rigpanel_plugin_api::EqBand {
        frequency_hz: 6336,
        gain_cdb: 1200,
        q_centi: 20,
    };
    assert_eq!(
        exercise_hid(
            data,
            &[
                fresh(&before.registers, false, compatible()),
                fresh(&before.registers, false, compatible()),
            ],
            || apply(&overflow)
        ),
        Ok(ApplyResult::Unconfirmed)
    );
}

fn interruptions(
    data: &Path,
    candidate: &PureAuralCandidateFixture,
    before: &PilotCurve,
    after: &PilotCurve,
) {
    let registers = &before.registers;
    let scalars = FakeRegisters::at_baseline();
    let normal = || transaction(registers, &after.registers, false).exchanges;
    let mut lost_at_flash = normal()[..THROUGH_FLASH].to_vec();
    lost_at_flash.push(MockExchange::FailedQuery {
        request: vec![0x4b, 0x80, 3],
        error: CapabilityError::TargetInvalid,
        submitted: true,
    });
    let mut not_ready = normal()[..THROUGH_FLASH].to_vec();
    not_ready.extend([timeout(&[0x4b, 0x80, 3]), timeout(&[0x4b, 0x80, 3])]);
    let mut changed_at_flash = normal()[..THROUGH_FLASH].to_vec();
    changed_at_flash.extend([
        timeout(&[0x4b, 0x80, 3]),
        registers.gain(),
        after.registers.gain(),
    ]);
    let mut wrong_dac = normal();
    *wrong_dac.last_mut().unwrap() = registers.gain();
    let mut wrong_index = after.registers.clone();
    for band in &mut wrong_index.bands {
        band[36] = 17;
    }
    let mut changed_after_write = normal()[..THROUGH_DAC_DONE].to_vec();
    changed_after_write.extend(wrong_index.reads());
    // A fifth-band mismatch must stop this snapshot immediately. A missing
    // fifth band permits exactly one repeat of that same query.
    let mut first_four = normal()[..THROUGH_DAC_DONE].to_vec();
    first_four.extend(after.bands().into_iter().take(4));
    let fifth = &after.registers.bands[4];
    let mut mixed_target = first_four.clone();
    let mut other = fifth.clone();
    other[36] = 17;
    mixed_target.push(query(&fifth[..6], &other));
    let mut missing_fifth = first_four;
    missing_fifth.extend([timeout(&fifth[..6]), timeout(&fifth[..6])]);
    // Individually valid readbacks with exactly one different band while the
    // target, all offsets and the independent DAC still match.
    let mut wrong_band = after.registers.clone();
    wrong_band.bands[9][8..35].copy_from_slice(&registers.bands[9][8..35]);
    let mut wrong_last_filter = normal()[..THROUGH_DAC_DONE].to_vec();
    wrong_last_filter.extend(wrong_band.reads());
    let mut inconsistent_confirmation = normal()[..THROUGH_DAC_DONE].to_vec();
    inconsistent_confirmation.push(timeout(&after.registers.bands[0][..6]));
    inconsistent_confirmation.extend(after.reads());
    inconsistent_confirmation.extend(wrong_band.reads());
    for commit in [
        lost_at_flash,
        not_ready,
        changed_at_flash,
        wrong_dac,
        changed_after_write,
        mixed_target,
        missing_fifth,
        wrong_last_filter,
        inconsistent_confirmation,
    ] {
        let read = batch(data, candidate, &scalars, registers, before);
        let pending = read.binding.clone();
        let apply =
            |binding| candidate.apply(binding, before.setting.clone(), after.setting.clone());
        assert_eq!(
            exercise_hid(
                data,
                &[
                    fresh(registers, false, compatible()),
                    session(Target::Bound, commit),
                ],
                || apply(&read.binding)
            ),
            Ok(ApplyResult::Unconfirmed)
        );
        assert_eq!(
            exercise_hid(data, &[], || apply(&pending)),
            Err(CapabilityError::TargetInvalid)
        );
    }
    for missing in [false, true] {
        let mut steps = scalars.reads();
        steps.insert(1, compatible());
        steps.extend(registers.reads());
        let mut bands = registers.bands();
        let Some(MockExchange::Query { replies, .. }) = bands.last_mut() else {
            unreachable!()
        };
        if missing {
            replies.clear();
        } else {
            replies[0][36] = 17;
        }
        steps.extend(bands);
        let result = exercise_hid(data, &[session(Target::Discover, steps)], || {
            candidate.read()
        });
        assert!(matches!(result, Err(CapabilityError::Unconfirmed)));
    }
    // Ten internally consistent replies can still belong to a different
    // active preset than the complete curve on this same batch handle.
    let mut steps = scalars.reads();
    steps.insert(1, compatible());
    steps.extend(registers.reads());
    let mut other_target = registers.clone();
    for band in &mut other_target.bands {
        band[36] = 17;
    }
    steps.extend(other_target.bands());
    let result = exercise_hid(data, &[session(Target::Discover, steps)], || {
        candidate.read().map(|controls| controls.custom_readings)
    });
    assert_eq!(result, Err(CapabilityError::Unconfirmed));
}
