#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(windows)]
mod app_settings;

#[cfg(windows)]
mod lifecycle;

#[cfg(any(windows, test))]
mod numeric;

#[cfg(windows)]
mod panel;

#[cfg(windows)]
mod theme;

#[cfg(windows)]
#[allow(dead_code, unused_imports)]
mod viewport3d;

fn main() -> ExitCode {
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let platform_ctx = local_app_data
        .as_deref()
        .and_then(|base| rigpanel_platform::PlatformContext::from_local_app_data(base).ok());
    #[cfg(windows)]
    {
        let minimized = std::env::args_os().skip(1).any(|arg| arg == "--minimized");
        match lifecycle::PrimaryInstance::acquire(minimized) {
            Ok(Some(primary)) => panel::open(primary, minimized, platform_ctx),
            Ok(None) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("未能启动 RigPanel：{err}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("RigPanel 桌面端目前仅支持 Windows 11。");
        ExitCode::FAILURE
    }
}
