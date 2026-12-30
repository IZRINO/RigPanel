//! Overlapped async Named Pipe transport with current-user SID restricted DACL
//! and independent read/write event handles so full-duplex `ReportPush` streaming
//! never races or deadlocks with RPC request/reply frames.

use crate::{
    HostError, MAX_REPLY_BYTES, MAX_REQUEST_BYTES,
    rgp3::{RGP3_HEADER_BYTES, ReportPushFrame, Rgp3Header, Rgp3MsgType, WORKER_PIPE_PREFIX},
};
use std::{
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{
            CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent,
            WaitForMultipleObjects, WaitForSingleObject,
        },
    },
};

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
static PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

struct CurrentUserSecurityDescriptor {
    raw: PSECURITY_DESCRIPTOR,
}

impl CurrentUserSecurityDescriptor {
    fn build() -> Result<Self, HostError> {
        let sid_string = current_user_sid_string()?;
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid_string})")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated and `sd` is an output pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self { raw: sd })
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.raw,
            bInheritHandle: 0,
        }
    }
}

impl Drop for CurrentUserSecurityDescriptor {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(self.raw) };
        }
    }
}

fn current_user_sid_string() -> Result<String, HostError> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle; token is closed via OwnedHandle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };

    let mut required: u32 = 0;
    // SAFETY: querying required buffer length with null buffer.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut required,
        )
    };
    if required == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut buf = vec![0u64; (required as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is aligned for TOKEN_USER and at least `required` bytes long.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * size_of::<u64>()) as u32,
            &mut required,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut sid_wstr: *mut u16 = ptr::null_mut();
    // SAFETY: `user.User.Sid` is valid for the lifetime of `buf`.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid_wstr) } == 0 || sid_wstr.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let mut len = 0usize;
    // SAFETY: ConvertSidToStringSidW guarantees a NUL-terminated UTF-16 string.
    unsafe {
        while *sid_wstr.add(len) != 0 {
            len += 1;
        }
        let result = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wstr, len));
        LocalFree(sid_wstr.cast());
        Ok(result)
    }
}

pub(super) struct ManualEvent(OwnedHandle);

// Win32 manual-reset event handles are safe to signal from any thread.
unsafe impl Send for ManualEvent {}
unsafe impl Sync for ManualEvent {}

impl ManualEvent {
    pub(super) fn new() -> Result<Self, HostError> {
        Ok(Self(create_manual_event()?))
    }

    pub(super) fn signal(&self) {
        // SAFETY: self owns a valid manual-reset event handle.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

pub(super) struct OverlappedPipe {
    handle: OwnedHandle,
    read_event: OwnedHandle,
    write_event: OwnedHandle,
    write_lock: Mutex<()>,
    name: String,
}

// OverlappedPipe uses separate read/write manual-reset events and serializes
// writes with `write_lock`. Only a single reader thread reads at a time.
unsafe impl Send for OverlappedPipe {}
unsafe impl Sync for OverlappedPipe {}

impl OverlappedPipe {
    pub(super) fn create_server() -> Result<Self, HostError> {
        let sd = CurrentUserSecurityDescriptor::build()?;
        let sa = sd.attributes();
        let pid = std::process::id();
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!("{WORKER_PIPE_PREFIX}{pid}.{nonce:x}.{seq:x}");
        let wide: Vec<u16> = OsStr::new(&name).encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated, `sa` lives through the call, and
        // `FILE_FLAG_FIRST_PIPE_INSTANCE` refuses any pre-existing squatter.
        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                &sa,
            )
        };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        Ok(Self {
            handle,
            read_event: create_manual_event()?,
            write_event: create_manual_event()?,
            write_lock: Mutex::new(()),
            name,
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn connect_with_child(
        &self,
        child_handle: HANDLE,
        expected_pid: u32,
        deadline: Instant,
    ) -> Result<(), HostError> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.read_event.as_raw_handle(),
            ..Default::default()
        };
        // SAFETY: `read_event` is a valid manual-reset event handle; overlapped stays
        // pinned on this stack frame until completion or cancelled drain.
        let ok = unsafe { ConnectNamedPipe(self.handle.as_raw_handle(), &mut overlapped) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            match err {
                ERROR_PIPE_CONNECTED => {}
                ERROR_IO_PENDING => {
                    self.wait_overlapped(
                        self.read_event.as_raw_handle(),
                        &mut overlapped,
                        Some(child_handle),
                        None,
                        Some(deadline),
                    )?;
                }
                code => return Err(io::Error::from_raw_os_error(code as i32).into()),
            }
        }
        let mut client_pid = 0u32;
        // SAFETY: pipe is connected; `client_pid` is writable.
        if unsafe { GetNamedPipeClientProcessId(self.handle.as_raw_handle(), &mut client_pid) } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        if client_pid != expected_pid {
            return Err(HostError::InvalidResponse);
        }
        Ok(())
    }

    pub(crate) fn connect_client(name: &str) -> Result<Self, HostError> {
        if !name.starts_with(WORKER_PIPE_PREFIX) {
            return Err(HostError::InvalidResponse);
        }
        let wide: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
        // GENERIC_READ | GENERIC_WRITE = 0x8000_0000 | 0x4000_0000
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0xC000_0000,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        Ok(Self {
            handle,
            read_event: create_manual_event()?,
            write_event: create_manual_event()?,
            write_lock: Mutex::new(()),
            name: name.to_owned(),
        })
    }

    pub(super) fn write_all(
        &self,
        mut buf: &[u8],
        child_handle: Option<HANDLE>,
        deadline: Instant,
    ) -> Result<(), HostError> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        while !buf.is_empty() {
            let mut overlapped = OVERLAPPED {
                hEvent: self.write_event.as_raw_handle(),
                ..Default::default()
            };
            let chunk = buf.len().min(u32::MAX as usize) as u32;
            let mut written = 0u32;
            // SAFETY: `buf` and `overlapped` stay valid until synchronous return
            // or `wait_overlapped` completes/drains cancellation.
            let ok = unsafe {
                WriteFile(
                    self.handle.as_raw_handle(),
                    buf.as_ptr().cast(),
                    chunk,
                    &mut written,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_IO_PENDING {
                    written = self.wait_overlapped(
                        self.write_event.as_raw_handle(),
                        &mut overlapped,
                        child_handle,
                        None,
                        Some(deadline),
                    )?;
                } else {
                    return Err(map_pipe_error(err));
                }
            }
            if written == 0 {
                return Err(HostError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "pipe write returned zero bytes",
                )));
            }
            buf = &buf[written as usize..];
        }
        Ok(())
    }

    pub(super) fn read_exact(
        &self,
        mut buf: &mut [u8],
        child_handle: Option<HANDLE>,
        stop_event: Option<HANDLE>,
        deadline: Option<Instant>,
    ) -> Result<(), HostError> {
        while !buf.is_empty() {
            let mut overlapped = OVERLAPPED {
                hEvent: self.read_event.as_raw_handle(),
                ..Default::default()
            };
            let chunk = buf.len().min(u32::MAX as usize) as u32;
            let mut read = 0u32;
            // SAFETY: `buf` and `overlapped` stay valid until synchronous return
            // or `wait_overlapped` completes/drains cancellation.
            let ok = unsafe {
                ReadFile(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr().cast(),
                    chunk,
                    &mut read,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                match err {
                    ERROR_IO_PENDING => {
                        read = self.wait_overlapped(
                            self.read_event.as_raw_handle(),
                            &mut overlapped,
                            child_handle,
                            stop_event,
                            deadline,
                        )?;
                    }
                    ERROR_MORE_DATA => {
                        read = chunk;
                    }
                    code => return Err(map_pipe_error(code)),
                }
            }
            if read == 0 {
                return Err(HostError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pipe closed",
                )));
            }
            buf = &mut buf[read as usize..];
        }
        Ok(())
    }

    fn wait_overlapped(
        &self,
        io_event: HANDLE,
        overlapped: &mut OVERLAPPED,
        child_handle: Option<HANDLE>,
        stop_event: Option<HANDLE>,
        deadline: Option<Instant>,
    ) -> Result<u32, HostError> {
        let wait_ms = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    self.cancel_and_drain(overlapped);
                    return Err(HostError::TimedOut);
                }
                remaining.as_millis().min(u32::MAX as u128 - 1) as u32
            }
            None => INFINITE,
        };
        let mut handles = [ptr::null_mut(); 3];
        let mut count = 1usize;
        handles[0] = io_event;
        let stop_idx = if let Some(stop) = stop_event {
            let idx = count;
            handles[idx] = stop;
            count += 1;
            Some(idx)
        } else {
            None
        };
        let child_idx = if let Some(child) = child_handle {
            let idx = count;
            handles[idx] = child;
            count += 1;
            Some(idx)
        } else {
            None
        };
        // SAFETY: all handles in `handles[..count]` remain valid during the wait.
        let wait_result = if count == 1 {
            unsafe { WaitForSingleObject(io_event, wait_ms) }
        } else {
            unsafe { WaitForMultipleObjects(count as u32, handles.as_ptr(), 0, wait_ms) }
        };
        if wait_result == WAIT_OBJECT_0 {
            let mut transferred = 0u32;
            // SAFETY: event signaled completion of this exact overlapped op.
            let ok = unsafe {
                GetOverlappedResult(self.handle.as_raw_handle(), overlapped, &mut transferred, 0)
            };
            if ok == 0 {
                return Err(map_pipe_error(unsafe { GetLastError() }));
            }
            return Ok(transferred);
        }
        let err = if stop_idx.is_some_and(|i| wait_result == WAIT_OBJECT_0 + i as u32) {
            HostError::Cancelled
        } else if child_idx.is_some_and(|i| wait_result == WAIT_OBJECT_0 + i as u32) {
            HostError::Exited(None)
        } else if wait_result == WAIT_TIMEOUT {
            HostError::TimedOut
        } else {
            HostError::Io(io::Error::last_os_error())
        };
        self.cancel_and_drain(overlapped);
        Err(err)
    }

    fn cancel_and_drain(&self, overlapped: &mut OVERLAPPED) {
        // SAFETY: cancel targets only this OVERLAPPED; wait ensures kernel no
        // longer references stack buffers before returning.
        unsafe {
            CancelIoEx(self.handle.as_raw_handle(), overlapped);
            let mut transferred = 0u32;
            GetOverlappedResult(self.handle.as_raw_handle(), overlapped, &mut transferred, 1);
        }
    }

    pub(crate) fn send_frame(
        &self,
        header: Rgp3Header,
        payload: &[u8],
        child_handle: Option<HANDLE>,
        deadline: Instant,
    ) -> Result<(), HostError> {
        let header_bytes = header.encode();
        if payload.is_empty() {
            return self.write_all(&header_bytes, child_handle, deadline);
        }
        let mut combined = Vec::with_capacity(RGP3_HEADER_BYTES + payload.len());
        combined.extend_from_slice(&header_bytes);
        combined.extend_from_slice(payload);
        self.write_all(&combined, child_handle, deadline)
    }

    pub(crate) fn recv_frame_cancellable(
        &self,
        max_payload: usize,
        too_large: HostError,
        child_handle: Option<HANDLE>,
        stop_event: Option<HANDLE>,
        deadline: Option<Instant>,
    ) -> Result<(Rgp3Header, Vec<u8>), HostError> {
        let mut raw_header = [0u8; RGP3_HEADER_BYTES];
        self.read_exact(&mut raw_header, child_handle, stop_event, deadline)?;
        let header = Rgp3Header::decode(&raw_header, max_payload, too_large)?;
        let mut payload = vec![0u8; header.payload_len as usize];
        if !payload.is_empty() {
            self.read_exact(&mut payload, child_handle, stop_event, deadline)?;
        }
        Ok((header, payload))
    }

    pub(crate) fn send_request(
        &self,
        msg_type: Rgp3MsgType,
        seq_id: u32,
        payload: &[u8],
        child_handle: Option<HANDLE>,
        deadline: Instant,
    ) -> Result<(), HostError> {
        let header = Rgp3Header::request(msg_type, seq_id, payload.len())?;
        self.send_frame(header, payload, child_handle, deadline)
    }

    pub(crate) fn recv_request(
        &self,
        deadline: Instant,
    ) -> Result<(Rgp3Header, Vec<u8>), HostError> {
        self.recv_frame_cancellable(
            MAX_REQUEST_BYTES,
            HostError::RequestTooLarge,
            None,
            None,
            Some(deadline),
        )
    }
}

fn create_manual_event() -> Result<OwnedHandle, HostError> {
    // SAFETY: unnamed, non-inheritable, manual-reset event initialized nonsignaled.
    let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn map_pipe_error(code: u32) -> HostError {
    match code {
        ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA => HostError::Exited(None),
        other => HostError::Io(io::Error::from_raw_os_error(other as i32)),
    }
}

/// Thread-safe handle allowing worker background Interrupt-IN pump threads to
/// emit unsolicited `Rgp3MsgType::ReportPush` frames without racing RPC replies.
#[derive(Clone)]
pub struct ReportPushSender(Arc<OverlappedPipe>);

impl ReportPushSender {
    pub fn send_push(&self, frame: &ReportPushFrame, timeout: Duration) -> Result<(), HostError> {
        let payload = serde_json::to_vec(frame).map_err(|_| HostError::InvalidResponse)?;
        if payload.len() > MAX_REPLY_BYTES {
            return Err(HostError::ResponseTooLarge);
        }
        let header = Rgp3Header {
            msg_type: Rgp3MsgType::ReportPush,
            flags: 0,
            seq_id: 0,
            subdevice_slot: frame.subdevice_slot,
            payload_len: payload.len() as u32,
        };
        self.0
            .send_frame(header, &payload, None, Instant::now() + timeout)
    }
}

/// Public client wrapper used by `rigpanel-worker.exe` to serve an `RGP3` loop.
pub struct WorkerPipeClient(Arc<OverlappedPipe>);

impl WorkerPipeClient {
    pub fn connect(pipe_name: &str) -> Result<Self, HostError> {
        Ok(Self(Arc::new(OverlappedPipe::connect_client(pipe_name)?)))
    }

    pub fn push_sender(&self) -> ReportPushSender {
        ReportPushSender(Arc::clone(&self.0))
    }

    pub fn recv_request(&self, deadline: Instant) -> Result<(Rgp3Header, Vec<u8>), HostError> {
        self.0.recv_request(deadline)
    }

    pub fn send_reply(
        &self,
        msg_type: Rgp3MsgType,
        flags: u16,
        seq_id: u32,
        subdevice_slot: u16,
        payload: &[u8],
        deadline: Instant,
    ) -> Result<(), HostError> {
        if payload.len() > MAX_REPLY_BYTES {
            return Err(HostError::ResponseTooLarge);
        }
        let header = Rgp3Header {
            msg_type,
            flags,
            seq_id,
            subdevice_slot,
            payload_len: payload.len() as u32,
        };
        self.0.send_frame(header, payload, None, deadline)
    }
}
