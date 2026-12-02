//! Only the supervised offline worker evaluates Luau, with mock HID transport.

use super::{ManagementError, is_bundled_plugin};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, DeviceControl, Observation, ObservedState, Operation, Setting,
    Value,
};
use rigpanel_plugin_host::{self as host, HostError};
use rigpanel_plugin_luau::{
    DEVICE_BUDGET, LuauControl, MockExchange, MockHidTransport,
    loader::{self, LoadError, Package, PackageFormat},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

const MAX_FIXTURE_BYTES: usize = 512 * 1024;
// Mode byte, format byte, little-endian u32 package length, package, optional fixture.
const WIRE_HEADER: usize = 6;
const SUPERVISOR_BUDGET: Duration = Duration::from_secs(8);

const _: () = assert!(
    WIRE_HEADER + loader::MAX_PACKAGE_BYTES + MAX_FIXTURE_BYTES <= host::MAX_OFFLINE_REQUEST_BYTES
);

pub(super) fn run(
    format: PackageFormat,
    package: &[u8],
    fixture: Option<&Path>,
    worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
) -> Result<Reply, ManagementError> {
    let fixture = fixture.map(read_fixture).transpose()?;
    let mut body =
        Vec::with_capacity(WIRE_HEADER + package.len() + fixture.as_ref().map_or(0, Vec::len));
    body.push(u8::from(fixture.is_some()));
    body.push(match format {
        PackageFormat::SingleFile => 0,
        PackageFormat::Zip => 1,
    });
    body.extend_from_slice(&(package.len() as u32).to_le_bytes());
    body.extend_from_slice(package);
    if let Some(fixture) = &fixture {
        body.extend_from_slice(fixture);
    }
    let response = worker(&body, SUPERVISOR_BUDGET)
        .map_err(|error| ManagementError::Operation(crate::host_error(error)))?;
    match serde_json::from_str(&response).map_err(|_| ManagementError::OfflineResponse)? {
        reply @ Reply::Checked(_) if fixture.is_none() => Ok(reply),
        reply @ Reply::Tested(_) if fixture.is_some() => Ok(reply),
        Reply::Failed(OfflineError::Package(error)) => Err(ManagementError::Package(error)),
        Reply::Failed(OfflineError::Module(error)) => Err(ManagementError::Module(error)),
        Reply::Failed(OfflineError::Fixture) => Err(ManagementError::Fixture),
        _ => Err(ManagementError::OfflineResponse),
    }
}

fn read_fixture(path: &Path) -> Result<Vec<u8>, ManagementError> {
    let is_regular = |meta: &fs::Metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            meta.is_file() && meta.file_attributes() & 0x0400 == 0
        }
        #[cfg(not(windows))]
        meta.is_file()
    };
    let error = ManagementError::ReadFixture;
    if !fs::symlink_metadata(path).is_ok_and(|meta| is_regular(&meta)) {
        return Err(error);
    }
    let mut bytes = Vec::new();
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(|_| error)?;
    if !file.metadata().is_ok_and(|meta| is_regular(&meta)) {
        return Err(error);
    }
    file.take((MAX_FIXTURE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() > MAX_FIXTURE_BYTES {
        return Err(ManagementError::FixtureTooLarge);
    }
    Ok(bytes)
}

/// Only byte slices reach this worker route. It has no device or grant
/// dependency and cannot turn package or fixture data into a host path.
pub(crate) fn worker(body: &[u8]) -> Result<String, HostError> {
    let (header, payload) = body
        .split_at_checked(WIRE_HEADER)
        .ok_or(HostError::InvalidResponse)?;
    let &[mode, format, size @ ..] =
        <&[u8; WIRE_HEADER]>::try_from(header).map_err(|_| HostError::InvalidResponse)?;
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
    let reply = evaluate(format, package, fixture).unwrap_or_else(Reply::Failed);
    serde_json::to_string(&reply).map_err(|_| HostError::InvalidResponse)
}

fn evaluate(
    format: PackageFormat,
    package: &[u8],
    fixture: Option<&[u8]>,
) -> Result<Reply, OfflineError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let package = loader::parse(format, package).map_err(OfflineError::Package)?;
    let plugin_id = &package.manifest().plugin_id;
    if is_bundled_plugin(plugin_id) {
        return Err(OfflineError::Package(LoadError::ReservedPluginId));
    }
    if let Some(fixture) = fixture {
        let fixture = serde_json::from_slice(fixture).map_err(|_| OfflineError::Fixture)?;
        let cases = run_fixture(&package, fixture, deadline)?;
        return Ok(Reply::Tested(OfflineTest {
            plugin_id: plugin_id.clone(),
            cases,
        }));
    }

    LuauControl::new(&package, mock(Vec::new()), deadline).map_err(OfflineError::Module)?;
    Ok(Reply::Checked(OfflineCheck {
        plugin_id: plugin_id.clone(),
        content_sha256: package.content_sha256().into(),
        capabilities: package
            .manifest()
            .view()
            .descriptors()
            .map(|descriptor| descriptor.id)
            .collect(),
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Reply {
    Checked(OfflineCheck),
    Tested(OfflineTest),
    Failed(OfflineError),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineCheck {
    pub plugin_id: String,
    pub content_sha256: String,
    pub capabilities: Vec<CapabilityId>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineTest {
    pub plugin_id: String,
    pub cases: Vec<OfflineCaseResult>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OfflineError {
    Package(LoadError),
    Module(CapabilityError),
    Fixture,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    version: u8,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    capability: CapabilityId,
    before: Value,
    write: Option<Value>,
    #[serde(default)]
    reject: Vec<Value>,
    exchanges: Vec<Exchange>,
    inspect_exchanges: Option<Vec<Exchange>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Exchange {
    Query {
        request: Report,
        replies: Vec<Report>,
    },
    Send {
        request: Report,
    },
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Report(Vec<u8>);

impl TryFrom<String> for Report {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("report hex must consist of byte pairs");
        }
        let digit = |b| char::from(b).to_digit(16).map(|n| n as u8);
        pairs
            .iter()
            .map(|&[high, low]| digit(high).zip(digit(low)).map(|(h, l)| (h << 4) | l))
            .collect::<Option<Vec<_>>>()
            .map(Self)
            .ok_or("invalid report hex")
    }
}

impl From<Exchange> for MockExchange {
    fn from(exchange: Exchange) -> Self {
        match exchange {
            Exchange::Query { request, replies } => Self::Query {
                request: request.0,
                replies: replies.into_iter().map(|report| report.0).collect(),
            },
            Exchange::Send { request } => Self::Send { request: request.0 },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineCaseResult {
    pub capability: CapabilityId,
    pub outcome: Result<(), OfflineCaseFailure>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OfflineCaseFailure {
    pub phase: OfflinePhase,
    pub error: CapabilityError,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflinePhase {
    Fixture,
    Module,
    Read,
    Inspect,
    Encode,
    Boundary,
    Write,
    Readback,
    Exchange,
}

impl OfflinePhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixture => "夹具",
            Self::Module => "模块",
            Self::Read => "读取",
            Self::Inspect => "固件检查",
            Self::Encode => "预编码",
            Self::Boundary => "边界校验",
            Self::Write => "写入",
            Self::Readback => "读回",
            Self::Exchange => "报文交换",
        }
    }

    fn failure(self, error: CapabilityError) -> OfflineCaseFailure {
        OfflineCaseFailure { phase: self, error }
    }
}

fn run_fixture(
    package: &Package,
    mut fixture: Fixture,
    deadline: Instant,
) -> Result<Vec<OfflineCaseResult>, OfflineError> {
    let view = package.manifest().view();
    if fixture.version != 1
        || fixture.cases.iter().enumerate().any(|(i, case)| {
            view.descriptor(case.capability).is_err()
                || fixture.cases[..i]
                    .iter()
                    .any(|other| other.capability == case.capability)
        })
    {
        return Err(OfflineError::Fixture);
    }

    Ok(view
        .descriptors()
        .map(|descriptor| {
            let capability = descriptor.id;
            let outcome = fixture
                .cases
                .iter()
                .position(|case| case.capability == capability)
                .ok_or_else(|| OfflinePhase::Fixture.failure(CapabilityError::InvalidDescriptor))
                .and_then(|i| run_case(package, fixture.cases.swap_remove(i), deadline));
            OfflineCaseResult {
                capability,
                outcome,
            }
        })
        .collect())
}

fn mock(exchanges: Vec<MockExchange>) -> MockHidTransport {
    MockHidTransport::new([1; 8], exchanges)
}

fn run_case(package: &Package, case: Case, deadline: Instant) -> Result<(), OfflineCaseFailure> {
    use CapabilityError::{ConstraintViolation, InvalidResponse, ReadbackMismatch, UnsafeWrite};
    use OfflinePhase as Phase;
    let capability = case.capability;
    let firmware = capability == CapabilityId::DeviceFirmwareVersion;
    let view = package.manifest().view();
    let spec = view
        .descriptor(capability)
        .map_err(|error| Phase::Fixture.failure(error))?
        .value;
    let writable = view.required_grant(capability, Operation::Write).is_ok();
    if writable != case.write.is_some()
        || case.write.as_ref() == Some(&case.before)
        || (!firmware && case.inspect_exchanges.is_some())
    {
        return Err(Phase::Fixture.failure(ConstraintViolation));
    }
    spec.validate(&case.before)
        .map_err(|error| Phase::Fixture.failure(error))?;

    let steps: Vec<_> = case.exchanges.into_iter().map(MockExchange::from).collect();
    let inspect_steps = firmware.then(|| {
        case.inspect_exchanges
            .map(|exchanges| exchanges.into_iter().map(MockExchange::from).collect())
            .unwrap_or_else(|| steps.clone())
    });
    let mut control = LuauControl::new(package, mock(steps), deadline)
        .map_err(|error| Phase::Module.failure(error))?;
    let before = control
        .read_value(capability)
        .map_err(|error| Phase::Read.failure(error))?;
    if before != case.before {
        return Err(Phase::Read.failure(ReadbackMismatch));
    }
    let context = control.read_context(capability);

    for invalid in &case.reject {
        let result = spec.validate(invalid).and_then(|()| {
            if writable {
                control.check_write_encoding(&Setting::from_value(capability, invalid)?)
            } else {
                Ok(())
            }
        });
        match result {
            Err(ConstraintViolation | UnsafeWrite) => (),
            Err(error) => return Err(Phase::Boundary.failure(error)),
            Ok(()) => return Err(Phase::Boundary.failure(ConstraintViolation)),
        }
    }

    if let Some(desired) = &case.write {
        let setting = |value| {
            spec.validate(value)?;
            Setting::from_value(capability, value)
        };
        let before = setting(&before).map_err(|error| Phase::Fixture.failure(error))?;
        let desired = setting(desired).map_err(|error| Phase::Fixture.failure(error))?;
        control
            .check_write_encoding(&before)
            .and_then(|()| control.check_write_encoding(&desired))
            .map_err(|error| Phase::Encode.failure(error))?;
        control
            .prepare_write(&before)
            .and_then(|()| control.prepare_write(&desired))
            .map_err(|error| Phase::Encode.failure(error))?;
        control
            .write(&desired)
            .map_err(|error| Phase::Write.failure(error))?;
        let observed = control
            .read_after_write(capability)
            .map_err(|error| Phase::Readback.failure(error))?;
        if observed != desired || control.read_context(capability) != context {
            return Err(Phase::Readback.failure(ReadbackMismatch));
        }
    }

    if !control.into_transport().is_complete() {
        return Err(Phase::Exchange.failure(InvalidResponse));
    }
    if let Some(steps) = inspect_steps {
        let mut control = LuauControl::new(package, mock(steps), deadline)
            .map_err(|error| Phase::Module.failure(error))?;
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
        if !control.into_transport().is_complete() {
            return Err(Phase::Inspect.failure(InvalidResponse));
        }
    }
    Ok(())
}
