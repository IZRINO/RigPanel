//! Serializable fault-injection report types shared across worker and CLI.

use crate::SettingKey;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    CleanTimeout,
    TruncatedShortPacket,
    WrongReportId,
    MismatchedReply,
    ReadOnlyUnauthorizedSend,
}

impl FaultKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CleanTimeout => "clean_timeout",
            Self::TruncatedShortPacket => "truncated_short_packet",
            Self::WrongReportId => "wrong_report_id",
            Self::MismatchedReply => "mismatched_reply",
            Self::ReadOnlyUnauthorizedSend => "read_only_unauthorized_send",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FaultViolation {
    Panic {
        message: String,
    },
    NonIdempotentWriteResend {
        frame_hex: String,
        after_timeout: bool,
    },
    UnauthorizedReadOnlySend {
        phase: String,
        frame_hex: String,
    },
    AcceptedFaultyReply,
}

impl fmt::Display for FaultViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Panic { message } => write!(f, "uncaught panic: {message}"),
            Self::NonIdempotentWriteResend {
                frame_hex,
                after_timeout,
            } => write!(
                f,
                "non-idempotent write_resend ({frame_hex}, after_timeout={after_timeout})"
            ),
            Self::UnauthorizedReadOnlySend { phase, frame_hex } => {
                write!(f, "unauthorized read-only send in {phase} ({frame_hex})")
            }
            Self::AcceptedFaultyReply => {
                write!(f, "accepted faulty reply without rejecting or timing out")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultFinding {
    pub target: SettingKey,
    pub phase: String,
    pub exchange_index: Option<usize>,
    pub fault: FaultKind,
    pub violation: FaultViolation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultReport {
    pub plugin_id: String,
    pub trials: usize,
    pub write_resends: usize,
    pub panics: usize,
    pub unauthorized_sends: usize,
    pub accepted_faults: usize,
    pub findings: Vec<FaultFinding>,
}

impl FaultReport {
    pub fn passed(&self) -> bool {
        self.findings.is_empty()
    }
}
