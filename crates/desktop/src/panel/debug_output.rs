//! Session state for the single most recently started foreground plugin operation.

use rigpanel_platform::{
    CapabilityError,
    plugin_management::{LogLevel, ManagementError, OfflineReport},
};

mod format;
mod view;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DebugTicket(u64);

#[derive(Clone, Copy)]
pub(super) enum OfflineOperation {
    Check,
    Test,
    Rerun,
}

#[derive(Clone, Copy)]
pub(super) enum LiveOperation {
    Inspect,
    Read,
    Apply,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LiveOutcome {
    Succeeded,
    Failed(LiveFailure),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LiveFailure {
    Capability(CapabilityError),
    Unconfirmed,
}

impl From<Result<(), CapabilityError>> for LiveOutcome {
    fn from(result: Result<(), CapabilityError>) -> Self {
        match result {
            Ok(()) => Self::Succeeded,
            Err(error) => Self::Failed(LiveFailure::Capability(error)),
        }
    }
}

#[derive(Default)]
pub(super) struct DebugOutput {
    sequence: u64,
    record: Option<Record>,
    filter: LogLevel,
    expanded: bool,
    copied: Option<&'static str>,
}

enum Record {
    Offline {
        ticket: DebugTicket,
        operation: OfflineOperation,
        capture: LogLevel,
        completed: Option<Box<OfflineCompletion>>,
    },
    Live {
        ticket: DebugTicket,
        operation: LiveOperation,
        outcome: Option<LiveOutcome>,
    },
}

#[derive(Clone, Copy)]
enum OfflineStep {
    Check,
    Test,
}

struct OfflineCompletion {
    first: Result<OfflineReport, ManagementError>,
    test: Option<Result<OfflineReport, ManagementError>>,
}

impl OfflineCompletion {
    fn steps(
        &self,
        operation: OfflineOperation,
    ) -> impl Iterator<Item = (OfflineStep, &Result<OfflineReport, ManagementError>)> {
        let first = match operation {
            OfflineOperation::Test => OfflineStep::Test,
            _ => OfflineStep::Check,
        };
        std::iter::once((first, &self.first))
            .chain(self.test.iter().map(|report| (OfflineStep::Test, report)))
    }
}

impl DebugOutput {
    fn next_ticket(&mut self) -> DebugTicket {
        self.sequence = self.sequence.checked_add(1).expect("debug operation count");
        DebugTicket(self.sequence)
    }

    pub(super) fn start_offline(&mut self, operation: OfflineOperation) -> (DebugTicket, LogLevel) {
        let ticket = self.next_ticket();
        let capture = if self.filter == LogLevel::Trace {
            LogLevel::Trace
        } else {
            LogLevel::Debug
        };
        self.record = Some(Record::Offline {
            ticket,
            operation,
            capture,
            completed: None,
        });
        self.copied = None;
        (ticket, capture)
    }

    pub(super) fn finish_offline(
        &mut self,
        ticket: DebugTicket,
        first: Result<OfflineReport, ManagementError>,
        test: Option<Result<OfflineReport, ManagementError>>,
    ) -> bool {
        if let Some(Record::Offline {
            ticket: current,
            completed,
            ..
        }) = &mut self.record
            && *current == ticket
            && completed.is_none()
        {
            *completed = Some(Box::new(OfflineCompletion { first, test }));
            return true;
        }
        false
    }

    pub(super) fn start_live(&mut self, operation: LiveOperation) -> DebugTicket {
        let ticket = self.next_ticket();
        self.record = Some(Record::Live {
            ticket,
            operation,
            outcome: None,
        });
        self.copied = None;
        ticket
    }

    pub(super) fn finish_live(&mut self, ticket: DebugTicket, result: LiveOutcome) -> bool {
        if let Some(Record::Live {
            ticket: current,
            outcome,
            ..
        }) = &mut self.record
            && *current == ticket
            && outcome.is_none()
        {
            *outcome = Some(result);
            return true;
        }
        false
    }

    fn clear(&mut self) {
        self.record = None;
        self.copied = None;
    }

    fn capture_level(&self) -> Option<LogLevel> {
        match self.record.as_ref()? {
            Record::Offline { capture, .. } => Some(*capture),
            Record::Live { .. } => None,
        }
    }

    fn capture_hint(&self) -> Option<String> {
        let capture = self.capture_level()?;
        (self.filter < capture).then(|| {
            format!(
                "本轮采集级别为 {}，重跑后可查看更低级别日志",
                capture.as_str()
            )
        })
    }

    fn completed_offline(&self) -> Option<(DebugTicket, OfflineOperation, &OfflineCompletion)> {
        match self.record.as_ref()? {
            Record::Offline {
                ticket,
                operation,
                completed: Some(completed),
                ..
            } => Some((*ticket, *operation, completed)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_start_owns_the_summary_and_clear_invalidates_in_flight_results() {
        let mut output = DebugOutput::default();
        let check = output.start_offline(OfflineOperation::Check).0;
        let apply = output.start_live(LiveOperation::Apply);
        assert!(output.finish_live(apply, Err(CapabilityError::ReadbackMismatch).into()));
        assert!(!output.finish_offline(check, Err(ManagementError::Changed), None));
        assert_eq!(
            output.summary().as_deref(),
            Some(
                "来源：实机\n阶段：设置提交\n操作：提交设置\n错误码：ReadbackMismatch\n事件计数：1\n截断：否"
            )
        );

        let read = output.start_live(LiveOperation::Read);
        output.clear();
        assert!(!output.finish_live(read, LiveOutcome::Succeeded));
        assert!(output.summary().is_none());
    }

    #[test]
    fn unconfirmed_write_has_a_distinct_whitelisted_summary_code() {
        let mut output = DebugOutput::default();
        let apply = output.start_live(LiveOperation::Apply);
        assert!(output.finish_live(apply, LiveOutcome::Failed(LiveFailure::Unconfirmed)));
        assert_eq!(
            output.summary().as_deref(),
            Some(
                "来源：实机\n阶段：设置提交\n操作：提交设置\n错误码：Unconfirmed\n事件计数：1\n截断：否"
            )
        );
    }

    #[test]
    fn changing_filter_reveals_captured_logs_and_only_changes_the_next_run() {
        let mut output = DebugOutput::default();
        let (check, capture) = output.start_offline(OfflineOperation::Check);
        assert_eq!(capture, LogLevel::Debug);
        assert!(output.finish_offline(check, Ok(report("debug", "调试日志")), None));
        assert_eq!(
            output.offline_details(output.filter)[0].1,
            Some(String::new())
        );
        output.filter = LogLevel::Debug;
        assert_eq!(
            output.offline_details(output.filter)[0].1.as_deref(),
            Some("[debug] 调试日志")
        );
        output.filter = LogLevel::Trace;
        assert_eq!(
            output.capture_hint().as_deref(),
            Some("本轮采集级别为 debug，重跑后可查看更低级别日志")
        );

        let (rerun, capture) = output.start_offline(OfflineOperation::Rerun);
        assert_eq!(capture, LogLevel::Trace);
        output.filter = LogLevel::Info;
        assert!(output.finish_offline(
            rerun,
            Ok(report("trace", "校验跟踪")),
            Some(Ok(report("trace", "测试跟踪")))
        ));
        assert_eq!(output.capture_level(), Some(LogLevel::Trace));
        output.filter = LogLevel::Trace;
        assert!(output.capture_hint().is_none());
        assert_eq!(
            output
                .offline_details(output.filter)
                .into_iter()
                .map(|(_, text)| text.unwrap())
                .collect::<Vec<_>>(),
            vec!["[trace] 校验跟踪", "[trace] 测试跟踪"]
        );
    }

    #[test]
    fn raw_copy_is_bound_to_the_confirmed_offline_record_and_excludes_core_fields() {
        let mut output = DebugOutput::default();
        let (check, _) = output.start_offline(OfflineOperation::Check);
        assert!(output.finish_offline(check, Ok(report("debug", r"诊断\x1B")), None));
        let ticket = output.raw_copy_ticket().unwrap();
        assert_eq!(
            output.summary().as_deref(),
            Some("来源：离线\n阶段：校验\n操作：校验\n错误码：无\n事件计数：1\n截断：否")
        );
        assert_eq!(
            output.confirmed_raw(ticket).as_deref(),
            Some("校验\n[debug] 诊断\\x1B")
        );

        let inspection = output.start_live(LiveOperation::Inspect);
        assert!(output.finish_live(inspection, LiveOutcome::Succeeded));
        assert!(output.raw_copy_ticket().is_none());
        assert!(output.confirmed_raw(ticket).is_none());
        assert!(output.confirmed_raw(inspection).is_none());
    }

    fn report(level: &str, message: &str) -> OfflineReport {
        serde_json::from_value(serde_json::json!({
            "version": 2,
            "result": {
                "checked": {
                    "plugin_id": "fixture.debug",
                    "content_sha256": "not a summary field",
                    "capabilities": []
                }
            },
            "diagnostics": {
                "logs": {"entries": [{"level": level, "message": message}], "truncated": false},
                "errors": {"entries": [], "truncated": false},
                "trace": {"entries": [], "truncated": false},
                "truncated": false
            }
        }))
        .unwrap()
    }
}
