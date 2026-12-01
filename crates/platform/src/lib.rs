//! Shared lifecycle for the native panel and diagnostics CLI.
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

mod controls;
mod inspect_wire;
mod presets;
pub use controls::{
    ApplyResult, ControlPermissions, Controls, SessionBinding, apply_setting,
    check_eq_band_encoding, controls, set_control_permission,
};
pub use presets::{
    EqPreset, PresetGroup, delete_user_preset, load_presets, refresh_official_presets,
    save_user_preset,
};
pub use rigpanel_plugin_api::{
    AmplifierMode, CapabilityDescriptor, CapabilityError, CapabilityId, Connection, DigitalFilter,
    EndpointCounts, EqBand, EqCurve, FirmwareVersion, GrantClass, Inspection, Observation,
    ObservedState, Operation, OutputGain, Reason, Setting, ValueSpec,
};
use rigpanel_plugin_api::{BundledPlugin, CapabilityManifest};
use rigpanel_plugin_host::{self as host, BuiltinPlugin, HostError};

type CatalogEntry = (BuiltinPlugin, BundledPlugin);

// Wire slots are permanent. Discovery counts follow catalog order.
const CATALOG: &[CatalogEntry] = &[
    (
        BuiltinPlugin::new(1).unwrap(),
        rigpanel_inzone_h6_air::PLUGIN,
    ),
    (
        BuiltinPlugin::new(2).unwrap(),
        rigpanel_nicehck_pureaural::PLUGIN,
    ),
];
const TIMEOUT: Duration = Duration::from_secs(4);

pub struct Dashboard {
    pub devices: Vec<ModelRow>,
}

/// One candidate per model, not per USB interface. The grant covers the model.
pub struct ModelRow {
    pub name: String,
    pub connection: Connection,
    pub connected_count: usize,
    pub plugin_id: String,
    pub short_name: String,
    pub inspect_capability: CapabilityId,
    pub installed: bool,
    pub connected: bool,
    pub controls_available: bool,
    pub control_permissions: ControlPermissions,
    pub eq_sample_rate_hz: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Worker(CapabilityError),
    DiscoveryFormat,
    CatalogMismatch,
    UnknownPlugin,
    NoConnectedMatch,
    MissingLocalData,
    InvalidGrant,
    ReadGrant,
    RemoveGrant,
    CreateGrantDir,
    SaveGrant,
}

trait Backend {
    fn connected(&self) -> Result<Vec<usize>, PlatformError>;
    fn inspect(&self, plugin: BuiltinPlugin) -> Result<String, CapabilityError>;
}

struct Windows;

impl Backend for Windows {
    fn connected(&self) -> Result<Vec<usize>, PlatformError> {
        let wire = host::discover(TIMEOUT).map_err(|e| PlatformError::Worker(host_error(e)))?;
        serde_json::from_str(&wire).map_err(|_| PlatformError::DiscoveryFormat)
    }

    fn inspect(&self, plugin: BuiltinPlugin) -> Result<String, CapabilityError> {
        host::inspect(plugin, TIMEOUT).map_err(host_error)
    }
}

fn host_error(err: HostError) -> CapabilityError {
    match err {
        HostError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
        HostError::TimedOut => CapabilityError::TimedOut,
        HostError::CleanupPending => CapabilityError::CleanupPending,
        HostError::OperationFailed => CapabilityError::WorkerFailed,
        HostError::InvalidResponse => CapabilityError::InvalidResponse,
        HostError::RequestTooLarge | HostError::ResponseTooLarge => {
            CapabilityError::ResponseTooLarge
        }
        HostError::Exited(_) => CapabilityError::WorkerExited,
        HostError::Io(_) => CapabilityError::WorkerIo,
    }
}

fn grant_root() -> Result<PathBuf, PlatformError> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("RigPanel").join("grants"))
        .ok_or(PlatformError::MissingLocalData)
}

fn grant_path(root: &Path, manifest: &CapabilityManifest) -> PathBuf {
    // The filename comes only from the bundled catalog, never a caller-supplied ID.
    root.join(format!(
        "{}.v{}.enabled",
        manifest.plugin_id, manifest.grant_version
    ))
}

fn granted(path: &Path) -> Result<bool, PlatformError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
        Ok(_) => Err(PlatformError::InvalidGrant),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(PlatformError::ReadGrant),
    }
}

fn lookup(id: &str) -> Result<(usize, &'static CatalogEntry), PlatformError> {
    CATALOG
        .iter()
        .enumerate()
        .find(|(_, (_, plugin))| plugin.manifest.plugin_id == id)
        .ok_or(PlatformError::UnknownPlugin)
}

/// Both sides of RGP1 enforce this before activating the adapter.
/// Each v1 file authorizes one fixed inspection scope.
fn authorize_v1(
    root: &Path,
    (key, plugin): &CatalogEntry,
    capability: CapabilityId,
    op: Operation,
    class: GrantClass,
) -> Result<(), CapabilityError> {
    if (op, class) != (Operation::Read, GrantClass::Inspect) || plugin.manifest.grant_version != 1 {
        return Err(CapabilityError::PermissionDenied);
    }
    if plugin.manifest.required_grant(capability, op)? != class
        || capability != plugin.inspect_capability
    {
        return Err(CapabilityError::UnsupportedCapability);
    }
    // Bind existing consent to these scopes independently of the adapter's current declaration.
    if !matches!(
        (key.get(), plugin.manifest.plugin_id, capability),
        (
            1,
            "sony.inzone-h6-air",
            CapabilityId::AudioEndpointInventory
        ) | (2, "nicehck.pureaural", CapabilityId::DeviceFirmwareVersion)
    ) {
        return Err(CapabilityError::PermissionDenied);
    }
    match granted(&grant_path(root, &plugin.manifest)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CapabilityError::PermissionDenied),
        Err(_) => Err(CapabilityError::GrantUnavailable),
    }
}

struct Platform<B> {
    grants: PathBuf,
    backend: B,
}

impl<B: Backend> Platform<B> {
    fn new(grants: PathBuf, backend: B) -> Self {
        Self { grants, backend }
    }

    fn counts(&self) -> Result<Vec<usize>, PlatformError> {
        let counts = self.backend.connected()?;
        if counts.len() == CATALOG.len() {
            Ok(counts)
        } else {
            Err(PlatformError::CatalogMismatch)
        }
    }

    fn refresh(&self) -> Result<Dashboard, PlatformError> {
        let counts = self.counts()?;
        let mut devices = Vec::new();
        for (entry, count) in CATALOG.iter().zip(counts) {
            let plugin = &entry.1;
            let m = &plugin.manifest;
            let installed = granted(&grant_path(&self.grants, m))?;
            if count == 0 && !installed {
                continue;
            }
            let (controls_available, control_permissions) =
                controls::permissions(&self.grants, entry, installed)
                    .map_err(PlatformError::Worker)?;
            devices.push(ModelRow {
                name: m.device.into(),
                connection: m.matches.connection,
                connected_count: count,
                plugin_id: m.plugin_id.into(),
                short_name: m.short_name.into(),
                inspect_capability: plugin.inspect_capability,
                installed,
                connected: count != 0,
                controls_available,
                control_permissions,
                eq_sample_rate_hz: controls::eq_sample_rate(entry),
            });
        }
        Ok(Dashboard { devices })
    }

    fn inspect(&self, id: &str) -> Result<Inspection, CapabilityError> {
        let (_, entry) = lookup(id).map_err(|_| CapabilityError::UnsupportedCapability)?;
        self.inspect_requested(
            entry,
            entry.1.inspect_capability,
            Operation::Read,
            GrantClass::Inspect,
        )
    }

    fn inspect_requested(
        &self,
        entry: &CatalogEntry,
        capability: CapabilityId,
        op: Operation,
        class: GrantClass,
    ) -> Result<Inspection, CapabilityError> {
        authorize_v1(&self.grants, entry, capability, op, class)?;
        let (key, plugin) = entry;
        let text = self.backend.inspect(*key)?;
        inspect_wire::decode(plugin, text.as_bytes())
    }

    fn set_installed(&self, id: &str, install: bool) -> Result<(), PlatformError> {
        let (index, entry) = lookup(id)?;
        let plugin = &entry.1;
        let _lock = controls::lock_if_controlled(&self.grants, entry, false)
            .map_err(PlatformError::Worker)?;
        let _worker_lock = controls::lock_if_controlled(&self.grants, entry, true)
            .map_err(PlatformError::Worker)?;
        let path = grant_path(&self.grants, &plugin.manifest);
        if !install {
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(PlatformError::RemoveGrant),
            }?;
            return controls::revoke_all(&self.grants, entry);
        }
        if granted(&path)? {
            return Ok(());
        }
        if self.counts()?[index] == 0 {
            return Err(PlatformError::NoConnectedMatch);
        }
        controls::revoke_all(&self.grants, entry)?;
        fs::create_dir_all(&self.grants).map_err(|_| PlatformError::CreateGrantDir)?;
        // Each grant is an empty, versioned file: create_new is the entire commit.
        match fs::File::create_new(&path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && granted(&path)? => Ok(()),
            Err(_) => Err(PlatformError::SaveGrant),
        }
    }
}

/// Blocking operations: run on a background executor, not the GPUI thread.
pub fn refresh() -> Result<Dashboard, PlatformError> {
    Platform::new(grant_root()?, Windows).refresh()
}

pub fn inspect(plugin_id: &str) -> Result<Inspection, CapabilityError> {
    Platform::new(
        grant_root().map_err(|_| CapabilityError::GrantUnavailable)?,
        Windows,
    )
    .inspect(plugin_id)
}

pub fn set_installed(plugin_id: &str, installed: bool) -> Result<(), PlatformError> {
    Platform::new(grant_root()?, Windows).set_installed(plugin_id, installed)
}

/// Embed first in each executable's `main`. No UI or logging before dispatch.
pub fn worker_entry() -> Option<ExitCode> {
    host::worker_entry_with_control(
        || {
            let ids: Vec<_> = CATALOG
                .iter()
                .map(|(_, p)| p.manifest.matches.usb)
                .collect();
            let present = rigpanel_devices::connected_usb(&ids).map_err(|e| e.to_string())?;
            let counts: Vec<_> = ids
                .iter()
                .map(|id| present.iter().filter(|p| *p == id).count())
                .collect();
            serde_json::to_string(&counts).map_err(|e| e.to_string())
        },
        |key| {
            let entry = CATALOG
                .iter()
                .find(|(k, _)| *k == key)
                .ok_or_else(String::new)?;
            inspect_in_worker(&grant_root().map_err(|_| String::new())?, entry)
                // IPC v1 errors have no body or private device identifiers.
                .map_err(|_| String::new())
        },
        |key, body| {
            let entry = CATALOG
                .iter()
                .find(|(k, _)| *k == key)
                .ok_or_else(String::new)?;
            controls::worker(&grant_root().map_err(|_| String::new())?, entry, body)
                .map_err(|_| String::new())
        },
    )
}

fn inspect_in_worker(root: &Path, entry: &CatalogEntry) -> Result<String, CapabilityError> {
    let plugin = &entry.1;
    let _lock = controls::lock_if_controlled(root, entry, true)?;
    authorize_v1(
        root,
        entry,
        plugin.inspect_capability,
        Operation::Read,
        GrantClass::Inspect,
    )?;
    inspect_wire::encode(plugin, &plugin.inspect()?)
}

#[cfg(test)]
mod tests;
