use super::*;
use rigpanel_plugin_api::DeviceControl;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{File, OpenOptions, TryLockError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const CONTROL_VERSION: u16 = 2;
const DEVICE_BUDGET: Duration = Duration::from_millis(3400);

type OpenDevice = fn(Option<[u64; 8]>, Duration) -> Result<Box<dyn DeviceControl>, CapabilityError>;

struct Profile {
    slot: u8,
    plugin_id: &'static str,
    scopes: &'static [(CapabilityId, GrantClass)],
    eq_sample_rate_hz: u32,
    open: OpenDevice,
}

const PUREAURAL: Profile = Profile {
    slot: 2,
    plugin_id: "nicehck.pureaural",
    scopes: &[
        (CapabilityId::AudioDeviceVolume, GrantClass::Adjust),
        (CapabilityId::AudioOutputGain, GrantClass::Adjust),
        (CapabilityId::AudioAmplifierMode, GrantClass::Adjust),
        (CapabilityId::AudioDigitalFilter, GrantClass::Adjust),
        (CapabilityId::AudioMicGain, GrantClass::Adjust),
        (CapabilityId::AudioChannelBalance, GrantClass::Adjust),
        (CapabilityId::AudioPeq, GrantClass::Onboard),
    ],
    eq_sample_rate_hz: 96_000,
    open: |target, timeout| {
        Ok(Box::new(rigpanel_nicehck_pureaural::open_control(
            target, timeout,
        )?))
    },
};

fn profile((slot, plugin): &CatalogEntry) -> Option<&'static Profile> {
    (*slot == BuiltinPlugin::new(PUREAURAL.slot).unwrap()
        && plugin.manifest.plugin_id == PUREAURAL.plugin_id)
        .then_some(&PUREAURAL)
}

pub(super) fn eq_sample_rate(entry: &CatalogEntry) -> Option<u32> {
    profile(entry).map(|p| p.eq_sample_rate_hz)
}

#[derive(Clone)]
pub struct SessionBinding {
    plugin_id: &'static str,
    target: [u64; 8],
    contexts: Vec<(CapabilityId, u64)>,
    active: Arc<AtomicBool>,
}

impl SessionBinding {
    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        self.contexts
            .iter()
            .find_map(|&(id, context)| (id == capability).then_some(context))
    }

    fn check_active(&self) -> Result<(), CapabilityError> {
        if self.active.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(CapabilityError::TargetInvalid)
        }
    }

    fn invalidate(&self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlPermissions {
    pub read: bool,
    pub adjust: bool,
    pub onboard: bool,
}

impl ControlPermissions {
    fn permits(self, scope: GrantClass) -> bool {
        match scope {
            GrantClass::Inspect => self.read,
            GrantClass::Adjust => self.read && self.adjust,
            GrantClass::Onboard => self.read && self.onboard,
            GrantClass::SampleMic => false,
        }
    }
}

pub struct Controls {
    pub binding: SessionBinding,
    pub readings: Vec<(CapabilityId, Result<Setting, CapabilityError>)>,
    pub permissions: ControlPermissions,
    pub descriptors: Vec<&'static CapabilityDescriptor>,
    pub writable: Vec<CapabilityId>,
    pub eq_sample_rate_hz: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyResult {
    Applied,
    AlreadySet,
    Unconfirmed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Bind,
    Read {
        target: [u64; 8],
        capability: CapabilityId,
    },
    Commit {
        target: [u64; 8],
        before: Setting,
        desired: Setting,
        context: Option<u64>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Readback {
    value: Setting,
    writable: bool,
    context: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Binding([u64; 8]),
    Read(Readback),
    Committed(ApplyResult),
}

// The outer result covers IPC. A validated worker error on a Commit
// proves the operation ended before the first settings report.
type Exchange = Result<Result<Reply, CapabilityError>, CapabilityError>;

fn decode<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, CapabilityError> {
    let body = serde_json::from_str(text).map_err(|_| CapabilityError::InvalidResponse)?;
    if encode(&body)? != text {
        return Err(CapabilityError::InvalidResponse);
    }
    Ok(body)
}

fn encode<T: Serialize>(value: &T) -> Result<String, CapabilityError> {
    serde_json::to_string(value).map_err(|_| CapabilityError::InvalidResponse)
}

fn scope_suffix(class: GrantClass) -> Result<&'static str, CapabilityError> {
    match class {
        GrantClass::Inspect => Ok("read"),
        GrantClass::Adjust => Ok("adjust"),
        GrantClass::Onboard => Ok("onboard"),
        GrantClass::SampleMic => Err(CapabilityError::UnsupportedOperation),
    }
}

fn permission_path(
    root: &Path,
    plugin: &BundledPlugin,
    class: GrantClass,
) -> Result<PathBuf, CapabilityError> {
    let suffix = scope_suffix(class)?;
    Ok(root.join(format!(
        "{}.controls.v{CONTROL_VERSION}.{suffix}.enabled",
        plugin.manifest.plugin_id
    )))
}

fn is_permitted(
    root: &Path,
    plugin: &BundledPlugin,
    class: GrantClass,
) -> Result<bool, CapabilityError> {
    granted(&permission_path(root, plugin, class)?).map_err(|_| CapabilityError::GrantUnavailable)
}

const CONTROL_CLASSES: [GrantClass; 3] =
    [GrantClass::Inspect, GrantClass::Adjust, GrantClass::Onboard];

pub(super) fn permissions(
    root: &Path,
    entry: &CatalogEntry,
    installed: bool,
) -> Result<(bool, ControlPermissions), CapabilityError> {
    let supported = profile(entry).is_some();
    if !supported || !installed {
        return Ok((supported, ControlPermissions::default()));
    }
    let plugin = &entry.1;
    Ok((
        supported,
        ControlPermissions {
            read: is_permitted(root, plugin, GrantClass::Inspect)?,
            adjust: is_permitted(root, plugin, GrantClass::Adjust)?,
            onboard: is_permitted(root, plugin, GrantClass::Onboard)?,
        },
    ))
}

pub(super) fn lock(
    root: &Path,
    entry: &CatalogEntry,
    from_worker: bool,
) -> Result<File, CapabilityError> {
    let directory = root
        .parent()
        .ok_or(CapabilityError::GrantUnavailable)?
        .join("locks");
    fs::create_dir_all(&directory).map_err(|_| CapabilityError::GrantUnavailable)?;
    let domain = if from_worker { "worker" } else { "host" };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{}.{}.lock", entry.1.manifest.plugin_id, domain)))
        .map_err(|_| CapabilityError::GrantUnavailable)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => CapabilityError::Busy,
        TryLockError::Error(_) => CapabilityError::GrantUnavailable,
    })?;
    Ok(file)
}

pub(super) fn lock_if_controlled(
    root: &Path,
    entry: &CatalogEntry,
    from_worker: bool,
) -> Result<Option<File>, CapabilityError> {
    profile(entry)
        .map(|_| lock(root, entry, from_worker))
        .transpose()
}

pub(super) fn revoke_all(root: &Path, entry: &CatalogEntry) -> Result<(), PlatformError> {
    if profile(entry).is_some() {
        for class in CONTROL_CLASSES {
            let path =
                permission_path(root, &entry.1, class).map_err(|_| PlatformError::RemoveGrant)?;
            match fs::remove_file(path) {
                Ok(()) => (),
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return Err(PlatformError::RemoveGrant),
            }
        }
    }
    Ok(())
}

fn find(id: &str) -> Result<(&'static CatalogEntry, &'static Profile), CapabilityError> {
    let (_, entry) = lookup(id).map_err(|_| CapabilityError::UnsupportedCapability)?;
    let profile = profile(entry).ok_or(CapabilityError::UnsupportedCapability)?;
    Ok((entry, profile))
}

fn root() -> Result<PathBuf, CapabilityError> {
    grant_root().map_err(|_| CapabilityError::GrantUnavailable)
}

pub fn set_control_permission(
    id: &str,
    class: GrantClass,
    allow: bool,
) -> Result<(), CapabilityError> {
    let (entry, _) = find(id)?;
    let root = root()?;
    let _lock = lock(&root, entry, false)?;
    let _worker_lock = lock(&root, entry, true)?;
    let plugin = &entry.1;
    let path = permission_path(&root, plugin, class)?;
    if !allow {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(CapabilityError::GrantUnavailable),
        };
    }
    require_installed(&root, plugin)?;
    if is_permitted(&root, plugin, class)? {
        return Ok(());
    }
    File::create_new(path)
        .map(drop)
        .map_err(|_| CapabilityError::GrantUnavailable)
}

fn require_installed(root: &Path, plugin: &BundledPlugin) -> Result<(), CapabilityError> {
    if !granted(&grant_path(root, &plugin.manifest))
        .map_err(|_| CapabilityError::GrantUnavailable)?
    {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

fn authorize(root: &Path, entry: &CatalogEntry, class: GrantClass) -> Result<(), CapabilityError> {
    require_installed(root, &entry.1)?;
    if !permissions(root, entry, true)?.1.permits(class) {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

fn validate_setting(
    entry: &CatalogEntry,
    capability: CapabilityId,
    setting: &Setting,
) -> Result<(), CapabilityError> {
    if setting.capability() != capability {
        return Err(CapabilityError::InvalidResponse);
    }
    entry
        .1
        .manifest
        .descriptor(capability)?
        .value
        .validate(&setting.to_value())
}

fn write_scope(
    entry: &CatalogEntry,
    profile: &Profile,
    capability: CapabilityId,
) -> Result<GrantClass, CapabilityError> {
    let (_, class) = profile
        .scopes
        .iter()
        .find(|(known, _)| *known == capability)
        .ok_or(CapabilityError::UnsupportedCapability)?;
    let manifest = &entry.1.manifest;
    if manifest.required_grant(capability, Operation::Read)? != GrantClass::Inspect
        || manifest.required_grant(capability, Operation::Write)? != *class
    {
        return Err(CapabilityError::InvalidDescriptor);
    }
    Ok(*class)
}

fn exchange(entry: &CatalogEntry, request: &Request) -> Exchange {
    let envelope = host::control(entry.0, &encode(request)?, TIMEOUT).map_err(host_error)?;
    decode(&envelope)
}

pub fn controls(id: &str) -> Result<Controls, CapabilityError> {
    let (entry, profile) = find(id)?;
    let root = root()?;
    let _lock = lock(&root, entry, false)?;
    authorize(&root, entry, GrantClass::Inspect)?;
    let Reply::Binding(target) = exchange(entry, &Request::Bind)?? else {
        return Err(CapabilityError::InvalidResponse);
    };
    let mut descriptors = Vec::with_capacity(profile.scopes.len());
    let mut readings = Vec::with_capacity(profile.scopes.len());
    let mut writable = Vec::new();
    let mut contexts = Vec::new();
    for &(capability, _) in profile.scopes {
        descriptors.push(entry.1.manifest.descriptor(capability)?);
        let reply = match read(entry, target, capability) {
            Err(error @ (CapabilityError::CleanupPending | CapabilityError::TargetInvalid)) => {
                return Err(error);
            }
            reply => reply,
        };
        let reading = reply.map(|readback| {
            if readback.writable {
                writable.push(capability);
            }
            if let Some(context) = readback.context {
                contexts.push((capability, context));
            }
            readback.value
        });
        readings.push((capability, reading));
    }
    Ok(Controls {
        binding: SessionBinding {
            plugin_id: entry.1.manifest.plugin_id,
            target,
            contexts,
            active: Arc::new(AtomicBool::new(true)),
        },
        readings,
        permissions: permissions(&root, entry, true)?.1,
        descriptors,
        writable,
        eq_sample_rate_hz: profile.eq_sample_rate_hz,
    })
}

fn read(
    entry: &CatalogEntry,
    target: [u64; 8],
    capability: CapabilityId,
) -> Result<Readback, CapabilityError> {
    let Reply::Read(readback) = exchange(entry, &Request::Read { target, capability })?? else {
        return Err(CapabilityError::InvalidResponse);
    };
    validate_setting(entry, capability, &readback.value)?;
    Ok(readback)
}

pub fn apply_setting(
    binding: &SessionBinding,
    expected: Setting,
    desired: Setting,
) -> Result<ApplyResult, CapabilityError> {
    let (entry, profile) = find(binding.plugin_id)?;
    let root = root()?;
    let capability = desired.capability();
    validate_setting(entry, capability, &expected)?;
    validate_setting(entry, capability, &desired)?;
    let scope = write_scope(entry, profile, capability)?;
    let _lock = lock(&root, entry, false)?;
    binding.check_active()?;
    authorize(&root, entry, scope)?;
    let result = read(entry, binding.target, capability).and_then(|fresh| {
        if fresh.context != binding.read_context(capability) {
            return Err(CapabilityError::ExternalChange);
        }
        let context = fresh.context;
        apply_from_snapshot(expected, desired, fresh, |before, desired| {
            exchange(
                entry,
                &Request::Commit {
                    target: binding.target,
                    before,
                    desired,
                    context,
                },
            )
        })
    });
    if matches!(
        result,
        Err(CapabilityError::CleanupPending | CapabilityError::TargetInvalid)
            | Ok(ApplyResult::Unconfirmed)
    ) {
        binding.invalidate();
    }
    result
}

fn apply_from_snapshot(
    expected: Setting,
    desired: Setting,
    fresh: Readback,
    dispatch: impl FnOnce(Setting, Setting) -> Exchange,
) -> Result<ApplyResult, CapabilityError> {
    if fresh.value != desired && fresh.value != expected {
        return Err(CapabilityError::ExternalChange);
    }
    if !fresh.writable {
        return Err(CapabilityError::UnsafeWrite);
    }
    if fresh.value == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    match dispatch(fresh.value, desired) {
        Ok(Ok(Reply::Committed(outcome))) => Ok(outcome),
        Ok(Err(error)) => Err(error),
        Err(CapabilityError::CleanupPending) => Err(CapabilityError::CleanupPending),
        _ => Ok(ApplyResult::Unconfirmed),
    }
}

pub(super) fn worker(
    root: &Path,
    entry: &CatalogEntry,
    text: &str,
) -> Result<String, CapabilityError> {
    let request = decode(text)?;
    encode(&handle(root, entry, request))
}

fn handle(root: &Path, entry: &CatalogEntry, request: Request) -> Result<Reply, CapabilityError> {
    let profile = profile(entry).ok_or(CapabilityError::UnsupportedCapability)?;
    authorize(root, entry, GrantClass::Inspect)?;
    let _lock = lock(root, entry, true)?;
    authorize(root, entry, GrantClass::Inspect)?;
    match request {
        Request::Bind => {
            let device = (profile.open)(None, DEVICE_BUDGET)?;
            Ok(Reply::Binding(device.binding()))
        }
        Request::Read { target, capability } => {
            write_scope(entry, profile, capability)?;
            let mut device = (profile.open)(Some(target), DEVICE_BUDGET)?;
            let value = device.read(capability)?;
            validate_setting(entry, capability, &value)?;
            let context = device.read_context(capability);
            let writable = device.prepare_write(&value).is_ok();
            Ok(Reply::Read(Readback {
                value,
                writable,
                context,
            }))
        }
        Request::Commit {
            target,
            before,
            desired,
            context,
        } => {
            let capability = desired.capability();
            let class = write_scope(entry, profile, capability)?;
            validate_setting(entry, capability, &before)?;
            validate_setting(entry, capability, &desired)?;
            authorize(root, entry, class)?;
            let mut device = (profile.open)(Some(target), DEVICE_BUDGET)?;
            let result = commit(&mut *device, &before, &desired, context, || {
                authorize(root, entry, class)
            })?;
            Ok(Reply::Committed(result))
        }
    }
}

fn commit(
    device: &mut dyn DeviceControl,
    before: &Setting,
    desired: &Setting,
    context: Option<u64>,
    authorize_write: impl FnOnce() -> Result<(), CapabilityError>,
) -> Result<ApplyResult, CapabilityError> {
    let capability = desired.capability();
    let current = device.read(capability)?;
    if &current != before || device.read_context(capability) != context {
        return Err(CapabilityError::ExternalChange);
    }
    device.prepare_write(before)?;
    if before == desired {
        return Ok(ApplyResult::AlreadySet);
    }
    device.prepare_write(desired)?;
    authorize_write()?;
    if device.write(desired).is_ok()
        && device
            .read(capability)
            .as_ref()
            .is_ok_and(|value| value == desired)
        && device.read_context(capability) == context
    {
        return Ok(ApplyResult::Applied);
    }
    // TTGK replies do not identify the write that caused the state. A failed
    // batch may also leave pending changes that a read cannot reveal.
    Ok(ApplyResult::Unconfirmed)
}

#[cfg(test)]
mod tests;
