use crate::{
    HEADER, HostError, MAX_REPLY_BYTES, OfflineCancellation, Operation, WORKER_ARG, reply_length,
};
use std::{
    io::{self, Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, WAIT_FAILED, WAIT_OBJECT_0},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        },
        Pipes::{PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState},
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

const WORKER_LIMIT_FLAGS: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;

/// The job handle is unnamed and not inheritable; only this host owns it.
fn single_worker_job() -> io::Result<OwnedHandle> {
    // SAFETY: null security attributes use the caller's default security descriptor.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a new, owned kernel handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            ActiveProcessLimit: 1,
            LimitFlags: WORKER_LIMIT_FLAGS,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `limits` has the SDK type, size and lifetime for this information class.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

pub(super) fn has_worker_job() -> bool {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: a null handle queries the current process's immediate Job.
    // The output buffer is writable and matches the information class.
    let ok = unsafe {
        QueryInformationJobObject(
            ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
            ptr::null_mut(),
        )
    };
    let basic = limits.BasicLimitInformation;
    ok != 0 && basic.ActiveProcessLimit == 1 && basic.LimitFlags == WORKER_LIMIT_FLAGS
}

pub(super) fn run(
    operation: Operation,
    request: &[u8],
    timeout: Duration,
    executable: Option<&Path>,
    cancellation: Option<&OfflineCancellation>,
) -> Result<Vec<u8>, HostError> {
    let budget = WaitBudget {
        start: Instant::now(),
        timeout,
        cancellation,
    };
    budget.remaining()?;
    let job = single_worker_job()?;
    let executable =
        executable.map_or_else(std::env::current_exe, |path| Ok(PathBuf::from(path)))?;
    let mut child = Command::new(executable)
        .arg(WORKER_ARG)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        // SAFETY: both owning handles live through assignment. No callback is
        // dispatched before the request is sent. Refuse an incompatible outer job.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let input = child.stdin.take().expect("piped stdin");
        write_request(input, &mut child, request, &budget)?;
        read_reply(&mut child, operation, &budget)
    })();

    if result.is_err() {
        // Also covers errors before job assignment; never kill by name or enumerate PIDs.
        drop(child.stdin.take());
        drop(job);
        let _ = child.kill();
        // SAFETY: the process handle from Command is valid until `child` drops.
        let wait = unsafe { WaitForSingleObject(child.as_raw_handle(), 1_000) };
        if wait != WAIT_OBJECT_0 {
            return Err(HostError::CleanupPending);
        }
    }
    result
}

fn write_request(
    mut input: ChildStdin,
    child: &mut Child,
    mut request: &[u8],
    budget: &WaitBudget<'_>,
) -> Result<(), HostError> {
    // SAFETY: this handle is the supervisor's write end of the byte pipe.
    // PIPE_NOWAIT permits a zero-byte or partial write when its buffer is
    // full. The worker's read handle keeps its default blocking mode.
    if unsafe {
        SetNamedPipeHandleState(
            input.as_raw_handle(),
            &PIPE_NOWAIT,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    while !request.is_empty() {
        budget.remaining()?;
        // Let the offline upload stream catch up without a 10 ms delay for
        // every full pipe buffer. Device requests retain the slower polling.
        let n = input.write(request)?;
        if n != 0 {
            request = &request[n..];
            continue;
        }
        if let Some(status) = child.try_wait()? {
            return Err(HostError::Exited(status.code()));
        }
        let remaining = budget.remaining()?;
        let wait = if request.len() > crate::MAX_REQUEST_BYTES {
            remaining.min(Duration::from_millis(1))
        } else {
            remaining
        };
        wait_for_worker(child, wait)?;
    }
    // Dropping this handle delivers the EOF required before dispatch.
    Ok(())
}

fn read_reply(
    child: &mut Child,
    operation: Operation,
    budget: &WaitBudget<'_>,
) -> Result<Vec<u8>, HostError> {
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut frame = Vec::new();
    loop {
        budget.remaining()?;

        // Check exit *before* checking available bytes, to avoid losing the last write.
        let status = child.try_wait()?;
        if let Some(s) = status
            && !s.success()
        {
            return Err(HostError::Exited(s.code()));
        }
        let mut available = 0;
        // SAFETY: this supervisor exclusively owns this pipe handle. No read is
        // ever pending on it when we peek. Ask only for the number of queued bytes.
        let ok = unsafe {
            PeekNamedPipe(
                stdout.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        let eof = if ok == 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error().map(|code| code as u32) {
                Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => true,
                _ => return Err(err.into()),
            }
        } else {
            false
        };
        let n = available as usize;
        if n > HEADER + MAX_REPLY_BYTES - frame.len() {
            return Err(HostError::ResponseTooLarge);
        }
        if n != 0 {
            let old_len = frame.len();
            frame.resize(old_len + n, 0);
            // Only this caller can consume the buffered bytes counted above.
            stdout.read_exact(&mut frame[old_len..])?;
            reply_length(operation, &frame)?;
            continue;
        }
        if eof && status.is_some() {
            return Ok(frame);
        }
        let remaining = budget.remaining()?;
        if status.is_some() {
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        } else {
            wait_for_worker(child, remaining)?;
        }
    }
}

struct WaitBudget<'a> {
    start: Instant,
    timeout: Duration,
    cancellation: Option<&'a OfflineCancellation>,
}

impl WaitBudget<'_> {
    fn remaining(&self) -> Result<Duration, HostError> {
        if self
            .cancellation
            .is_some_and(OfflineCancellation::is_cancelled)
        {
            return Err(HostError::Cancelled);
        }
        let remaining = self.timeout.saturating_sub(self.start.elapsed());
        if remaining.is_zero() {
            return Err(HostError::TimedOut);
        }
        Ok(remaining)
    }
}

fn wait_for_worker(child: &Child, remaining: Duration) -> Result<(), HostError> {
    // A signalled process wakes us immediately. Each pipe wait has a deadline.
    let wait_ms = remaining.as_millis().clamp(1, 10) as u32;
    // SAFETY: the Child owns a valid process handle through the bounded wait.
    if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_FAILED {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
