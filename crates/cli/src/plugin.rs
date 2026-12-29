//! Developer commands over the shared offline worker route.
use rigpanel_platform::plugin_management::{
    Diagnostics, LogLevel, ManagementError, OfflineOptions, OfflineReport, OfflineResult,
    OfflineSnapshot,
};
use rigpanel_platform::{PlatformContext, SettingKey};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
};

mod source;
#[cfg(windows)]
mod watch;

const USAGE: &str = "用法：plugin check <路径> [--candidate] [--log-level <级别>] 或 \
    plugin test <路径> --fixture <JSON 路径> [--candidate] [--trace] [--fault-inject] [--log-level <级别>] 或 \
    plugin watch <路径> [--fixture <JSON 路径>] [--no-trace] [--log-level <级别>]";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Check,
    Test,
    Watch,
}

struct Command<'a> {
    mode: Mode,
    package: &'a Path,
    fixture: Option<&'a Path>,
    candidate: bool,
    fault_inject: bool,
    options: OfflineOptions,
}

fn parse(args: &[OsString]) -> Result<Command<'_>, String> {
    let [command, package, flags @ ..] = args else {
        return Err(USAGE.into());
    };
    let mode = match command.to_str() {
        Some("check") => Mode::Check,
        Some("test") => Mode::Test,
        Some("watch") => Mode::Watch,
        _ => return Err(USAGE.into()),
    };
    let mut fixture = None;
    let mut candidate = false;
    let mut fault_inject = false;
    let mut log_level: Option<LogLevel> = None;
    let mut trace = false;
    let mut no_trace = false;
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.to_str() {
            Some("--candidate") if mode != Mode::Watch => {
                if candidate {
                    return Err("--candidate 只能指定一次".into());
                }
                candidate = true;
            }
            Some("--fixture") if mode != Mode::Check => {
                if fixture.is_some() {
                    return Err("--fixture 只能指定一次".into());
                }
                let path = flags.next().ok_or("--fixture 需要 JSON 夹具路径")?;
                fixture = Some(Path::new(path));
            }
            Some("--log-level") => {
                if log_level.is_some() {
                    return Err("--log-level 只能指定一次".into());
                }
                log_level = Some(
                    flags
                        .next()
                        .and_then(|value| value.to_str())
                        .and_then(|value| value.parse().ok())
                        .ok_or("--log-level 需要级别 trace, debug, info, warn, error")?,
                );
            }
            Some("--trace") => {
                if mode != Mode::Test {
                    return Err("--trace 仅用于 plugin test".into());
                }
                if trace {
                    return Err("--trace 只能指定一次".into());
                }
                trace = true;
            }
            Some("--fault-inject") => {
                if mode != Mode::Test {
                    return Err("--fault-inject 仅用于 plugin test".into());
                }
                if fault_inject {
                    return Err("--fault-inject 只能指定一次".into());
                }
                fault_inject = true;
            }
            Some("--no-trace") if mode == Mode::Watch => {
                if no_trace {
                    return Err("--no-trace 只能指定一次".into());
                }
                no_trace = true;
            }
            _ => return Err(USAGE.into()),
        }
    }
    if mode == Mode::Test && fixture.is_none() {
        return Err("plugin test 需要 --fixture <JSON 路径>".into());
    }
    if mode == Mode::Watch {
        trace = fixture.is_some() && !no_trace;
    }
    Ok(Command {
        mode,
        package: Path::new(package),
        fixture,
        candidate,
        fault_inject,
        options: OfflineOptions {
            log_level: log_level.unwrap_or(match mode {
                Mode::Watch => LogLevel::Debug,
                _ => OfflineOptions::default().log_level,
            }),
            trace,
        },
    })
}

pub(super) fn run(args: &[OsString], ctx: Option<&PlatformContext>) -> Result<(), String> {
    if let [action, rest @ ..] = args
        && action == "source"
    {
        return source::run(rest);
    }
    let command = parse(args)?;
    if command.mode == Mode::Watch {
        #[cfg(windows)]
        return watch::run(command, ctx);
        #[cfg(not(windows))]
        return Err("插件文件监听仅支持 Windows".into());
    }
    let Command {
        package,
        fixture,
        candidate,
        fault_inject,
        options,
        ..
    } = command;
    let snapshot = if candidate {
        OfflineSnapshot::read_candidate_with(ctx, package, fixture)
    } else {
        OfflineSnapshot::read_with(ctx, package, fixture)
    }
    .map_err(management_error)?;
    let report = if fixture.is_some() {
        snapshot.test(options, None)
    } else {
        snapshot.check(options.log_level, None)
    }
    .map_err(management_error)?;
    show_report(report, options.trace)?;
    if fault_inject {
        let fault_report = snapshot.fault_inject().map_err(management_error)?;
        show_fault_report(&fault_report)?;
    }
    Ok(())
}

fn show_fault_report(
    report: &rigpanel_platform::plugin_management::FaultReport,
) -> Result<(), String> {
    if report.passed() {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(
            stdout,
            "fault_inject: 通过（trials={}, write_resends={}, panics={}, unauthorized_sends={}, accepted_faults={}）",
            report.trials,
            report.write_resends,
            report.panics,
            report.unauthorized_sends,
            report.accepted_faults
        )
        .and_then(|()| stdout.flush());
        return Ok(());
    }
    let mut stderr = io::stderr().lock();
    for finding in &report.findings {
        let index = finding
            .exchange_index
            .map_or_else(|| "-".into(), |i| i.to_string());
        let _ = writeln!(
            stderr,
            "fault_inject violation: target={} phase={} exchange={} fault={} {}",
            finding.target.display_name(),
            finding.phase,
            index,
            finding.fault.as_str(),
            finding.violation
        );
    }
    let _ = stderr.flush();
    Err(format!(
        "故障注入未通过（trials={}, write_resends={}, panics={}, unauthorized_sends={}, accepted_faults={}）",
        report.trials,
        report.write_resends,
        report.panics,
        report.unauthorized_sends,
        report.accepted_faults
    ))
}

pub(super) fn report_watch_error(error: String) {
    #[cfg(windows)]
    watch::report_error(error);
    #[cfg(not(windows))]
    {
        let _ = writeln!(io::stderr().lock(), "{error}");
    }
}

fn management_error(error: ManagementError) -> String {
    match error {
        ManagementError::Operation(_) | ManagementError::OfflineResponse => {
            format!("{error}（诊断详情不可用）")
        }
        _ => error.to_string(),
    }
}

fn show_report(report: OfflineReport, trace: bool) -> Result<(), String> {
    // Losing an output stream must not change the operation's result.
    let _ = show_diagnostics(&mut io::stderr().lock(), &report.diagnostics, trace);
    let mut summary = Vec::new();
    let result = match report.result {
        OfflineResult::Checked(result) => {
            writeln!(
                summary,
                "plugin_id: {}\ncontent_sha256: {}\n能力：",
                result.plugin_id, result.content_sha256
            )
            .unwrap();
            for id in result.capabilities {
                writeln!(summary, "  {}", id.as_str()).unwrap();
            }
            if !result.settings.is_empty() {
                writeln!(summary, "插件专属设置：").unwrap();
                for key in result.settings {
                    writeln!(summary, "  {}", SettingKey::Custom(key).luau_name()).unwrap();
                }
            }
            Ok(())
        }
        OfflineResult::Tested(result) => {
            writeln!(summary, "plugin_id: {}", result.plugin_id).unwrap();
            let mut all_passed = true;
            for case in result.cases {
                let key = case.key();
                let id = key.display_name();
                match case.outcome() {
                    Ok(()) => writeln!(summary, "{id}：通过").unwrap(),
                    Err(failure) => {
                        all_passed = false;
                        writeln!(
                            summary,
                            "{id}：失败（{}，{}）",
                            failure.phase.label(),
                            failure.error
                        )
                        .unwrap();
                    }
                }
            }
            all_passed.then_some(()).ok_or("插件夹具未通过".into())
        }
        OfflineResult::Failed(error) => Err(error.to_string()),
    };
    if !summary.is_empty() {
        // Complete lines allow Windows watch to cancel a blocked write without
        // leaving a partial line buffered for another write at process exit.
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(&summary).and_then(|()| stdout.flush());
    }
    result
}

fn show_diagnostics(
    stderr: &mut impl Write,
    diagnostics: &Diagnostics,
    trace_requested: bool,
) -> io::Result<()> {
    for entry in &diagnostics.logs.entries {
        writeln!(stderr, "[{}] {}", entry.level.as_str(), entry.message)?;
    }
    if diagnostics.logs.truncated {
        writeln!(stderr, "日志已截断")?;
    }

    for error in &diagnostics.errors.entries {
        match &error.location {
            Some(location) => {
                writeln!(
                    stderr,
                    "Luau {}:{} {}",
                    location.file, location.line, error.message
                )?;
            }
            None => writeln!(stderr, "Luau {}", error.message)?,
        }
        for frame in &error.stack {
            let location = &frame.location;
            match &frame.function {
                Some(function) => {
                    writeln!(
                        stderr,
                        "  at {}:{} ({function})",
                        location.file, location.line
                    )?;
                }
                None => writeln!(stderr, "  at {}:{}", location.file, location.line)?,
            }
        }
    }
    if diagnostics.errors.truncated {
        writeln!(stderr, "Luau 错误详情已截断")?;
    }

    if trace_requested {
        writeln!(stderr, "HID Trace")?;
        for event in &diagnostics.trace.entries {
            writeln!(
                stderr,
                "  {}",
                rigpanel_presentation::offline_hid_trace_line(event)
            )?;
        }
        if diagnostics.trace.truncated {
            writeln!(stderr, "HID Trace 已截断")?;
        }
    }
    if diagnostics.truncated {
        writeln!(stderr, "诊断已截断")?;
    }
    Ok(())
}
