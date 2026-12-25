//! Host-side offline validation client. All Luau evaluation runs in isolated
//! `rigpanel-worker.exe` (`RGP0` op 7 check/test, op 8 fault injection); pixel
//! image decoding (`image-preflight`) stays in `rigpanel-platform` so the
//! runtime worker carries zero image decoder crates.

use super::{ManagementError, read_authoring_package, read_authoring_package_with};
use rigpanel_plugin_api::{
    CapabilityError, DEVICE_BUDGET,
    diagnostics::{Diagnostics, LogLevel},
    fault_report::FaultReport,
};
pub use rigpanel_plugin_host::{
    self as host, HostError, OfflineCancellation,
    protocol::offline_wire::{
        CANDIDATE, HID_TRACE, MAX_FIXTURE_BYTES, OfflineCaseFailure, OfflineCaseResult,
        OfflineCheck, OfflinePhase, OfflineTest, WIRE_HEADER, WIRE_VERSION,
    },
};
use rigpanel_plugin_package::loader::{self, LoadError, PackageFormat, ResourcePreflightError};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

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

    pub fn fault_inject(&self) -> Result<FaultReport, ManagementError> {
        let fixture = self
            .fixture
            .as_deref()
            .ok_or(ManagementError::ReadFixture)?;
        let body = build_request(
            self.format,
            &self.package,
            Some(fixture),
            OfflineOptions {
                log_level: LogLevel::Error,
                trace: false,
            },
            self.candidate,
        );
        let response =
            host::offline_fault_inject(&body, SUPERVISOR_BUDGET).map_err(|error| match error {
                HostError::Cancelled => ManagementError::Cancelled,
                other => ManagementError::Operation(crate::host_error(other)),
            })?;
        serde_json::from_str(&response).map_err(|_| ManagementError::OfflineResponse)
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
        // Run pixel-level image decoding in `rigpanel-platform` so the runtime
        // worker binary carries zero image decoder crates.
        let deadline = Instant::now() + DEVICE_BUDGET;
        match loader::parse(self.format, &self.package) {
            Ok(package) => {
                if let Err(error) = package.preflight_resources(deadline) {
                    let failure = match error {
                        ResourcePreflightError::TimedOut => {
                            OfflineFailure::Module(CapabilityError::TimedOut)
                        }
                        other => OfflineFailure::Resource(other),
                    };
                    return Ok(OfflineReport {
                        version: WIRE_VERSION,
                        result: OfflineResult::Failed(failure),
                        diagnostics: Diagnostics::default(),
                    });
                }
            }
            Err(error) => {
                return Ok(OfflineReport {
                    version: WIRE_VERSION,
                    result: OfflineResult::Failed(OfflineFailure::Package(error)),
                    diagnostics: Diagnostics::default(),
                });
            }
        }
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

fn build_request(
    format: PackageFormat,
    package: &[u8],
    fixture: Option<&[u8]>,
    options: OfflineOptions,
    candidate: bool,
) -> Vec<u8> {
    let flags =
        (if options.trace { HID_TRACE } else { 0 }) | (if candidate { CANDIDATE } else { 0 });
    let mut body = Vec::with_capacity(WIRE_HEADER + package.len() + fixture.map_or(0, <[u8]>::len));
    body.extend_from_slice(&[
        WIRE_VERSION,
        u8::from(fixture.is_some()),
        match format {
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
    body
}

fn exchange(
    snapshot: &OfflineSnapshot,
    fixture: Option<&[u8]>,
    options: OfflineOptions,
    worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
) -> Result<OfflineReport, ManagementError> {
    let body = build_request(
        snapshot.format,
        &snapshot.package,
        fixture,
        options,
        snapshot.candidate,
    );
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineReport {
    pub version: u8,
    pub result: OfflineResult,
    pub diagnostics: Diagnostics,
}

impl OfflineReport {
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum OfflineResult {
    Checked(OfflineCheck),
    Tested(OfflineTest),
    Failed(OfflineFailure),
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
