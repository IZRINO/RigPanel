//! RGP2 operation 6, scoped v1. The worker and caller independently enforce
//! the declared keys, trust path, grant generation and physical target.
use super::*;
use crate::direct_grants::{self, Generation};
use rigpanel_plugin_luau::{
    HidTransport, LuauControl, ScopedDirectHidTransport, direct_hid_error, loader::Package,
};

const VERSION: u8 = 1;
const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;

#[derive(Clone)]
pub(super) struct DirectBinding {
    generation: Generation,
    settings: Vec<CapabilityId>,
}

impl DirectBinding {
    pub(super) fn contains(&self, capability: CapabilityId) -> bool {
        self.settings.contains(&capability)
    }

    #[cfg(feature = "test-fixtures")]
    pub(super) fn fixture(capabilities: &[CapabilityId]) -> Self {
        Self {
            generation: Generation::default(),
            settings: capabilities.to_vec(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Key {
    Standard(CapabilityId),
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Stamp {
    Verified(u64),
    DirectHid(Generation),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Body<T> {
    Scoped(Scoped<T>),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scoped<T> {
    version: u8,
    trust: TrustPath,
    keys: Vec<Key>,
    generation: Option<Stamp>,
    outcome: T,
}

impl<T> Body<T> {
    fn new(trust: TrustPath, keys: Vec<Key>, outcome: T, generation: Option<Stamp>) -> Self {
        Self::Scoped(Scoped {
            version: VERSION,
            trust,
            keys,
            generation,
            outcome,
        })
    }

    fn body(self) -> Scoped<T> {
        let Self::Scoped(body) = self;
        body
    }

    #[cfg(test)]
    fn body_mut(&mut self) -> &mut Scoped<T> {
        let Self::Scoped(body) = self;
        body
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Inspect,
    ReadAll {
        epoch: Option<DiscoveryEvidence>,
        target: Option<[u64; 8]>,
    },
    Snapshot {
        target: [u64; 8],
    },
    Commit {
        target: [u64; 8],
        before: Setting,
        desired: Setting,
        context: Option<u64>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Inspection(Inspection),
    Settings(BatchReadback),
    Snapshot(Readback),
    Committed(ApplyResult),
}

#[cfg(test)]
fn target_for(package: &Package) -> Result<host::ExternalTarget<'_>, CapabilityError> {
    host::ExternalTarget::new(&package.manifest().plugin_id, package.content_sha256())
        .map_err(host_error)
}

fn direct_host_error(error: HostError) -> CapabilityError {
    match error {
        HostError::BeforeDispatch(_)
        | HostError::CleanupPending
        | HostError::UnsupportedPlatform
        | HostError::RequestTooLarge => host_error(error),
        _ => CapabilityError::Unconfirmed,
    }
}

/// An IPC failure after dispatch cannot establish whether queries or settings
/// reached a DirectHid target, even for a nominal read.
fn exchange_scoped(
    root: &Path,
    package: &Package,
    trust: TrustPath,
    keys: Vec<Key>,
    generation: Stamp,
    command: Command,
) -> Result<Outcome, CapabilityError> {
    let body = encode(&Body::new(trust, keys.clone(), command, Some(generation)))?;
    let uncertain = if trust == TrustPath::DirectHid {
        CapabilityError::Unconfirmed
    } else {
        CapabilityError::InvalidResponse
    };
    let map_error = match trust {
        TrustPath::Verified => host_error,
        TrustPath::DirectHid => direct_host_error,
    };
    let text = call_worker(root, Entry::External(package), &body, map_error)?;
    let reply = decode::<Body<Result<Outcome, CapabilityError>>>(&text)
        .map_err(|_| uncertain)?
        .body();
    if reply.version != VERSION
        || reply.trust != trust
        || reply.generation != Some(generation)
        || reply.keys != keys
    {
        return Err(uncertain);
    }
    reply.outcome
}

fn direct_details(
    root: &Path,
    package: &Package,
) -> Result<(Generation, plugin_management::PluginPermissions), CapabilityError> {
    direct_grants::current(root, package).map_err(|_| CapabilityError::GrantUnavailable)
}

fn direct_package<'a>(
    root: &Path,
    registry: &'a Registry,
    id: &str,
    sha: &str,
) -> Result<&'a Package, CapabilityError> {
    let target =
        host::ExternalTarget::new(id, sha).map_err(|_| CapabilityError::PermissionDenied)?;
    match control_entry(
        root,
        registry,
        target.plugin_id(),
        Some(target.expected_sha256()),
    )? {
        Entry::External(package) => Ok(package),
        Entry::Bundled(_) => Err(CapabilityError::PermissionDenied),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettingsReadError {
    pub path: TrustPath,
    pub error: CapabilityError,
}

/// This is the only automatic device-page entry. Discovery, home and tray
/// callers continue to use the static dashboard or the Verified-only APIs.
pub fn controls_for_settings(row: &ModelRow) -> Result<Controls, SettingsReadError> {
    let verified_error = |error| SettingsReadError {
        path: TrustPath::Verified,
        error,
    };
    let direct_error = |error| SettingsReadError {
        path: TrustPath::DirectHid,
        error,
    };
    if !row.direct_permissions.settings.read {
        return controls_version(&row.plugin_id, row.content_sha256.as_deref())
            .map_err(verified_error);
    }
    if row.connected_count > 1 {
        return Err(direct_error(CapabilityError::TargetAmbiguous));
    }
    let epoch = row
        .connection_epoch
        .as_ref()
        .filter(|epoch| row.connected_count == 1 && epoch.0.valid_for(1))
        .ok_or_else(|| direct_error(CapabilityError::TargetInvalid))?;
    let root = root().map_err(direct_error)?;
    let registry = Registry::for_id(&plugin_dir(&root), &row.plugin_id);
    let package = direct_package(
        &root,
        &registry,
        &row.plugin_id,
        row.content_sha256
            .as_deref()
            .ok_or_else(|| direct_error(CapabilityError::PermissionDenied))?,
    )
    .map_err(direct_error)?;
    if package.manifest().matches.usb().vid != row.vendor_id
        || package.manifest().matches.usb().pid != row.product_id
    {
        return Err(direct_error(CapabilityError::TargetInvalid));
    }
    let entry = Entry::External(package);
    let _lock = lock(&root, entry, false).map_err(direct_error)?;
    external::recheck(&root, package).map_err(direct_error)?;
    let verified = if row.control_permissions.read {
        Some(read_verified(&root, package, &epoch.0).map_err(verified_error)?)
    } else {
        None
    };
    let target = verified.as_ref().map(|controls| controls.binding.target);
    let direct =
        read_direct(&root, package, Some(epoch.0.clone()), target).map_err(direct_error)?;
    let Some(mut verified) = verified else {
        return Ok(direct);
    };
    if verified.binding.target != direct.binding.target {
        return Err(direct_error(CapabilityError::Unconfirmed));
    }
    verified.binding.direct = direct.binding.direct;
    verified.binding.contexts.extend(direct.binding.contexts);
    verified.direct_permissions = direct.direct_permissions;
    verified.descriptors.extend(direct.descriptors);
    verified.readings.extend(direct.readings);
    verified.writable.extend(direct.writable);
    Ok(verified)
}

fn read_verified(
    root: &Path,
    package: &Package,
    epoch: &DiscoveryEvidence,
) -> Result<Controls, CapabilityError> {
    let entry = Entry::External(package);
    authorize(root, entry, GrantClass::Inspect)?;
    let revision = grant_revision(root, entry)?.ok_or(CapabilityError::PermissionDenied)?;
    let keys = entry.setting_ids().map(Key::Standard).collect();
    let Outcome::Settings(batch) = exchange_scoped(
        root,
        package,
        TrustPath::Verified,
        keys,
        Stamp::Verified(revision.session),
        Command::ReadAll {
            epoch: Some(epoch.clone()),
            target: None,
        },
    )?
    else {
        return Err(CapabilityError::InvalidResponse);
    };
    if !epoch.matches_hid_target(batch.target) {
        return Err(CapabilityError::TargetInvalid);
    }
    controls_from_batch(root, entry, batch)
}

pub fn controls_direct(id: &str, sha256: &str) -> Result<Controls, CapabilityError> {
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), id);
    let package = direct_package(&root, &registry, id, sha256)?;
    let _lock = lock(&root, Entry::External(package), false)?;
    external::recheck(&root, package)?;
    read_direct(&root, package, None, None)
}

fn read_direct(
    root: &Path,
    package: &Package,
    epoch: Option<DiscoveryEvidence>,
    target: Option<[u64; 8]>,
) -> Result<Controls, CapabilityError> {
    let entry = Entry::External(package);
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let settings = direct_grants::support(package).settings;
    if settings.is_empty() {
        return Err(CapabilityError::UnsupportedCapability);
    }
    let keys = settings
        .iter()
        .map(|s| Key::Standard(s.capability))
        .collect();
    let Outcome::Settings(batch) = exchange_scoped(
        root,
        package,
        TrustPath::DirectHid,
        keys,
        Stamp::DirectHid(generation),
        Command::ReadAll {
            epoch: epoch.clone(),
            target,
        },
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    if batch.firmware.is_some()
        || batch.readings.len() != settings.len()
        || epoch.is_some_and(|epoch| !epoch.matches_hid_target(batch.target))
        || target.is_some_and(|expected| batch.target != expected)
    {
        return Err(CapabilityError::Unconfirmed);
    }
    let mut descriptors = Vec::with_capacity(settings.len());
    let mut readings = Vec::with_capacity(settings.len());
    let mut writable = Vec::new();
    let mut contexts = Vec::new();
    for (setting, (id, reading)) in settings.iter().zip(batch.readings) {
        if id != setting.capability {
            return Err(CapabilityError::Unconfirmed);
        }
        descriptors.push(entry.manifest().descriptor(id)?.into());
        let reply = reading?;
        if validate_setting(entry, id, &reply.value, Operation::Read).is_err()
            || (reply.writable
                && !setting
                    .write
                    .is_some_and(|class| grants.settings.permits(class)))
        {
            return Err(CapabilityError::Unconfirmed);
        }
        if reply.writable {
            writable.push(id);
        }
        if let Some(context) = reply.context {
            contexts.push((id, context));
        }
        readings.push((id, Ok(reply.value)));
    }
    Ok(Controls {
        binding: SessionBinding {
            plugin_id: package.manifest().plugin_id.clone(),
            content_sha256: Some(package.content_sha256().into()),
            grant_revision: None,
            target: batch.target,
            contexts,
            direct: Some(DirectBinding {
                generation,
                settings: settings.into_iter().map(|s| s.capability).collect(),
            }),
            active: Arc::new(AtomicBool::new(true)),
        },
        readings,
        firmware: None,
        permissions: ControlPermissions::default(),
        direct_permissions: grants.settings,
        descriptors,
        writable,
        eq_sample_rate_hz: entry.eq_sample_rate(),
    })
}

pub fn inspect_direct(id: &str, sha256: &str) -> Result<Inspection, CapabilityError> {
    let root = root()?;
    let registry = Registry::for_id(&plugin_dir(&root), id);
    let package = direct_package(&root, &registry, id, sha256)?;
    let _lock = lock(&root, Entry::External(package), false)?;
    external::recheck(&root, package)?;
    let (generation, grants) = direct_details(&root, package)?;
    if !grants.inspect {
        return Err(CapabilityError::PermissionDenied);
    }
    let Outcome::Inspection(inspection) = exchange_scoped(
        &root,
        package,
        TrustPath::DirectHid,
        vec![Key::Standard(FIRMWARE)],
        Stamp::DirectHid(generation),
        Command::Inspect,
    )?
    else {
        return Err(CapabilityError::Unconfirmed);
    };
    validate_inspection(package, &inspection).map_err(|_| CapabilityError::Unconfirmed)?;
    Ok(inspection)
}

fn validate_inspection(package: &Package, inspection: &Inspection) -> Result<(), CapabilityError> {
    if inspection.total != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    inspection.validate_view(package.manifest().view(), FIRMWARE)
}

pub(super) fn apply(
    root: &Path,
    entry: Entry<'_>,
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    let Entry::External(package) = entry else {
        return Err(CapabilityError::PermissionDenied);
    };
    let cap = desired.capability();
    let class = direct_write_scope(package, cap)?;
    validate_setting(entry, cap, &expected, Operation::Read)?;
    validate_setting(entry, cap, &desired, Operation::Write)?;
    let _lock = lock(root, entry, false)?;
    binding.check_active()?;
    external::recheck(root, package)?;
    let (generation, grants) = direct_details(root, package)?;
    if !grants.settings.permits(class)
        || !binding
            .direct
            .as_ref()
            .is_some_and(|d| d.contains(cap) && d.generation == generation)
    {
        binding.invalidate();
        return Err(CapabilityError::PermissionDenied);
    }
    let result = apply_with(binding, expected, desired, |command| {
        exchange_scoped(
            root,
            package,
            TrustPath::DirectHid,
            vec![Key::Standard(cap)],
            Stamp::DirectHid(generation),
            command,
        )
    });
    match result {
        Err(CapabilityError::Unconfirmed) => Ok(ApplyResult::Unconfirmed),
        other => other,
    }
}

fn apply_with(
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
    exchange: impl Fn(Command) -> Result<Outcome, CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let result = (|| {
        let target = binding.target;
        let Outcome::Snapshot(fresh) = exchange(Command::Snapshot { target })? else {
            return Err(CapabilityError::Unconfirmed);
        };
        let cap = desired.capability();
        if fresh.value.capability() != cap {
            return Err(CapabilityError::Unconfirmed);
        }
        if fresh.context != binding.read_context(cap) || fresh.value != expected {
            return Err(CapabilityError::ExternalChange);
        }
        if !fresh.writable {
            return Err(CapabilityError::UnsafeWrite);
        }
        if fresh.value == desired {
            return Ok(ApplyResult::AlreadySet);
        }
        let Outcome::Committed(result) = exchange(Command::Commit {
            target,
            before: fresh.value,
            desired,
            context: fresh.context,
        })?
        else {
            return Err(CapabilityError::Unconfirmed);
        };
        Ok(result)
    })();
    if matches!(
        result,
        Err(CapabilityError::Unconfirmed
            | CapabilityError::CleanupPending
            | CapabilityError::TargetInvalid
            | CapabilityError::TargetAmbiguous
            | CapabilityError::PermissionDenied)
            | Ok(ApplyResult::Unconfirmed)
    ) {
        binding.invalidate();
    }
    result
}

fn direct_write_scope(package: &Package, id: CapabilityId) -> Result<GrantClass, CapabilityError> {
    direct_grants::support(package)
        .settings
        .iter()
        .find(|s| s.capability == id)
        .ok_or(CapabilityError::UnsupportedCapability)?
        .write
        .ok_or(CapabilityError::UnsupportedOperation)
}

pub(super) fn worker(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
) -> Result<String, CapabilityError> {
    worker_using(root, plugins, target, text, |package, binding, deadline| {
        let m = package.manifest();
        let session =
            rigpanel_devices::open_direct_hid(m.matches.usb(), m.hid.into(), binding, deadline)
                .map_err(direct_hid_error)?;
        LuauControl::new(
            package,
            ScopedDirectHidTransport::new(session, m.hid, deadline),
            deadline,
        )
    })
}

fn worker_using<T: HidTransport>(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
    open: impl FnOnce(&Package, Option<[u64; 8]>, Instant) -> Result<LuauControl<T>, CapabilityError>,
) -> Result<String, CapabilityError> {
    let deadline = Instant::now() + DEVICE_BUDGET;
    let body = decode::<Body<Command>>(text)?.body();
    let reply = (|| {
        if body.version != VERSION {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let registry = Registry::scan(plugins);
        let package = registry.verify(target)?;
        let entry = Entry::External(package);
        let _lock = lock(root, entry, true)?;
        let guard = || {
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            let live = Registry::scan(plugins);
            let current = live.verify(target)?;
            if current.path() != package.path() {
                return Err(CapabilityError::PermissionDenied);
            }
            authorize_command(root, current, &body)?;
            if Instant::now() >= deadline {
                return Err(CapabilityError::TimedOut);
            }
            Ok(())
        };
        guard()?;
        if body.trust == TrustPath::Verified {
            return run_verified(entry, package, &body, deadline, &guard);
        }
        let binding = request_target(&body.outcome);
        let mut device = open(package, binding, deadline)?;
        guard()?;
        prove_request_target(&body.outcome, &device)?;
        let (_, grants) = direct_details(root, package)?;
        run_direct(entry, &mut device, &body, grants.settings, &guard)
    })();
    encode(&Body::new(body.trust, body.keys, reply, body.generation))
}

fn authorize_command(
    root: &Path,
    package: &Package,
    body: &Scoped<Command>,
) -> Result<(), CapabilityError> {
    let entry = Entry::External(package);
    let (stamp, inspect, settings) = match body.trust {
        TrustPath::DirectHid => {
            let (generation, grants) = direct_details(root, package)?;
            (
                Stamp::DirectHid(generation),
                grants.inspect,
                grants.settings,
            )
        }
        TrustPath::Verified => {
            let revision = grant_revision(root, entry)?.ok_or(CapabilityError::PermissionDenied)?;
            let installed = external::installed(root, package);
            (
                Stamp::Verified(revision.session),
                installed,
                permissions(root, entry, installed)?.1,
            )
        }
    };
    if body.generation != Some(stamp) {
        return Err(CapabilityError::PermissionDenied);
    }
    match &body.outcome {
        Command::Inspect => {
            if !inspect {
                return Err(CapabilityError::PermissionDenied);
            }
            let declared = match body.trust {
                TrustPath::DirectHid => direct_grants::support(package).operations.inspect,
                TrustPath::Verified => external::can_inspect(package),
            };
            if !declared || body.keys.as_slice() != [Key::Standard(FIRMWARE)] {
                return Err(CapabilityError::UnsupportedCapability);
            }
        }
        Command::ReadAll { epoch, target } => {
            if !settings.read {
                return Err(CapabilityError::PermissionDenied);
            }
            let expected: Vec<_> = match body.trust {
                TrustPath::DirectHid => direct_grants::support(package)
                    .settings
                    .into_iter()
                    .map(|s| s.capability)
                    .collect(),
                TrustPath::Verified => entry.setting_ids().collect(),
            };
            if expected.is_empty()
                || body.keys.len() != expected.len()
                || !body
                    .keys
                    .iter()
                    .zip(expected)
                    .all(|(actual, id)| *actual == Key::Standard(id))
            {
                return Err(CapabilityError::UnsupportedCapability);
            }
            if epoch.as_ref().is_some_and(|epoch| !epoch.valid_for(1)) {
                return Err(CapabilityError::TargetInvalid);
            }
            if let Some(target) = target
                && !epoch
                    .as_ref()
                    .is_some_and(|epoch| epoch.matches_hid_target(*target))
            {
                return Err(CapabilityError::TargetInvalid);
            }
        }
        Command::Snapshot { .. } | Command::Commit { .. } => {
            let [Key::Standard(cap)] = body.keys.as_slice() else {
                return Err(CapabilityError::UnsupportedCapability);
            };
            let class = match body.trust {
                TrustPath::DirectHid => direct_write_scope(package, *cap),
                TrustPath::Verified => write_scope(entry, *cap),
            }?;
            if !settings.permits(class) {
                return Err(CapabilityError::PermissionDenied);
            }
            if let Command::Commit {
                before, desired, ..
            } = &body.outcome
            {
                validate_setting(entry, *cap, before, Operation::Read)?;
                validate_setting(entry, *cap, desired, Operation::Write)?;
            }
        }
    }
    Ok(())
}

fn request_target(command: &Command) -> Option<[u64; 8]> {
    match command {
        Command::ReadAll { target, .. } => *target,
        Command::Snapshot { target } | Command::Commit { target, .. } => Some(*target),
        Command::Inspect => None,
    }
}

fn prove_request_target(
    command: &Command,
    device: &dyn DeviceControl,
) -> Result<(), CapabilityError> {
    let binding = device.binding();
    if request_target(command).is_some_and(|expected| expected != binding)
        || matches!(command, Command::ReadAll { epoch: Some(epoch), .. }
            if !epoch.matches_hid_target(binding))
    {
        return Err(CapabilityError::TargetInvalid);
    }
    Ok(())
}

fn run_verified(
    entry: Entry<'_>,
    package: &Package,
    body: &Scoped<Command>,
    deadline: Instant,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let target = request_target(&body.outcome);
    let mut device = external::open(package, target, deadline)?;
    guard()?;
    prove_request_target(&body.outcome, &device)?;
    match &body.outcome {
        Command::Inspect => {
            let inspection = device.inspect()?;
            validate_inspection(package, &inspection)?;
            Ok(Outcome::Inspection(inspection))
        }
        Command::ReadAll { .. } => read_all(entry, &mut device).map(Outcome::Settings),
        Command::Snapshot { .. } => {
            let Key::Standard(cap) = body.keys[0];
            let value = device.read(cap)?;
            readback(entry, cap, &mut device, value, |device, value| {
                device.prepare_write(value)
            })
            .map(Outcome::Snapshot)
        }
        Command::Commit {
            before,
            desired,
            context,
            ..
        } => commit(&mut device, before, desired, *context, guard).map(Outcome::Committed),
    }
}

fn run_direct<T: HidTransport>(
    entry: Entry<'_>,
    device: &mut LuauControl<T>,
    body: &Scoped<Command>,
    permissions: ControlPermissions,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<Outcome, CapabilityError> {
    let result = match &body.outcome {
        Command::Inspect => device.inspect().and_then(|inspection| {
            let Entry::External(package) = entry else {
                return Err(CapabilityError::PermissionDenied);
            };
            validate_inspection(package, &inspection)?;
            Ok(Outcome::Inspection(inspection))
        }),
        Command::ReadAll { .. } => direct_batch(entry, device, &body.keys, permissions),
        Command::Snapshot { .. } => {
            let Key::Standard(cap) = body.keys[0];
            direct_snapshot(entry, device, cap).map(Outcome::Snapshot)
        }
        Command::Commit {
            before,
            desired,
            context,
            ..
        } => direct_commit(entry, device, before, desired, *context, guard).map(Outcome::Committed),
    };
    match result {
        Ok(value) => {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Ok(value)
        }
        // These outcomes prove a usable snapshot was acquired and the
        // settings plan did not run. Cleanup uncertainty always wins.
        Err(error @ (CapabilityError::UnsupportedFirmware | CapabilityError::ExternalChange))
            if !device.setting_may_have_submitted() =>
        {
            device
                .verify_direct_target()
                .and_then(|()| guard())
                .map_err(|error| after_output(error, device.output_may_have_submitted()))?;
            Err(error)
        }
        Err(error) => Err(after_output(error, device.output_may_have_submitted())),
    }
}

fn after_output(error: CapabilityError, possible: bool) -> CapabilityError {
    if possible && error != CapabilityError::CleanupPending {
        CapabilityError::Unconfirmed
    } else {
        error
    }
}

fn direct_batch<T: HidTransport>(
    entry: Entry<'_>,
    device: &mut LuauControl<T>,
    keys: &[Key],
    permissions: ControlPermissions,
) -> Result<Outcome, CapabilityError> {
    let mut readings = Vec::with_capacity(keys.len());
    for &Key::Standard(cap) in keys {
        let value = device.read_in_batch(cap)?;
        validate_setting(entry, cap, &value, Operation::Read)?;
        let context = device.read_context(cap);
        let Entry::External(package) = entry else {
            return Err(CapabilityError::PermissionDenied);
        };
        let writable =
            if direct_write_scope(package, cap).is_ok_and(|class| permissions.permits(class)) {
                let can_encode = device.check_write_encoding(&value).is_ok();
                if can_encode {
                    match device.check_write_support_for(cap) {
                        Ok(()) => true,
                        Err(CapabilityError::UnsupportedFirmware) => false,
                        Err(error) => return Err(error),
                    }
                } else {
                    false
                }
            } else {
                false
            };
        readings.push((
            cap,
            Ok(Readback {
                value,
                writable,
                context,
            }),
        ));
    }
    Ok(Outcome::Settings(BatchReadback {
        target: device.binding(),
        readings,
        firmware: None,
    }))
}

fn direct_snapshot<T: HidTransport>(
    entry: Entry<'_>,
    device: &mut LuauControl<T>,
    cap: CapabilityId,
) -> Result<Readback, CapabilityError> {
    let value = device.read(cap)?;
    validate_setting(entry, cap, &value, Operation::Read)?;
    let context = device.read_context(cap);
    device.check_write_support_for(cap)?;
    let writable = device.check_write_encoding(&value).is_ok();
    Ok(Readback {
        value,
        writable,
        context,
    })
}

fn direct_commit<T: HidTransport>(
    entry: Entry<'_>,
    device: &mut LuauControl<T>,
    before: &Setting,
    desired: &Setting,
    context: Option<u64>,
    guard: &dyn Fn() -> Result<(), CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let cap = desired.capability();
    let current = device.read(cap)?;
    validate_setting(entry, cap, &current, Operation::Read)?;
    if &current != before || device.read_context(cap) != context {
        return Err(CapabilityError::ExternalChange);
    }
    device.check_write_support_for(cap)?;
    device.prepare_direct_write(before, desired)?;
    if before == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    device.write_with_preflight(desired, guard)?;
    let verified = device.read_after_write(cap)?;
    validate_setting(entry, cap, &verified, Operation::Read)?;
    if &verified != desired || device.read_context(cap) != context {
        return Err(CapabilityError::ReadbackMismatch);
    }
    Ok(ApplyResult::Applied)
}

#[cfg(test)]
mod tests;
