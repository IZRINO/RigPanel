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
mod taskbar_battery;

#[cfg(windows)]
mod theme;

#[cfg(windows)]
mod viewport3d;

fn main() -> ExitCode {
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let platform_ctx = local_app_data
        .as_deref()
        .and_then(|base| rigpanel_platform::PlatformContext::from_local_app_data(base).ok());
    #[cfg(windows)]
    {
        let minimized = std::env::args_os().skip(1).any(|arg| arg == "--minimized");
        if let Err(err) = lifecycle::ensure_supported_windows(minimized) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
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
        eprintln!(
            "RigPanel 桌面端目前仅支持 Windows 10 / 11 x64（版本 2004 / Build 19041 及以上）。"
        );
        ExitCode::FAILURE
    }
}
