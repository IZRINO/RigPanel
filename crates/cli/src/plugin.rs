//! Developer commands over the shared offline worker route.
use rigpanel_platform::plugin_management::{
    self, Diagnostics, ExchangeKind, Frame, LogLevel, ManagementError, MatchOutcome,
    OfflineCaseResult, OfflineOptions, OfflineResult, TraceEvent, TraceKind,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
};

const USAGE: &str = "用法：plugin check <路径> [--log-level <级别>] 或 \
    plugin test <路径> --fixture <JSON 路径> [--trace] [--log-level <级别>]";

struct Command<'a> {
    package: &'a Path,
    fixture: Option<&'a Path>,
    options: OfflineOptions,
}

fn parse(args: &[OsString]) -> Result<Command<'_>, String> {
    let [command, package, flags @ ..] = args else {
        return Err(USAGE.into());
    };
    let is_test = match command.to_str() {
        Some("check") => false,
        Some("test") => true,
        _ => return Err(USAGE.into()),
    };
    let mut fixture = None;
    let mut log_level: Option<LogLevel> = None;
    let mut trace = false;
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.to_str() {
            Some("--fixture") if is_test => {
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
                if !is_test {
                    return Err("--trace 仅用于 plugin test".into());
                }
                if trace {
                    return Err("--trace 只能指定一次".into());
                }
                trace = true;
            }
            _ => return Err(USAGE.into()),
        }
    }
    if is_test && fixture.is_none() {
        return Err("plugin test 需要 --fixture <JSON 路径>".into());
    }
    Ok(Command {
        package: Path::new(package),
        fixture,
        options: OfflineOptions {
            log_level: log_level.unwrap_or(OfflineOptions::default().log_level),
            trace,
        },
    })
}

pub(super) fn run(args: &[OsString]) -> Result<(), String> {
    let Command {
        package,
        fixture,
        options,
    } = parse(args)?;
    let report = match fixture {
        None => plugin_management::check_path_with_options(package, options),
        Some(fixture) => plugin_management::test_path_with_options(package, fixture, options),
    }
    .map_err(|error| match error {
        ManagementError::Operation(_) | ManagementError::OfflineResponse => {
            format!("{error}（诊断详情不可用）")
        }
        _ => error.to_string(),
    })?;
    // Losing the diagnostic stream must not change the operation's result.
    let _ = show_diagnostics(&mut io::stderr().lock(), &report.diagnostics, options.trace);
    match report.result {
        OfflineResult::Checked(result) => {
            println!(
                "plugin_id: {}\ncontent_sha256: {}\n能力：",
                result.plugin_id, result.content_sha256
            );
            for id in result.capabilities {
                println!("  {}", id.as_str());
            }
            Ok(())
        }
        OfflineResult::Tested(result) => {
            println!("plugin_id: {}", result.plugin_id);
            let mut all_passed = true;
            for OfflineCaseResult {
                capability,
                outcome,
            } in result.cases
            {
                let id = capability.as_str();
                match outcome {
                    Ok(()) => println!("{id}：通过"),
                    Err(failure) => {
                        all_passed = false;
                        println!("{id}：失败（{}，{}）", failure.phase.label(), failure.error);
                    }
                }
            }
            all_passed.then_some(()).ok_or("插件夹具未通过".into())
        }
        OfflineResult::Failed(error) => Err(error.to_string()),
    }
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
            show_trace_event(stderr, event)?;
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

fn show_trace_event(stderr: &mut impl Write, event: &TraceEvent) -> io::Result<()> {
    let operation_name = |operation: &ExchangeKind| match operation {
        ExchangeKind::Query => "query",
        ExchangeKind::Send => "send",
    };
    let details = match &event.kind {
        TraceKind::Output {
            operation,
            frame,
            expected,
            submitted,
        } => {
            let mut text = format!("{} {}", operation_name(operation), frame_text(frame));
            if let Some(expected) = expected {
                text.push_str(&format!(" expected={}", operation_name(expected)));
            }
            if !submitted {
                text.push_str("（未提交）");
            }
            text
        }
        TraceKind::Candidate { frame, outcome } => {
            let outcome = match outcome {
                MatchOutcome::Skipped => "skipped",
                MatchOutcome::Error => "error",
                MatchOutcome::Rejected => "false (rejected)",
                MatchOutcome::Hit => "true (hit)",
            };
            format!("input {} matches={outcome}", frame_text(frame))
        }
        TraceKind::Difference {
            offset,
            actual_len,
            expected_len,
            window_start,
            actual_hex,
            expected_hex,
        } => format!(
            "diff offset={offset} window_start={window_start} \
             actual({actual_len})={actual_hex} expected({expected_len})={expected_hex}"
        ),
        TraceKind::ExchangeTypeMismatch { actual, expected } => format!(
            "交换类型不符 actual={} expected={}",
            operation_name(actual),
            operation_name(expected),
        ),
        TraceKind::ExtraCall { operation } => format!("额外的 {} 调用", operation_name(operation)),
        TraceKind::Unconsumed { count } => format!("未耗尽交换 count={count}"),
        TraceKind::Timeout => "模拟查询超时".into(),
    };
    let capability = event.capability.map_or("-", |id| id.as_str());
    let phase = event.phase.as_deref().unwrap_or("-");
    let candidate = event
        .candidate
        .map_or_else(String::new, |index| format!(" candidate={index}"));
    writeln!(
        stderr,
        "  #{} +{}us {capability}/{phase} exchange={}{candidate} {details}",
        event.sequence, event.elapsed_us, event.exchange
    )
}

fn frame_text(frame: &Frame) -> String {
    let suffix = if frame.truncated {
        "（前缀截断）"
    } else {
        ""
    };
    format!("len={} {}{suffix}", frame.len, frame.hex)
}
