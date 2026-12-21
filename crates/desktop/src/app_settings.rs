use std::{
    borrow::Cow,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
    types::ToRegValue,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct AppSettings {
    pub(crate) launch_on_startup: bool,
    pub(crate) start_minimized_to_tray: bool,
    pub(crate) show_battery_in_taskbar: bool,
    pub(crate) close_action: CloseAction,
    #[serde(default)]
    pub(crate) theme: ThemePreference,
    #[serde(default)]
    pub(crate) developer_mode: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CloseAction {
    #[default]
    Exit,
    MinimizeToTray,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

const VERSION: u8 = 1;

#[derive(Deserialize, Serialize)]
struct SettingsFile {
    version: u8,
    #[serde(flatten)]
    settings: AppSettings,
}

fn read_settings(path: &Path) -> io::Result<AppSettings> {
    let input = match fs::read(path) {
        Ok(input) => input,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(AppSettings::default());
        }
        Err(error) => return Err(error),
    };
    let file: SettingsFile = serde_json::from_slice(&input)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if file.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "不支持的设置版本",
        ));
    }
    Ok(file.settings)
}

fn prepare_settings(path: &Path, settings: AppSettings) -> io::Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing settings directory"))?;
    fs::create_dir_all(parent)?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    let file = SettingsFile {
        version: VERSION,
        settings,
    };
    serde_json::to_writer_pretty(pending.as_file_mut(), &file)?;
    pending.write_all(b"\n")?;
    pending.as_file().sync_all()?;
    Ok(pending)
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "RigPanel";

type RawRunValue = Option<RegValue<'static>>;

trait Registry: Send + Sync {
    fn read(&self) -> io::Result<RawRunValue>;
    fn write(&self, value: Option<&RegValue<'_>>) -> io::Result<()>;
}

struct CurrentUserRun {
    key: String,
}

impl Registry for CurrentUserRun {
    fn read(&self) -> io::Result<RawRunValue> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let key = match user.open_subkey_with_flags(&self.key, KEY_QUERY_VALUE) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        match key.get_raw_value(RUN_VALUE) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write(&self, value: Option<&RegValue<'_>>) -> io::Result<()> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        if let Some(value) = value {
            let (key, _) = user.create_subkey_with_flags(&self.key, KEY_SET_VALUE)?;
            return key.set_raw_value(RUN_VALUE, value);
        }
        let key = match user.open_subkey_with_flags(&self.key, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        match key.delete_value(RUN_VALUE) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn run_value(executable: &Path, minimized: bool) -> RegValue<'static> {
    let mut command = OsString::from("\"");
    command.push(executable);
    command.push(if minimized { "\" --minimized" } else { "\"" });
    let value = command.to_reg_value();
    RegValue {
        vtype: value.vtype,
        bytes: Cow::Owned(value.bytes.into_owned()),
    }
}

fn settings_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|root| !root.is_empty())
        .map(|root| {
            PathBuf::from(root)
                .join("RigPanel")
                .join("app-settings.json")
        })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StartupStatus {
    #[default]
    Off,
    Normal,
    Minimized,
    DifferentCommand,
    Unavailable,
}

impl StartupStatus {
    pub(crate) fn on(self) -> Option<bool> {
        match self {
            Self::Off => Some(false),
            Self::Normal | Self::Minimized | Self::DifferentCommand => Some(true),
            Self::Unavailable => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LoadedSettings {
    pub(crate) settings: AppSettings,
    pub(crate) startup: StartupStatus,
    pub(crate) file_error: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Change {
    LaunchOnStartup(bool),
    StartMinimizedToTray(bool),
    ShowBatteryInTaskbar(bool),
    CloseAction(CloseAction),
    Theme(ThemePreference),
    DeveloperMode(bool),
}

pub(crate) struct SaveResult {
    pub(crate) loaded: LoadedSettings,
    pub(crate) error: Option<&'static str>,
}

#[derive(Clone)]
pub(crate) struct AppSettingsStore {
    path: Option<PathBuf>,
    registry: Arc<dyn Registry>,
    executable: Option<PathBuf>,
}

impl AppSettingsStore {
    pub(crate) fn current_user() -> Self {
        Self {
            path: settings_path(),
            registry: Arc::new(CurrentUserRun {
                key: RUN_KEY.into(),
            }),
            executable: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_smoke() -> io::Result<Self> {
        let id = std::env::var("RIGPANEL_SMOKE_RUN_ID").unwrap_or_default();
        if id.is_empty()
            || id.len() > 80
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(io::Error::other("missing or invalid RIGPANEL_SMOKE_RUN_ID"));
        }
        let path = settings_path().ok_or_else(|| io::Error::other("missing LOCALAPPDATA"))?;
        Ok(Self {
            path: Some(path),
            registry: Arc::new(CurrentUserRun {
                key: format!(r"Software\RigPanel\NativeSmoke\{id}"),
            }),
            executable: None,
        })
    }

    fn executable(&self) -> io::Result<PathBuf> {
        self.executable
            .clone()
            .map_or_else(std::env::current_exe, Ok)
    }

    pub(crate) fn load(&self) -> LoadedSettings {
        self.load_with_startup(None)
    }

    fn load_with_startup(&self, known_startup: Option<StartupStatus>) -> LoadedSettings {
        let file = self.path.as_deref().map(read_settings);
        let (settings, file_error) = match file {
            Some(Ok(settings)) => (settings, false),
            _ => (AppSettings::default(), true),
        };
        let startup = known_startup.unwrap_or_else(|| match self.registry.read() {
            Ok(None) => StartupStatus::Off,
            Ok(Some(value)) => match self.executable() {
                Ok(path) if value == run_value(&path, false) => StartupStatus::Normal,
                Ok(path) if value == run_value(&path, true) => StartupStatus::Minimized,
                Ok(_) => StartupStatus::DifferentCommand,
                Err(_) => StartupStatus::Unavailable,
            },
            Err(_) => StartupStatus::Unavailable,
        });
        LoadedSettings {
            settings,
            startup,
            file_error,
        }
    }

    pub(crate) fn apply(&self, change: Change, current_startup: StartupStatus) -> SaveResult {
        let error = self.commit(change).err();
        // Theme and developer-mode changes never consult the Run key, even when reloading the saved file.
        let known_startup = matches!(change, Change::Theme(_) | Change::DeveloperMode(_))
            .then_some(current_startup);
        SaveResult {
            loaded: self.load_with_startup(known_startup),
            error,
        }
    }

    fn commit(&self, change: Change) -> Result<(), &'static str> {
        let path = self.path.as_deref().ok_or("找不到当前用户的设置目录。")?;
        let mut settings = match read_settings(path) {
            Ok(settings) => settings,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => AppSettings::default(),
            Err(_) => return Err("未能读取现有设置文件。请检查目录权限后重试。"),
        };
        let mut run_change = None;
        match change {
            Change::LaunchOnStartup(on) => {
                settings.launch_on_startup = on;
                let before = self.read_run()?;
                let after = if on {
                    Some(run_value(
                        &self.exe_path()?,
                        settings.start_minimized_to_tray,
                    ))
                } else {
                    None
                };
                if before != after {
                    run_change = Some((before, after));
                }
            }
            Change::StartMinimizedToTray(on) => {
                settings.start_minimized_to_tray = on;
                let before = self.read_run()?;
                if let Some(value) = before.as_ref() {
                    let executable = self.exe_path()?;
                    if value == &run_value(&executable, false)
                        || value == &run_value(&executable, true)
                    {
                        settings.launch_on_startup = true;
                        let after = Some(run_value(&executable, on));
                        if before != after {
                            run_change = Some((before, after));
                        }
                    } else {
                        // An entry from another install may change independently.
                        return Err("自启动项指向其他命令。请关闭开机自启动后重试。");
                    }
                } else {
                    settings.launch_on_startup = false;
                }
            }
            Change::ShowBatteryInTaskbar(on) => settings.show_battery_in_taskbar = on,
            Change::CloseAction(action) => settings.close_action = action,
            Change::Theme(theme) => settings.theme = theme,
            Change::DeveloperMode(on) => settings.developer_mode = on,
        }

        let pending = prepare_settings(path, settings)
            .map_err(|_| "未能写入设置文件。请检查目录权限和磁盘空间。")?;
        if let Some((before, after)) = &run_change {
            if &self.read_run()? != before {
                return Err("Windows 自启动项已在其他位置更改。请确认当前状态后重试。");
            }
            if self.registry.write(after.as_ref()).is_err() || !self.run_matches(after) {
                return Err(if self.restore_run(before, after) {
                    "Windows 未能保存自启动项，已保留原设置。"
                } else {
                    "Windows 未能保存自启动项，也未能确认原项已恢复。请检查当前状态。"
                });
            }
        }
        if pending.persist(path).is_err() {
            return Err(if let Some((before, after)) = &run_change {
                if self.restore_run(before, after) {
                    "未能替换设置文件，已恢复原自启动项。请检查文件是否被占用。"
                } else {
                    "未能替换设置文件，也未能确认原自启动项已恢复。请检查当前状态。"
                }
            } else {
                "未能替换设置文件。请检查文件是否被占用后重试。"
            });
        }
        Ok(())
    }

    fn read_run(&self) -> Result<RawRunValue, &'static str> {
        self.registry
            .read()
            .map_err(|_| "无法读取 Windows 自启动项。请检查账户权限后重试。")
    }

    fn exe_path(&self) -> Result<PathBuf, &'static str> {
        self.executable()
            .map_err(|_| "找不到当前 RigPanel 程序路径。")
    }

    fn run_matches(&self, expected: &RawRunValue) -> bool {
        self.registry.read().is_ok_and(|actual| &actual == expected)
    }

    fn restore_run(&self, before: &RawRunValue, after: &RawRunValue) -> bool {
        // Only undo a value that we can still identify as this operation's.
        match self.registry.read() {
            Ok(actual) if &actual == before => true,
            Ok(actual) if &actual == after => {
                self.registry.write(before.as_ref()).is_ok() && self.run_matches(before)
            }
            _ => false,
        }
    }
}
