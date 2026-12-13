use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
};

use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

pub(super) fn open(path: &Path) -> Result<(), String> {
    #[cfg(test)]
    if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref() == Some(OsStr::new("1")) {
        if let Some(record) = std::env::var_os("RIGPANEL_SMOKE_OPEN_PATH_FILE") {
            use std::io::Write;
            let record = Path::new(&record);
            let mut probe = tempfile::NamedTempFile::new_in(
                record.parent().expect("smoke open path probe directory"),
            )
            .map_err(|err| err.to_string())?;
            probe
                .write_all(path.to_string_lossy().as_bytes())
                .map_err(|err| err.to_string())?;
            probe.persist(record).map_err(|err| err.error.to_string())?;
        }
        return Ok(());
    }
    let path = wide(path.as_os_str());
    let verb = wide(OsStr::new("open"));
    // SAFETY: both UTF-16 strings are null-terminated, and optional arguments are null.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    match result {
        0..=30 | 32 => Err("Windows 无法打开该位置，请从资源管理器打开。".into()),
        31 => Err("Windows 没有为此文件设置默认应用，请从插件目录用文本编辑器打开。".into()),
        _ => Ok(()),
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}
