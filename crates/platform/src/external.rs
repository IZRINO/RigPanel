//! Consent and trusted HID policy for shareable device plugins.
use super::registry::{Entry, Registry, external_hid_policy};
use super::*;
use rigpanel_devices::{HidQueryError, HidSession, open_hid};
use rigpanel_plugin_api::{ExternalHidPolicy, Value, valid_plugin_id};
use rigpanel_plugin_luau::{HidTransport, LuauControl, hid_error, loader::Package};
use std::time::Instant;

const INSPECT: &str = "inspect";
const CONTROL: &str = "control";
const SCOPES: &[&str] = &[INSPECT, "read", "adjust", "onboard"];
pub(super) const PUBLISH_PREFIX: &str = ".rigpanel-publish-";

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    pub(super) package: u64,
    pub(super) settings: u64,
    pub(super) session: u64,
    #[serde(default, skip_serializing_if = "is_initial")]
    pub(super) direct_sequence: u64,
}

fn is_initial(sequence: &u64) -> bool {
    *sequence == 0
}

impl Revision {
    fn advanced(mut self, package: bool, settings: bool) -> Result<Self, PlatformError> {
        let next = |number: u64| number.checked_add(1).ok_or(PlatformError::InvalidGrant);
        if package {
            self.package = next(self.package)?;
        }
        if settings {
            self.settings = next(self.settings)?;
        }
        self.session = next(self.session)?;
        Ok(self)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RevisionRecord {
    prior: Revision,
    publishing: Option<String>,
}

fn revision_path(root: &Path, id: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.external-revision.json")))
}

fn publish_name(name: &str) -> bool {
    name.strip_prefix(PUBLISH_PREFIX).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

pub(super) fn revision(root: &Path, id: &str) -> Result<Revision, PlatformError> {
    let Some(bytes) = read_small_grant(&revision_path(root, id)?, 512)? else {
        return Ok(Revision::default());
    };
    let record: RevisionRecord =
        serde_json::from_slice(&bytes).map_err(|_| PlatformError::InvalidGrant)?;
    let Some(publishing) = record.publishing else {
        return Ok(record.prior);
    };
    if !publish_name(&publishing) {
        return Err(PlatformError::InvalidGrant);
    }
    // Publishing is one same-directory rename. Its source disappears at the
    // same moment the new active package appears. An interrupted save leaves
    // the source in place and keeps the prior revision effective.
    match fs::symlink_metadata(plugin_dir(root).join(publishing)) {
        Ok(_) => Ok(record.prior),
        Err(error) if error.kind() == io::ErrorKind::NotFound => record.prior.advanced(true, true),
        Err(_) => Err(PlatformError::ReadGrant),
    }
}

fn save_revision(root: &Path, id: &str, record: RevisionRecord) -> Result<(), PlatformError> {
    let bytes = serde_json::to_vec(&record).map_err(|_| PlatformError::SaveGrant)?;
    persist_small_grant(root, revision_path(root, id)?, &bytes)
}

pub(super) fn prepare_publish(
    root: &Path,
    id: &str,
    staged: &Path,
) -> Result<Revision, PlatformError> {
    if staged.parent() != Some(plugin_dir(root).as_path()) {
        return Err(PlatformError::SaveGrant);
    }
    let publishing = staged
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|name| publish_name(name))
        .ok_or(PlatformError::SaveGrant)?;
    let prior = revision(root, id)?;
    prior.advanced(true, true)?;
    save_revision(
        root,
        id,
        RevisionRecord {
            prior,
            publishing: Some(publishing.into()),
        },
    )?;
    Ok(prior)
}

pub(super) fn restore_revision(
    root: &Path,
    id: &str,
    prior: Revision,
) -> Result<(), PlatformError> {
    save_revision(
        root,
        id,
        RevisionRecord {
            prior,
            publishing: None,
        },
    )
}

pub(super) fn invalidate_session(root: &Path, id: &str) -> Result<(), PlatformError> {
    restore_revision(root, id, revision(root, id)?.advanced(false, false)?)
}

/// Reserve a number before publishing the atomic DirectHid record. If
/// publication fails the old grant remains active and the number is skipped.
pub(super) fn reserve_direct_grant(root: &Path, id: &str) -> Result<u64, PlatformError> {
    let mut record = revision(root, id)?;
    record.direct_sequence = record
        .direct_sequence
        .checked_add(1)
        .ok_or(PlatformError::InvalidGrant)?;
    restore_revision(root, id, record)?;
    Ok(record.direct_sequence)
}

pub(super) fn installed(root: &Path, package: &Package) -> bool {
    is_permitted(root, package, INSPECT)
}

pub(super) fn is_permitted(root: &Path, package: &Package, scope: &str) -> bool {
    let Ok(path) = grant_path(root, &package.manifest().plugin_id, scope) else {
        return false;
    };
    let Ok(expected) = grant_contents(root, package, scope) else {
        return false;
    };
    read_small_grant(&path, expected.len())
        .is_ok_and(|actual| actual.as_deref() == Some(expected.as_bytes()))
}

pub(super) fn set_permission(
    root: &Path,
    package: &Package,
    scope: &str,
    allow: bool,
) -> Result<(), PlatformError> {
    let path = grant_path(root, &package.manifest().plugin_id, scope)?;
    if !allow {
        return remove_grant(path);
    }
    if is_permitted(root, package, scope) {
        return Ok(());
    }
    persist_small_grant(root, path, grant_contents(root, package, scope)?.as_bytes())
}

pub(super) fn revoke(root: &Path, id: &str) -> Result<(), PlatformError> {
    restore_revision(root, id, revision(root, id)?.advanced(true, true)?)?;
    let inspect = remove_grant(grant_path(root, id, INSPECT)?);
    let control = remove_control_grants(root, id);
    let direct = direct_grants::remove_after_package_revoked(root, id);
    inspect.and(control).and(direct)
}

pub(super) fn revoke_legacy_control(root: &Path, id: &str) -> Result<(), PlatformError> {
    let mut result = Ok(());
    for &scope in SCOPES.iter().filter(|&&scope| scope != INSPECT) {
        if let Err(error) = remove_grant(grant_path(root, id, scope)?) {
            result = Err(error);
        }
    }
    result
}

pub(super) fn revoke_control(root: &Path, id: &str) -> Result<(), PlatformError> {
    restore_revision(root, id, revision(root, id)?.advanced(false, true)?)?;
    remove_control_grants(root, id)
}

fn remove_control_grants(root: &Path, id: &str) -> Result<(), PlatformError> {
    let legacy = revoke_legacy_control(root, id);
    let combined = remove_grant(grant_path(root, id, CONTROL)?);
    legacy.and(combined)
}

pub(super) fn combined_path(root: &Path, id: &str) -> Result<PathBuf, PlatformError> {
    grant_path(root, id, CONTROL)
}

pub(super) fn has_grant_record(root: &Path, id: &str) -> bool {
    direct_grants::exists(root, id)
        || SCOPES.iter().copied().chain([CONTROL]).any(|scope| {
            grant_path(root, id, scope).is_ok_and(|path| fs::symlink_metadata(path).is_ok())
        })
}

pub(super) fn install(root: &Path, package: &Package) -> Result<(), PlatformError> {
    if !installed(root, package) {
        revoke_control(root, &package.manifest().plugin_id)?;
        enable_inspection(root, package)?;
    }
    Ok(())
}

pub(super) fn enable_inspection(root: &Path, package: &Package) -> Result<(), PlatformError> {
    set_permission(root, package, INSPECT, true)
}

fn remove_grant(path: PathBuf) -> Result<(), PlatformError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PlatformError::RemoveGrant),
    }
}

fn grant_path(root: &Path, id: &str, scope: &str) -> Result<PathBuf, PlatformError> {
    if !valid_plugin_id(id) || (scope != CONTROL && !SCOPES.contains(&scope)) {
        return Err(PlatformError::UnknownPlugin);
    }
    Ok(root.join(format!("{id}.external.{scope}.grant")))
}

fn grant_contents(root: &Path, package: &Package, scope: &str) -> Result<String, PlatformError> {
    let m = package.manifest();
    let revision = revision(root, &m.plugin_id)?;
    let number = if scope == INSPECT {
        revision.package
    } else {
        revision.settings
    };
    let version = if number == 0 { 1 } else { 2 };
    let mut contents = format!(
        "RigPanel-Luau-Grant-{version}\n{}\n{}\n{}\n{scope}\n",
        m.plugin_id,
        m.grant_version,
        package.content_sha256()
    );
    if number != 0 {
        use std::fmt::Write as _;
        let _ = writeln!(contents, "{number}");
    }
    Ok(contents)
}

pub(super) fn can_inspect(package: &Package) -> bool {
    external_hid_policy(package)
        .is_some_and(|policy| (policy.read_request)(CapabilityId::DeviceFirmwareVersion).is_some())
        && package
            .manifest()
            .view()
            .required_grant(CapabilityId::DeviceFirmwareVersion, Operation::Read)
            == Ok(GrantClass::Inspect)
}

pub(super) fn recheck(root: &Path, package: &Package) -> Result<(), CapabilityError> {
    let target = host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
        .map_err(host_error)?;
    let registry = Registry::scan(&plugin_dir(root));
    let current = registry.verify(target)?;
    if current.path() != package.path() {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

pub(super) fn inspect_in_worker(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
) -> Result<Inspection, CapabilityError> {
    let deadline = Instant::now() + controls::DEVICE_BUDGET;
    let registry = Registry::scan(plugins);
    let package = registry.verify(target)?;
    if !installed(root, package) {
        return Err(CapabilityError::PermissionDenied);
    }
    let _lock = controls::lock(root, Entry::External(package), true)?;
    let live = Registry::scan(plugins);
    live.verify(target)?;
    if !installed(root, package) {
        return Err(CapabilityError::PermissionDenied);
    }
    if !can_inspect(package) {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let mut control = open(package, None, deadline)?;
    let report = control.inspect()?;
    report.validate_view(
        package.manifest().view(),
        CapabilityId::DeviceFirmwareVersion,
    )?;
    Ok(report)
}

pub(super) fn open(
    package: &Package,
    target: Option<[u64; 8]>,
    deadline: Instant,
) -> Result<LuauControl<VerifiedTransport>, CapabilityError> {
    let policy = external_hid_policy(package).ok_or(CapabilityError::UnsupportedCapability)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(CapabilityError::TimedOut);
    }
    let m = package.manifest();
    let session = open_hid(m.matches.usb(), m.hid.into(), target, remaining).map_err(hid_error)?;
    LuauControl::new(
        package,
        VerifiedTransport {
            session,
            policy,
            current: None,
            observed: None,
            firmware: None,
            firmware_declared: m
                .view()
                .required_grant(CapabilityId::DeviceFirmwareVersion, Operation::Read)
                == Ok(GrantClass::Inspect),
        },
        deadline,
    )
}

pub(super) struct VerifiedTransport {
    session: HidSession,
    policy: ExternalHidPolicy,
    current: Option<CapabilityId>,
    observed: Option<Value>,
    firmware: Option<FirmwareVersion>,
    firmware_declared: bool,
}

impl HidTransport for VerifiedTransport {
    fn binding(&self) -> [u64; 8] {
        self.session.binding()
    }

    fn begin_read(&mut self, capability: CapabilityId) {
        self.current = Some(capability);
        self.observed = None;
    }

    fn check_query(&self, capability: CapabilityId, request: &[u8]) -> Result<(), CapabilityError> {
        if self.current == Some(capability)
            && (self.policy.read_request)(capability)
                .is_some_and(|expected| (self.policy.matches_report)(request, &expected))
        {
            return Ok(());
        }
        Err(CapabilityError::PermissionDenied)
    }

    fn query(
        &mut self,
        request: &[u8],
        accepts: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        let capability = self.current.ok_or(HidQueryError::InvalidReport)?;
        self.check_query(capability, request)
            .map_err(|_| HidQueryError::InvalidReport)?;
        self.observed = None;
        let decode = self.policy.decode_read;
        let reply = self.session.query(request, |reply| {
            decode(capability, reply).is_some() && accepts(reply)
        })?;
        self.observed = decode(capability, &reply);
        if capability == CapabilityId::DeviceFirmwareVersion {
            self.firmware = self
                .observed
                .as_ref()
                .and_then(|v| FirmwareVersion::try_from(v).ok());
        }
        Ok(reply)
    }

    fn check_read_value(
        &self,
        capability: CapabilityId,
        value: &Value,
        context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        if self.current == Some(capability)
            && context.is_none()
            && self.observed.as_ref() == Some(value)
        {
            return Ok(());
        }
        Err(CapabilityError::InvalidResponse)
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        if self.firmware.is_none() {
            let capability = CapabilityId::DeviceFirmwareVersion;
            let request = self
                .firmware_declared
                .then(|| (self.policy.read_request)(capability))
                .flatten()
                .ok_or(CapabilityError::PermissionDenied)?;
            let decode = self.policy.decode_read;
            let report = self
                .session
                .query(&request, |reply| decode(capability, reply).is_some())
                .map_err(hid_error)?;
            self.firmware = decode(capability, &report)
                .as_ref()
                .and_then(|v| FirmwareVersion::try_from(v).ok());
        }
        if self
            .firmware
            .as_ref()
            .is_some_and(self.policy.supported_firmware)
        {
            Ok(())
        } else {
            Err(CapabilityError::UnsupportedFirmware)
        }
    }

    fn check_write(
        &self,
        setting: &Setting,
        context: Option<u64>,
        frames: &[Vec<u8>],
    ) -> Result<(), CapabilityError> {
        if context.is_none() && (self.policy.permits_write)(setting, frames) {
            Ok(())
        } else {
            Err(CapabilityError::UnsafeWrite)
        }
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        if !self
            .firmware
            .as_ref()
            .is_some_and(self.policy.supported_firmware)
        {
            return Err(HidQueryError::InvalidReport);
        }
        self.session.send(request)
    }
}
