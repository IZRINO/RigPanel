use std::{borrow::Cow, fmt};

use rigpanel_platform::plugin_management::{
    ExchangeKind, Frame, MatchOutcome, TraceEvent, TraceKind,
};

/// One bounded, escaped RGP0 trace event. Callers supply indentation and a line ending.
pub fn offline_hid_trace_line(event: &TraceEvent) -> impl fmt::Display + '_ {
    TraceLine(event)
}

struct TraceLine<'a>(&'a TraceEvent);

impl fmt::Display for TraceLine<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let event = self.0;
        let key = event.setting_key();
        let setting = key
            .as_ref()
            .map_or(Cow::Borrowed("-"), |key| key.display_name());
        let phase = event.phase.as_deref().unwrap_or("-");
        write!(
            out,
            "#{} +{}us {setting}/{phase} exchange={}",
            event.sequence, event.elapsed_us, event.exchange
        )?;
        if let Some(candidate) = event.candidate {
            write!(out, " candidate={candidate}")?;
        }
        match &event.kind {
            TraceKind::Output {
                operation,
                frame,
                expected,
                submitted,
            } => {
                write!(out, " {} {}", exchange(*operation), FramePreview(frame))?;
                if let Some(expected) = expected {
                    write!(out, " expected={}", exchange(*expected))?;
                }
                if !submitted {
                    out.write_str("（未提交）")?;
                }
                Ok(())
            }
            TraceKind::Candidate { frame, outcome } => {
                let outcome = match outcome {
                    MatchOutcome::Skipped => "skipped",
                    MatchOutcome::Error => "error",
                    MatchOutcome::Rejected => "false (rejected)",
                    MatchOutcome::Hit => "true (hit)",
                };
                write!(out, " input {} matches={outcome}", FramePreview(frame))
            }
            TraceKind::Difference {
                offset,
                actual_len,
                expected_len,
                window_start,
                actual_hex,
                expected_hex,
            } => write!(
                out,
                " diff offset={offset} window_start={window_start} \
                 actual({actual_len})={actual_hex} expected({expected_len})={expected_hex}"
            ),
            TraceKind::ExchangeTypeMismatch { actual, expected } => write!(
                out,
                " 交换类型不符 actual={} expected={}",
                exchange(*actual),
                exchange(*expected)
            ),
            TraceKind::ExtraCall { operation } => {
                write!(out, " 额外的 {} 调用", exchange(*operation))
            }
            TraceKind::Unconsumed { count } => write!(out, " 未耗尽交换 count={count}"),
            TraceKind::Timeout => out.write_str(" 模拟查询超时"),
        }
    }
}

fn exchange(exchange: ExchangeKind) -> &'static str {
    match exchange {
        ExchangeKind::Query => "query",
        ExchangeKind::Send => "send",
    }
}

struct FramePreview<'a>(&'a Frame);

impl fmt::Display for FramePreview<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let frame = self.0;
        write!(out, "len={} {}", frame.len, frame.hex)?;
        if frame.truncated {
            out.write_str("（前缀截断）")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::CapabilityId;

    #[test]
    fn offline_trace_line_keeps_frames_dispositions_and_first_difference() {
        let frame = || Frame {
            len: 320,
            hex: "4b800c".into(),
            truncated: true,
        };
        let mut event = TraceEvent {
            sequence: 7,
            elapsed_us: 42,
            capability: Some(CapabilityId::DeviceFirmwareVersion),
            selector: None,
            custom_setting: None,
            phase: Some("read".into()),
            exchange: 3,
            candidate: None,
            kind: TraceKind::Output {
                operation: ExchangeKind::Query,
                frame: frame(),
                expected: Some(ExchangeKind::Send),
                submitted: false,
            },
        };
        assert_eq!(
            offline_hid_trace_line(&event).to_string(),
            "#7 +42us device.firmware_version/read exchange=3 query len=320 4b800c（前缀截断） expected=send（未提交）"
        );

        event.candidate = Some(2);
        event.kind = TraceKind::Candidate {
            frame: frame(),
            outcome: MatchOutcome::Rejected,
        };
        assert_eq!(
            offline_hid_trace_line(&event).to_string(),
            "#7 +42us device.firmware_version/read exchange=3 candidate=2 input len=320 4b800c（前缀截断） matches=false (rejected)"
        );

        event.candidate = None;
        event.kind = TraceKind::Difference {
            offset: 300,
            actual_len: 320,
            expected_len: 319,
            window_start: 299,
            actual_hex: "0102".into(),
            expected_hex: "0103".into(),
        };
        assert_eq!(
            offline_hid_trace_line(&event).to_string(),
            "#7 +42us device.firmware_version/read exchange=3 diff offset=300 window_start=299 actual(320)=0102 expected(319)=0103"
        );
    }
}
