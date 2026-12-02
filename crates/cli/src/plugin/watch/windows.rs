//! Nonrecursive directory notifications and process-local console interruption.
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{self, Path, PathBuf},
    ptr::{self, NonNull},
    slice,
    sync::atomic::{AtomicBool, Ordering},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_IO_INCOMPLETE, ERROR_NOT_SUPPORTED,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_OLD_NAME,
        FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
        FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_READ_ATTRIBUTES,
        FileCaseSensitiveInfo, FindClose, FindFirstFileW, GetFileInformationByHandle,
        GetFileInformationByHandleEx, ReadDirectoryChangesW, WIN32_FIND_DATAW,
    },
    System::{
        Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler},
        IO::{CancelIoEx, CancelSynchronousIo, GetOverlappedResult, OVERLAPPED},
        SystemServices::FILE_CS_FLAG_CASE_SENSITIVE_DIR,
        Threading::{CreateEventW, ResetEvent, WaitForMultipleObjects, WaitForSingleObject},
    },
};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub(super) fn cancel_thread_io<T>(thread: &JoinHandle<T>) {
    // SAFETY: JoinHandle owns this round thread's handle. Win32 marks only
    // its currently pending synchronous I/O operations as canceled.
    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
}

unsafe extern "system" fn console_control(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        INTERRUPTED.store(true, Ordering::Relaxed);
        1
    } else {
        0
    }
}

pub(super) fn install_interrupt() -> io::Result<()> {
    // Only one watch runs per CLI process. Keep the handler through process
    // exit, so repeated Ctrl+C cannot invoke the default handler during cleanup.
    // SAFETY: the callback only accesses a process-lifetime atomic flag.
    if unsafe { SetConsoleCtrlHandler(Some(console_control), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a null callback enables ordinary Ctrl+C delivery to this process.
    if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn interrupt_requested() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

pub(super) struct DirectoryChanges {
    directories: Vec<DirectoryWatch>,
    next_parent_check: Instant,
}

impl DirectoryChanges {
    pub(super) fn start(package: &Path, fixture: Option<&Path>) -> io::Result<Self> {
        let mut directories = Vec::<DirectoryWatch>::new();
        for path in [package].into_iter().chain(fixture) {
            let absolute = path::absolute(path)?;
            let parent = absolute
                .parent()
                .ok_or(io::ErrorKind::InvalidInput)?
                .to_owned();
            let name = absolute.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            let resolved_parent = parent.canonicalize()?;
            let target = TargetName::new(parent, &resolved_parent.join(name), name.encode_wide());
            if let Some(directory) = directories
                .iter_mut()
                .find(|dir| dir.path == resolved_parent)
            {
                directory.targets.push(target);
            } else {
                let mut directory = DirectoryWatch::open(resolved_parent, target)?;
                directory.arm()?;
                directories.push(directory);
            }
        }
        Ok(Self {
            directories,
            next_parent_check: Instant::now() + PARENT_CHECK_INTERVAL,
        })
    }

    pub(super) fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
        // One or two distinct parent directories, each with its own manual-reset event.
        let mut events = [ptr::null_mut(); 2];
        for (slot, watch) in events.iter_mut().zip(&self.directories) {
            *slot = watch.event.as_raw_handle();
        }
        let count = self.directories.len() as u32;
        let timeout = timeout.as_millis() as u32;
        // SAFETY: count is the number of initialized handles in the array.
        let result = unsafe { WaitForMultipleObjects(count, events.as_ptr(), 0, timeout) };
        if result == WAIT_TIMEOUT {
            return Ok(false);
        }
        if !(WAIT_OBJECT_0..WAIT_OBJECT_0 + count).contains(&result) {
            return Err(io::Error::last_os_error());
        }
        let mut changed = false;
        for watch in &mut self.directories {
            // Check both events to avoid starving the second directory under load.
            // SAFETY: watch owns a valid event that remains open for the wait.
            match unsafe { WaitForSingleObject(watch.event.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => changed |= watch.complete()?,
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }
        }
        Ok(changed)
    }

    pub(super) fn verify_parents(&mut self, before_dispatch: bool) -> io::Result<()> {
        if before_dispatch || Instant::now() >= self.next_parent_check {
            self.next_parent_check = Instant::now() + PARENT_CHECK_INTERVAL;
            for watch in &self.directories {
                watch.verify_parent()?;
            }
        }
        Ok(())
    }
}

const BUFFER_WORDS: usize = 16 * 1024;
const NAME_HEADER_SIZE: usize = 12;
const PARENT_CHECK_INTERVAL: Duration = Duration::from_millis(250);

struct Request {
    overlapped: OVERLAPPED,
    // The API requires the buffer to have DWORD alignment.
    buffer: [u32; BUFFER_WORDS],
}

struct DirectoryWatch {
    path: PathBuf,
    directory: File,
    identity: DirectoryIdentity,
    event: OwnedHandle,
    // The OS keeps raw pointers to this allocation until the read completes.
    request: NonNull<Request>,
    pending: bool,
    case_sensitive: bool,
    targets: Vec<TargetName>,
}

impl DirectoryWatch {
    fn open(path: PathBuf, target: TargetName) -> io::Result<Self> {
        let directory = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(&path)?;
        if !directory.metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let identity = DirectoryIdentity::of(&directory)?;
        let case_sensitive = directory_case_sensitive(&directory)?;
        // SAFETY: an unnamed, non-inheritable event with default security.
        let raw_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw_event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful CreateEventW produced this owned handle.
        let event = unsafe { OwnedHandle::from_raw_handle(raw_event) };
        let request = NonNull::from(Box::leak(Box::new(Request {
            overlapped: OVERLAPPED {
                hEvent: event.as_raw_handle(),
                ..OVERLAPPED::default()
            },
            buffer: [0; BUFFER_WORDS],
        })));
        Ok(Self {
            identity,
            path,
            directory,
            event,
            request,
            pending: false,
            case_sensitive,
            targets: vec![target],
        })
    }

    fn verify_parent(&self) -> io::Result<()> {
        // ReadDirectoryChangesW follows the opened directory handle when the
        // parent is moved; it does not notify us of the move itself.
        for target in &self.targets {
            let current = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&target.parent)?;
            if DirectoryIdentity::of(&current)? != self.identity {
                return Err(io::Error::other("所选文件的父目录已替换"));
            }
        }
        Ok(())
    }

    fn arm(&mut self) -> io::Result<()> {
        debug_assert!(!self.pending);
        // SAFETY: the event is owned and any previous read has finished.
        if unsafe { ResetEvent(self.event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let request = self.request.as_ptr();
        // SAFETY: the aligned buffer, OVERLAPPED and handles remain live and
        // untouched until this read completes or Drop cancels and waits for it.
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
                    | FILE_NOTIFY_CHANGE_SIZE,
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

    fn complete(&mut self) -> io::Result<bool> {
        let request = self.request.as_ptr();
        let mut count = 0;
        // SAFETY: this OVERLAPPED belongs to the still-open directory handle.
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
            return Err(error);
        }
        self.pending = false;
        if count == 0 {
            return Err(io::Error::other("系统丢失了目录变更通知"));
        }
        if count as usize > size_of::<[u32; BUFFER_WORDS]>() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: the read has completed, and count fits inside the allocation.
        let buffer =
            unsafe { slice::from_raw_parts((&raw const (*request).buffer).cast(), count as usize) };
        let changed = self.selected_in(buffer)?;
        self.arm()?;
        Ok(changed)
    }

    fn selected_in(&mut self, mut buffer: &[u8]) -> io::Result<bool> {
        let current: Vec<_> = self.targets.iter().map(TargetName::read_aliases).collect();
        let mut selected = false;
        loop {
            let header = buffer
                .first_chunk::<NAME_HEADER_SIZE>()
                .ok_or(io::ErrorKind::InvalidData)?;
            let next = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
            let action = u32::from_le_bytes(header[4..8].try_into().unwrap());
            let name_size = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
            let end = NAME_HEADER_SIZE
                .checked_add(name_size)
                .ok_or(io::ErrorKind::InvalidData)?;
            let name_bytes = buffer
                .get(NAME_HEADER_SIZE..end)
                .ok_or(io::ErrorKind::InvalidData)?;
            if name_size == 0 || !name_size.is_multiple_of(2) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            // SAFETY: record offsets are DWORD-aligned and the filename starts at
            // a DWORD boundary, with an even length inside the completed buffer.
            let name =
                unsafe { slice::from_raw_parts(name_bytes.as_ptr().cast::<u16>(), name_size / 2) };
            let removed = matches!(action, FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME);
            selected |= self.targets.iter().zip(&current).any(|(target, current)| {
                target.matches(name, current, removed, self.case_sensitive)
            });
            if next == 0 {
                for (target, aliases) in self.targets.iter_mut().zip(current) {
                    target.aliases = aliases;
                }
                return Ok(selected);
            }
            if next < end || !next.is_multiple_of(size_of::<u32>()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            buffer = buffer.get(next..).ok_or(io::ErrorKind::InvalidData)?;
        }
    }
}

struct TargetName {
    parent: PathBuf,
    name: Vec<u16>,
    search_path: Vec<u16>,
    aliases: Option<FileAliases>,
}

impl TargetName {
    fn new(parent: PathBuf, path: &Path, name: impl Iterator<Item = u16>) -> Self {
        let mut target = Self {
            parent,
            name: name.collect(),
            search_path: path.as_os_str().encode_wide().chain(Some(0)).collect(),
            aliases: None,
        };
        target.aliases = target.read_aliases();
        target
    }

    fn read_aliases(&self) -> Option<FileAliases> {
        if self.name.iter().any(|unit| matches!(*unit, 0 | 42 | 63)) {
            // FindFirstFileW treats '*' and '?' as search patterns.
            return None;
        }
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: the UTF-16 path is NUL-terminated and the result is writable.
        let handle = unsafe { FindFirstFileW(self.search_path.as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: close the search handle produced by the successful lookup.
        unsafe { FindClose(handle) };
        Some(FileAliases {
            long: data.cFileName,
            short: data.cAlternateFileName,
        })
    }

    fn matches(
        &self,
        name: &[u16],
        current: &Option<FileAliases>,
        removed: bool,
        case_sensitive: bool,
    ) -> bool {
        let matches = |other: &[u16]| {
            if other.is_empty() {
                false
            } else if case_sensitive || name == other {
                name == other
            } else {
                // SAFETY: both UTF-16 buffers are live for their explicit lengths.
                unsafe {
                    CompareStringOrdinal(
                        name.as_ptr(),
                        name.len() as i32,
                        other.as_ptr(),
                        other.len() as i32,
                        1,
                    ) == CSTR_EQUAL
                }
            }
        };
        let matches_aliases = |aliases: &FileAliases| {
            [aliases.long.as_slice(), aliases.short.as_slice()]
                .into_iter()
                .any(|alias| {
                    matches(&alias[..alias.iter().position(|&n| n == 0).unwrap_or(alias.len())])
                })
        };
        // For removal and the source half of a rename, lookup may no longer
        // find the selected file. Those events also use its previous two names.
        matches(&self.name)
            || current.as_ref().is_some_and(matches_aliases)
            || (removed && self.aliases.as_ref().is_some_and(matches_aliases))
    }
}

struct FileAliases {
    long: [u16; 260],
    short: [u16; 14],
}

fn directory_case_sensitive(directory: &File) -> io::Result<bool> {
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    // SAFETY: info is writable and uses the exact information class's layout.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
        )
    };
    if ok != 0 {
        return Ok(info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error().is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED
        )
    }) {
        return Ok(false);
    }
    Err(error)
}

#[derive(PartialEq, Eq)]
struct DirectoryIdentity {
    volume: u32,
    file_index: (u32, u32),
}

impl DirectoryIdentity {
    fn of(directory: &File) -> io::Result<Self> {
        let mut metadata = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file handle is live and metadata points to writable memory.
        if unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut metadata) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            volume: metadata.dwVolumeSerialNumber,
            file_index: (metadata.nFileIndexHigh, metadata.nFileIndexLow),
        })
    }
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        let request = self.request.as_ptr();
        // SAFETY: no one else owns the request. The overlapped read must finish
        // before its buffer, OVERLAPPED or either handle is released.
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
