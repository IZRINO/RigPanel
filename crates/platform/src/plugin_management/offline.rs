//! Only the supervised offline worker evaluates Luau, with mock HID transport.

use super::{ManagementError, read_authoring_package, read_authoring_package_with};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, CustomSettingKey, CustomValue, DeviceControl, ExternalManifest,
    Observation, ObservedState, Operation, Setting, SettingKey, SettingValue, Value, ValueSpecView,
};
pub use rigpanel_plugin_host::OfflineCancellation;
use rigpanel_plugin_host::{self as host, HostError};
use rigpanel_plugin_luau::{
    DEVICE_BUDGET, HidTransport, LuauControl, MockExchange, MockHidTransport,
    diagnostics::{DiagnosticCollector, Diagnostics, LogLevel},
};
use rigpanel_plugin_package::loader::{
    self, LoadError, Package, PackageFormat, ResourcePreflightError,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

const MAX_FIXTURE_BYTES: usize = 512 * 1024;
const WIRE_VERSION: u8 = 2;
const HID_TRACE: u8 = 1;
const CANDIDATE: u8 = 2;
// Version, mode, format, level, options, little-endian package length.
const WIRE_HEADER: usize = 5 + size_of::<u32>();
const SUPERVISOR_BUDGET: Duration = Duration::from_secs(8);

const _: () = assert!(
    WIRE_HEADER + loader::MAX_PACKAGE_BYTES + MAX_FIXTURE_BYTES <= host::MAX_OFFLINE_REQUEST_BYTES
);

#[derive(Clone, Copy, Debug)]
pub struct OfflineOptions {
    pub log_level: LogLevel,
    pub trace: bool,
}

impl Default for OfflineOptions {
    fn default() -> Self {
        Self {
            log_level: LogLevel::Info,
            trace: false,
        }
    }
}

/// Bounded package and fixture bytes shared by the check and test of one round.
pub struct OfflineSnapshot {
    format: PackageFormat,
    package: Vec<u8>,
    fixture: Option<Vec<u8>>,
    expected: Option<(String, String)>,
    candidate: bool,
}

impl OfflineSnapshot {
    pub fn read(path: &Path, fixture: Option<&Path>) -> Result<Self, ManagementError> {
        let (format, package) = read_authoring_package(path)?;
        Self::new(format, package, fixture, None)
    }

    pub fn read_with(
        ctx: Option<&crate::PlatformContext>,
        path: &Path,
        fixture: Option<&Path>,
    ) -> Result<Self, ManagementError> {
        let (format, package) = read_authoring_package_with(ctx, path)?;
        Self::new(format, package, fixture, None)
    }

    /// Validate a v3 replacement in the mock-only worker without making it
    /// eligible for import, grants, or device operations in this host.
    pub fn read_candidate(path: &Path, fixture: Option<&Path>) -> Result<Self, ManagementError> {
        let mut snapshot = Self::read(path, fixture)?;
        snapshot.candidate = true;
        Ok(snapshot)
    }

    pub fn read_candidate_with(
        ctx: Option<&crate::PlatformContext>,
        path: &Path,
        fixture: Option<&Path>,
    ) -> Result<Self, ManagementError> {
        let mut snapshot = Self::read_with(ctx, path, fixture)?;
        snapshot.candidate = true;
        Ok(snapshot)
    }

    pub(super) fn new(
        format: PackageFormat,
        package: Vec<u8>,
        fixture: Option<&Path>,
        expected: Option<(&str, &str)>,
    ) -> Result<Self, ManagementError> {
        Ok(Self {
            format,
            package,
            fixture: fixture.map(read_fixture).transpose()?,
            expected: expected.map(|(id, sha256)| (id.into(), sha256.into())),
            candidate: false,
        })
    }

    pub fn check(
        &self,
        log_level: LogLevel,
        cancellation: Option<&OfflineCancellation>,
    ) -> Result<OfflineReport, ManagementError> {
        self.check_using(
            OfflineOptions {
                log_level,
                trace: false,
            },
            offline_worker(cancellation),
        )
    }

    pub fn test(
        &self,
        options: OfflineOptions,
        cancellation: Option<&OfflineCancellation>,
    ) -> Result<OfflineReport, ManagementError> {
        self.test_using(options, offline_worker(cancellation))
    }

    pub fn fault_inject(
        &self,
    ) -> Result<rigpanel_plugin_luau::fault_inject::FaultReport, ManagementError> {
        let fixture = self
            .fixture
            .as_deref()
            .ok_or(ManagementError::ReadFixture)?;
        let package =
            loader::parse(self.format, &self.package).map_err(ManagementError::Package)?;
        let (version, cases) =
            parse_fixture(fixture, &package.manifest().plugin_id).map_err(ManagementError::from)?;
        let fault_cases = cases
            .into_iter()
            .map(|case| rigpanel_plugin_luau::fault_inject::FaultCase {
                key: case.key,
                before: case.before,
                write: case.write,
                reject: case.reject,
                exchanges: case.exchanges,
                inspect_exchanges: case.inspect_exchanges,
            })
            .collect();
        rigpanel_plugin_luau::fault_inject::run_cases(&package, version == 2, fault_cases)
            .map_err(ManagementError::Module)
    }

    #[cfg(feature = "test-fixtures")]
    pub fn check_with_worker(
        &self,
        log_level: LogLevel,
        executable: &Path,
    ) -> Result<OfflineReport, ManagementError> {
        self.check_using(
            OfflineOptions {
                log_level,
                trace: false,
            },
            |body, timeout| host::offline_with_worker(executable, body, timeout),
        )
    }

    #[cfg(feature = "test-fixtures")]
    pub fn test_with_worker(
        &self,
        options: OfflineOptions,
        executable: &Path,
    ) -> Result<OfflineReport, ManagementError> {
        self.test_using(options, |body, timeout| {
            host::offline_with_worker(executable, body, timeout)
        })
    }

    pub(super) fn check_using(
        &self,
        options: OfflineOptions,
        worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
    ) -> Result<OfflineReport, ManagementError> {
        self.run(None, options, worker)
    }

    pub(super) fn test_using(
        &self,
        options: OfflineOptions,
        worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
    ) -> Result<OfflineReport, ManagementError> {
        let fixture = self
            .fixture
            .as_deref()
            .ok_or(ManagementError::ReadFixture)?;
        self.run(Some(fixture), options, worker)
    }

    fn run(
        &self,
        fixture: Option<&[u8]>,
        options: OfflineOptions,
        worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
    ) -> Result<OfflineReport, ManagementError> {
        let report = exchange(self, fixture, options, worker)?;
        if let Some((id, sha256)) = &self.expected {
            let valid = match &report.result {
                OfflineResult::Checked(result) => {
                    &result.plugin_id == id && &result.content_sha256 == sha256
                }
                OfflineResult::Tested(result) => &result.plugin_id == id,
                OfflineResult::Failed(_) => true,
            };
            if !valid {
                return Err(ManagementError::OfflineResponse);
            }
        }
        Ok(report)
    }
}

fn offline_worker(
    cancellation: Option<&OfflineCancellation>,
) -> impl FnOnce(&[u8], Duration) -> Result<String, HostError> {
    move |body, timeout| match cancellation {
        Some(signal) => host::offline_cancellable(body, timeout, signal),
        None => host::offline(body, timeout),
    }
}

fn exchange(
    snapshot: &OfflineSnapshot,
    fixture: Option<&[u8]>,
    options: OfflineOptions,
    worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
) -> Result<OfflineReport, ManagementError> {
    let package = &snapshot.package;
    let flags = (if options.trace { HID_TRACE } else { 0 })
        | (if snapshot.candidate { CANDIDATE } else { 0 });
    let mut body = Vec::with_capacity(WIRE_HEADER + package.len() + fixture.map_or(0, <[u8]>::len));
    body.extend_from_slice(&[
        WIRE_VERSION,
        u8::from(fixture.is_some()),
        match snapshot.format {
            PackageFormat::SingleFile => 0,
            PackageFormat::Zip => 1,
        },
        options.log_level.wire_byte(),
        flags,
    ]);
    body.extend_from_slice(&(package.len() as u32).to_le_bytes());
    body.extend_from_slice(package);
    if let Some(fixture) = fixture {
        body.extend_from_slice(fixture);
    }
    let response = worker(&body, SUPERVISOR_BUDGET).map_err(|error| match error {
        HostError::Cancelled => ManagementError::Cancelled,
        error => ManagementError::Operation(crate::host_error(error)),
    })?;
    let report: OfflineReport =
        serde_json::from_str(&response).map_err(|_| ManagementError::OfflineResponse)?;
    if report.version != WIRE_VERSION
        || !matches!(
            (&report.result, fixture.is_some()),
            (OfflineResult::Checked(_), false)
                | (OfflineResult::Tested(_), true)
                | (OfflineResult::Failed(_), _)
        )
    {
        return Err(ManagementError::OfflineResponse);
    }
    Ok(report)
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
    let deadline = Instant::now() + DEVICE_BUDGET;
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
    let diagnostics = DiagnosticCollector::new(level, options & HID_TRACE != 0);
    let result = evaluate(
        format,
        package,
        fixture,
        options & CANDIDATE != 0,
        deadline,
        &diagnostics,
    )
    .unwrap_or_else(OfflineResult::Failed);
    OfflineReport {
        version: WIRE_VERSION,
        result,
        diagnostics: diagnostics.finish(),
    }
    .encode()
}

fn evaluate(
    format: PackageFormat,
    package: &[u8],
    fixture: Option<&[u8]>,
    _candidate: bool,
    deadline: Instant,
    diagnostics: &DiagnosticCollector,
) -> Result<OfflineResult, OfflineFailure> {
    let package = loader::parse(format, package).map_err(OfflineFailure::Package)?;
    let plugin_id = &package.manifest().plugin_id;
    if let Some(fixture) = fixture {
        let (version, cases) = parse_fixture(fixture, plugin_id)?;
        let cases = run_fixture(&package, version, cases, deadline, diagnostics)?;
        return Ok(OfflineResult::Tested(OfflineTest {
            plugin_id: plugin_id.clone(),
            cases,
        }));
    }

    package
        .preflight_resources(deadline)
        .map_err(|error| match error {
            ResourcePreflightError::TimedOut => OfflineFailure::Module(CapabilityError::TimedOut),
            error => OfflineFailure::Resource(error),
        })?;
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineReport {
    pub version: u8,
    pub result: OfflineResult,
    pub diagnostics: Diagnostics,
}

impl OfflineReport {
    fn encode(mut self) -> Result<String, HostError> {
        let mut text = format!("{{\"version\":{},\"result\":", self.version);
        text.push_str(&wire_json(&self.result)?);
        text.push_str(",\"diagnostics\":");
        let available = host::MAX_REPLY_BYTES
            .checked_sub(text.len() + 1) // closing brace
            .ok_or(HostError::ResponseTooLarge)?;
        let diagnostics = loop {
            let candidate = wire_json(&self.diagnostics)?;
            if candidate.len() <= available {
                break candidate;
            }
            // The core result, envelope and first Trace difference are reserved.
            // The collection slots decide which entries can be released.
            if !(self.diagnostics.shrink_trace()
                || self.diagnostics.shrink_logs()
                || self.diagnostics.shrink_errors())
            {
                return Err(HostError::ResponseTooLarge);
            }
        };
        text.push_str(&diagnostics);
        text.push('}');
        Ok(text)
    }

    pub(super) fn into_check(self) -> Result<OfflineCheck, ManagementError> {
        match self.result {
            OfflineResult::Checked(result) => Ok(result),
            OfflineResult::Failed(error) => Err(error.into()),
            _ => Err(ManagementError::OfflineResponse),
        }
    }

    pub(super) fn into_test(self) -> Result<OfflineTest, ManagementError> {
        match self.result {
            OfflineResult::Tested(result) => Ok(result),
            OfflineResult::Failed(error) => Err(error.into()),
            _ => Err(ManagementError::OfflineResponse),
        }
    }
}

fn wire_json(value: &impl Serialize) -> Result<String, HostError> {
    serde_json::to_string(value).map_err(|_| HostError::InvalidResponse)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum OfflineResult {
    Checked(OfflineCheck),
    Tested(OfflineTest),
    Failed(OfflineFailure),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineCheck {
    pub plugin_id: String,
    pub content_sha256: String,
    pub capabilities: Vec<CapabilityId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<CustomSettingKey>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineTest {
    pub plugin_id: String,
    pub cases: Vec<OfflineCaseResult>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum OfflineFailure {
    Package(LoadError),
    Resource(ResourcePreflightError),
    Module(CapabilityError),
    Fixture,
}

impl From<OfflineFailure> for ManagementError {
    fn from(failure: OfflineFailure) -> Self {
        match failure {
            OfflineFailure::Package(error) => Self::Package(error),
            OfflineFailure::Resource(error) => Self::Resource(error),
            OfflineFailure::Module(error) => Self::Module(error),
            OfflineFailure::Fixture => Self::Fixture,
        }
    }
}

impl std::fmt::Display for OfflineFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        ManagementError::from(*self).fmt(f)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture<C> {
    version: u8,
    cases: Vec<C>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyCase {
    capability: CapabilityId,
    before: Value,
    write: Option<Value>,
    #[serde(default)]
    reject: Vec<Value>,
    exchanges: Vec<Exchange>,
    inspect_exchanges: Option<Vec<Exchange>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectCase {
    target: FixtureTarget,
    before: Value,
    write: Option<Value>,
    #[serde(default)]
    reject: Vec<Value>,
    exchanges: Vec<DirectExchange>,
    inspect_exchanges: Option<Vec<DirectExchange>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureTarget {
    Standard(CapabilityId),
    Custom(String),
}

struct Case {
    key: SettingKey,
    before: Value,
    write: Option<Value>,
    reject: Vec<Value>,
    exchanges: Vec<MockExchange>,
    inspect_exchanges: Option<Vec<MockExchange>>,
}

fn parse_fixture(bytes: &[u8], plugin_id: &str) -> Result<(u8, Vec<Case>), OfflineFailure> {
    #[derive(Deserialize)]
    struct Version {
        version: u8,
    }
    let header = serde_json::from_slice::<Version>(bytes).map_err(|_| OfflineFailure::Fixture)?;
    match header.version {
        1 => {
            let fixture = serde_json::from_slice::<Fixture<LegacyCase>>(bytes)
                .map_err(|_| OfflineFailure::Fixture)?;
            let cases = fixture.cases.into_iter().map(|case| Case {
                key: SettingKey::Standard(case.capability),
                before: case.before,
                write: case.write,
                reject: case.reject,
                exchanges: mock_exchanges(case.exchanges),
                inspect_exchanges: case.inspect_exchanges.map(mock_exchanges),
            });
            Ok((fixture.version, cases.collect()))
        }
        2 => {
            let fixture = serde_json::from_slice::<Fixture<DirectCase>>(bytes)
                .map_err(|_| OfflineFailure::Fixture)?;
            let cases = fixture.cases.into_iter().map(|case| Case {
                key: match case.target {
                    FixtureTarget::Standard(capability) => SettingKey::Standard(capability),
                    FixtureTarget::Custom(id) => SettingKey::Custom(CustomSettingKey {
                        plugin_id: plugin_id.into(),
                        id,
                    }),
                },
                before: case.before,
                write: case.write,
                reject: case.reject,
                exchanges: mock_exchanges(case.exchanges),
                inspect_exchanges: case.inspect_exchanges.map(mock_exchanges),
            });
            Ok((fixture.version, cases.collect()))
        }
        _ => Err(OfflineFailure::Fixture),
    }
}

fn mock_exchanges(exchanges: Vec<impl Into<MockExchange>>) -> Vec<MockExchange> {
    exchanges.into_iter().map(Into::into).collect()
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
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum DirectExchange {
    Query {
        request: Report,
        replies: Vec<Report>,
    },
    Send {
        request: Report,
        #[serde(default)]
        after_ms: u8,
    },
    CleanInputTimeout {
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

impl From<DirectExchange> for MockExchange {
    fn from(exchange: DirectExchange) -> Self {
        match exchange {
            DirectExchange::Query { request, replies } => {
                Exchange::Query { request, replies }.into()
            }
            DirectExchange::Send { request, after_ms } => Self::TimedSend {
                request: request.0,
                after_ms,
            },
            DirectExchange::CleanInputTimeout { request } => {
                Self::CleanInputTimeout { request: request.0 }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum OfflineCaseResult {
    Standard {
        capability: CapabilityId,
        outcome: Result<(), OfflineCaseFailure>,
    },
    Custom {
        custom_setting: CustomSettingKey,
        outcome: Result<(), OfflineCaseFailure>,
    },
}

impl OfflineCaseResult {
    pub fn key(&self) -> SettingKey {
        match self {
            Self::Standard { capability, .. } => SettingKey::Standard(*capability),
            Self::Custom { custom_setting, .. } => SettingKey::Custom(custom_setting.clone()),
        }
    }

    pub fn outcome(&self) -> Result<(), OfflineCaseFailure> {
        match self {
            Self::Standard { outcome, .. } | Self::Custom { outcome, .. } => *outcome,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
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

    fn tag(self) -> &'static str {
        match self {
            Self::Fixture => "fixture",
            Self::Module => "module",
            Self::Read => "read",
            Self::Inspect => "inspect",
            Self::Encode => "encode",
            Self::Boundary => "boundary",
            Self::Write => "write",
            Self::Readback => "readback",
            Self::Exchange => "exchange",
        }
    }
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
        SettingKey::Standard(id) => Ok((
            manifest.descriptor(*id)?.value,
            manifest.required_grant(*id, Operation::Write).is_ok(),
        )),
        SettingKey::Custom(key) => {
            let setting = manifest.custom_setting(key)?;
            Ok((setting.value_spec(), setting.write_grant().is_some()))
        }
    }
}

fn case_value(key: &SettingKey, value: &Value) -> Result<SettingValue, CapabilityError> {
    match key {
        SettingKey::Standard(id) => Ok(SettingValue::Standard(Setting::from_value(*id, value)?)),
        SettingKey::Custom(key) => Ok(SettingValue::Custom {
            key: key.clone(),
            value: CustomValue::try_from(value)?,
        }),
    }
}

fn run_fixture(
    package: &Package,
    version: u8,
    mut cases: Vec<Case>,
    deadline: Instant,
    diagnostics: &DiagnosticCollector,
) -> Result<Vec<OfflineCaseResult>, OfflineFailure> {
    let manifest = package.manifest();
    let keys = manifest
        .descriptors()
        .map(|descriptor| SettingKey::Standard(descriptor.id))
        .chain(custom_keys(manifest).map(SettingKey::Custom));
    if cases.iter().enumerate().any(|(i, case)| {
        case_descriptor(manifest, &case.key).is_err()
            || cases[..i].iter().any(|other| other.key == case.key)
    }) {
        return Err(OfflineFailure::Fixture);
    }

    Ok(keys
        .map(|key| {
            let outcome = cases
                .iter()
                .position(|case| case.key == key)
                .ok_or_else(|| OfflinePhase::Fixture.failure(CapabilityError::InvalidDescriptor))
                .and_then(|i| {
                    let case = cases.swap_remove(i);
                    if version == 2 {
                        run_case(
                            package,
                            case,
                            diagnostics,
                            true,
                            |mock| {
                                LuauControl::new_direct_offline(
                                    package,
                                    mock,
                                    deadline,
                                    diagnostics.clone(),
                                )
                            },
                            |transport| transport.into_inner().is_complete(),
                        )
                    } else {
                        run_case(
                            package,
                            case,
                            diagnostics,
                            false,
                            |mock| {
                                LuauControl::new_offline(
                                    package,
                                    mock,
                                    deadline,
                                    diagnostics.clone(),
                                )
                            },
                            |transport| transport.is_complete(),
                        )
                    }
                });
            match key {
                SettingKey::Standard(capability) => OfflineCaseResult::Standard {
                    capability,
                    outcome,
                },
                SettingKey::Custom(custom_setting) => OfflineCaseResult::Custom {
                    custom_setting,
                    outcome,
                },
            }
        })
        .collect())
}

fn mock(exchanges: Vec<MockExchange>) -> MockHidTransport {
    MockHidTransport::new([1; 8], exchanges)
}

fn run_case<T: HidTransport>(
    package: &Package,
    case: Case,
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
            if observed != desired || control.setting_context(key) != context {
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
