//! Real Ctrl+C delivery in a private pseudoconsole and read-only Worker PID proof.
use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
            LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOEXW, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

pub(super) struct IsolatedWatch {
    pid: u32,
    process: OwnedHandle,
    console: Pseudoconsole,
}

impl IsolatedWatch {
    pub(super) fn start(dir: &Path) -> Self {
        Self::open(
            dir,
            OsStr::new(env!("CARGO_BIN_EXE_rigpanel-cli")),
            "plugin watch device.rgp.luau",
            false,
        )
    }

    pub(super) fn start_helper(dir: &Path, name: &str) -> Self {
        Self::open(
            dir,
            std::env::current_exe().unwrap().as_os_str(),
            &format!("--exact {name}"),
            true,
        )
    }

    fn open(dir: &Path, exe: &OsStr, args: &str, helper: bool) -> Self {
        let console = Pseudoconsole::open();
        let attributes = Attributes::with_console(console.handle);
        let mut command = OsString::from("\"");
        command.push(exe);
        command.push("\" ");
        command.push(args);
        let mut command = wide(&command);
        let mut data = OsString::from("LOCALAPPDATA=");
        data.push(dir);
        let mut environment = wide(&data);
        if helper {
            environment.extend(wide(OsStr::new("RIGPANEL_TEST_WATCH_HELPER=1")));
        }
        let mut system_root = OsString::from("SystemRoot=");
        system_root.push(std::env::var_os("SystemRoot").unwrap());
        environment.extend(wide(&system_root));
        environment.push(0);
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        info.lpAttributeList = attributes.list();
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: the strings are NUL-terminated and command is writable. The
        // attribute list is live and references the owned pseudoconsole.
        let ok = unsafe {
            CreateProcessW(
                wide(exe).as_ptr(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                wide(dir.as_os_str()).as_ptr(),
                &info.StartupInfo,
                &mut started,
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        // SAFETY: CreateProcessW returned owned process and thread handles.
        let (process, _main_thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.hProcess),
                OwnedHandle::from_raw_handle(started.hThread),
            )
        };
        Self {
            pid: started.dwProcessId,
            process,
            console,
        }
    }

    pub(super) fn wait_for_worker(&self) -> OwnedHandle {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(worker) = child_of(self.pid) {
                return worker;
            }
            assert_eq!(wait(&self.process, 0), WAIT_TIMEOUT);
            assert!(Instant::now() < deadline, "offline worker did not start");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn send_ctrl_c(&mut self) {
        // The private console interprets this as two Ctrl+C key presses.
        self.console.input.write_all(b"\x03\x03").unwrap();
    }

    pub(super) fn exit_code(&self) -> u32 {
        assert_eq!(wait(&self.process, 2_000), WAIT_OBJECT_0);
        let mut code = 0;
        // SAFETY: self owns the process handle and code is writable.
        assert_ne!(
            unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) },
            0
        );
        code
    }
}

pub(super) fn is_helper() -> bool {
    std::env::var_os("RIGPANEL_TEST_WATCH_HELPER").is_some()
}

pub(super) fn ignore_ctrl_c() {
    // SAFETY: only the pseudoconsole helper opts out of handling its test signal.
    assert_ne!(
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 1) },
        0
    );
}

impl Drop for IsolatedWatch {
    fn drop(&mut self) {
        if wait(&self.process, 0) == WAIT_TIMEOUT {
            // SAFETY: this handle refers only to the test process we launched.
            unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
            let _ = wait(&self.process, 2_000);
        }
    }
}

struct Pseudoconsole {
    handle: HPCON,
    input: io::PipeWriter,
    drain: Option<JoinHandle<()>>,
}

impl Pseudoconsole {
    fn open() -> Self {
        let (input_reader, input) = io::pipe().unwrap();
        let (mut output, output_writer) = io::pipe().unwrap();
        let mut handle = 0;
        // SAFETY: the pipes are synchronous with the requested direction and
        // handle points to writable storage. The console keeps its own ends.
        let status = unsafe {
            CreatePseudoConsole(
                COORD { X: 80, Y: 24 },
                input_reader.as_raw_handle(),
                output_writer.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        assert!(status >= 0, "CreatePseudoConsole failed ({status:#x})");
        let drain = thread::spawn(move || {
            let _ = io::copy(&mut output, &mut io::sink());
        });
        Self {
            handle,
            input,
            drain: Some(drain),
        }
    }
}

impl Drop for Pseudoconsole {
    fn drop(&mut self) {
        // SAFETY: this handle is owned here and is closed once, while output drains.
        unsafe { ClosePseudoConsole(self.handle) };
        let _ = self.drain.take().unwrap().join();
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn with_console(console: HPCON) -> Self {
        let mut size = 0;
        // SAFETY: a null first argument requests the buffer size.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        assert!(size > 0);
        let mut words = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: the buffer is word-aligned and large enough for the list.
        let ok = unsafe {
            InitializeProcThreadAttributeList(words.as_mut_ptr().cast(), 1, 0, &mut size)
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        let attributes = Self(words);
        // SAFETY: this attribute takes the value of a live pseudoconsole handle.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                attributes.list(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const _,
                size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        attributes
    }

    fn list(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_ptr().cast_mut().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the initialized list is deleted before freeing its allocation.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

pub(super) fn assert_exited(process: &OwnedHandle) {
    assert_eq!(
        wait(process, 0),
        WAIT_OBJECT_0,
        "watch exited before its Worker"
    );
}

fn child_of(parent: u32) -> Option<OwnedHandle> {
    // SAFETY: this read-only snapshot does not open or affect the listed processes.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert_ne!(raw, INVALID_HANDLE_VALUE, "{}", io::Error::last_os_error());
    // SAFETY: a successful snapshot returned an owned handle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: snapshot and entry are valid for the two enumeration functions.
    unsafe {
        let mut found = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while found != 0 {
            if entry.th32ParentProcessID == parent {
                let worker = OpenProcess(PROCESS_SYNCHRONIZE, 0, entry.th32ProcessID);
                if !worker.is_null() {
                    let handle = OwnedHandle::from_raw_handle(worker);
                    if wait(&handle, 0) == WAIT_TIMEOUT {
                        return Some(handle);
                    }
                }
            }
            found = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
    }
    None
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

fn wait(process: &OwnedHandle, milliseconds: u32) -> u32 {
    // SAFETY: the caller owns a waitable, still-open process handle.
    unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) }
}
