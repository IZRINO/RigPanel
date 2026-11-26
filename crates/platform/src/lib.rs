//! Shared lifecycle for the native panel and the read-only diagnostics CLI.
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use rigpanel_plugin_api::{BundledPlugin, Manifest};
use rigpanel_plugin_host::{self as host, BuiltinPlugin, HostError};

// The only application registration for this device. A wire slot is never reused.
const CATALOG: &[(BuiltinPlugin, BundledPlugin)] = &[(
    std::num::NonZeroU8::new(1).unwrap(),
    rigpanel_inzone_h6_air::PLUGIN,
)];
const TIMEOUT: Duration = Duration::from_secs(4);

pub struct Dashboard {
    pub devices: Vec<DeviceRow>,
}

/// One candidate per model, not per USB interface. The grant covers the model.
pub struct DeviceRow {
    pub name: String,
    pub connection: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub installed: bool,
    pub connected: bool,
}

trait Backend {
    fn connected(&self) -> Result<Vec<usize>, String>;
    fn inspect(&self, plugin: BuiltinPlugin) -> Result<String, String>;
}

struct Windows;

impl Backend for Windows {
    fn connected(&self) -> Result<Vec<usize>, String> {
        let wire = host::discover(TIMEOUT).map_err(explain)?;
        serde_json::from_str(&wire).map_err(|_| "无法识别设备发现结果".into())
    }

    fn inspect(&self, plugin: BuiltinPlugin) -> Result<String, String> {
        host::inspect(plugin, TIMEOUT).map_err(explain)
    }
}

fn explain(err: HostError) -> String {
    match err {
        HostError::UnsupportedPlatform => "设备操作仅支持 Windows",
        HostError::TimedOut => "操作超时。可以重新连接设备并重试",
        HostError::CleanupPending => "未能确认工作进程已退出；请关闭 RigPanel 后重试",
        HostError::OperationFailed => {
            "设备已断开、授权已移除，或 Windows 无法读取设备；请刷新后重试"
        }
        HostError::InvalidResponse | HostError::ResponseTooLarge => "工作进程返回了无效数据",
        HostError::Exited(_) => "工作进程已异常退出；可以手动重试",
        HostError::Io(_) => "无法启动工作进程或与它通信",
    }
    .into()
}

fn grant_root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("RigPanel").join("grants"))
        .ok_or_else(|| "缺少当前用户的本地数据目录".into())
}

fn grant_path(root: &Path, manifest: &Manifest) -> PathBuf {
    // The filename comes only from the bundled catalog, never a caller-supplied ID.
    root.join(format!(
        "{}.v{}.enabled",
        manifest.id, manifest.grant_version
    ))
}

fn granted(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
        Ok(_) => Err("本地插件授权记录无效；未运行插件".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("无法读取本地插件授权".into()),
    }
}

fn lookup(id: &str) -> Result<(usize, &'static (BuiltinPlugin, BundledPlugin)), String> {
    CATALOG
        .iter()
        .enumerate()
        .find(|(_, (_, plugin))| plugin.manifest.id == id)
        .ok_or_else(|| "不在随附插件目录中".into())
}

struct Platform<B> {
    grants: PathBuf,
    backend: B,
}

impl<B: Backend> Platform<B> {
    fn new(grants: PathBuf, backend: B) -> Self {
        Self { grants, backend }
    }

    fn counts(&self) -> Result<Vec<usize>, String> {
        let counts = self.backend.connected()?;
        if counts.len() == CATALOG.len() {
            Ok(counts)
        } else {
            Err("设备目录与发现结果不匹配".into())
        }
    }

    fn refresh(&self) -> Result<Dashboard, String> {
        let counts = self.counts()?;
        let mut devices = Vec::new();
        for ((_, plugin), count) in CATALOG.iter().zip(counts) {
            let m = &plugin.manifest;
            let installed = granted(&grant_path(&self.grants, m))?;
            if count == 0 && !installed {
                continue;
            }
            devices.push(DeviceRow {
                name: m.device.into(),
                connection: if count > 1 {
                    format!("{} × {count}", m.connection)
                } else {
                    m.connection.into()
                },
                plugin_id: m.id.into(),
                plugin_name: m.name.into(),
                installed,
                connected: count != 0,
            });
        }
        Ok(Dashboard { devices })
    }

    fn inspect(&self, id: &str) -> Result<String, String> {
        let (_, (key, plugin)) = lookup(id)?;
        if !granted(&grant_path(&self.grants, &plugin.manifest))? {
            return Err("请先安装匹配的插件".into());
        }
        self.backend.inspect(*key)
    }

    fn set_installed(&self, id: &str, install: bool) -> Result<(), String> {
        let (index, (_, plugin)) = lookup(id)?;
        let path = grant_path(&self.grants, &plugin.manifest);
        if !install {
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err("无法移除本地插件授权".into()),
            };
        }
        if granted(&path)? {
            return Ok(());
        }
        if self.counts()?[index] == 0 {
            return Err("这项插件没有匹配的已连接设备；请刷新".into());
        }
        fs::create_dir_all(&self.grants).map_err(|_| "无法创建用户插件目录")?;
        // Each grant is an empty, versioned file: create_new is the entire commit.
        match fs::File::create_new(&path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && granted(&path)? => Ok(()),
            Err(_) => Err("无法保存本地插件授权".into()),
        }
    }
}

/// Blocking operations: run on a background executor, not the GPUI thread.
pub fn refresh() -> Result<Dashboard, String> {
    Platform::new(grant_root()?, Windows).refresh()
}

pub fn inspect(plugin_id: &str) -> Result<String, String> {
    Platform::new(grant_root()?, Windows).inspect(plugin_id)
}

pub fn set_installed(plugin_id: &str, installed: bool) -> Result<(), String> {
    Platform::new(grant_root()?, Windows).set_installed(plugin_id, installed)
}

/// Embed first in each executable's `main`. No UI or logging before dispatch.
pub fn worker_entry() -> Option<ExitCode> {
    host::worker_entry_with(
        || {
            let ids: Vec<_> = CATALOG.iter().map(|(_, p)| p.manifest.usb).collect();
            let present = rigpanel_devices::connected_usb(&ids).map_err(|e| e.to_string())?;
            let counts: Vec<_> = ids
                .iter()
                .map(|id| present.iter().filter(|p| *p == id).count())
                .collect();
            serde_json::to_string(&counts).map_err(|e| e.to_string())
        },
        |key| {
            let (_, plugin) = CATALOG.iter().find(|(k, _)| *k == key).ok_or("未知插件")?;
            if !granted(&grant_path(&grant_root()?, &plugin.manifest))? {
                return Err("未授权".into());
            }
            (plugin.inspect)()
        },
    )
}

#[cfg(test)]
mod tests;
