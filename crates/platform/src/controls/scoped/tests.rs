use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_luau::{MockExchange, MockHidTransport};
use std::cell::Cell;

const SOURCE: &str = include_str!("../../../../../plugins/examples/pureaural-demo.rgp.luau");
const PLUGIN_ID: &str = "example.pureaural-demo";
const PILOT: &[u8] = include_bytes!("../../../../../plugins/examples/pureaural-peq-direct.rgp");
const FIXTURE: &str =
    include_str!("../../../../../plugins/examples/pureaural-peq-direct.fixture.json");
const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];

#[test]
fn new_model_needs_exact_direct_authority_before_worker_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    let path = plugins.join("test.rgp.luau");
    fs::write(&path, SOURCE.replace("0x3302", "0x7777")).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("test package");
    };
    let cap = CapabilityId::AudioDeviceVolume;
    let command = Command::ReadAll {
        epoch: None,
        target: None,
    };
    let mut request = Body::new(
        TrustPath::DirectHid,
        vec![Key::Standard(cap)],
        command,
        None,
    );
    let target = target_for(package).unwrap();
    let opened = Cell::new(false);
    let run = |req: &Body<Command>, steps| {
        let wire = worker_using(
            &root,
            &plugins,
            target,
            &encode(req).unwrap(),
            |p, _, deadline| {
                opened.set(true);
                LuauControl::new_direct_simulated(
                    p,
                    MockHidTransport::new(BINDING, steps),
                    deadline,
                )
            },
        )
        .unwrap();
        decode::<Body<Result<Outcome, CapabilityError>>>(&wire)
            .unwrap()
            .body()
            .outcome
    };
    external::enable_inspection(&root, package).unwrap();
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::PermissionDenied)
    ));
    assert!(!opened.get());
    let (initial, _) = direct_grants::current(&root, package).unwrap();
    let allow_read = PluginPermissions {
        settings: ControlPermissions {
            read: true,
            ..Default::default()
        },
        ..Default::default()
    };
    direct_grants::save(&root, package, initial, allow_read).unwrap();
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    request.body_mut().generation = Some(Stamp::DirectHid(generation));
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    assert!(!opened.get(), "missing a declared batch key must not open");
    request
        .body_mut()
        .keys
        .push(Key::Standard(CapabilityId::AudioOutputGain));
    request.body_mut().trust = TrustPath::Verified;
    assert!(run(&request, vec![]).is_err());
    assert!(!opened.get(), "a different route must not reuse the grant");
    request.body_mut().trust = TrustPath::DirectHid;
    let mut volume = vec![0; 64];
    let mut gain = vec![0; 64];
    volume[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 2, 45]);
    gain[..5].copy_from_slice(&[0x4b, 0x80, 0x19, 0, 2]);
    let batch = run(
        &request,
        vec![
            MockExchange::Query {
                request: volume[..3].to_vec(),
                replies: vec![volume],
            },
            MockExchange::Query {
                request: gain[..3].to_vec(),
                replies: vec![gain],
            },
        ],
    )
    .unwrap();
    assert!(opened.get());
    let Outcome::Settings(batch) = batch else {
        panic!("expected normal read batch");
    };
    assert_eq!(batch.target, BINDING);
    assert!(batch.firmware.is_none());
    assert_eq!(batch.readings.len(), 2);
    assert_eq!(
        batch.readings[0].1.as_ref().unwrap().value,
        Setting::DeviceVolume(45)
    );
    assert!(
        batch
            .readings
            .iter()
            .all(|(_, item)| !item.as_ref().unwrap().writable)
    );

    // Reject invalid versions, repeated or out-of-order keys, and stale
    // desktop evidence before permitting any report traffic.
    opened.set(false);
    request.body_mut().version = 2;
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedOperation)
    ));
    assert!(!opened.get());
    request.body_mut().version = VERSION;
    request.body_mut().keys.swap(0, 1);
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    request.body_mut().keys.swap(0, 1);
    request.body_mut().keys[1] = Key::Standard(cap);
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::UnsupportedCapability)
    ));
    assert!(!opened.get());
    request.body_mut().keys[1] = Key::Standard(CapabilityId::AudioOutputGain);
    let epoch = DiscoveryEvidence {
        arrivals: vec![(253, 8731)],
        power: [20, 30],
    };
    request.body_mut().outcome = Command::ReadAll {
        epoch: Some(epoch),
        target: None,
    };
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::TargetInvalid)
    ));
    assert!(
        opened.get(),
        "open proved current binding; reject it before any query"
    );

    opened.set(false);
    direct_grants::save(&root, package, generation, allow_read).unwrap();
    assert!(matches!(
        run(&request, vec![]),
        Err(CapabilityError::PermissionDenied)
    ));
    assert!(
        !opened.get(),
        "re-authorizing the same hash expires the worker request"
    );
}

fn escaped_report(bytes: &str) -> Vec<u8> {
    let (pairs, remainder) = bytes.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[derive(Deserialize)]
struct PilotFixture {
    cases: Vec<PilotCase>,
}

#[derive(Deserialize)]
struct PilotCase {
    before: rigpanel_plugin_api::Value,
    write: Option<rigpanel_plugin_api::Value>,
    exchanges: Vec<PilotExchange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PilotExchange {
    Query {
        request: String,
        replies: Vec<String>,
    },
    Send {
        request: String,
        after_ms: u8,
    },
    CleanInputTimeout {
        request: String,
    },
}

impl From<PilotExchange> for MockExchange {
    fn from(exchange: PilotExchange) -> Self {
        match exchange {
            PilotExchange::Query { request, replies } => Self::Query {
                request: escaped_report(&request),
                replies: replies.iter().map(|reply| escaped_report(reply)).collect(),
            },
            PilotExchange::Send { request, after_ms } => Self::TimedSend {
                request: escaped_report(&request),
                after_ms,
            },
            PilotExchange::CleanInputTimeout { request } => Self::CleanInputTimeout {
                request: escaped_report(&request),
            },
        }
    }
}

#[test]
fn pureaural_peq_uses_timed_settings_and_confirms_before_dac_without_replay() {
    let package = rigpanel_plugin_luau::loader::parse(
        rigpanel_plugin_luau::loader::PackageFormat::Zip,
        PILOT,
    )
    .unwrap();
    let peq = CapabilityId::AudioPeq;
    let test = serde_json::from_str::<PilotFixture>(FIXTURE)
        .unwrap()
        .cases
        .remove(0);
    let before = Setting::from_value(peq, &test.before).unwrap();
    let desired = Setting::from_value(peq, &test.write.unwrap()).unwrap();
    let body = Body::new(
        TrustPath::DirectHid,
        vec![Key::Standard(peq)],
        Command::Commit {
            target: BINDING,
            before: before.clone(),
            desired: desired.clone(),
            context: Some(7),
        },
        None,
    )
    .body();
    let supported = ControlPermissions {
        read: true,
        adjust: false,
        onboard: true,
    };
    let steps = test
        .exchanges
        .into_iter()
        .map(MockExchange::from)
        .collect::<Vec<_>>();
    assert_eq!(steps.len(), 64);
    let timed = |index, expected: &[u8]| match &steps[index] {
        MockExchange::TimedSend { request, after_ms } => request == expected && *after_ms == 20,
        _ => false,
    };
    assert!(timed(35, &[0x4b, 1, 1]));
    assert!(
        matches!(&steps[36], MockExchange::CleanInputTimeout { request } if request == &[0x4b, 0x80, 3])
    );
    assert!(timed(39, &[0x4b, 1, 3, 2, 0, 0xfd]));
    let execute =
        |steps, command: &Scoped<Command>, guard: &dyn Fn() -> Result<(), CapabilityError>| {
            let mut device = LuauControl::new_direct_simulated(
                &package,
                MockHidTransport::new(BINDING, steps),
                Instant::now() + DEVICE_BUDGET,
            )
            .unwrap();
            let result = run_direct(
                Entry::External(&package),
                &mut device,
                command,
                supported,
                guard,
            );
            let wrote = device.setting_may_have_submitted();
            assert!(
                device.into_transport().into_inner().is_complete(),
                "unexpected or unconsumed I/O"
            );
            (result, wrote)
        };
    let normal: Vec<_> = (1..12)
        .chain(23..36)
        .chain([37])
        .chain(39..41)
        .chain(42..53)
        .map(|i| steps[i].clone())
        .collect();
    assert_eq!(normal.len(), 38);
    for trace in [normal.clone(), steps.clone()] {
        assert!(matches!(
            execute(trace, &body, &|| Ok(())),
            (Ok(Outcome::Committed(ApplyResult::Applied)), true)
        ));
    }

    // Same curve uses just a snapshot plus compatibility, with zero settings.
    let same = Body::new(
        TrustPath::DirectHid,
        vec![Key::Standard(peq)],
        Command::Commit {
            target: BINDING,
            before: before.clone(),
            desired: before,
            context: Some(7),
        },
        None,
    )
    .body();
    assert!(matches!(
        execute(normal[..12].to_vec(), &same, &|| Ok(())),
        (Ok(Outcome::Committed(ApplyResult::AlreadySet)), false)
    ));

    let mut incompatible = normal[..12].to_vec();
    if let MockExchange::Query { replies, .. } = &mut incompatible[11] {
        replies[0][6] = b'6';
    }
    assert!(matches!(
        execute(incompatible, &body, &|| Ok(())),
        (Err(CapabilityError::UnsupportedFirmware), false)
    ));
    assert!(matches!(
        execute(normal[..12].to_vec(), &body, &|| Err(
            CapabilityError::PermissionDenied
        )),
        (Err(CapabilityError::Unconfirmed), false)
    ));

    // Lost response to the Flash readiness probe and unconfirmed read
    // cancellation stop before the DAC write. No setting or Flash is replayed.
    for (error, expected) in [
        (CapabilityError::TimedOut, CapabilityError::Unconfirmed),
        (
            CapabilityError::CleanupPending,
            CapabilityError::CleanupPending,
        ),
    ] {
        let mut interrupted = steps[..36].to_vec();
        interrupted.push(MockExchange::FailedQuery {
            request: vec![0x4b, 0x80, 3],
            error,
            submitted: true,
        });
        assert!(matches!(
            execute(interrupted, &body, &|| Ok(())),
            (Err(actual), true) if actual == expected
        ));
    }

    // A complete, individually valid second read differs by DAC gain
    // and its ten accompanying offsets after the write-side retry.
    let mut changed = steps[..53].to_vec();
    changed.extend(steps[1..12].iter().cloned());
    assert!(matches!(
        execute(changed, &body, &|| Ok(())),
        (Err(CapabilityError::Unconfirmed), true)
    ));
}

#[test]
fn direct_ipc_preserves_proven_pre_dispatch_errors_and_requires_proof_after_dispatch() {
    assert_eq!(
        direct_host_error(HostError::BeforeDispatch(Box::new(HostError::TimedOut))),
        CapabilityError::TimedOut
    );
    assert_eq!(
        direct_host_error(HostError::TimedOut),
        CapabilityError::Unconfirmed
    );
    assert_eq!(
        direct_host_error(HostError::CleanupPending),
        CapabilityError::CleanupPending
    );
}

#[test]
fn uncertain_snapshot_or_commit_ipc_clears_every_clone_and_does_not_replay() {
    for (failure, after_snapshot) in [
        (CapabilityError::Unconfirmed, false),
        (CapabilityError::Unconfirmed, true),
        (CapabilityError::CleanupPending, true),
    ] {
        let binding = SessionBinding {
            plugin_id: "example.fixture".into(),
            content_sha256: Some("a".repeat(64)),
            grant_revision: None,
            target: BINDING,
            contexts: vec![(CapabilityId::AudioDeviceVolume, 7001)],
            direct: None,
            active: Arc::new(AtomicBool::new(true)),
        };
        let clone = binding.clone();
        let calls = Cell::new(0);
        let result = apply_with(
            &binding,
            Setting::DeviceVolume(20),
            Setting::DeviceVolume(30),
            |command| {
                calls.set(calls.get() + 1);
                match command {
                    Command::Snapshot { .. } if after_snapshot => Ok(Outcome::Snapshot(Readback {
                        value: Setting::DeviceVolume(20),
                        writable: true,
                        context: Some(7001),
                    })),
                    _ => Err(failure),
                }
            },
        );
        assert_eq!(result, Err(failure));
        assert_eq!(calls.get(), 1 + usize::from(after_snapshot));
        assert_eq!(clone.check_active(), Err(CapabilityError::TargetInvalid));
    }
}

#[test]
fn live_scoped_error_contains_no_script_report_or_device_identifier() {
    const MARKER: &str = "SECRET_FIXTURE_RAW_MARKER";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("grants");
    let plugins = plugin_dir(&root);
    fs::create_dir(&plugins).unwrap();
    let source = SOURCE.replace("0x3302", "0x7777").replace(
        "    return buffer.readu8(report, 4)",
        &format!("    rigpanel.log('info', '{MARKER}'); error(buffer.tostring(report))"),
    );
    fs::write(plugins.join(format!("{MARKER}.rgp.luau")), source).unwrap();
    let registry = Registry::scan(&plugins);
    let Entry::External(package) = registry.find(PLUGIN_ID).unwrap() else {
        panic!("test package");
    };
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    direct_grants::save(
        &root,
        package,
        generation,
        PluginPermissions {
            settings: ControlPermissions {
                read: true,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let (generation, _) = direct_grants::current(&root, package).unwrap();
    let body = Body::new(
        TrustPath::DirectHid,
        vec![
            Key::Standard(CapabilityId::AudioDeviceVolume),
            Key::Standard(CapabilityId::AudioOutputGain),
        ],
        Command::ReadAll {
            epoch: None,
            target: None,
        },
        Some(Stamp::DirectHid(generation)),
    );
    let wire = worker_using(
        &root,
        &plugins,
        target_for(package).unwrap(),
        &encode(&body).unwrap(),
        |p, _, deadline| {
            let mut response = vec![0; 64];
            response[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 2, 45]);
            response[5..5 + MARKER.len()].copy_from_slice(MARKER.as_bytes());
            LuauControl::new_direct_simulated(
                p,
                MockHidTransport::new(
                    BINDING,
                    vec![MockExchange::Query {
                        request: vec![0x4b, 0x80, 0x85],
                        replies: vec![response],
                    }],
                ),
                deadline,
            )
        },
    )
    .unwrap();
    assert!(!wire.contains(MARKER) && !wire.contains("8732"));
    assert!(!wire.contains("4b8085") && !wire.contains("rgp.luau"));
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&wire)
        .unwrap()
        .body();
    assert!(matches!(reply.outcome, Err(CapabilityError::Unconfirmed)));
}
