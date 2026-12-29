//! Blocking plugin management APIs. Discovery and import only parse inert data.
use super::plugin_sources::{SourceIdentity, SourceKind};
use super::{PlatformError, Registry, controls, external, grant_root, host_error, plugin_dir};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, Connection, DeviceCategory, ExternalMatch, PowerSource,
};
use rigpanel_plugin_host::{self as host, HostError};
use rigpanel_plugin_package::loader::{self, Package, PackageFormat, Scan};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub use rigpanel_plugin_api::HidCollectionSpec;
pub use rigpanel_plugin_api::diagnostics::{
    Diagnostics, ExchangeKind, Frame, LogLevel, MatchOutcome, SourceLocation, TraceEvent, TraceKind,
};
pub use rigpanel_plugin_api::fault_report::{FaultFinding, FaultKind, FaultReport, FaultViolation};
pub use rigpanel_plugin_package::loader::LoadError;
use rigpanel_plugin_package::loader::ResourcePreflightError;

pub(crate) mod offline;
pub use offline::{
    OfflineCancellation, OfflineCaseFailure, OfflineCaseResult, OfflineCheck, OfflineFailure,
    OfflineOptions, OfflinePhase, OfflineReport, OfflineResult, OfflineSnapshot, OfflineTest,
};
mod template;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManagementError {
    LocalData,
    Busy,
    Package(LoadError),
    Changed,
    PluginUnavailable,
    PluginDirectory,
    SavePackage,
    DeletePackage,
    DeletePackageAfterRevocation,
    InvalidTemplate,
    SaveTemplate,
    Grant,
    ReadFixture,
    FixtureTooLarge,
    Fixture,
    Resource(ResourcePreflightError),
    Module(CapabilityError),
    OfflineResponse,
    Operation(CapabilityError),
    Cancelled,
}

impl ManagementError {
    pub fn cleanup_pending(self) -> bool {
        self == Self::Operation(CapabilityError::CleanupPending)
    }
}

impl std::fmt::Display for ManagementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match *self {
            Self::LocalData => "找不到当前用户的本地应用数据目录",
            Self::Busy => "插件正忙，请等当前操作结束后重试",
            Self::Package(error) => load_error_message(error),
            Self::Changed => "插件目录或所选包已变化，请刷新后重试",
            Self::PluginUnavailable => "所选插件已移除或当前包无效，请刷新列表检查",
            Self::PluginDirectory => "无法安全打开插件目录",
            Self::SavePackage => "无法保存插件包",
            Self::DeletePackage => "无法删除所选插件包",
            Self::DeletePackageAfterRevocation => "操作授权已撤销。无法删除所选插件包",
            Self::InvalidTemplate => "请填写有效的设备名称和 VID/PID",
            Self::SaveTemplate => "无法保存插件模板或类型声明",
            Self::Grant => "无法读取或保存操作授权",
            Self::ReadFixture => "无法读取夹具 JSON 文件",
            Self::FixtureTooLarge => "夹具 JSON 超过 512 KiB",
            Self::Fixture => "夹具 JSON 格式、版本或能力清单有误",
            Self::Resource(ResourcePreflightError::InvalidImage) => {
                "包内设备图的格式、静态帧或尺寸不符合要求"
            }
            Self::Resource(ResourcePreflightError::ImageDecode) => {
                "无法在规定的内存上限内完整解码包内设备图"
            }
            Self::Resource(ResourcePreflightError::Model(error)) => {
                return write!(f, "包内 3D 设备模型不符合要求（{error}）");
            }
            Self::Resource(ResourcePreflightError::EqPresets(error)) => {
                return write!(f, "包内均衡器预设不符合要求（{error}）");
            }
            Self::Resource(ResourcePreflightError::TimedOut) => "包内资源预检超时",
            Self::Module(error) => return write!(f, "Luau 模块检查失败（{error}）"),
            Self::OfflineResponse => "无法识别离线工作进程的回复",
            Self::Operation(CapabilityError::TargetInvalid) => "请连接要授权的设备后重试",
            Self::Operation(CapabilityError::TargetAmbiguous) => {
                "连接了多台匹配的设备，请只保留一台后重试"
            }
            Self::Operation(CapabilityError::UnsupportedCapability) => {
                "该插件没有当前可授权的实机操作"
            }
            Self::Operation(CapabilityError::TimedOut) => "工作进程超时",
            Self::Operation(error) => return write!(f, "{error}"),
            Self::Cancelled => "已停止离线操作",
        })
    }
}

impl std::error::Error for ManagementError {}

impl From<LoadError> for ManagementError {
    fn from(value: LoadError) -> Self {
        Self::Package(value)
    }
}

impl From<CapabilityError> for ManagementError {
    fn from(value: CapabilityError) -> Self {
        match value {
            CapabilityError::Busy => Self::Busy,
            CapabilityError::GrantUnavailable => Self::Grant,
            error => Self::Operation(error),
        }
    }
}

impl From<PlatformError> for ManagementError {
    fn from(value: PlatformError) -> Self {
        match value {
            PlatformError::Worker(error) => error.into(),
            PlatformError::NoConnectedMatch => CapabilityError::TargetInvalid.into(),
            PlatformError::MissingLocalData => Self::LocalData,
            _ => Self::Grant,
        }
    }
}

pub fn load_error_message(error: LoadError) -> &'static str {
    match error {
        LoadError::Io => "无法读取插件文件或目录",
        LoadError::UnsupportedFormat => "请选择 .rgp.luau 或 .rgp 插件包",
        LoadError::UnsafeFile => "插件文件和目录必须是普通本地文件或目录",
        LoadError::PackageTooLarge => "插件包或目录超过字节数或条目数上限",
        LoadError::InvalidManifest => "插件清单无效，或使用了不支持的版本",
        LoadError::InvalidSource => "插件脚本不是有效的 UTF-8",
        LoadError::InvalidZip => "ZIP 结构损坏或不受支持",
        LoadError::UnsafeEntry => "ZIP 中存在不安全或不受支持的条目",
        LoadError::DuplicateEntry => "ZIP 中存在重复条目",
        LoadError::MissingManifest => "缺少插件清单",
        LoadError::MissingSource => "缺少插件脚本",
        LoadError::DuplicatePluginId => "目录内有多个包声明同一插件 ID",
        LoadError::InvalidResourcePath => "清单声明的资源路径无效",
        LoadError::MissingResource => "找不到清单声明的包内资源",
    }
}

#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub name: String,
    pub plugin_id: String,
    pub distribution_version: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub connection: Connection,
    pub all_matches: Vec<ExternalMatch>,
    pub hid: HidCollectionSpec,
    pub capabilities: Vec<CapabilityId>,
    pub custom_setting_labels: Vec<String>,
    pub content_sha256: String,
}

impl PluginInfo {
    fn new(
        manifest: &rigpanel_plugin_api::ExternalManifest,
        fingerprint: &str,
        active: Option<ExternalMatch>,
    ) -> Self {
        let primary = active.unwrap_or_else(|| manifest.primary_match());
        Self {
            name: manifest.device.clone(),
            plugin_id: manifest.plugin_id.clone(),
            distribution_version: manifest.version.clone().unwrap_or_else(|| "未声明".into()),
            vendor_id: primary.vid,
            product_id: primary.pid,
            connection: primary.connection,
            all_matches: manifest.all_matches().to_vec(),
            hid: manifest.hid,
            capabilities: manifest
                .descriptors()
                .map(|descriptor| descriptor.id)
                .collect(),
            custom_setting_labels: manifest
                .settings
                .iter()
                .map(|setting| setting.label.clone())
                .collect(),
            content_sha256: fingerprint.into(),
        }
    }

    fn from_package(package: &Package) -> Self {
        Self::new(package.manifest(), package.content_sha256(), None)
    }

    fn from_package_with_active(package: &Package, active: Option<ExternalMatch>) -> Self {
        Self::new(package.manifest(), package.content_sha256(), active)
    }
}

#[derive(Clone, Debug)]
pub struct PluginFile {
    path: PathBuf,
    identity: Option<FileIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FileIdentity {
    Package(String),
    Rejected(String),
}

impl PluginFile {
    pub fn name(&self) -> &OsStr {
        self.path.file_name().unwrap_or_default()
    }

    pub fn can_delete(&self) -> bool {
        self.identity.is_some()
    }

    pub fn same_path(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

pub use rigpanel_plugin_host::protocol::PluginPermissions;

#[derive(Clone, Debug)]
pub struct ManagedPlugin {
    pub file: PluginFile,
    pub info: PluginInfo,
    pub distribution_source: Option<SourceKind>,
    pub direct_permissions: PluginPermissions,
    pub direct_available: PluginPermissions,
    pub direct_settings: Vec<super::DirectSetting>,
    pub direct_custom_settings: Vec<super::DirectCustomSetting>,
    pub authorization_error: Option<CapabilityError>,
}

#[derive(Clone)]
pub struct DirectGrantPreview {
    pub plugin: PluginInfo,
    pub settings: Vec<super::DirectSetting>,
    pub custom_settings: Vec<super::DirectCustomSetting>,
    pub available: PluginPermissions,
    pub selected: PluginPermissions,
    // Keep the consent's identity independent of display fields and do not
    // expose local paths or generations through debug output.
    target: (String, String, PathBuf),
    generation: super::direct_grants::Generation,
}

#[derive(Clone, Debug)]
pub struct RejectedPlugin {
    pub file: PluginFile,
    pub info: Option<PluginInfo>,
    pub raw_sha256: Option<String>,
    pub error: LoadError,
}

#[derive(Debug)]
pub struct PluginList {
    pub external: Vec<ManagedPlugin>,
    pub rejected: Vec<RejectedPlugin>,
    pub scan_error: Option<LoadError>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportDisposition {
    New,
    AlreadyImported,
    Replace { previous_sha256: String },
}

/// Owns the exact bytes seen in the preview. The source path is never read
/// again during commit. The previous package must still match the preview.
pub struct ImportPreview {
    info: PluginInfo,
    format: PackageFormat,
    bytes: Vec<u8>,
    disposition: ImportDisposition,
    previous_path: Option<PathBuf>,
    previous_revision: Option<u64>,
}

impl ImportPreview {
    pub fn summary(&self) -> &PluginInfo {
        &self.info
    }

    pub fn disposition(&self) -> &ImportDisposition {
        &self.disposition
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionChange {
    RevokeAll,
}

pub struct TemplateRequest {
    pub device_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub category: DeviceCategory,
    pub power_source: PowerSource,
}

pub fn list() -> Result<PluginList, ManagementError> {
    manager()?.list()
}

pub fn list_with(ctx: &super::PlatformContext) -> Result<PluginList, ManagementError> {
    Manager::new(ctx.data_dir().grants()).list()
}

pub fn plugin_directory() -> Result<PathBuf, ManagementError> {
    let manager = manager()?;
    manager.ensure_directory()?;
    Ok(manager.plugins)
}

pub fn plugin_directory_with(ctx: &super::PlatformContext) -> Result<PathBuf, ManagementError> {
    let manager = Manager::new(ctx.data_dir().grants());
    manager.ensure_directory()?;
    Ok(manager.plugins)
}

pub fn preview_import(path: &Path) -> Result<ImportPreview, ManagementError> {
    manager()?.preview_import(path)
}

pub fn preview_import_with(
    ctx: &super::PlatformContext,
    path: &Path,
) -> Result<ImportPreview, ManagementError> {
    Manager::new(ctx.data_dir().grants()).preview_import(path)
}

pub fn commit_import(preview: &ImportPreview) -> Result<ImportDisposition, ManagementError> {
    manager()?.commit_import(preview)
}

pub fn commit_import_with(
    ctx: &super::PlatformContext,
    preview: &ImportPreview,
) -> Result<ImportDisposition, ManagementError> {
    Manager::new(ctx.data_dir().grants()).commit_import(preview)
}

pub fn set_permissions(
    plugin: &ManagedPlugin,
    change: PermissionChange,
) -> Result<(), ManagementError> {
    manager()?.set_permissions(plugin, change)
}

pub fn set_permissions_with(
    ctx: &super::PlatformContext,
    plugin: &ManagedPlugin,
    change: PermissionChange,
) -> Result<(), ManagementError> {
    Manager::new(ctx.data_dir().grants()).set_permissions(plugin, change)
}

pub fn preview_direct_grant(id: &str, sha256: &str) -> Result<DirectGrantPreview, ManagementError> {
    manager()?.preview_direct_grant(id, sha256)
}

pub fn preview_direct_grant_with(
    ctx: &super::PlatformContext,
    id: &str,
    sha256: &str,
) -> Result<DirectGrantPreview, ManagementError> {
    Manager::new(ctx.data_dir().grants()).preview_direct_grant(id, sha256)
}

/// Atomically replaces the selected DirectHid operation set after consent.
pub fn set_direct_permissions(
    preview: &DirectGrantPreview,
    permissions: PluginPermissions,
) -> Result<(), ManagementError> {
    manager()?.set_direct_permissions(preview, permissions)
}

pub fn set_direct_permissions_with(
    ctx: &super::PlatformContext,
    preview: &DirectGrantPreview,
    permissions: PluginPermissions,
) -> Result<(), ManagementError> {
    Manager::new(ctx.data_dir().grants()).set_direct_permissions(preview, permissions)
}

pub fn delete(file: &PluginFile) -> Result<(), ManagementError> {
    manager()?.delete(file)
}

pub fn delete_with(ctx: &super::PlatformContext, file: &PluginFile) -> Result<(), ManagementError> {
    Manager::new(ctx.data_dir().grants()).delete(file)
}

pub fn create_template(request: &TemplateRequest) -> Result<PathBuf, ManagementError> {
    manager()?.create_template(request)
}

pub fn create_template_with(
    ctx: &super::PlatformContext,
    request: &TemplateRequest,
) -> Result<PathBuf, ManagementError> {
    Manager::new(ctx.data_dir().grants()).create_template(request)
}

pub fn check(plugin: &ManagedPlugin) -> Result<OfflineCheck, ManagementError> {
    manager()?.check(plugin, host::offline)
}

pub fn test(plugin: &ManagedPlugin, fixture: &Path) -> Result<OfflineTest, ManagementError> {
    manager()?.test(plugin, fixture, host::offline)
}

/// For a single desktop action, require the version the user selected.
pub fn managed_snapshot(
    plugin: &ManagedPlugin,
    fixture: Option<&Path>,
) -> Result<OfflineSnapshot, ManagementError> {
    manager()?.managed_snapshot(plugin, fixture)
}

pub fn managed_snapshot_with(
    ctx: &super::PlatformContext,
    plugin: &ManagedPlugin,
    fixture: Option<&Path>,
) -> Result<OfflineSnapshot, ManagementError> {
    Manager::new(ctx.data_dir().grants()).managed_snapshot(plugin, fixture)
}

/// For a desktop rerun, resolve the current unique package for the logical ID.
/// The returned version and both actions refer to the frozen snapshot.
pub fn reload_snapshot(
    plugin: &ManagedPlugin,
    fixture: &Path,
) -> Result<(Option<String>, OfflineSnapshot), ManagementError> {
    manager()?.reload_snapshot(plugin, fixture)
}

pub fn reload_snapshot_with(
    ctx: &super::PlatformContext,
    plugin: &ManagedPlugin,
    fixture: &Path,
) -> Result<(Option<String>, OfflineSnapshot), ManagementError> {
    Manager::new(ctx.data_dir().grants()).reload_snapshot(plugin, fixture)
}

#[doc(hidden)]
#[cfg(feature = "test-fixtures")]
pub fn check_with_worker(
    plugin: &ManagedPlugin,
    worker: &Path,
) -> Result<OfflineCheck, ManagementError> {
    manager()?.check(plugin, |body, timeout| {
        host::offline_with_worker(worker, body, timeout)
    })
}

#[doc(hidden)]
#[cfg(feature = "test-fixtures")]
pub fn test_with_worker(
    plugin: &ManagedPlugin,
    fixture: &Path,
    worker: &Path,
) -> Result<OfflineTest, ManagementError> {
    manager()?.test(plugin, fixture, |body, timeout| {
        host::offline_with_worker(worker, body, timeout)
    })
}

/// Authoring commands work on user-selected files as well as installed packages.
pub fn check_path(path: &Path) -> Result<OfflineCheck, ManagementError> {
    check_path_with_options(path, OfflineOptions::default())?.into_check()
}

pub fn check_path_with_options(
    path: &Path,
    options: OfflineOptions,
) -> Result<OfflineReport, ManagementError> {
    OfflineSnapshot::read(path, None)?.check_using(options, host::offline)
}

pub fn test_path(path: &Path, fixture: &Path) -> Result<OfflineTest, ManagementError> {
    test_path_with_options(path, fixture, OfflineOptions::default())?.into_test()
}

pub fn test_path_with_options(
    path: &Path,
    fixture: &Path,
    options: OfflineOptions,
) -> Result<OfflineReport, ManagementError> {
    OfflineSnapshot::read(path, Some(fixture))?.test(options, None)
}

fn read_authoring_package(path: &Path) -> Result<(PackageFormat, Vec<u8>), ManagementError> {
    match manager() {
        Ok(manager) => manager.read_selected_package(path),
        Err(_) => Ok(loader::read_package(path)?),
    }
}

fn read_authoring_package_with(
    ctx: Option<&super::PlatformContext>,
    path: &Path,
) -> Result<(PackageFormat, Vec<u8>), ManagementError> {
    match ctx {
        Some(ctx) => Manager::new(ctx.data_dir().grants()).read_selected_package(path),
        None => Ok(loader::read_package(path)?),
    }
}

fn manager() -> Result<Manager, ManagementError> {
    Ok(Manager::new(grant_root()?))
}

pub(super) struct Manager {
    grants: PathBuf,
    plugins: PathBuf,
}

impl Manager {
    pub(super) fn new(grants: PathBuf) -> Self {
        let plugins = plugin_dir(&grants);
        Self { grants, plugins }
    }

    fn scan(&self) -> Result<Scan, LoadError> {
        super::Registry::detailed_scan(&self.plugins)
    }

    fn read_selected_package(
        &self,
        path: &Path,
    ) -> Result<(PackageFormat, Vec<u8>), ManagementError> {
        let absolute = std::path::absolute(path).ok();
        if let Some(absolute) = absolute.as_deref()
            && absolute.parent() == Some(self.plugins.as_path())
            && fs::symlink_metadata(&self.plugins)
                .is_ok_and(|metadata| ordinary_directory(&metadata))
        {
            return Ok(loader::read_installed_package(absolute)?);
        }
        Ok(loader::read_package(path)?)
    }

    fn list(&self) -> Result<PluginList, ManagementError> {
        let mut list = PluginList {
            external: Vec::new(),
            rejected: Vec::new(),
            scan_error: None,
        };
        let scan = match self.scan() {
            Ok(scan) => scan,
            Err(error) => {
                list.scan_error = Some(error);
                return Ok(list);
            }
        };
        for package in &scan.packages {
            let Some(path) = package.path() else {
                continue;
            };
            let support = super::direct_grants::support(package);
            let direct = super::direct_grants::current(&self.grants, package);
            let direct_permissions = direct.as_ref().map(|(_, p)| *p).unwrap_or_default();
            list.external.push(ManagedPlugin {
                file: PluginFile {
                    path: path.into(),
                    identity: Some(FileIdentity::Package(package.content_sha256().into())),
                },
                info: PluginInfo::from_package(package),
                distribution_source: super::plugin_sources::installed_source(&self.grants, package),
                direct_permissions,
                direct_available: support.operations,
                direct_settings: support.settings,
                direct_custom_settings: support.custom_settings,
                authorization_error: direct.err().map(|_| CapabilityError::GrantUnavailable),
            });
        }
        list.rejected = scan
            .rejected
            .into_iter()
            .map(|rejected| RejectedPlugin {
                file: PluginFile {
                    path: rejected.path,
                    identity: rejected.raw_sha256.clone().map(FileIdentity::Rejected),
                },
                info: rejected
                    .manifest
                    .as_ref()
                    .zip(rejected.fingerprint.as_deref())
                    .map(|(manifest, sha)| PluginInfo::new(manifest, sha, None)),
                raw_sha256: rejected.raw_sha256,
                error: rejected.error,
            })
            .collect();
        Ok(list)
    }

    pub(super) fn preview_import(&self, path: &Path) -> Result<ImportPreview, ManagementError> {
        let (format, bytes) = self.read_selected_package(path)?;
        let package = loader::parse(format, &bytes)?;
        self.preview_package(format, bytes, &package)
    }

    pub(super) fn preview_package(
        &self,
        format: PackageFormat,
        bytes: Vec<u8>,
        package: &Package,
    ) -> Result<ImportPreview, ManagementError> {
        let scan = self.scan()?;
        let id = &package.manifest().plugin_id;
        let previous = current_package(&scan, id)?;
        let disposition = disposition(package, previous);
        if disposition != ImportDisposition::AlreadyImported
            && !scan.allows_change(previous, package)
        {
            return Err(LoadError::PackageTooLarge.into());
        }
        let previous_revision = previous
            .map(|_| external::revision(&self.grants, id).map(|revision| revision.package))
            .transpose()?;
        Ok(ImportPreview {
            info: PluginInfo::from_package(package),
            format,
            bytes,
            disposition,
            previous_path: previous.and_then(Package::path).map(Path::to_path_buf),
            previous_revision,
        })
    }

    pub(super) fn commit_import(
        &self,
        preview: &ImportPreview,
    ) -> Result<ImportDisposition, ManagementError> {
        self.publish(preview, None)
    }

    pub(super) fn commit_sourced_import(
        &self,
        preview: &ImportPreview,
        identity: &SourceIdentity,
        kind: SourceKind,
    ) -> Result<ImportDisposition, ManagementError> {
        self.publish(preview, Some((identity, kind)))
    }

    fn publish(
        &self,
        preview: &ImportPreview,
        source: Option<(&SourceIdentity, SourceKind)>,
    ) -> Result<ImportDisposition, ManagementError> {
        let new = loader::parse(preview.format, &preview.bytes)?;
        if new.content_sha256() != preview.info.content_sha256
            || new.manifest().plugin_id != preview.info.plugin_id
        {
            return Err(ManagementError::Changed);
        }
        let id = &new.manifest().plugin_id;
        let _directory = controls::lock_plugin_management(&self.grants)?;
        let _id = self.lock_id(id)?;
        let scan = self.scan()?;
        let current = current_package(&scan, id)?;
        let change = disposition(&new, current);
        if change == ImportDisposition::AlreadyImported {
            return Ok(change);
        }
        if change != preview.disposition
            || current.and_then(Package::path) != preview.previous_path.as_deref()
            || current
                .map(|_| external::revision(&self.grants, id).map(|revision| revision.package))
                .transpose()?
                != preview.previous_revision
        {
            return Err(ManagementError::Changed);
        }
        if !scan.allows_change(current, &new) {
            return Err(LoadError::PackageTooLarge.into());
        }
        if let (Some((identity, _)), Some(current)) = (source, current)
            && super::plugin_sources::origin_conflicts(&self.grants, current, &new, identity)
        {
            return Err(ManagementError::Changed);
        }
        self.ensure_directory()?;
        let mut staged = tempfile::Builder::new()
            .prefix(external::PUBLISH_PREFIX)
            .tempfile_in(&self.plugins)
            .map_err(|_| ManagementError::SavePackage)?;
        staged
            .write_all(&preview.bytes)
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|_| ManagementError::SavePackage)?;

        let destination = match current.and_then(Package::path) {
            Some(path) => path.to_path_buf(),
            None => self.new_destination(id, preview.format)?,
        };
        if let Some(previous) = current {
            let (format, live_bytes) = loader::read_installed_package(&destination)?;
            if loader::parse(format, &live_bytes)?.content_sha256() != previous.content_sha256() {
                return Err(ManagementError::Changed);
            }
        }
        let before = external::prepare_publish(&self.grants, id, staged.path())?;
        let published = if current.is_some() {
            // A single rename keeps the active basename (even across formats)
            // and prevents any scanner from seeing duplicates or a missing ID.
            staged.persist(&destination)
        } else {
            staged.persist_noclobber(&destination)
        };
        if let Err(error) = published {
            // Keep the stage if restoring the metadata also fails. Its presence
            // keeps the original authorization generation in effect.
            if external::restore_revision(&self.grants, id, before).is_err() {
                let _ = error.file.keep();
            }
            return Err(ManagementError::SavePackage);
        }
        if let Some((identity, kind)) = source {
            super::plugin_sources::record_origin(
                &self.grants,
                id,
                new.content_sha256(),
                before.package + 1,
                identity,
                kind,
            );
        }
        Ok(change)
    }

    fn delete(&self, file: &PluginFile) -> Result<(), ManagementError> {
        let _directory = controls::lock_plugin_management(&self.grants)?;
        let scan = self.scan()?;
        let mut id = None;
        match &file.identity {
            Some(FileIdentity::Package(expected)) => {
                let package = scan.packages.iter().find(|package| {
                    package.path() == Some(&file.path) && package.content_sha256() == expected
                });
                let package = package.ok_or(ManagementError::Changed)?;
                id = Some(package.manifest().plugin_id.as_str());
            }
            Some(FileIdentity::Rejected(expected)) => {
                let rejection = scan.rejected.iter().find(|rejection| {
                    rejection.path == file.path && rejection.raw_sha256.as_ref() == Some(expected)
                });
                let rejection = rejection.ok_or(ManagementError::Changed)?;
                if let Some(manifest) = &rejection.manifest {
                    id = Some(manifest.plugin_id.as_str());
                }
            }
            None => return Err(LoadError::UnsafeFile.into()),
        }
        let _id = id.map(|id| self.lock_id(id)).transpose()?;
        match &file.identity {
            Some(FileIdentity::Package(expected)) => {
                let (format, bytes) = loader::read_installed_package(&file.path)?;
                if loader::parse(format, &bytes)?.content_sha256() != expected {
                    return Err(ManagementError::Changed);
                }
            }
            Some(FileIdentity::Rejected(expected)) => {
                let (_, bytes) = loader::read_installed_package(&file.path)?;
                if &loader::raw_sha256(&bytes) != expected {
                    return Err(ManagementError::Changed);
                }
            }
            None => unreachable!(),
        }
        if let Some(id) = id {
            external::revoke(&self.grants, id)?;
        }
        fs::remove_file(&file.path).map_err(|_| {
            if id.is_some() {
                ManagementError::DeletePackageAfterRevocation
            } else {
                ManagementError::DeletePackage
            }
        })
    }

    fn set_permissions(
        &self,
        plugin: &ManagedPlugin,
        change: PermissionChange,
    ) -> Result<(), ManagementError> {
        let _directory = controls::lock_plugin_management(&self.grants)?;
        let _id = self.lock_id(&plugin.info.plugin_id)?;
        let scan = self.scan()?;
        let package = self.exact_package(&scan, plugin)?;
        let id = &package.manifest().plugin_id;
        match change {
            PermissionChange::RevokeAll => external::revoke(&self.grants, id)?,
        }
        Ok(())
    }

    pub(super) fn preview_direct_grant(
        &self,
        id: &str,
        sha256: &str,
    ) -> Result<DirectGrantPreview, ManagementError> {
        let target = host::ExternalTarget::new(id, sha256).map_err(host_error)?;
        let registry = Registry::scan(&self.plugins);
        let package = registry.verify(target)?;
        let support = super::direct_grants::support(package);
        if support.operations == PluginPermissions::default() {
            return Err(CapabilityError::UnsupportedCapability.into());
        }
        let (generation, selected) = super::direct_grants::current(&self.grants, package)?;
        let path = package.path().ok_or(ManagementError::Changed)?;
        let active_match = if package.manifest().usb_matches().count() > 1 {
            super::probe_unique_online_usb_match(package.manifest())
                .ok()
                .flatten()
        } else {
            None
        };
        Ok(DirectGrantPreview {
            plugin: PluginInfo::from_package_with_active(package, active_match),
            settings: support.settings,
            custom_settings: support.custom_settings,
            available: support.operations,
            selected,
            target: (id.into(), sha256.into(), path.into()),
            generation,
        })
    }

    pub(super) fn set_direct_permissions(
        &self,
        preview: &DirectGrantPreview,
        permissions: PluginPermissions,
    ) -> Result<(), ManagementError> {
        let (id, sha256, path) = &preview.target;
        let _directory = controls::lock_plugin_management(&self.grants)?;
        let _id = self.lock_id(id)?;
        let target = host::ExternalTarget::new(id, sha256).map_err(host_error)?;
        let registry = Registry::scan(&self.plugins);
        let package = registry.verify(target)?;
        if package.path() != Some(path) {
            return Err(ManagementError::Changed);
        }
        super::direct_grants::save(&self.grants, package, preview.generation, permissions)?;
        Ok(())
    }
    fn check(
        &self,
        plugin: &ManagedPlugin,
        worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
    ) -> Result<OfflineCheck, ManagementError> {
        self.managed_snapshot(plugin, None)?
            .check_using(OfflineOptions::default(), worker)?
            .into_check()
    }

    fn test(
        &self,
        plugin: &ManagedPlugin,
        fixture: &Path,
        worker: impl FnOnce(&[u8], Duration) -> Result<String, HostError>,
    ) -> Result<OfflineTest, ManagementError> {
        self.managed_snapshot(plugin, Some(fixture))?
            .test_using(OfflineOptions::default(), worker)?
            .into_test()
    }

    fn managed_snapshot(
        &self,
        plugin: &ManagedPlugin,
        fixture: Option<&Path>,
    ) -> Result<OfflineSnapshot, ManagementError> {
        let directory = controls::lock_plugin_management(&self.grants)?;
        let scan = self.scan()?;
        let selected = self.exact_package(&scan, plugin)?;
        let (format, bytes) = read_scanned_package(selected)?;
        drop(directory);
        OfflineSnapshot::new(
            format,
            bytes,
            fixture,
            Some((&plugin.info.plugin_id, &plugin.info.content_sha256)),
        )
    }

    fn reload_snapshot(
        &self,
        plugin: &ManagedPlugin,
        fixture: &Path,
    ) -> Result<(Option<String>, OfflineSnapshot), ManagementError> {
        let directory = controls::lock_plugin_management(&self.grants)?;
        let scan = self.scan()?;
        let id = &plugin.info.plugin_id;
        let selected = current_package(&scan, id)?.ok_or_else(|| {
            scan.rejected
                .iter()
                .find(|item| item.path == plugin.file.path)
                .map_or(ManagementError::PluginUnavailable, |item| item.error.into())
        })?;
        let (format, bytes) = read_scanned_package(selected)?;
        drop(directory);
        let snapshot = OfflineSnapshot::new(
            format,
            bytes,
            Some(fixture),
            Some((id, selected.content_sha256())),
        )?;
        Ok((selected.manifest().version.clone(), snapshot))
    }

    fn exact_package<'a>(
        &self,
        scan: &'a Scan,
        plugin: &ManagedPlugin,
    ) -> Result<&'a Package, ManagementError> {
        current_package(scan, &plugin.info.plugin_id)?
            .filter(|package| {
                package.path() == Some(&plugin.file.path)
                    && package.content_sha256() == plugin.info.content_sha256
                    && plugin.file.identity
                        == Some(FileIdentity::Package(package.content_sha256().into()))
            })
            .ok_or(ManagementError::Changed)
    }

    fn lock_id(&self, id: &str) -> Result<(File, File), ManagementError> {
        Ok((
            controls::lock_external_grants(&self.grants, id, false)?,
            controls::lock_external_grants(&self.grants, id, true)?,
        ))
    }

    fn new_destination(&self, id: &str, format: PackageFormat) -> Result<PathBuf, ManagementError> {
        for number in 1..=128 {
            let basename = if number == 1 {
                id.into()
            } else {
                format!("{id}-{number}")
            };
            let path = self.plugins.join(format!("{basename}{}", format.suffix()));
            match fs::symlink_metadata(&path) {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
                Err(_) => return Err(ManagementError::SavePackage),
            }
        }
        Err(ManagementError::SavePackage)
    }

    fn ensure_directory(&self) -> Result<(), ManagementError> {
        fs::create_dir_all(&self.plugins).map_err(|_| ManagementError::PluginDirectory)?;
        match fs::symlink_metadata(&self.plugins) {
            Ok(metadata) if ordinary_directory(&metadata) => Ok(()),
            _ => Err(ManagementError::PluginDirectory),
        }
    }
}

pub(super) fn ordinary_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.is_dir() && metadata.file_attributes() & 0x0400 == 0
    }
    #[cfg(not(windows))]
    metadata.is_dir()
}

fn read_scanned_package(package: &Package) -> Result<(PackageFormat, Vec<u8>), ManagementError> {
    let path = package.path().ok_or(ManagementError::PluginUnavailable)?;
    let (format, bytes) = loader::read_installed_package(path)?;
    if loader::parse(format, &bytes)?.content_sha256() != package.content_sha256() {
        return Err(ManagementError::Changed);
    }
    Ok((format, bytes))
}

fn current_package<'a>(scan: &'a Scan, id: &str) -> Result<Option<&'a Package>, ManagementError> {
    if scan.rejected.iter().any(|rejection| {
        rejection.error == LoadError::DuplicatePluginId
            && rejection
                .manifest
                .as_ref()
                .is_some_and(|manifest| manifest.plugin_id == id)
    }) {
        return Err(LoadError::DuplicatePluginId.into());
    }
    Ok(scan
        .packages
        .iter()
        .find(|package| package.manifest().plugin_id == id))
}

fn disposition(package: &Package, previous: Option<&Package>) -> ImportDisposition {
    match previous {
        Some(previous) if previous.content_sha256() == package.content_sha256() => {
            ImportDisposition::AlreadyImported
        }
        Some(previous) => ImportDisposition::Replace {
            previous_sha256: previous.content_sha256().into(),
        },
        None => ImportDisposition::New,
    }
}

#[cfg(feature = "test-fixtures")]
impl PluginFile {
    pub fn fixture(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            identity: None,
        }
    }
}

#[cfg(feature = "test-fixtures")]
impl DirectGrantPreview {
    pub fn fixture(
        plugin: PluginInfo,
        available: PluginPermissions,
        selected: PluginPermissions,
        settings: Vec<super::DirectSetting>,
        custom_settings: Vec<super::DirectCustomSetting>,
    ) -> Self {
        Self {
            target: (
                plugin.plugin_id.clone(),
                plugin.content_sha256.clone(),
                PathBuf::new(),
            ),
            plugin,
            settings,
            custom_settings,
            available,
            selected,
            generation: super::direct_grants::Generation::default(),
        }
    }
}

#[cfg(test)]
mod tests;
