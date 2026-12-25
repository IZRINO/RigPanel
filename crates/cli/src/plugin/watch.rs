use super::{Command, management_error, show_report};
use rigpanel_platform::plugin_management::{
    ManagementError, OfflineCancellation, OfflineOptions, OfflineSnapshot,
};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod windows;
use windows::{DirectoryChanges, cancel_thread_io, install_interrupt, interrupt_requested};

const DEBOUNCE: Duration = Duration::from_millis(300);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const EXIT_REPORT_BUDGET: Duration = Duration::from_millis(200);
const ROUND_REAP_BUDGET: Duration = Duration::from_secs(2);
const LISTENER_REAP_BUDGET: Duration = Duration::from_millis(500);

pub(super) fn report_error(error: String) {
    // Supply the terminal error when stderr is readable. A redirected pipe
    // may never drain, so it must not determine whether the process exits.
    let Ok(writer) = thread::Builder::new().spawn(move || {
        let _ = writeln!(io::stderr().lock(), "{error}");
    }) else {
        return;
    };
    let deadline = Instant::now() + EXIT_REPORT_BUDGET;
    while !writer.is_finished() && Instant::now() < deadline {
        thread::sleep(POLL_INTERVAL);
    }
    if writer.is_finished() {
        let _ = writer.join();
    } else {
        cancel_thread_io(&writer);
    }
}

pub(super) fn run(
    command: Command<'_>,
    ctx: Option<&rigpanel_platform::PlatformContext>,
) -> Result<(), String> {
    install_interrupt().map_err(|error| format!("无法监听 Ctrl+C（{error}）"))?;
    let listener = Listener::start(
        command.package.to_owned(),
        command.fixture.map(Path::to_owned),
    )
    .map_err(listener_error)?;
    let cancellation = OfflineCancellation::default();

    let mut first_round = true;
    let mut next_round = None::<Instant>;
    let mut running = None::<JoinHandle<Result<(), String>>>;
    let stopped = loop {
        if interrupt_requested() {
            break Ok(());
        }
        let notice = match listener.receive() {
            Ok(notice) => notice,
            Err(error) => break Err(listener_error(error)),
        };
        if let Some(changed) = notice.changed {
            next_round = Some(changed + DEBOUNCE);
        }
        if running.as_ref().is_some_and(JoinHandle::is_finished)
            && let Err(error) = finish(running.take().expect("finished round"))
        {
            break Err(error);
        }
        if notice.ready
            && running.is_none()
            && (first_round || next_round.is_some_and(|at| Instant::now() >= at))
        {
            let package = command.package.to_owned();
            let fixture = command.fixture.map(Path::to_owned);
            let options = command.options;
            let token = cancellation.clone();
            let ctx = ctx.cloned();
            let round = thread::Builder::new()
                .name("plugin watch".into())
                .spawn(move || {
                    match run_round(ctx.as_ref(), &package, fixture.as_deref(), options, &token) {
                        Ok(()) | Err(RoundError::Cancelled) => Ok(()),
                        Err(RoundError::Failed(error)) => {
                            if !stopped(&token) {
                                let _ = writeln!(io::stderr().lock(), "{error}");
                            }
                            Ok(())
                        }
                        Err(RoundError::CleanupPending(error)) => Err(error),
                    }
                });
            match round {
                Ok(round) => running = Some(round),
                Err(error) => break Err(format!("无法启动离线轮次（{error}）")),
            }
            first_round = false;
            next_round = None;
        }
        thread::sleep(POLL_INTERVAL);
    };
    cancellation.cancel();
    let worker_outcome = if let Some(round) = running {
        // The supervisor handles Worker termination. Also unblock an ordinary
        // synchronous file or redirected stream write in the round thread.
        if cancel_io_until(&round, ROUND_REAP_BUDGET) {
            finish(round)
        } else {
            Err("离线轮次回收未确认（诊断详情不可用）".into())
        }
    } else {
        Ok(())
    };
    let listener_outcome = listener.stop().map_err(listener_error);
    worker_outcome.and(stopped).and(listener_outcome)
}

#[derive(Default)]
struct Notice {
    ready: bool,
    changed: Option<Instant>,
    failure: Option<io::Error>,
}

struct Listener {
    notices: Arc<Mutex<Notice>>,
    stopping: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Listener {
    fn start(package: PathBuf, fixture: Option<PathBuf>) -> io::Result<Self> {
        let notices = Arc::new(Mutex::new(Notice::default()));
        let stopping = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("plugin watch notifications".into())
            .spawn({
                let notices = Arc::clone(&notices);
                let stopping = Arc::clone(&stopping);
                move || {
                    let mut changes = match DirectoryChanges::start(&package, fixture.as_deref()) {
                        Ok(changes) => changes,
                        Err(error) => {
                            notices.lock().expect("listener notices").failure = Some(error);
                            return;
                        }
                    };
                    if let Err(error) = changes.verify_parents(true) {
                        notices.lock().expect("listener notices").failure = Some(error);
                        return;
                    }
                    notices.lock().expect("listener notices").ready = true;
                    while !stopping.load(Ordering::Acquire) {
                        let event = changes.wait(POLL_INTERVAL).and_then(|changed| {
                            changes.verify_parents(changed)?;
                            Ok(changed)
                        });
                        match event {
                            Ok(true) => {
                                notices.lock().expect("listener notices").changed =
                                    Some(Instant::now());
                            }
                            Ok(false) => {}
                            Err(error) => {
                                notices.lock().expect("listener notices").failure = Some(error);
                                return;
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            notices,
            stopping,
            thread,
        })
    }

    fn receive(&self) -> io::Result<Notice> {
        let finished = self.thread.is_finished();
        let mut notices = self
            .notices
            .lock()
            .map_err(|_| io::Error::other("监听线程异常退出"))?;
        if let Some(error) = notices.failure.take() {
            return Err(error);
        }
        if finished {
            return Err(io::Error::other("监听线程意外结束"));
        }
        Ok(Notice {
            ready: notices.ready,
            changed: notices.changed.take(),
            failure: None,
        })
    }

    fn stop(self) -> io::Result<()> {
        self.stopping.store(true, Ordering::Release);
        // A filesystem or redirector can delay a synchronous metadata query.
        // The listener owns its handles independently of the already-reaped Worker.
        if !cancel_io_until(&self.thread, LISTENER_REAP_BUDGET) {
            return Err(io::Error::other("监听线程回收未确认"));
        }
        self.thread
            .join()
            .map_err(|_| io::Error::other("监听线程异常退出"))
    }
}

fn cancel_io_until<T>(thread: &JoinHandle<T>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !thread.is_finished() && Instant::now() < deadline {
        cancel_thread_io(thread);
        thread::sleep(POLL_INTERVAL);
    }
    thread.is_finished()
}

fn run_round(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    package: &Path,
    fixture: Option<&Path>,
    options: OfflineOptions,
    cancellation: &OfflineCancellation,
) -> Result<(), RoundError> {
    if stopped(cancellation) {
        return Ok(());
    }
    let snapshot = OfflineSnapshot::read_with(ctx, package, fixture)?;
    if stopped(cancellation) {
        return Ok(());
    }
    let report = snapshot.check(options.log_level, Some(cancellation))?;
    if stopped(cancellation) {
        return Ok(());
    }
    show_report(report, false).map_err(RoundError::Failed)?;
    if fixture.is_some() && !stopped(cancellation) {
        let report = snapshot.test(options, Some(cancellation))?;
        if !stopped(cancellation) {
            show_report(report, options.trace).map_err(RoundError::Failed)?;
        }
    }
    Ok(())
}

fn stopped(cancellation: &OfflineCancellation) -> bool {
    interrupt_requested() || cancellation.is_cancelled()
}

enum RoundError {
    Failed(String),
    CleanupPending(String),
    Cancelled,
}

impl From<ManagementError> for RoundError {
    fn from(error: ManagementError) -> Self {
        if error == ManagementError::Cancelled {
            Self::Cancelled
        } else if error.cleanup_pending() {
            Self::CleanupPending(management_error(error))
        } else {
            Self::Failed(management_error(error))
        }
    }
}

fn finish(round: JoinHandle<Result<(), String>>) -> Result<(), String> {
    round.join().map_err(|_| "离线轮次异常退出".to_owned())?
}

fn listener_error(error: io::Error) -> String {
    format!("插件文件监听失败（{error}）")
}
