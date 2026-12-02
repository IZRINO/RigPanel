use std::fmt::Write as _;

use rigpanel_platform::plugin_management::{Diagnostics, OfflineResult};
use rigpanel_presentation::offline_hid_trace_line;

use super::*;

impl LiveOperation {
    fn phase(self) -> &'static str {
        match self {
            Self::Inspect => "状态检查",
            Self::Read => "设置读取",
            Self::Apply => "设置提交",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Inspect => "检查设备",
            Self::Read => "读取设置",
            Self::Apply => "提交设置",
        }
    }
}

impl OfflineOperation {
    fn title(self) -> &'static str {
        match self {
            Self::Check => "校验",
            Self::Test => "测试",
            Self::Rerun => "重载并重跑上次测试",
        }
    }
}

impl OfflineStep {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Check => "校验",
            Self::Test => "测试",
        }
    }
}

impl DebugOutput {
    pub(super) fn summary(&self) -> Option<String> {
        match self.record.as_ref()? {
            Record::Live {
                operation,
                outcome: Some(outcome),
                ..
            } => {
                let code = match outcome {
                    LiveOutcome::Succeeded => None,
                    LiveOutcome::Failed(LiveFailure::Capability(error)) => Some(error.to_string()),
                    LiveOutcome::Failed(LiveFailure::Unconfirmed) => Some("Unconfirmed".into()),
                };
                Some(summary(
                    "实机",
                    operation.phase(),
                    operation.title(),
                    code.as_deref(),
                    1,
                    false,
                ))
            }
            Record::Offline {
                operation,
                completed: Some(completed),
                ..
            } => Some(
                completed
                    .steps(*operation)
                    .map(|(step, report)| offline_summary(*operation, step.title(), report))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            ),
            _ => None,
        }
    }

    pub(super) fn offline_details(&self, minimum: LogLevel) -> Vec<(OfflineStep, Option<String>)> {
        self.completed_offline()
            .into_iter()
            .flat_map(|(_, operation, completed)| completed.steps(operation))
            .map(|(step, report)| {
                (
                    step,
                    report
                        .as_ref()
                        .ok()
                        .map(|report| render_diagnostics(&report.diagnostics, minimum)),
                )
            })
            .collect()
    }

    pub(super) fn raw_copy_ticket(&self) -> Option<DebugTicket> {
        let (ticket, operation, completed) = self.completed_offline()?;
        completed
            .steps(operation)
            .filter_map(|(_, report)| report.as_ref().ok())
            .any(|report| {
                let diagnostics = &report.diagnostics;
                diagnostics.truncated
                    || !diagnostics.logs.entries.is_empty()
                    || !diagnostics.errors.entries.is_empty()
                    || !diagnostics.trace.entries.is_empty()
            })
            .then_some(ticket)
    }

    pub(super) fn confirmed_raw(&self, ticket: DebugTicket) -> Option<String> {
        if self.raw_copy_ticket()? != ticket {
            return None;
        }
        Some(
            self.offline_details(LogLevel::Trace)
                .into_iter()
                .filter_map(|(step, text)| {
                    let text = text.filter(|text| !text.is_empty())?;
                    Some(format!("{}\n{text}", step.title()))
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
        )
    }
}

fn offline_summary(
    operation: OfflineOperation,
    phase: &str,
    report: &Result<OfflineReport, ManagementError>,
) -> String {
    let (phase, error, count, truncated) = match report {
        Err(error) => (phase, Some(error_code(*error)), 0, false),
        Ok(report) => {
            let error = match &report.result {
                OfflineResult::Failed(error) => Some((phase, error_code((*error).into()))),
                OfflineResult::Tested(test) => test
                    .cases
                    .iter()
                    .find_map(|case| case.outcome.as_ref().err())
                    .map(|error| (error.phase.label(), error.error.to_string())),
                OfflineResult::Checked(_) => None,
            };
            let count = report.diagnostics.logs.entries.len()
                + report.diagnostics.errors.entries.len()
                + report.diagnostics.trace.entries.len();
            let (phase, error) = match error {
                Some((phase, code)) => (phase, Some(code)),
                None => (phase, None),
            };
            (phase, error, count, report.diagnostics.truncated)
        }
    };
    summary(
        "离线",
        phase,
        operation.title(),
        error.as_deref(),
        count,
        truncated,
    )
}

fn error_code(error: ManagementError) -> String {
    match error {
        ManagementError::Module(code) | ManagementError::Operation(code) => code.to_string(),
        // ManagementError variants carry only bounded, typed reasons. In particular,
        // they do not carry user data or OS error text.
        code => format!("{code:?}"),
    }
}

fn summary(
    source: &str,
    phase: &str,
    operation: &str,
    code: Option<&str>,
    count: usize,
    truncated: bool,
) -> String {
    let mut text = format!("来源：{source}\n阶段：{phase}\n操作：{operation}");
    let _ = write!(
        text,
        "\n错误码：{}\n事件计数：{count}\n截断：{}",
        code.unwrap_or("无"),
        if truncated { "是" } else { "否" }
    );
    text
}

fn render_diagnostics(diagnostics: &Diagnostics, minimum: LogLevel) -> String {
    let mut text = String::new();
    // RGP0 strips host provenance from the wire and bounds and escapes Luau
    // text. Keep the original escaped representation for review and copying.
    for entry in &diagnostics.logs.entries {
        if entry.level >= minimum {
            let _ = writeln!(text, "[{}] {}", entry.level.as_str(), entry.message);
        }
    }
    if diagnostics.logs.truncated {
        text.push_str("日志已截断\n");
    }
    for error in &diagnostics.errors.entries {
        if let Some(location) = &error.location {
            let _ = writeln!(
                text,
                "Luau {}:{} {}",
                location.file, location.line, error.message
            );
        } else {
            let _ = writeln!(text, "Luau {}", error.message);
        }
        for frame in &error.stack {
            let _ = write!(text, "  at {}:{}", frame.location.file, frame.location.line);
            if let Some(function) = &frame.function {
                let _ = write!(text, " ({function})");
            }
            text.push('\n');
        }
    }
    if diagnostics.errors.truncated {
        text.push_str("Luau 错误详情已截断\n");
    }
    if !diagnostics.trace.entries.is_empty() || diagnostics.trace.truncated {
        text.push_str("HID Trace\n");
        for event in &diagnostics.trace.entries {
            let _ = writeln!(text, "{}", offline_hid_trace_line(event));
        }
        if diagnostics.trace.truncated {
            text.push_str("HID Trace 已截断\n");
        }
    }
    if diagnostics.truncated {
        text.push_str("诊断已截断\n");
    }
    if text.ends_with('\n') {
        text.pop();
    }
    text
}
