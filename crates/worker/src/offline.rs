//! Offline `RGP0` execution (op 7 check/test, op 8 fault injection).
//!
//! Pixel-level image decoding runs in `rigpanel-platform` via
//! `rigpanel-plugin-package` (`image-preflight`) so `rigpanel-worker.exe`
//! contains zero image decoder crates.

use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, CustomSettingKey, CustomValue, DEVICE_BUDGET, DeviceControl,
    ExternalManifest, Observation, ObservedState, Operation, ReadbackRule, Setting, SettingKey,
    SettingValue, Value, ValueSpecView, diagnostics::LogLevel, fault_report::FaultReport,
    readback_matches,
};
use rigpanel_plugin_host::{
    HostError, MAX_REPLY_BYTES,
    protocol::offline_wire::{
        CANDIDATE, HID_TRACE, MAX_FIXTURE_BYTES, OfflineCaseFailure, OfflineCaseResult,
        OfflineCheck, OfflineFailure, OfflinePhase, OfflineReport, OfflineResult, OfflineTest,
        ParsedFixtureCase, WIRE_HEADER, WIRE_VERSION, parse_fixture,
    },
};
use rigpanel_plugin_luau::{
    HidTransport, LuauControl, MockExchange, MockHidTransport,
    diagnostics::DiagnosticCollector,
    fault_inject::{self, FaultCase},
};
use rigpanel_plugin_package::loader::{self, Package, PackageFormat};
use serde::Serialize;
use std::time::Instant;

struct DecodedRequest<'a> {
    format: PackageFormat,
    package: &'a [u8],
    fixture: Option<&'a [u8]>,
    level: LogLevel,
    options: u8,
}

fn decode_request(body: &[u8]) -> Result<DecodedRequest<'_>, HostError> {
    let (header, payload) = body
        .split_at_checked(WIRE_HEADER)
        .ok_or(HostError::InvalidResponse)?;
    let &[version, mode, format, level, options, size @ ..] =
        <&[u8; WIRE_HEADER]>::try_from(header).map_err(|_| HostError::InvalidResponse)?;
    if version != WIRE_VERSION
        || options & !(HID_TRACE | CANDIDATE) != 0
        || (mode != 1 && options & HID_TRACE != 0)
    {
        return Err(HostError::InvalidResponse);
    }
    let level = LogLevel::try_from(level).map_err(|_| HostError::InvalidResponse)?;
    let format = match format {
        0 => PackageFormat::SingleFile,
        1 => PackageFormat::Zip,
        _ => return Err(HostError::InvalidResponse),
    };
    let size = u32::from_le_bytes(size) as usize;
    if size > loader::MAX_PACKAGE_BYTES {
        return Err(HostError::RequestTooLarge);
    }
    let (package, fixture) = payload
        .split_at_checked(size)
        .ok_or(HostError::InvalidResponse)?;
    let fixture = match mode {
        0 if fixture.is_empty() => None,
        1 if fixture.len() <= MAX_FIXTURE_BYTES => Some(fixture),
        _ => return Err(HostError::InvalidResponse),
    };
    Ok(DecodedRequest {
        format,
        package,
        fixture,
        level,
        options,
    })
}

pub(crate) fn offline_worker(body: &[u8]) -> Result<String, HostError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let DecodedRequest {
        format,
        package,
        fixture,
        level,
        options,
    } = decode_request(body)?;
    let diagnostics = DiagnosticCollector::new(level, options & HID_TRACE != 0);
    let result = evaluate(format, package, fixture, deadline, &diagnostics)
        .unwrap_or_else(OfflineResult::Failed);
    encode_report(OfflineReport {
        version: WIRE_VERSION,
        result,
        diagnostics: diagnostics.finish(),
    })
}

pub(crate) fn offline_fault_inject_worker(body: &[u8]) -> Result<String, HostError> {
    let DecodedRequest {
        format,
        package,
        fixture,
        ..
    } = decode_request(body)?;
    let fixture = fixture.ok_or(HostError::InvalidResponse)?;
    let package = loader::parse(format, package).map_err(|_| HostError::OperationFailed)?;
    let (version, cases) = parse_fixture(fixture, &package.manifest().plugin_id)
        .map_err(|_| HostError::OperationFailed)?;
    let fault_cases = cases
        .into_iter()
        .map(|case| FaultCase {
            key: case.key,
            before: case.before,
            write: case.write,
            reject: case.reject,
            exchanges: case.exchanges,
            inspect_exchanges: case.inspect_exchanges,
        })
        .collect();
    let mut report: FaultReport = fault_inject::run_cases(&package, version == 2, fault_cases)
        .map_err(|_| HostError::OperationFailed)?;
    loop {
        let json = serde_json::to_string(&report).map_err(|_| HostError::InvalidResponse)?;
        if json.len() <= MAX_REPLY_BYTES {
            return Ok(json);
        }
        if report.findings.pop().is_none() {
            return Err(HostError::ResponseTooLarge);
        }
    }
}

fn encode_report(mut report: OfflineReport) -> Result<String, HostError> {
    let mut text = format!("{{\"version\":{},\"result\":", report.version);
    text.push_str(&wire_json(&report.result)?);
    text.push_str(",\"diagnostics\":");
    let available = MAX_REPLY_BYTES
        .checked_sub(text.len() + 1)
        .ok_or(HostError::ResponseTooLarge)?;
    let diagnostics = loop {
        let candidate = wire_json(&report.diagnostics)?;
        if candidate.len() <= available {
            break candidate;
        }
        if !(report.diagnostics.shrink_trace()
            || report.diagnostics.shrink_logs()
            || report.diagnostics.shrink_errors())
        {
            return Err(HostError::ResponseTooLarge);
        }
    };
    text.push_str(&diagnostics);
    text.push('}');
    Ok(text)
}

fn wire_json(value: &impl Serialize) -> Result<String, HostError> {
    serde_json::to_string(value).map_err(|_| HostError::InvalidResponse)
}

fn evaluate(
    format: PackageFormat,
    package: &[u8],
    fixture: Option<&[u8]>,
    deadline: Instant,
    diagnostics: &DiagnosticCollector,
) -> Result<OfflineResult, OfflineFailure> {
    let package = loader::parse(format, package)
        .map_err(|err| OfflineFailure::Package(format_load_err(err)))?;
    let plugin_id = &package.manifest().plugin_id;
    if let Some(fixture) = fixture {
        let (version, cases) =
            parse_fixture(fixture, plugin_id).map_err(|_| OfflineFailure::Fixture)?;
        let cases = run_fixture(&package, version, cases, deadline, diagnostics)?;
        return Ok(OfflineResult::Tested(OfflineTest {
            plugin_id: plugin_id.clone(),
            cases,
        }));
    }

    LuauControl::new_offline(&package, mock(Vec::new()), deadline, diagnostics.clone())
        .map_err(OfflineFailure::Module)?;
    Ok(OfflineResult::Checked(OfflineCheck {
        plugin_id: plugin_id.clone(),
        content_sha256: package.content_sha256().into(),
        capabilities: package
            .manifest()
            .descriptors()
            .map(|descriptor| descriptor.id)
            .collect(),
        settings: custom_keys(package.manifest()).collect(),
    }))
}

fn format_load_err(err: loader::LoadError) -> String {
    serde_json::to_value(err)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "io".into())
}

fn custom_keys(manifest: &ExternalManifest) -> impl Iterator<Item = CustomSettingKey> + '_ {
    manifest.settings.iter().map(|setting| CustomSettingKey {
        plugin_id: manifest.plugin_id.clone(),
        id: setting.id.clone(),
    })
}

fn case_descriptor<'a>(
    manifest: &'a ExternalManifest,
    key: &SettingKey,
) -> Result<(ValueSpecView<'a>, bool), CapabilityError> {
    match key {
        SettingKey::Standard(id) => {
            manifest.validate_selector(*id, None, false)?;
            Ok((
                manifest.descriptor(*id)?.value,
                manifest.required_grant(*id, Operation::Write).is_ok(),
            ))
        }
        SettingKey::Indexed {
            capability,
            selector,
        } => {
            manifest.validate_selector(*capability, Some(selector), false)?;
            let writable = manifest
                .required_grant(*capability, Operation::Write)
                .is_ok()
                && manifest
                    .validate_selector(*capability, Some(selector), true)
                    .is_ok();
            Ok((manifest.descriptor(*capability)?.value, writable))
        }
        SettingKey::Custom(key) => {
            let setting = manifest.custom_setting(key)?;
            Ok((setting.value_spec(), setting.write_grant().is_some()))
        }
    }
}

fn case_value(key: &SettingKey, value: &Value) -> Result<SettingValue, CapabilityError> {
    match key {
        SettingKey::Standard(id) => Ok(SettingValue::Standard(Setting::from_value(*id, value)?)),
        SettingKey::Indexed {
            capability,
            selector,
        } => Ok(SettingValue::Indexed {
            selector: selector.clone(),
            setting: Setting::from_value(*capability, value)?,
        }),
        SettingKey::Custom(key) => Ok(SettingValue::Custom {
            key: key.clone(),
            value: CustomValue::try_from(value)?,
        }),
    }
}

fn run_fixture(
    package: &Package,
    version: u8,
    cases: Vec<ParsedFixtureCase>,
    deadline: Instant,
    diagnostics: &DiagnosticCollector,
) -> Result<Vec<OfflineCaseResult>, OfflineFailure> {
    let manifest = package.manifest();
    if cases.iter().enumerate().any(|(i, case)| {
        case_descriptor(manifest, &case.key).is_err()
            || cases[..i].iter().any(|other| other.key == case.key)
    }) {
        return Err(OfflineFailure::Fixture);
    }

    let mut results = Vec::with_capacity(cases.len());
    let mut covered_standard = Vec::new();
    let mut covered_custom = Vec::new();
    for case in cases {
        let key = case.key.clone();
        match &key {
            SettingKey::Standard(id) | SettingKey::Indexed { capability: id, .. } => {
                if !covered_standard.contains(id) {
                    covered_standard.push(*id);
                }
            }
            SettingKey::Custom(custom) => {
                if !covered_custom.contains(custom) {
                    covered_custom.push(custom.clone());
                }
            }
        }
        let outcome = if version == 2 {
            run_case(
                package,
                case,
                diagnostics,
                true,
                |mock| {
                    LuauControl::new_direct_offline(package, mock, deadline, diagnostics.clone())
                },
                |transport| transport.into_inner().is_complete(),
            )
        } else {
            run_case(
                package,
                case,
                diagnostics,
                false,
                |mock| LuauControl::new_offline(package, mock, deadline, diagnostics.clone()),
                |transport| transport.is_complete(),
            )
        };
        results.push(match key {
            SettingKey::Indexed {
                capability,
                selector,
            } => OfflineCaseResult::Indexed {
                capability,
                selector,
                outcome,
            },
            SettingKey::Standard(capability) => OfflineCaseResult::Standard {
                capability,
                outcome,
            },
            SettingKey::Custom(custom_setting) => OfflineCaseResult::Custom {
                custom_setting,
                outcome,
            },
        });
    }

    for descriptor in manifest.descriptors() {
        if !covered_standard.contains(&descriptor.id) {
            results.push(OfflineCaseResult::Standard {
                capability: descriptor.id,
                outcome: Err(OfflinePhase::Fixture.failure(CapabilityError::InvalidDescriptor)),
            });
        }
    }
    for custom in custom_keys(manifest) {
        if !covered_custom.contains(&custom) {
            results.push(OfflineCaseResult::Custom {
                custom_setting: custom,
                outcome: Err(OfflinePhase::Fixture.failure(CapabilityError::InvalidDescriptor)),
            });
        }
    }
    Ok(results)
}

fn mock(exchanges: Vec<MockExchange>) -> MockHidTransport {
    MockHidTransport::new([1; 8], exchanges)
}

fn run_case<T: HidTransport>(
    package: &Package,
    case: ParsedFixtureCase,
    diagnostics: &DiagnosticCollector,
    direct: bool,
    start: impl Fn(MockHidTransport) -> Result<LuauControl<T>, CapabilityError>,
    complete: impl Fn(T) -> bool,
) -> Result<(), OfflineCaseFailure> {
    use CapabilityError::{ConstraintViolation, InvalidResponse, ReadbackMismatch, UnsafeWrite};
    use OfflinePhase as Phase;
    let key = &case.key;
    let phase = |phase: Phase| diagnostics.set_setting_context(key, phase.tag());
    let firmware = *key == SettingKey::Standard(CapabilityId::DeviceFirmwareVersion);
    let (spec, writable) =
        case_descriptor(package.manifest(), key).map_err(|error| Phase::Fixture.failure(error))?;
    if writable != case.write.is_some()
        || case.write.as_ref() == Some(&case.before)
        || (!firmware && case.inspect_exchanges.is_some())
        || (direct && writable && case.reject.is_empty())
        || (matches!(key, SettingKey::Custom(_))
            && writable
            && case.reject.iter().all(|value| spec.validate(value).is_ok()))
    {
        return Err(Phase::Fixture.failure(ConstraintViolation));
    }
    spec.validate_reading(&case.before)
        .map_err(|error| Phase::Fixture.failure(error))?;

    let steps = case.exchanges;
    let inspect_steps = firmware.then(|| case.inspect_exchanges.unwrap_or_else(|| steps.clone()));
    let new_control = start;
    let start = |steps| {
        phase(Phase::Module);
        new_control(mock(steps)).map_err(|error| Phase::Module.failure(error))
    };
    {
        let mut control = start(steps)?;
        phase(Phase::Read);
        let before = control
            .read_key_value(key)
            .map_err(|error| Phase::Read.failure(error))?;
        if before != case.before {
            return Err(Phase::Read.failure(ReadbackMismatch));
        }
        let context = control.setting_context(key);

        phase(Phase::Boundary);
        for invalid in &case.reject {
            let result = if writable {
                spec.validate(invalid)
                    .and_then(|()| control.check_setting_encoding(&case_value(key, invalid)?))
            } else {
                spec.validate_reading(invalid)
            };
            match result {
                Err(ConstraintViolation | UnsafeWrite) => (),
                Err(error) => return Err(Phase::Boundary.failure(error)),
                Ok(()) => return Err(Phase::Boundary.failure(ConstraintViolation)),
            }
        }

        if let Some(desired) = &case.write {
            let before = case_value(key, &before).map_err(|error| Phase::Fixture.failure(error))?;
            let desired = spec
                .validate(desired)
                .and_then(|()| case_value(key, desired))
                .map_err(|error| Phase::Fixture.failure(error))?;
            phase(Phase::Encode);
            if direct {
                control
                    .prepare_direct_setting_write(&before, &desired)
                    .map_err(|error| Phase::Encode.failure(error))?;
            } else if let (SettingValue::Standard(before), SettingValue::Standard(desired)) =
                (&before, &desired)
            {
                control
                    .check_write_encoding(before)
                    .and_then(|()| control.check_write_encoding(desired))
                    .map_err(|error| Phase::Encode.failure(error))?;
                control
                    .prepare_write(before)
                    .and_then(|()| control.prepare_write(desired))
                    .map_err(|error| Phase::Encode.failure(error))?;
            } else {
                return Err(Phase::Fixture.failure(ConstraintViolation));
            }
            phase(Phase::Write);
            control
                .write_setting_with_preflight(&desired, &|| Ok(()))
                .map_err(|error| Phase::Write.failure(error))?;
            phase(Phase::Readback);
            let observed = control
                .read_setting_after_write(key)
                .map_err(|error| Phase::Readback.failure(error))?;
            let rule = key
                .capability()
                .and_then(|id| package.manifest().descriptor(id).ok())
                .map_or(ReadbackRule::Exact, |descriptor| descriptor.readback);
            if !readback_matches(rule, &desired, &observed)
                || control.setting_context(key) != context
            {
                return Err(Phase::Readback.failure(ReadbackMismatch));
            }
        }

        phase(Phase::Exchange);
        if !complete(control.into_transport()) {
            return Err(Phase::Exchange.failure(InvalidResponse));
        }
    }
    if let Some(steps) = inspect_steps {
        let mut control = start(steps)?;
        phase(Phase::Inspect);
        let result = control
            .inspect()
            .map_err(|error| Phase::Inspect.failure(error))?;
        if result.total != 1
            || !matches!(
                result.observations.as_slice(),
                [ObservedState {
                    capability: CapabilityId::DeviceFirmwareVersion,
                    selector: None,
                    result: Observation::Known(value),
                }] if value == &case.before
            )
        {
            return Err(Phase::Inspect.failure(ReadbackMismatch));
        }
        if !complete(control.into_transport()) {
            return Err(Phase::Inspect.failure(InvalidResponse));
        }
    }
    Ok(())
}
