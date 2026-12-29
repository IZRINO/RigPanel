//! Bounded diagnostic wire types shared by offline tooling and the worker.

use crate::{CapabilityId, CustomSettingKey, PatchSelector};
use serde::{Deserialize, Serialize};
use std::{fmt::Write as _, str::FromStr};

#[doc(hidden)]
pub const TEXT_BYTES: usize = 512;
#[doc(hidden)]
pub const FRAME_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub const fn wire_byte(self) -> u8 {
        self as u8
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Some(match bytes {
            b"trace" => Self::Trace,
            b"debug" => Self::Debug,
            b"info" => Self::Info,
            b"warn" => Self::Warn,
            b"error" => Self::Error,
            _ => return None,
        })
    }
}

impl TryFrom<u8> for LogLevel {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, ()> {
        match value {
            0 => Ok(Self::Trace),
            1 => Ok(Self::Debug),
            2 => Ok(Self::Info),
            3 => Ok(Self::Warn),
            4 => Ok(Self::Error),
            _ => Err(()),
        }
    }
}

impl FromStr for LogLevel {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_bytes(value.as_bytes()).ok_or(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostics {
    pub logs: Slot<LogEntry>,
    pub errors: Slot<VmError>,
    pub trace: Slot<TraceEvent>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot<T> {
    pub entries: Vec<T>,
    pub truncated: bool,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            truncated: false,
        }
    }
}

impl Diagnostics {
    pub fn shrink_trace(&mut self) -> bool {
        let first_difference = self
            .trace
            .entries
            .iter()
            .position(|event| matches!(event.kind, TraceKind::Difference { .. }));
        let Some(index) = (0..self.trace.entries.len())
            .rev()
            .find(|&index| Some(index) != first_difference)
        else {
            return false;
        };
        self.trace.entries.remove(index);
        self.trace.truncated = true;
        self.truncated = true;
        true
    }

    pub fn shrink_logs(&mut self) -> bool {
        if self.logs.entries.pop().is_none() {
            return false;
        }
        self.logs.truncated = true;
        self.truncated = true;
        true
    }

    pub fn shrink_errors(&mut self) -> bool {
        if self.errors.entries.pop().is_none() {
            return false;
        }
        self.errors.truncated = true;
        self.truncated = true;
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogEntry {
    pub level: LogLevel,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmError {
    pub message: String,
    pub location: Option<SourceLocation>,
    pub stack: Vec<StackFrame>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackFrame {
    pub location: SourceLocation,
    pub function: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceEvent {
    pub sequence: u32,
    pub elapsed_us: u64,
    pub capability: Option<CapabilityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<PatchSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_setting: Option<CustomSettingKey>,
    pub phase: Option<String>,
    pub exchange: u32,
    pub candidate: Option<u32>,
    pub kind: TraceKind,
}

impl TraceEvent {
    pub fn setting_key(&self) -> Option<crate::SettingKey> {
        match (&self.custom_setting, self.capability, &self.selector) {
            (Some(key), None, None) => Some(crate::SettingKey::Custom(key.clone())),
            (None, Some(id), Some(selector)) => Some(crate::SettingKey::Indexed {
                capability: id,
                selector: selector.clone(),
            }),
            (None, Some(id), None) => Some(crate::SettingKey::Standard(id)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceKind {
    Output {
        operation: ExchangeKind,
        frame: Frame,
        expected: Option<ExchangeKind>,
        submitted: bool,
    },
    Candidate {
        frame: Frame,
        outcome: MatchOutcome,
    },
    Difference {
        offset: usize,
        actual_len: usize,
        expected_len: usize,
        window_start: usize,
        actual_hex: String,
        expected_hex: String,
    },
    ExchangeTypeMismatch {
        actual: ExchangeKind,
        expected: ExchangeKind,
    },
    ExtraCall {
        operation: ExchangeKind,
    },
    Unconsumed {
        count: usize,
    },
    Timeout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeKind {
    Query,
    Send,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchOutcome {
    Skipped,
    Error,
    Rejected,
    Hit,
}

impl MatchOutcome {
    pub fn stops_wait(self) -> bool {
        matches!(self, Self::Error | Self::Hit)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub len: usize,
    pub hex: String,
    pub truncated: bool,
}

impl Frame {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self::from_prefix(bytes.len(), &bytes[..bytes.len().min(FRAME_BYTES)])
    }

    pub fn from_prefix(len: usize, prefix: &[u8]) -> Self {
        Self {
            len,
            hex: hex(prefix),
            truncated: len > prefix.len(),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    text
}

#[doc(hidden)]
pub fn difference(actual: &[u8], expected: &[u8]) -> TraceKind {
    const NEIGHBORS: usize = 8;
    let offset = actual
        .iter()
        .zip(expected)
        .position(|(actual, expected)| actual != expected)
        .unwrap_or(actual.len().min(expected.len()));
    let window_start = offset.saturating_sub(NEIGHBORS);
    let end = offset + NEIGHBORS + 1;
    TraceKind::Difference {
        offset,
        actual_len: actual.len(),
        expected_len: expected.len(),
        window_start,
        actual_hex: hex(&actual[window_start..actual.len().min(end)]),
        expected_hex: hex(&expected[window_start..expected.len().min(end)]),
    }
}

/// Limit the input before conversion and formatting. An incomplete codepoint
/// at the input limit is dropped, while malformed input is replaced.
#[doc(hidden)]
pub fn bounded_text(bytes: &[u8], limit: usize) -> (String, bool) {
    let truncated = bytes.len() > limit;
    let mut remaining = &bytes[..bytes.len().min(limit)];
    let mut valid = String::with_capacity(remaining.len());
    loop {
        match std::str::from_utf8(remaining) {
            Ok(text) => {
                valid.push_str(text);
                break;
            }
            Err(error) => {
                let (prefix, invalid) = remaining.split_at(error.valid_up_to());
                valid.push_str(std::str::from_utf8(prefix).expect("validated UTF-8 prefix"));
                if let Some(length) = error.error_len() {
                    valid.push('\u{fffd}');
                    remaining = &invalid[length..];
                } else {
                    if !truncated {
                        valid.push('\u{fffd}');
                    }
                    break;
                }
            }
        }
    }
    (visible_text(&valid), truncated)
}

fn visible_text(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\0' => result.push_str("\\0"),
            '\u{1b}' => result.push_str("\\x1b"),
            c if c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') =>
            {
                write!(result, "\\u{{{:x}}}", u32::from(c)).expect("writing to String");
            }
            _ => result.push(c),
        }
    }
    result
}
