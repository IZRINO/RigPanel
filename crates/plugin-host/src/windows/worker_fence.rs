use crate::{DeviceWorkerKey, HostError};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Child,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        GetFileInformationByHandle, GetFileType, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    },
    System::{
        ProcessStatus::K32EnumProcesses,
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    },
};

const MAGIC: &[u8; 4] = b"RPF1";
const RECORD_BYTES: usize = 16;

static FLUSH_COUNT: AtomicU64 = AtomicU64::new(0);

/// Total number of `FlushFileBuffers` (`sync_all`) calls executed by `WorkerFence::remember`
/// in this process. Used to assert zero extra flushes across steady-state `RGP3` operations.
pub fn worker_fence_flush_count() -> u64 {
    FLUSH_COUNT.load(Ordering::Acquire)
}

/// The gate serializes startup and record changes across host processes.
/// The record survives an unconfirmed worker exit and abrupt host exit.
pub(super) struct WorkerFence {
    _gate: File,
    record: PathBuf,
}

impl WorkerFence {
    pub(super) fn acquire(key: DeviceWorkerKey<'_>) -> Result<Self, HostError> {
        fs::create_dir_all(key.locks_directory).map_err(|_| HostError::CleanupPending)?;
        let dir =
            fs::symlink_metadata(key.locks_directory).map_err(|_| HostError::CleanupPending)?;
        if !dir.is_dir() || dir.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(HostError::CleanupPending);
        }
        let model = format!("hid-{:04x}-{:04x}", key.vid, key.pid);
        let gate = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(key.locks_directory.join(format!("{model}.launch.lock")))
            .map_err(|_| HostError::CleanupPending)?;
        ordinary_file(&gate).map_err(|_| HostError::CleanupPending)?;
        gate.try_lock().map_err(|_| HostError::CleanupPending)?;
        let fence = Self {
            _gate: gate,
            record: key.locks_directory.join(format!("{model}.worker.fence")),
        };
        if let Some(instance) = fence.read()? {
            if !instance.exited() {
                return Err(HostError::CleanupPending);
            }
            fs::remove_file(&fence.record).map_err(|_| HostError::CleanupPending)?;
        }
        Ok(fence)
    }

    fn read(&self) -> Result<Option<WorkerInstance>, HostError> {
        let mut file = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.record)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(HostError::CleanupPending),
        };
        ordinary_file(&file).map_err(|_| HostError::CleanupPending)?;
        let mut bytes = [0; RECORD_BYTES];
        file.read_exact(&mut bytes)
            .map_err(|_| HostError::CleanupPending)?;
        if file.read(&mut [0]).map_err(|_| HostError::CleanupPending)? != 0 {
            return Err(HostError::CleanupPending);
        }
        WorkerInstance::decode(&bytes)
            .map(Some)
            .ok_or(HostError::CleanupPending)
    }

    pub(super) fn remember(&self, child: &Child) -> Result<(), HostError> {
        let created = creation_time(child.as_raw_handle()).ok_or(HostError::CleanupPending)?;
        let data = WorkerInstance {
            pid: child.id(),
            created,
        }
        .encode();
        let (mut file, temp) =
            create_staging(&self.record).map_err(|_| HostError::CleanupPending)?;
        let written = file.write_all(&data).and_then(|()| {
            FLUSH_COUNT.fetch_add(1, Ordering::Release);
            file.sync_all()
        });
        drop(file);
        if written
            .and_then(|()| publish_record(&temp, &self.record))
            .is_err()
        {
            let _ = fs::remove_file(temp);
            return Err(HostError::CleanupPending);
        }
        Ok(())
    }

    pub(super) fn clear_after_exit(&self) {
        let _ = fs::remove_file(&self.record);
    }
}

fn ordinary_file(file: &File) -> io::Result<()> {
    let handle = file.as_raw_handle();
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns the handle and the structure is writable.
    if unsafe {
        GetFileType(handle) != FILE_TYPE_DISK
            || GetFileInformationByHandle(handle, &mut information) == 0
    } || information.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
        != 0
        || information.nNumberOfLinks != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe worker fence file",
        ));
    }
    Ok(())
}

fn create_staging(record: &Path) -> io::Result<(File, PathBuf)> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let process_id = std::process::id();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    for _ in 0..8 {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = record.with_extension(format!("fence.{process_id:x}.{now:x}.{sequence:x}.tmp"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path);
        match file {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn publish_record(staging: &Path, record: &Path) -> io::Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let staging = wide(staging);
    let record = wide(record);
    // SAFETY: both buffers are NUL-terminated and live through the call.
    // Both files are in the same directory. Fail if the target already exists.
    let moved = unsafe { MoveFileExW(staging.as_ptr(), record.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct WorkerInstance {
    pid: u32,
    created: u64,
}

impl WorkerInstance {
    fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut record = [0; RECORD_BYTES];
        record[..4].copy_from_slice(MAGIC);
        record[4..8].copy_from_slice(&self.pid.to_le_bytes());
        record[8..].copy_from_slice(&self.created.to_le_bytes());
        record
    }

    fn decode(bytes: &[u8; RECORD_BYTES]) -> Option<Self> {
        if &bytes[..4] != MAGIC {
            return None;
        }
        let pid = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let created = u64::from_le_bytes(bytes[8..].try_into().ok()?);
        (pid != 0 && created != 0).then_some(Self { pid, created })
    }

    fn exited(&self) -> bool {
        // SAFETY: the prior PID comes from a validated private worker
        // record. The new handle can only be used to query and wait.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                self.pid,
            )
        };
        if raw.is_null() {
            // An access error may hide a process that still exists.
            return io::Error::last_os_error().raw_os_error()
                == Some(ERROR_INVALID_PARAMETER as i32)
                && pid_absent(self.pid);
        }
        // SAFETY: OpenProcess returned an owned handle.
        let process = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: this is an owned, waitable process handle.
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => true,
            // A live PID with a different creation time has been reused.
            WAIT_TIMEOUT => creation_time(process.as_raw_handle())
                .is_some_and(|created| created != self.created),
            _ => false,
        }
    }
}

fn creation_time(handle: HANDLE) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the caller has a live handle and four writable FILETIME values.
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn pid_absent(pid: u32) -> bool {
    for capacity in [1024, 4096, 16_384, 65_536] {
        let mut pids = vec![0u32; capacity];
        let buffer_bytes = size_of_val(pids.as_slice());
        let mut returned = 0;
        // SAFETY: the buffer is writable for its declared length in bytes.
        let ok = unsafe { K32EnumProcesses(pids.as_mut_ptr(), buffer_bytes as u32, &mut returned) };
        let returned = returned as usize;
        if ok == 0
            || returned == 0
            || returned > buffer_bytes
            || !returned.is_multiple_of(size_of::<u32>())
        {
            return false;
        }
        if pids[..returned / size_of::<u32>()].contains(&pid) {
            return false;
        }
        if returned < buffer_bytes {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Command, Stdio},
        time::{SystemTime, UNIX_EPOCH},
    };

    const CHILD: &str = "RIGPANEL_FENCE_TEST_WAIT_ON_STDIN";

    #[test]
    fn parked_child() {
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
        }
    }

    #[test]
    fn persisted_proof_refuses_a_live_worker_after_launcher_handles_are_closed() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = std::env::temp_dir().join(format!(
            "rigpanel-worker-fence-{}-{nonce}",
            std::process::id()
        ));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "windows::worker_fence::tests::parked_child"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let model = DeviceWorkerKey::new(0xfffe, 0x4321, &scratch);
        let fence = WorkerFence::acquire(model).unwrap();
        let record = fence.record.clone();
        fence.remember(&child).unwrap();
        drop(fence);
        assert!(matches!(
            WorkerFence::acquire(model),
            Err(HostError::CleanupPending)
        ));

        // Releasing stdin lets this exact synthetic child terminate.
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        drop(child);
        assert!(WorkerFence::acquire(model).is_ok());
        assert!(!record.exists(), "the previous process was proven gone");

        fs::write(&record, b"invalid").unwrap();
        assert!(matches!(
            WorkerFence::acquire(model),
            Err(HostError::CleanupPending)
        ));
        fs::remove_file(record).unwrap();
        for file in fs::read_dir(&scratch).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        fs::remove_dir(scratch).unwrap();
    }

    #[test]
    fn staged_record_preserves_a_preexisting_link_to_unrelated_data() {
        let scratch =
            std::env::temp_dir().join(format!("rigpanel-worker-staging-{}", std::process::id()));
        let fence = WorkerFence::acquire(DeviceWorkerKey::new(0xfffe, 0x4321, &scratch)).unwrap();
        let unrelated = scratch.join("unrelated");
        let preexisting = fence.record.with_extension("fence.new");
        fs::write(&unrelated, b"keep this data").unwrap();
        fs::hard_link(&unrelated, &preexisting).unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "windows::worker_fence::tests::parked_child"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let attempt = fence.remember(&child);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        let preserved = fs::read(&unrelated).unwrap();
        let still_present = preexisting.exists();
        drop(fence);
        for file in fs::read_dir(&scratch).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        fs::remove_dir(scratch).unwrap();

        assert!(attempt.is_ok());
        assert_eq!(preserved, b"keep this data");
        assert!(still_present);
    }

    #[test]
    fn fence_refuses_linked_gate_or_record_even_when_their_target_is_well_formed() {
        let scratch =
            std::env::temp_dir().join(format!("rigpanel-worker-file-{}", std::process::id()));
        let model = DeviceWorkerKey::new(0xfffe, 0x4321, &scratch);
        let fence = WorkerFence::acquire(model).unwrap();
        let record = fence.record.clone();
        drop(fence);
        let gate = scratch.join("hid-fffe-4321.launch.lock");
        let unrelated = scratch.join("unrelated");
        fs::write(&unrelated, b"unrelated gate contents").unwrap();
        fs::remove_file(&gate).unwrap();
        fs::hard_link(&unrelated, &gate).unwrap();
        assert!(matches!(
            WorkerFence::acquire(model),
            Err(HostError::CleanupPending)
        ));
        fs::remove_file(gate).unwrap();

        let timestamp = creation_time(current_process()).unwrap();
        let data = WorkerInstance {
            pid: std::process::id(),
            created: timestamp - 1,
        }
        .encode();
        fs::write(&unrelated, data).unwrap();
        fs::hard_link(&unrelated, &record).unwrap();
        assert!(matches!(
            WorkerFence::acquire(model),
            Err(HostError::CleanupPending)
        ));
        assert_eq!(fs::read(&unrelated).unwrap(), data);
        for file in fs::read_dir(&scratch).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        fs::remove_dir(scratch).unwrap();
    }

    fn current_process() -> HANDLE {
        // SAFETY: GetCurrentProcess returns a pseudo-handle for this process.
        unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() }
    }
}
