use crate::{HEADER, HostError, MAX_REPLY_BYTES, Operation, WORKER_ARG, reply_length};
use std::{
    io::{self, Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command, Stdio},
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
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Pipes::PeekNamedPipe,
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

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
            LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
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

pub(super) fn run(operation: Operation, timeout: Duration) -> Result<Vec<u8>, HostError> {
    if timeout.is_zero() {
        return Err(HostError::TimedOut);
    }
    let start = Instant::now();
    let job = single_worker_job()?;
    let mut child = Command::new(std::env::current_exe()?)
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
        // This is the first and only write (6 bytes) to an initially empty pipe.
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(&operation.request())?;
        read_reply(&mut child, operation, start, timeout)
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

fn read_reply(
    child: &mut Child,
    operation: Operation,
    start: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, HostError> {
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut frame = Vec::new();
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(HostError::TimedOut);
        }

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
        if ok == 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error().map(|code| code as u32) {
                Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => available = 0,
                _ => return Err(err.into()),
            }
        }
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
        if status.is_some() {
            return Ok(frame);
        }
        // A signalled process wakes us immediately. No helper thread owns an indefinite read.
        let wait_ms = remaining.as_millis().clamp(1, 10) as u32;
        // SAFETY: we exclusively own the child handle through this bounded wait.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_FAILED {
            return Err(io::Error::last_os_error().into());
        }
    }
}
