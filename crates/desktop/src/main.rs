#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(windows)]
mod app_settings;

#[cfg(any(windows, test))]
mod numeric;

#[cfg(windows)]
mod panel;

#[cfg(windows)]
mod theme;

fn main() -> ExitCode {
    if let Some(code) = rigpanel_platform::worker_entry() {
        return code;
    }
    #[cfg(windows)]
    {
        panel::open()
    }
    #[cfg(not(windows))]
    {
        eprintln!("RigPanel 桌面端目前仅支持 Windows 11。");
        ExitCode::FAILURE
    }
}
