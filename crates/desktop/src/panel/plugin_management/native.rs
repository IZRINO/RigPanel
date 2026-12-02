use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::null,
};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::UI::{
    Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_NODEREFERENCELINKS, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    },
    Shell::ShellExecuteW,
    WindowsAndMessaging::SW_SHOWNORMAL,
};

#[derive(Clone, Copy)]
pub(super) enum Selection {
    Package,
    Fixture,
}

impl Selection {
    fn filter(self) -> &'static str {
        match self {
            Self::Package => "RigPanel 插件 (*.rgp.luau; *.rgp)\0*.rgp.luau;*.rgp\0\0",
            Self::Fixture => "离线测试夹具 (*.json)\0*.json\0\0",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Package => "选择插件文件",
            Self::Fixture => "选择离线测试的 JSON 夹具",
        }
    }

    #[cfg(test)]
    fn smoke_path_file(self) -> &'static str {
        match self {
            Self::Package => "RIGPANEL_SMOKE_IMPORT_PATH_FILE",
            Self::Fixture => "RIGPANEL_SMOKE_FIXTURE_PATH_FILE",
        }
    }
}

pub(super) fn owner(window: &Window) -> usize {
    HasWindowHandle::window_handle(window)
        .ok()
        .map_or(0, |handle| {
            if let RawWindowHandle::Win32(raw) = handle.as_raw() {
                raw.hwnd.get() as usize
            } else {
                0
            }
        })
}

pub(super) fn choose(owner: usize, selection: Selection) -> Result<Option<PathBuf>, String> {
    #[cfg(test)]
    if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref() == Some(OsStr::new("1"))
        && let Some(file) = std::env::var_os(selection.smoke_path_file())
    {
        let path = std::fs::read_to_string(file).map_err(|err| err.to_string())?;
        let path = path
            .trim_start_matches('\u{feff}')
            .trim_end_matches(['\r', '\n']);
        return Ok((!path.is_empty()).then(|| PathBuf::from(path)));
    }

    let filter: Vec<_> = selection.filter().encode_utf16().collect();
    let title = wide(selection.title().as_ref());
    let mut path = vec![0u16; 32_768];
    let mut options = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner as _,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrTitle: title.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    // The owner is only a window identifier. Each pointer references a live
    // UTF-16 string or a buffer with the exact capacity the dialog is given.
    if unsafe { GetOpenFileNameW(&mut options) } != 0 {
        let end = path
            .iter()
            .position(|&value| value == 0)
            .unwrap_or(path.len());
        return Ok(Some(OsString::from_wide(&path[..end]).into()));
    }
    // SAFETY: this is the documented per-thread error for the call above.
    let error = unsafe { CommDlgExtendedError() };
    if error == 0 {
        Ok(None)
    } else {
        Err(format!(
            "Windows 无法打开文件选择器（{error:#x}）。请重试。"
        ))
    }
}

pub(super) fn open(path: &Path, owner: usize) -> Result<(), String> {
    let path = wide(path.as_os_str());
    let verb = wide(OsStr::new("open"));
    // SAFETY: both UTF-16 strings are null-terminated, and optional arguments are null.
    let result = unsafe {
        ShellExecuteW(
            owner as _,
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
