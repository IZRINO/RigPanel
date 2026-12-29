//! Bounded diagnostics collector for one offline plugin operation.

use crate::transport::HidPhase;
use rigpanel_plugin_api::{CapabilityId, SettingKey};
use serde::Serialize;
use std::{cell::RefCell, io, rc::Rc, time::Instant};

pub use rigpanel_plugin_api::diagnostics::{
    Diagnostics, ExchangeKind, Frame, LogEntry, LogLevel, MatchOutcome, Slot, SourceLocation,
    StackFrame, TraceEvent, TraceKind, VmError,
};
pub(crate) use rigpanel_plugin_api::diagnostics::{
    FRAME_BYTES, TEXT_BYTES, bounded_text, difference,
};

const LOG_BYTES: usize = 4 * 1024;
const LOG_COUNT: usize = 32;
const ERROR_BYTES: usize = 4 * 1024;
const ERROR_COUNT: usize = 4;
const TRACE_BYTES: usize = 16 * 1024;
const TRACE_COUNT: usize = 96;
const FIRST_DIFFERENCE_RESERVE: usize = 512;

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
        let (capability, selector, custom_setting) = match stamp.context.0 {
            Some(SettingKey::Standard(id)) => (Some(id), None, None),
            Some(SettingKey::Indexed {
                capability,
                selector,
            }) => (Some(capability), Some(selector), None),
            Some(SettingKey::Custom(key)) => (None, None, Some(key)),
            None => (None, None, None),
        };
        let event = TraceEvent {
            sequence: stamp.sequence,
            elapsed_us: stamp.elapsed_us,
            capability,
            selector,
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
