//! Bounded diagnostics for one offline plugin operation.

use crate::transport::HidPhase;
use rigpanel_plugin_api::{CapabilityId, CustomSettingKey, SettingKey};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, fmt::Write as _, io, rc::Rc, str::FromStr, time::Instant};

const LOG_BYTES: usize = 4 * 1024;
const LOG_COUNT: usize = 32;
const ERROR_BYTES: usize = 4 * 1024;
const ERROR_COUNT: usize = 4;
const TRACE_BYTES: usize = 16 * 1024;
const TRACE_COUNT: usize = 96;
const FIRST_DIFFERENCE_RESERVE: usize = 512;
pub(crate) const TEXT_BYTES: usize = 512;
pub(crate) const FRAME_BYTES: usize = 256;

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

    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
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
    pub custom_setting: Option<CustomSettingKey>,
    pub phase: Option<String>,
    pub exchange: u32,
    pub candidate: Option<u32>,
    pub kind: TraceKind,
}

impl TraceEvent {
    pub fn setting_key(&self) -> Option<SettingKey> {
        match (&self.custom_setting, self.capability) {
            (Some(key), None) => Some(SettingKey::Custom(key.clone())),
            (None, Some(id)) => Some(SettingKey::Standard(id)),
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
    pub(crate) fn stops_wait(self) -> bool {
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
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        Self::from_prefix(bytes.len(), &bytes[..bytes.len().min(FRAME_BYTES)])
    }

    pub(crate) fn from_prefix(len: usize, prefix: &[u8]) -> Self {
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

pub(crate) fn difference(actual: &[u8], expected: &[u8]) -> TraceKind {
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AttemptEvent {
    pub(crate) phase: Option<HidPhase>,
    pub(crate) operation: ExchangeKind,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) type AttemptLog = Rc<RefCell<Vec<AttemptEvent>>>;

/// A single collector is shared by initialization and every fixture case in
/// one worker. Its handles stay on that worker's thread.
#[derive(Clone)]
pub struct DiagnosticCollector {
    level: LogLevel,
    trace: bool,
    started: Instant,
    state: Rc<RefCell<Collected>>,
    attempts: Option<AttemptLog>,
}

struct Collected {
    logs: BoundedSlot<LogEntry>,
    errors: BoundedSlot<VmError>,
    trace: BoundedSlot<TraceEvent>,
    context: (Option<SettingKey>, &'static str),
    sequence: u32,
    exchange: u32,
    first_difference: bool,
}

pub(crate) struct TraceStamp {
    sequence: u32,
    elapsed_us: u64,
    context: (Option<SettingKey>, &'static str),
}

impl DiagnosticCollector {
    pub fn new(level: LogLevel, trace: bool) -> Self {
        Self {
            level,
            trace,
            started: Instant::now(),
            state: Rc::new(RefCell::new(Collected {
                logs: BoundedSlot::new(LOG_BYTES, LOG_COUNT),
                errors: BoundedSlot::new(ERROR_BYTES, ERROR_COUNT),
                trace: BoundedSlot::new(TRACE_BYTES, TRACE_COUNT),
                context: (None, "module"),
                sequence: 0,
                exchange: 0,
                first_difference: false,
            })),
            attempts: None,
        }
    }

    pub(crate) fn with_attempt_log(mut self, attempts: AttemptLog) -> Self {
        self.attempts = Some(attempts);
        self
    }

    pub(crate) fn record_attempt(
        &self,
        phase: Option<HidPhase>,
        operation: ExchangeKind,
        bytes: Vec<u8>,
    ) {
        if let Some(attempts) = &self.attempts {
            attempts.borrow_mut().push(AttemptEvent {
                phase,
                operation,
                bytes,
            });
        }
    }

    pub fn trace_enabled(&self) -> bool {
        self.trace
    }

    pub fn set_context(&self, capability: Option<CapabilityId>, phase: &'static str) {
        self.state.borrow_mut().context = (capability.map(SettingKey::Standard), phase);
    }

    pub fn set_setting_context(&self, key: &SettingKey, phase: &'static str) {
        self.state.borrow_mut().context = (Some(key.clone()), phase);
    }

    /// Drain the diagnostic slots after the worker finishes.
    pub fn finish(&self) -> Diagnostics {
        let mut state = self.state.borrow_mut();
        let logs = std::mem::take(&mut state.logs.slot);
        let errors = std::mem::take(&mut state.errors.slot);
        let trace = std::mem::take(&mut state.trace.slot);
        Diagnostics {
            truncated: logs.truncated || errors.truncated || trace.truncated,
            logs,
            errors,
            trace,
        }
    }

    pub(crate) fn log(&self, level: LogLevel, message: &[u8]) {
        if level < self.level {
            return;
        }
        let mut state = self.state.borrow_mut();
        if state.logs.accepts(0, 0) {
            let (message, truncated) = bounded_text(message, TEXT_BYTES);
            state.logs.slot.truncated |= truncated;
            state.logs.push(LogEntry { level, message }, 0);
        }
    }

    pub(crate) fn wants_error(&self) -> bool {
        self.state.borrow_mut().errors.accepts(0, 0)
    }

    pub(crate) fn error(&self, detail: VmError, truncated: bool) {
        let mut state = self.state.borrow_mut();
        state.errors.slot.truncated |= truncated;
        state.errors.push(detail, 0);
    }

    pub(crate) fn next_exchange(&self) -> u32 {
        let mut state = self.state.borrow_mut();
        state.exchange += 1;
        state.exchange
    }

    pub(crate) fn stamp(&self) -> TraceStamp {
        let mut state = self.state.borrow_mut();
        state.sequence += 1;
        TraceStamp {
            sequence: state.sequence,
            elapsed_us: self.started.elapsed().as_micros() as u64,
            context: state.context.clone(),
        }
    }

    pub(crate) fn event(
        &self,
        stamp: TraceStamp,
        exchange: u32,
        candidate: Option<u32>,
        difference: bool,
        build: impl FnOnce() -> TraceKind,
    ) {
        let mut state = self.state.borrow_mut();
        let first_difference = difference && !state.first_difference;
        let reserve_bytes = if !difference && !state.first_difference {
            FIRST_DIFFERENCE_RESERVE
        } else {
            0
        };
        if !first_difference
            && !state
                .trace
                .accepts(reserve_bytes, usize::from(reserve_bytes > 0))
        {
            return;
        }
        let kind = build();
        if let TraceKind::Output { frame, .. } | TraceKind::Candidate { frame, .. } = &kind {
            state.trace.slot.truncated |= frame.truncated;
        }
        let (capability, custom_setting) = match stamp.context.0 {
            Some(SettingKey::Standard(id)) => (Some(id), None),
            Some(SettingKey::Custom(key)) => (None, Some(key)),
            None => (None, None),
        };
        let event = TraceEvent {
            sequence: stamp.sequence,
            elapsed_us: stamp.elapsed_us,
            capability,
            custom_setting,
            phase: Some(stamp.context.1.into()),
            exchange,
            candidate,
            kind,
        };
        let mutable_outcome_bytes = usize::from(matches!(
            event.kind,
            TraceKind::Candidate {
                outcome: MatchOutcome::Hit,
                ..
            }
        )) * 2;
        if state
            .trace
            .push(event, reserve_bytes + mutable_outcome_bytes)
        {
            let entries = &mut state.trace.slot.entries;
            let index = entries[..entries.len() - 1]
                .partition_point(|entry| entry.sequence < stamp.sequence);
            entries[index..].rotate_right(1);
            state.first_difference |= first_difference;
        }
    }

    pub(crate) fn candidate_failed(&self, exchange: u32) {
        // `error` has two more bytes than `hit`. Limit adjustment to a trace
        // event still present and preserve its position when the reply did
        // not ultimately reach Luau.
        let mut state = self.state.borrow_mut();
        let trace = &mut state.trace;
        let candidate = trace.slot.entries.iter_mut().rev().find_map(|event| {
            if event.exchange == exchange
                && let TraceKind::Candidate { outcome, .. } = &mut event.kind
                && *outcome == MatchOutcome::Hit
            {
                return Some(outcome);
            }
            None
        });
        if let Some(outcome) = candidate {
            *outcome = MatchOutcome::Error;
            trace.used += 2;
        }
    }
}

struct BoundedSlot<T> {
    slot: Slot<T>,
    used: usize,
    byte_limit: usize,
    count_limit: usize,
    exhausted: bool,
}

impl<T: Serialize> BoundedSlot<T> {
    fn new(byte_limit: usize, count_limit: usize) -> Self {
        let slot = Slot::default();
        Self {
            used: json_bytes(&slot),
            slot,
            byte_limit,
            count_limit,
            exhausted: false,
        }
    }

    fn accepts(&mut self, reserve_bytes: usize, reserve_count: usize) -> bool {
        if self.exhausted
            || self.slot.entries.len() + reserve_count >= self.count_limit
            || self.used + reserve_bytes >= self.byte_limit
        {
            self.exhausted = true;
            self.slot.truncated = true;
            false
        } else {
            true
        }
    }

    fn push(&mut self, entry: T, reserve_bytes: usize) -> bool {
        let added = json_bytes(&entry) + usize::from(!self.slot.entries.is_empty());
        if self.slot.entries.len() >= self.count_limit
            || self.used + added + reserve_bytes > self.byte_limit
        {
            self.exhausted = true;
            self.slot.truncated = true;
            return false;
        }
        self.slot.entries.push(entry);
        self.used += added;
        true
    }
}

fn json_bytes(value: &impl Serialize) -> usize {
    #[derive(Default)]
    struct Counter(usize);
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Counter::default();
    serde_json::to_writer(&mut count, value).expect("diagnostics are JSON serializable");
    count.0
}

/// Limit the input before conversion and formatting. An incomplete codepoint
/// at the input limit is dropped, while malformed input is replaced.
pub(crate) fn bounded_text(bytes: &[u8], limit: usize) -> (String, bool) {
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
