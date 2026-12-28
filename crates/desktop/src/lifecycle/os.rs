use std::{
    mem::{size_of, transmute},
    ptr::null_mut,
};

use windows_sys::Win32::{
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
};

use super::instance::wide;

pub(crate) const MIN_WINDOWS_MAJOR: u32 = 10;
pub(crate) const MIN_WINDOWS_BUILD: u32 = 19_041;

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

pub(crate) const fn is_supported_windows_version(major: u32, _minor: u32, build: u32) -> bool {
    major > MIN_WINDOWS_MAJOR || (major == MIN_WINDOWS_MAJOR && build >= MIN_WINDOWS_BUILD)
}

fn query_windows_version() -> Option<(u32, u32, u32)> {
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    let ntdll = wide("ntdll.dll");
    let module = unsafe { GetModuleHandleW(ntdll.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let proc = unsafe { GetProcAddress(module, c"RtlGetVersion".as_ptr().cast()) }?;
    // SAFETY: `ntdll!RtlGetVersion` has the exact `NTSTATUS (PRTL_OSVERSIONINFOW)` ABI.
    let rtl_get_version: RtlGetVersionFn = unsafe { transmute(proc) };
    let mut info = RtlOsVersionInfoW {
        dw_os_version_info_size: size_of::<RtlOsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    let status = unsafe { rtl_get_version(&mut info) };
    (status >= 0).then_some((
        info.dw_major_version,
        info.dw_minor_version,
        info.dw_build_number,
    ))
}

pub(crate) fn ensure_supported_windows(silent: bool) -> Result<(), String> {
    if let Some((major, minor, build)) = query_windows_version()
        && !is_supported_windows_version(major, minor, build)
    {
        let message = format!(
            "RigPanel 需要 Windows 10 版本 2004（Build {MIN_WINDOWS_BUILD}）或 Windows 11 x64 及以上版本。\n当前系统版本（{major}.{minor}.{build}）不受支持。"
        );
        if !silent {
            let title = wide("RigPanel");
            let body = wide(&message);
            unsafe {
                MessageBoxW(
                    null_mut(),
                    body.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
        return Err(message);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtl_os_version_info_w_matches_windows_abi_size() {
        assert_eq!(size_of::<RtlOsVersionInfoW>(), 276);
    }

    #[test]
    fn windows_version_gate_accepts_win10_2004_through_win11_and_rejects_older() {
        for (major, minor, build) in [
            (6, 3, 9600),
            (10, 0, 10_240),
            (10, 0, 17_134),
            (10, 0, 18_362),
            (10, 0, 19_040),
        ] {
            assert!(
                !is_supported_windows_version(major, minor, build),
                "expected {major}.{minor}.{build} to be rejected"
            );
        }
        for (major, minor, build) in [
            (10, 0, 19_041),
            (10, 0, 19_044),
            (10, 0, 19_045),
            (10, 0, 22_000),
            (10, 0, 26_100),
            (11, 0, 0),
        ] {
            assert!(
                is_supported_windows_version(major, minor, build),
                "expected {major}.{minor}.{build} to be accepted"
            );
        }
    }

    #[test]
    fn current_host_windows_version_queries_and_passes_gate() {
        let version = query_windows_version();
        let Some((major, minor, build)) = version else {
            panic!("RtlGetVersion should succeed on supported Windows hosts");
        };
        assert!(
            is_supported_windows_version(major, minor, build),
            "host version {major}.{minor}.{build} should be supported"
        );
    }
}
