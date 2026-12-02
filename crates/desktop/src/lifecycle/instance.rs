use std::{
    fmt::Write as _,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{
        CreateMutexW, GetCurrentProcess, OpenProcessToken, ReleaseMutex, WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, SMTO_ERRORONEXIT, SendMessageTimeoutW, WM_APP,
    },
};

pub(super) const SHOW_WINDOW: u32 = WM_APP + 0x128;
pub(super) const REQUEST_WAKE: u32 = WM_APP + 0x12a;

pub(crate) struct PrimaryInstance {
    mutex: OwnedHandle,
    class: Vec<u16>,
    // A Windows mutex is released by the thread that acquired it.
    _same_thread: std::marker::PhantomData<Rc<()>>,
}

impl PrimaryInstance {
    pub(crate) fn acquire(silent: bool) -> io::Result<Option<Self>> {
        Self::acquire_scoped(silent, "")
    }

    #[cfg(test)]
    pub(crate) fn for_smoke(silent: bool) -> io::Result<Option<Self>> {
        use std::hash::{DefaultHasher, Hash, Hasher};

        let local = std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| io::Error::other("native smoke needs an isolated LOCALAPPDATA"))?;
        let mut hash = DefaultHasher::new();
        local.hash(&mut hash);
        Self::acquire_scoped(silent, &format!(".smoke.{:016x}", hash.finish()))
    }

    fn acquire_scoped(silent: bool, scope: &str) -> io::Result<Option<Self>> {
        let name = format!("RigPanel.Lifecycle.{}{}", current_user_sid()?, scope);
        let mutex_name = wide(&format!(r"Local\{name}"));
        let class = wide(&name);
        let mutex = own_handle(unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) })?;
        // Wait before GPUI starts. The owner may still be creating its window, or exiting
        // and about to release the mutex. A launch during either phase can still succeed.
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => {
                    return Ok(Some(Self {
                        mutex,
                        class,
                        _same_thread: std::marker::PhantomData,
                    }));
                }
                WAIT_TIMEOUT if silent => return Ok(None),
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::other("无法唤醒已运行的 RigPanel 窗口。"));
            }
            let peer = unsafe { FindWindowW(class.as_ptr(), null()) };
            if !peer.is_null() {
                let mut pid = 0;
                if unsafe { GetWindowThreadProcessId(peer, &mut pid) } != 0 {
                    // Explorer can grant a shortcut launch foreground rights. Transfer
                    // them to the receiver when Windows allows it.
                    unsafe { AllowSetForegroundWindow(pid) };
                    let mut accepted = 0;
                    let delivered = unsafe {
                        SendMessageTimeoutW(
                            peer,
                            REQUEST_WAKE,
                            0,
                            0,
                            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                            remaining.as_millis().max(1) as u32,
                            &mut accepted,
                        )
                    };
                    if delivered != 0 && accepted == 1 {
                        return Ok(None);
                    }
                }
            }
            thread::sleep(
                Duration::from_millis(30).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    pub(super) fn class(&self) -> &[u16] {
        &self.class
    }
}

impl Drop for PrimaryInstance {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.mutex.as_raw_handle()) };
    }
}

fn own_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful token and mutex APIs return owned kernel handles.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn current_user_sid() -> io::Result<String> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = own_handle(token)?;
    let mut needed = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    // TOKEN_USER contains a pointer to the SID in this same aligned buffer.
    let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful TokenUser call returned an initialized TOKEN_USER and SID.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let bytes = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) };
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    Ok(encoded)
}

pub(super) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
