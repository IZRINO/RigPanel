//! Unified Windows kernel event bus and overlapped directory watcher.
//!
//! Aggregates:
//! - USB and HID PnP interface notifications (`CM_Register_Notification`)
//! - System suspend/resume notifications (`PowerRegisterSuspendResumeNotification`)
//! - Nonrecursive overlapped `ReadDirectoryChangesW` watches with parent-dir
//!   identity checks and mandatory overflow/error invalidation semantics.

use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0_0,
                CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification,
                CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
            },
            HumanInterfaceDevice::HidD_GetHidGuid,
            Usb::GUID_DEVINTERFACE_USB_DEVICE,
        },
        Foundation::{
            ERROR_IO_INCOMPLETE, ERROR_SUCCESS, HANDLE, HWND, LPARAM, LRESULT, WAIT_OBJECT_0,
            WAIT_TIMEOUT, WPARAM,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED,
            FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FILE_READ_ATTRIBUTES, GetFileInformationByHandle, ReadDirectoryChangesW,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            LibraryLoader::GetModuleHandleW,
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
                PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::{CreateEventW, ResetEvent, SetEvent, WaitForSingleObject},
        },
        UI::WindowsAndMessaging::{
            CREATESTRUCTW, CreateWindowExW, DEVICE_NOTIFY_CALLBACK, DefWindowProcW, DestroyWindow,
            DispatchMessageW, GWLP_USERDATA, GetWindowLongPtrW, HWND_MESSAGE, MSG,
            MsgWaitForMultipleObjects, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
            PBT_APMRESUMESTANDBY, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PM_REMOVE, PeekMessageW,
            QS_POSTMESSAGE, QS_SENDMESSAGE, RegisterClassW, SetWindowLongPtrW, TranslateMessage,
            UnregisterClassW, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WM_WTSSESSION_CHANGE,
            WNDCLASSW, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
        },
    },
    core::GUID,
};

use crate::events::{
    DirectoryPoll, EventSubscription, GenerationSnapshot, KernelEvent, KernelEventKind,
    SubscriberQueue,
};

const BUFFER_WORDS: usize = 16 * 1024;
const NAME_HEADER_SIZE: usize = 12;
const PARENT_CHECK_INTERVAL: Duration = Duration::from_millis(250);

struct Request {
    overlapped: OVERLAPPED,
    // ReadDirectoryChangesW requires DWORD-aligned output storage.
    buffer: [u32; BUFFER_WORDS],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectoryIdentity {
    volume: u32,
    file_index: (u32, u32),
}

impl DirectoryIdentity {
    fn of(directory: &File) -> io::Result<Self> {
        let mut metadata = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: directory handle is valid and metadata is writable.
        if unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut metadata) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if metadata.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || metadata.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "watched directory is not an ordinary directory",
            ));
        }
        Ok(Self {
            volume: metadata.dwVolumeSerialNumber,
            file_index: (metadata.nFileIndexHigh, metadata.nFileIndexLow),
        })
    }
}

pub(crate) struct DirectoryWatcher {
    path: PathBuf,
    directory: File,
    identity: DirectoryIdentity,
    event: OwnedHandle,
    // The OS retains raw pointers into this allocation while `pending` is true.
    request: NonNull<Request>,
    pending: bool,
}

// SAFETY: `DirectoryWatcher` uniquely owns its directory handle, event handle,
// and heap-allocated `Request` buffer; no shared aliasing exists across threads.
unsafe impl Send for DirectoryWatcher {}

impl DirectoryWatcher {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let directory = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .custom_flags(
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED | FILE_FLAG_OPEN_REPARSE_POINT,
            )
            .open(path)?;
        let identity = DirectoryIdentity::of(&directory)?;
        // SAFETY: unnamed, non-inheritable manual-reset event.
        let raw_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw_event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateEventW succeeded and transferred ownership.
        let event = unsafe { OwnedHandle::from_raw_handle(raw_event) };
        let request = NonNull::from(Box::leak(Box::new(Request {
            overlapped: OVERLAPPED {
                hEvent: event.as_raw_handle(),
                ..OVERLAPPED::default()
            },
            buffer: [0; BUFFER_WORDS],
        })));
        let mut watcher = Self {
            path: path.to_owned(),
            directory,
            identity,
            event,
            request,
            pending: false,
        };
        watcher.arm()?;
        Ok(watcher)
    }

    fn event_handle(&self) -> HANDLE {
        self.event.as_raw_handle()
    }

    pub(crate) fn verify_parent(&self) -> io::Result<()> {
        let current = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)?;
        if DirectoryIdentity::of(&current)? != self.identity {
            return Err(io::Error::other("watched directory identity changed"));
        }
        Ok(())
    }

    fn arm(&mut self) -> io::Result<()> {
        debug_assert!(!self.pending);
        // SAFETY: event is owned and no overlapped read is active.
        if unsafe { ResetEvent(self.event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let request = self.request.as_ptr();
        // SAFETY: aligned buffer, OVERLAPPED, and handles remain live until
        // completion or Drop cancels and waits for the read.
        let ok = unsafe {
            (&raw mut (*request).overlapped).write(OVERLAPPED {
                hEvent: self.event.as_raw_handle(),
                ..OVERLAPPED::default()
            });
            ReadDirectoryChangesW(
                self.directory.as_raw_handle(),
                (&raw mut (*request).buffer).cast(),
                size_of::<[u32; BUFFER_WORDS]>() as u32,
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_CREATION,
                ptr::null_mut(),
                &raw mut (*request).overlapped,
                None,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.pending = true;
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> DirectoryPoll {
        if !self.pending {
            return DirectoryPoll::Error;
        }
        // SAFETY: owned valid event handle.
        match unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => DirectoryPoll::Unchanged,
            WAIT_OBJECT_0 => self.complete(),
            _ => DirectoryPoll::Error,
        }
    }

    fn complete(&mut self) -> DirectoryPoll {
        let request = self.request.as_ptr();
        let mut count = 0u32;
        // SAFETY: OVERLAPPED belongs to this still-open directory handle.
        let ok = unsafe {
            GetOverlappedResult(
                self.directory.as_raw_handle(),
                &raw const (*request).overlapped,
                &mut count,
                0,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            self.pending = error.raw_os_error() == Some(ERROR_IO_INCOMPLETE as i32);
            return DirectoryPoll::Error;
        }
        self.pending = false;
        if count == 0 {
            // Buffer overflow: Windows discarded notifications. Caller MUST full-rescan.
            let _ = self.arm();
            return DirectoryPoll::Overflow;
        }
        if count as usize > size_of::<[u32; BUFFER_WORDS]>() {
            return DirectoryPoll::Error;
        }
        // SAFETY: read completed and `count` bytes are initialized inside the buffer.
        let buffer = unsafe {
            slice::from_raw_parts((&raw const (*request).buffer).cast::<u8>(), count as usize)
        };
        let valid = validate_notify_buffer(buffer);
        if self.arm().is_err() {
            return DirectoryPoll::Error;
        }
        if valid {
            DirectoryPoll::Changed
        } else {
            DirectoryPoll::Error
        }
    }
}

fn validate_notify_buffer(mut buffer: &[u8]) -> bool {
    loop {
        let Some(header) = buffer.first_chunk::<NAME_HEADER_SIZE>() else {
            return false;
        };
        let next = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let name_size = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
        let Some(end) = NAME_HEADER_SIZE.checked_add(name_size) else {
            return false;
        };
        if end > buffer.len() || name_size == 0 || !name_size.is_multiple_of(2) {
            return false;
        }
        if next == 0 {
            return true;
        }
        if next < end || !next.is_multiple_of(size_of::<u32>()) {
            return false;
        }
        let Some(rest) = buffer.get(next..) else {
            return false;
        };
        buffer = rest;
    }
}

impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        let request = self.request.as_ptr();
        // SAFETY: unique owner; cancel and reap any in-flight overlapped read
        // before freeing the buffer/OVERLAPPED or closing handles.
        unsafe {
            if self.pending {
                let handle = self.directory.as_raw_handle();
                let overlapped = &raw const (*request).overlapped;
                let _ = CancelIoEx(handle, overlapped);
                let _ = GetOverlappedResult(handle, overlapped, &mut 0, 1);
            }
            drop(Box::from_raw(request));
        }
    }
}

struct OsCallbackState {
    topology_gen: AtomicU64,
    power_gen: AtomicU64,
    suspend_gen: AtomicU64,
    resume_gen: AtomicU64,
    last_power_kind: AtomicU8,
    session_lock_gen: AtomicU64,
    session_unlock_gen: AtomicU64,
    last_session_kind: AtomicU8,
    os_event: OwnedHandle,
}

const KIND_NONE: u8 = 0;
const KIND_FIRST: u8 = 1;
const KIND_SECOND: u8 = 2;

impl OsCallbackState {
    fn signal(&self) {
        // SAFETY: `os_event` remains alive until all CM/Power registrations
        // are unregistered and this Arc is released.
        unsafe {
            let _ = SetEvent(self.os_event.as_raw_handle());
        }
    }
}

struct InterfaceRegistration {
    handle: HCMNOTIFICATION,
    context: *const OsCallbackState,
}

// SAFETY: The registration handle is only accessed in Drop (&mut self), and
// `context` points to a leaked `Arc<OsCallbackState>` which is Send + Sync.
unsafe impl Send for InterfaceRegistration {}
unsafe impl Sync for InterfaceRegistration {}

impl InterfaceRegistration {
    fn register(guid: GUID, state: &Arc<OsCallbackState>) -> io::Result<Self> {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_0 { ClassGuid: guid };
        let context = Arc::into_raw(Arc::clone(state));
        let mut handle = ptr::null_mut();
        // SAFETY: filter and handle output are valid; raw Arc keeps context alive
        // through CM_Unregister_Notification.
        let status = unsafe {
            CM_Register_Notification(
                &filter,
                context.cast(),
                Some(topology_callback),
                &mut handle,
            )
        };
        if status != CR_SUCCESS {
            // SAFETY: failed registration never retained context.
            drop(unsafe { Arc::from_raw(context) });
            return Err(io::Error::other(format!(
                "CM_Register_Notification failed: {status}"
            )));
        }
        Ok(Self { handle, context })
    }
}

impl Drop for InterfaceRegistration {
    fn drop(&mut self) {
        // SAFETY: CR_SUCCESS guarantees no further callback invocations.
        if unsafe { CM_Unregister_Notification(self.handle) } == CR_SUCCESS {
            drop(unsafe { Arc::from_raw(self.context) });
        }
    }
}

unsafe extern "system" fn topology_callback(
    _notification: HCMNOTIFICATION,
    context: *const c_void,
    _action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    // SAFETY: callback only executes while registration holds an Arc ref.
    let state = unsafe { &*context.cast::<OsCallbackState>() };
    state.topology_gen.fetch_add(1, Ordering::Release);
    state.signal();
    ERROR_SUCCESS
}

pub(in crate::windows) struct PowerRegistration {
    handle: HPOWERNOTIFY,
    context: *const c_void,
    release: fn(*const c_void),
}

// SAFETY: `handle` is only accessed in Drop (&mut self), and `context` points
// to a leaked `Arc<AtomicU64>` or `Arc<OsCallbackState>`, both Send + Sync.
unsafe impl Send for PowerRegistration {}
unsafe impl Sync for PowerRegistration {}

impl PowerRegistration {
    pub(in crate::windows) fn register_counter(counter: &Arc<AtomicU64>) -> io::Result<Self> {
        let context = Arc::into_raw(Arc::clone(counter)).cast::<c_void>();
        Self::register_raw(context, power_counter_callback, release_atomic_u64)
    }

    fn register_bus(state: &Arc<OsCallbackState>) -> io::Result<Self> {
        let context = Arc::into_raw(Arc::clone(state)).cast::<c_void>();
        Self::register_raw(context, power_bus_callback, release_callback_state)
    }

    fn register_raw(
        context: *const c_void,
        callback: unsafe extern "system" fn(*const c_void, u32, *const c_void) -> u32,
        release: fn(*const c_void),
    ) -> io::Result<Self> {
        let params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(callback),
            Context: context.cast_mut(),
        };
        let mut raw_handle: *mut c_void = ptr::null_mut();
        // SAFETY: `params` is read synchronously during registration; `context`
        // remains alive via raw Arc ref until unregistration succeeds.
        let code = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&params as *const DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS)
                    .cast_mut()
                    .cast(),
                &mut raw_handle,
            )
        };
        if code != ERROR_SUCCESS {
            release(context);
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        Ok(Self {
            handle: raw_handle as HPOWERNOTIFY,
            context,
            release,
        })
    }
}

impl Drop for PowerRegistration {
    fn drop(&mut self) {
        // SAFETY: ERROR_SUCCESS guarantees all in-flight callbacks have completed.
        if unsafe { PowerUnregisterSuspendResumeNotification(self.handle) } == ERROR_SUCCESS {
            (self.release)(self.context);
        }
    }
}

fn release_atomic_u64(ptr: *const c_void) {
    // SAFETY: created with Arc::into_raw::<AtomicU64>.
    drop(unsafe { Arc::from_raw(ptr.cast::<AtomicU64>()) });
}

fn release_callback_state(ptr: *const c_void) {
    // SAFETY: created with Arc::into_raw::<OsCallbackState>.
    drop(unsafe { Arc::from_raw(ptr.cast::<OsCallbackState>()) });
}

fn power_event_kind(kind: u32) -> Option<KernelEventKind> {
    match kind {
        PBT_APMSUSPEND => Some(KernelEventKind::PowerSuspend),
        PBT_APMRESUMEAUTOMATIC
        | PBT_APMRESUMESUSPEND
        | PBT_APMRESUMECRITICAL
        | PBT_APMRESUMESTANDBY => Some(KernelEventKind::PowerResume),
        _ => None,
    }
}

fn session_change_event_kind(reason: usize) -> Option<KernelEventKind> {
    match reason as u32 {
        WTS_SESSION_LOCK => Some(KernelEventKind::SessionLock),
        WTS_SESSION_UNLOCK => Some(KernelEventKind::SessionUnlock),
        _ => None,
    }
}

fn is_suspend_resume_event(kind: u32) -> bool {
    power_event_kind(kind).is_some()
}

unsafe extern "system" fn power_counter_callback(
    context: *const c_void,
    r#type: u32,
    _setting: *const c_void,
) -> u32 {
    if is_suspend_resume_event(r#type) {
        // SAFETY: registration retains Arc ref until unregister returns.
        unsafe { (*context.cast::<AtomicU64>()).fetch_add(1, Ordering::Release) };
    }
    ERROR_SUCCESS
}

unsafe extern "system" fn power_bus_callback(
    context: *const c_void,
    r#type: u32,
    _setting: *const c_void,
) -> u32 {
    if let Some(kind) = power_event_kind(r#type) {
        // SAFETY: registration retains Arc ref until unregister returns.
        let state = unsafe { &*context.cast::<OsCallbackState>() };
        match kind {
            KernelEventKind::PowerSuspend => {
                state.last_power_kind.store(KIND_FIRST, Ordering::Release);
                state.suspend_gen.fetch_add(1, Ordering::Release);
            }
            KernelEventKind::PowerResume => {
                state.last_power_kind.store(KIND_SECOND, Ordering::Release);
                state.resume_gen.fetch_add(1, Ordering::Release);
            }
            _ => {}
        }
        state.power_gen.fetch_add(1, Ordering::Release);
        state.signal();
    }
    ERROR_SUCCESS
}

struct BusShared {
    callback_state: Arc<OsCallbackState>,
    plugins_gen: AtomicU64,
    grants_gen: AtomicU64,
    subscribers: Arc<Mutex<Vec<Arc<Mutex<SubscriberQueue>>>>>,
    stop: AtomicBool,
    stop_event: OwnedHandle,
}

impl BusShared {
    fn generations(&self) -> GenerationSnapshot {
        GenerationSnapshot {
            topology: self.callback_state.topology_gen.load(Ordering::Acquire),
            power: self.callback_state.power_gen.load(Ordering::Acquire),
            plugins: self.plugins_gen.load(Ordering::Acquire),
            grants: self.grants_gen.load(Ordering::Acquire),
        }
    }

    fn broadcast(&self, kind: KernelEventKind) {
        let event = KernelEvent {
            kind,
            generations: self.generations(),
        };
        let Ok(subscribers) = self.subscribers.lock() else {
            return;
        };
        for queue in subscribers.iter() {
            if let Ok(mut state) = queue.lock() {
                state.push(event);
            }
        }
    }

    fn close_all(&self) {
        let Ok(mut subscribers) = self.subscribers.lock() else {
            return;
        };
        for queue in subscribers.drain(..) {
            if let Ok(mut state) = queue.lock() {
                state.close();
            }
        }
    }
}

pub(crate) struct KernelEventBus {
    shared: Arc<BusShared>,
    worker: Option<JoinHandle<()>>,
    _usb: Option<InterfaceRegistration>,
    _hid: Option<InterfaceRegistration>,
    _power: Option<PowerRegistration>,
}

fn create_event(manual_reset: bool) -> io::Result<OwnedHandle> {
    // SAFETY: unnamed, non-inheritable event with default security.
    let raw = unsafe { CreateEventW(ptr::null(), i32::from(manual_reset), 0, ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateEventW succeeded and transferred handle ownership.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

impl KernelEventBus {
    pub(crate) fn start(
        plugins_dir: Option<PathBuf>,
        grants_dir: Option<PathBuf>,
    ) -> io::Result<Self> {
        let os_event = create_event(false)?;
        let stop_event = create_event(true)?;
        let callback_state = Arc::new(OsCallbackState {
            topology_gen: AtomicU64::new(0),
            power_gen: AtomicU64::new(0),
            suspend_gen: AtomicU64::new(0),
            resume_gen: AtomicU64::new(0),
            last_power_kind: AtomicU8::new(KIND_NONE),
            session_lock_gen: AtomicU64::new(0),
            session_unlock_gen: AtomicU64::new(0),
            last_session_kind: AtomicU8::new(KIND_NONE),
            os_event,
        });
        let mut hid_guid = GUID::default();
        // SAFETY: Windows writes the HID interface class GUID.
        unsafe { HidD_GetHidGuid(&mut hid_guid) };
        let usb = Some(InterfaceRegistration::register(
            GUID_DEVINTERFACE_USB_DEVICE,
            &callback_state,
        )?);
        let hid = Some(InterfaceRegistration::register(hid_guid, &callback_state)?);
        let power = Some(PowerRegistration::register_bus(&callback_state)?);

        let shared = Arc::new(BusShared {
            callback_state,
            plugins_gen: AtomicU64::new(0),
            grants_gen: AtomicU64::new(0),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            stop: AtomicBool::new(false),
            stop_event,
        });
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("rigpanel-event-bus".into())
            .spawn(move || run_bus_loop(worker_shared, plugins_dir, grants_dir, ready_tx))?;
        let _ = ready_rx.recv();

        Ok(Self {
            shared,
            worker: Some(worker),
            _usb: usb,
            _hid: hid,
            _power: power,
        })
    }

    pub(crate) fn generations(&self) -> GenerationSnapshot {
        self.shared.generations()
    }

    pub(crate) fn subscribe(&self) -> EventSubscription {
        let queue = Arc::new(Mutex::new(SubscriberQueue::default()));
        if let Ok(mut subscribers) = self.shared.subscribers.lock() {
            subscribers.push(Arc::clone(&queue));
        }
        EventSubscription::new(queue, Arc::clone(&self.shared.subscribers))
    }
}

impl Drop for KernelEventBus {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // SAFETY: stop_event is live for the entire lifetime of BusShared.
        unsafe {
            let _ = SetEvent(self.shared.stop_event.as_raw_handle());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        // Unregister kernel callbacks before closing subscriber queues.
        self._power = None;
        self._hid = None;
        self._usb = None;
        self.shared.close_all();
    }
}

struct DirSlot {
    path: Option<PathBuf>,
    watcher: Option<DirectoryWatcher>,
    plugins: bool,
    was_missing: bool,
}

impl DirSlot {
    fn new(path: Option<PathBuf>, plugins: bool) -> Self {
        let mut slot = Self {
            path,
            watcher: None,
            plugins,
            was_missing: false,
        };
        if let Some(path) = slot.path.as_deref() {
            match DirectoryWatcher::open(path) {
                Ok(watcher) => slot.watcher = Some(watcher),
                Err(_) => slot.was_missing = true,
            }
        }
        slot
    }

    fn event_handle(&self) -> Option<HANDLE> {
        self.watcher.as_ref().map(DirectoryWatcher::event_handle)
    }

    fn poll(&mut self, shared: &BusShared) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let poll = watcher.poll();
        let kind = match poll {
            DirectoryPoll::Unchanged => return,
            DirectoryPoll::Changed => {
                if self.plugins {
                    KernelEventKind::PluginsDirectory
                } else {
                    KernelEventKind::GrantsDirectory
                }
            }
            DirectoryPoll::Overflow => KernelEventKind::DirectoryOverflow {
                plugins: self.plugins,
            },
            DirectoryPoll::Error => {
                self.watcher = None;
                self.was_missing = true;
                KernelEventKind::DirectoryError {
                    plugins: self.plugins,
                }
            }
            DirectoryPoll::ParentReplaced => {
                self.watcher = None;
                self.was_missing = true;
                KernelEventKind::DirectoryParentReplaced {
                    plugins: self.plugins,
                }
            }
        };
        self.bump_gen(shared);
        shared.broadcast(kind);
    }

    fn verify_or_reopen(&mut self, shared: &BusShared) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if let Some(watcher) = self.watcher.as_ref() {
            if watcher.verify_parent().is_err() {
                self.watcher = None;
                self.was_missing = true;
                self.bump_gen(shared);
                shared.broadcast(KernelEventKind::DirectoryParentReplaced {
                    plugins: self.plugins,
                });
            }
            return;
        }
        if let Ok(watcher) = DirectoryWatcher::open(&path) {
            self.watcher = Some(watcher);
            if self.was_missing {
                self.was_missing = false;
                self.bump_gen(shared);
                shared.broadcast(if self.plugins {
                    KernelEventKind::PluginsDirectory
                } else {
                    KernelEventKind::GrantsDirectory
                });
            }
        }
    }

    fn bump_gen(&self, shared: &BusShared) {
        if self.plugins {
            shared.plugins_gen.fetch_add(1, Ordering::Release);
        } else {
            shared.grants_gen.fetch_add(1, Ordering::Release);
        }
    }
}

struct SessionWindow {
    hwnd: HWND,
    class: Vec<u16>,
    module: *mut c_void,
    state: Box<SessionWindowState>,
}

struct SessionWindowState {
    callback_state: Arc<OsCallbackState>,
    wts_registered: bool,
}

impl SessionWindow {
    fn create(callback_state: Arc<OsCallbackState>) -> Option<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!("RigPanelEventBusSession_{}_{}\0", std::process::id(), id);
        let class: Vec<u16> = name.encode_utf16().collect();
        // SAFETY: null requests the current executable module handle.
        let module = unsafe { GetModuleHandleW(ptr::null()) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(session_window_proc),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        // SAFETY: class name is NUL-terminated and lives for this call.
        if unsafe { RegisterClassW(&wc) } == 0 {
            return None;
        }
        let mut state = Box::new(SessionWindowState {
            callback_state,
            wts_registered: false,
        });
        // SAFETY: message-only hidden window owned strictly by the event-bus thread;
        // `state` stays boxed at a stable address until DestroyWindow finishes.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                module,
                (&raw const *state).cast(),
            )
        };
        if hwnd.is_null() {
            unsafe { UnregisterClassW(class.as_ptr(), module) };
            return None;
        }
        // SAFETY: hwnd is a valid window owned by this thread.
        state.wts_registered =
            unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } != 0;
        Some(Self {
            hwnd,
            class,
            module,
            state,
        })
    }
}

impl Drop for SessionWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // SAFETY: DestroyWindow runs WM_DESTROY on this thread, where WTS is unregistered
            // before GWLP_USERDATA is cleared and `self.state` is dropped.
            unsafe {
                if self.state.wts_registered {
                    let _ = WTSUnRegisterSessionNotification(self.hwnd);
                    self.state.wts_registered = false;
                }
                DestroyWindow(self.hwnd);
            }
            self.hwnd = ptr::null_mut();
        }
        if !self.class.is_empty() {
            unsafe { UnregisterClassW(self.class.as_ptr(), self.module) };
            self.class.clear();
        }
    }
}

unsafe extern "system" fn session_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let creation = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, creation.lpCreateParams as isize) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SessionWindowState };
    match (message, unsafe { ptr.as_mut() }) {
        (WM_WTSSESSION_CHANGE, Some(state)) => {
            if let Some(kind) = session_change_event_kind(wparam) {
                match kind {
                    KernelEventKind::SessionLock => {
                        state
                            .callback_state
                            .last_session_kind
                            .store(KIND_FIRST, Ordering::Release);
                        state
                            .callback_state
                            .session_lock_gen
                            .fetch_add(1, Ordering::Release);
                    }
                    KernelEventKind::SessionUnlock => {
                        state
                            .callback_state
                            .last_session_kind
                            .store(KIND_SECOND, Ordering::Release);
                        state
                            .callback_state
                            .session_unlock_gen
                            .fetch_add(1, Ordering::Release);
                    }
                    _ => {}
                }
                state.callback_state.signal();
            }
            return 0;
        }
        (WM_DESTROY, Some(state)) => {
            if state.wts_registered {
                unsafe {
                    let _ = WTSUnRegisterSessionNotification(hwnd);
                }
                state.wts_registered = false;
            }
        }
        (WM_NCDESTROY, _) => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct PairTracker {
    first_kind: KernelEventKind,
    second_kind: KernelEventKind,
    last_first: u64,
    last_second: u64,
}

impl PairTracker {
    fn emit(&mut self, shared: &BusShared, first_gen: u64, second_gen: u64, last_seen_kind: u8) {
        let first_changed = first_gen != self.last_first;
        let second_changed = second_gen != self.last_second;
        self.last_first = first_gen;
        self.last_second = second_gen;
        match (first_changed, second_changed) {
            (true, false) => shared.broadcast(self.first_kind),
            (false, true) => shared.broadcast(self.second_kind),
            (true, true) => {
                if last_seen_kind == KIND_FIRST {
                    shared.broadcast(self.second_kind);
                    shared.broadcast(self.first_kind);
                } else {
                    shared.broadcast(self.first_kind);
                    shared.broadcast(self.second_kind);
                }
            }
            (false, false) => {}
        }
    }
}

fn run_bus_loop(
    shared: Arc<BusShared>,
    plugins_dir: Option<PathBuf>,
    grants_dir: Option<PathBuf>,
    ready: std::sync::mpsc::SyncSender<()>,
) {
    // Open and arm overlapped ReadDirectoryChangesW and the WTS message window
    // on this long-lived worker thread so caller-thread exit cannot cancel IRPs
    // or orphan the session notification HWND.
    let mut plugins = DirSlot::new(plugins_dir, true);
    let mut grants = DirSlot::new(grants_dir, false);
    let _session_window = SessionWindow::create(Arc::clone(&shared.callback_state));
    let _ = ready.send(());
    let mut last_topology = shared.callback_state.topology_gen.load(Ordering::Acquire);
    let mut power_tracker = PairTracker {
        first_kind: KernelEventKind::PowerSuspend,
        second_kind: KernelEventKind::PowerResume,
        last_first: shared.callback_state.suspend_gen.load(Ordering::Acquire),
        last_second: shared.callback_state.resume_gen.load(Ordering::Acquire),
    };
    let mut session_tracker = PairTracker {
        first_kind: KernelEventKind::SessionLock,
        second_kind: KernelEventKind::SessionUnlock,
        last_first: shared
            .callback_state
            .session_lock_gen
            .load(Ordering::Acquire),
        last_second: shared
            .callback_state
            .session_unlock_gen
            .load(Ordering::Acquire),
    };
    let mut next_parent_check = Instant::now() + PARENT_CHECK_INTERVAL;

    while !shared.stop.load(Ordering::Acquire) {
        let mut handles = [ptr::null_mut(); 4];
        handles[0] = shared.stop_event.as_raw_handle();
        handles[1] = shared.callback_state.os_event.as_raw_handle();
        let mut count = 2u32;
        if let Some(handle) = plugins.event_handle() {
            handles[count as usize] = handle;
            count += 1;
        }
        if let Some(handle) = grants.event_handle() {
            handles[count as usize] = handle;
            count += 1;
        }

        let wait_ms = next_parent_check
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(PARENT_CHECK_INTERVAL.as_millis()) as u32;
        // SAFETY: `count` initialized handles remain open for the duration of the wait.
        let result = unsafe {
            MsgWaitForMultipleObjects(
                count,
                handles.as_ptr(),
                0,
                wait_ms,
                QS_POSTMESSAGE | QS_SENDMESSAGE,
            )
        };
        if shared.stop.load(Ordering::Acquire) || result == WAIT_OBJECT_0 {
            break;
        }
        if result == WAIT_OBJECT_0 + count {
            let mut msg = MSG::default();
            // SAFETY: drains queued messages for the hidden session-notification window.
            unsafe {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        } else if result != WAIT_TIMEOUT
            && !(WAIT_OBJECT_0..WAIT_OBJECT_0 + count).contains(&result)
        {
            break;
        }

        let topology = shared.callback_state.topology_gen.load(Ordering::Acquire);
        if topology != last_topology {
            last_topology = topology;
            shared.broadcast(KernelEventKind::UsbOrHidTopology);
        }
        power_tracker.emit(
            &shared,
            shared.callback_state.suspend_gen.load(Ordering::Acquire),
            shared.callback_state.resume_gen.load(Ordering::Acquire),
            shared
                .callback_state
                .last_power_kind
                .load(Ordering::Acquire),
        );
        session_tracker.emit(
            &shared,
            shared
                .callback_state
                .session_lock_gen
                .load(Ordering::Acquire),
            shared
                .callback_state
                .session_unlock_gen
                .load(Ordering::Acquire),
            shared
                .callback_state
                .last_session_kind
                .load(Ordering::Acquire),
        );
        plugins.poll(&shared);
        grants.poll(&shared);

        if Instant::now() >= next_parent_check {
            next_parent_check = Instant::now() + PARENT_CHECK_INTERVAL;
            plugins.verify_or_reopen(&shared);
            grants.verify_or_reopen(&shared);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn directory_watcher_detects_write_and_parent_replacement() {
        let root = tempfile_dir("dir-watch");
        let target = root.join("plugins");
        let backup = root.join("plugins-backup");
        fs::create_dir_all(&target).unwrap();

        let mut watcher = DirectoryWatcher::open(&target).unwrap();
        assert_eq!(watcher.poll(), DirectoryPoll::Unchanged);
        assert!(watcher.verify_parent().is_ok());

        fs::write(target.join("a.rgp"), b"hello").unwrap();
        assert_eq!(watcher.poll(), DirectoryPoll::Changed);

        // Replacing the directory itself must fail verify_parent().
        fs::rename(&target, &backup).unwrap();
        fs::create_dir_all(&target).unwrap();
        assert!(watcher.verify_parent().is_err());

        drop(watcher);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kernel_event_bus_notifies_subscriber_and_drops_cleanly() {
        let root = tempfile_dir("event-bus");
        let plugins = root.join("plugins");
        let grants = root.join("grants");
        fs::create_dir_all(&plugins).unwrap();
        fs::create_dir_all(&grants).unwrap();

        let bus = KernelEventBus::start(Some(plugins.clone()), Some(grants)).unwrap();
        let sub = bus.subscribe();
        let before = bus.generations();

        fs::write(plugins.join("sample.rgp"), b"payload").unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut received = None;
        while Instant::now() < deadline {
            if let Some(event) = sub.try_recv() {
                received = Some(event);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let event = received.expect("expected plugins directory event");
        assert_eq!(event.kind, KernelEventKind::PluginsDirectory);
        assert!(event.generations.plugins > before.plugins);

        drop(sub);
        drop(bus);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn power_and_session_event_mapping_covers_suspend_resume_and_lock_unlock() {
        assert_eq!(
            power_event_kind(PBT_APMSUSPEND),
            Some(KernelEventKind::PowerSuspend)
        );
        for resume in [
            PBT_APMRESUMEAUTOMATIC,
            PBT_APMRESUMESUSPEND,
            PBT_APMRESUMECRITICAL,
            PBT_APMRESUMESTANDBY,
        ] {
            assert_eq!(power_event_kind(resume), Some(KernelEventKind::PowerResume));
            assert!(is_suspend_resume_event(resume));
        }
        assert!(is_suspend_resume_event(PBT_APMSUSPEND));
        assert_eq!(power_event_kind(0xFFFF), None);
        assert!(!is_suspend_resume_event(0xFFFF));

        assert_eq!(
            session_change_event_kind(WTS_SESSION_LOCK as usize),
            Some(KernelEventKind::SessionLock)
        );
        assert_eq!(
            session_change_event_kind(WTS_SESSION_UNLOCK as usize),
            Some(KernelEventKind::SessionUnlock)
        );
        assert_eq!(session_change_event_kind(0xFFFF), None);
    }

    fn tempfile_dir(label: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("rigpanel-{label}-{}-{unique}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }
}
