use crate::diagnostics::{
    DiagnosticCollector, ExchangeKind, Frame, MatchOutcome, TraceKind, difference,
};
use rigpanel_devices::{HidQueryError, HidSession};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, Setting, SettingKey, SettingValue, Value,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[doc(hidden)]
pub struct LuauHidReply {
    pub(crate) bytes: Vec<u8>,
    pub(crate) trace_exchange: Option<u32>,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidPhase {
    Inspect,
    Read,
    BatchRead,
    Compatibility,
    Write,
    Readback,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct PlannedReport {
    pub(crate) bytes: Vec<u8>,
    pub(crate) after_ms: u8,
}

/// Transport and independent policy for one already verified device session.
/// A live host must supply its trusted read and write policy in the hooks
/// below. Luau reports and decoded values are not proof of policy compliance.
pub trait HidTransport {
    fn binding(&self) -> [u64; 8];
    fn query(
        &mut self,
        request: &[u8],
        accepts: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError>;
    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError>;

    /// The transport still uses one stop signal. A match callback failure
    /// also stops waiting, and the offline transport must distinguish it
    /// from a successful match.
    #[doc(hidden)]
    fn query_luau(
        &mut self,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<LuauHidReply, HidQueryError> {
        let bytes = self.query(request, &|reply| matches(reply).stops_wait())?;
        Ok(LuauHidReply {
            bytes,
            trace_exchange: None,
        })
    }

    fn begin_read(&mut self, _capability: CapabilityId) {}

    fn check_query(
        &self,
        _capability: CapabilityId,
        _request: &[u8],
    ) -> Result<(), CapabilityError> {
        Err(CapabilityError::PermissionDenied)
    }

    fn check_read_value(
        &self,
        _capability: CapabilityId,
        _value: &Value,
        _context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        Err(CapabilityError::PermissionDenied)
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        Err(CapabilityError::UnsupportedFirmware)
    }

    fn check_write(
        &self,
        _setting: &Setting,
        _context: Option<u64>,
        _frames: &[Vec<u8>],
    ) -> Result<(), CapabilityError> {
        Err(CapabilityError::UnsafeWrite)
    }

    #[doc(hidden)]
    fn is_direct(&self) -> bool {
        false
    }

    #[doc(hidden)]
    fn begin_hid_phase(
        &mut self,
        key: &SettingKey,
        _phase: HidPhase,
    ) -> Result<(), CapabilityError> {
        match key {
            SettingKey::Standard(capability) => {
                self.begin_read(*capability);
                Ok(())
            }
            SettingKey::Custom(_) => Err(CapabilityError::PermissionDenied),
        }
    }

    #[doc(hidden)]
    fn check_key_query(&self, key: &SettingKey, request: &[u8]) -> Result<(), CapabilityError> {
        match key {
            SettingKey::Standard(capability) => self.check_query(*capability, request),
            SettingKey::Custom(_) => Err(CapabilityError::PermissionDenied),
        }
    }

    #[doc(hidden)]
    fn check_key_read_value(
        &self,
        key: &SettingKey,
        value: &Value,
        context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        match key {
            SettingKey::Standard(capability) => self.check_read_value(*capability, value, context),
            SettingKey::Custom(_) => Err(CapabilityError::PermissionDenied),
        }
    }

    #[doc(hidden)]
    fn check_setting_write(
        &self,
        setting: &SettingValue,
        context: Option<u64>,
        frames: &[Vec<u8>],
    ) -> Result<(), CapabilityError> {
        match setting {
            SettingValue::Standard(setting) => self.check_write(setting, context, frames),
            SettingValue::Custom { .. } => Err(CapabilityError::PermissionDenied),
        }
    }

    #[doc(hidden)]
    fn complete_hid_phase(&mut self) -> Result<(), CapabilityError> {
        Ok(())
    }

    #[doc(hidden)]
    fn halt_hid(&mut self, _error: CapabilityError) {}

    #[doc(hidden)]
    fn discard_pre_io_rejection(&mut self, _phase: HidPhase, _error: CapabilityError) -> bool {
        false
    }

    #[doc(hidden)]
    fn hid_failure(&self) -> Option<CapabilityError> {
        None
    }

    #[doc(hidden)]
    fn query_scoped(
        &mut self,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
        try_query: bool,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        if try_query {
            return Err(CapabilityError::PermissionDenied);
        }
        self.query_luau(request, matches)
            .map(Some)
            .map_err(hid_error)
    }

    #[doc(hidden)]
    fn freeze_write_plan(&mut self, _plan: &[PlannedReport]) -> Result<(), CapabilityError> {
        Ok(())
    }

    #[doc(hidden)]
    fn send_planned(&mut self, report: &PlannedReport) -> Result<(), CapabilityError> {
        self.send(&report.bytes).map_err(hid_error)
    }

    #[doc(hidden)]
    fn output_may_have_submitted(&self) -> bool {
        false
    }

    #[doc(hidden)]
    fn setting_may_have_submitted(&self) -> bool {
        false
    }

    #[doc(hidden)]
    fn verify_direct_target(&self) -> Result<(), CapabilityError> {
        Err(CapabilityError::UnsupportedOperation)
    }
}

// The raw device implements the primitive transport. Only a host policy
// wrapper can use it to authorize any real Luau reads or writes.
impl HidTransport for HidSession {
    fn binding(&self) -> [u64; 8] {
        self.binding()
    }

    fn query(
        &mut self,
        request: &[u8],
        accepts: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        self.query(request, accepts)
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        self.send(request)
    }
}

pub fn hid_error(error: HidQueryError) -> CapabilityError {
    match error {
        HidQueryError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
        HidQueryError::NoMatchingCollection | HidQueryError::Disconnected => {
            CapabilityError::TargetInvalid
        }
        HidQueryError::AmbiguousCollection => CapabilityError::TargetAmbiguous,
        HidQueryError::Timeout => CapabilityError::TimedOut,
        HidQueryError::InvalidReport => CapabilityError::InvalidResponse,
        HidQueryError::Windows { .. } => CapabilityError::WorkerIo,
    }
}

/// One expected protocol action. Replies are offered in order, just as they
/// would be on the bound collection. An empty reply list models a timeout.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MockExchange {
    Query {
        request: Vec<u8>,
        replies: Vec<Vec<u8>>,
    },
    Send {
        request: Vec<u8>,
    },
    TimedSend {
        request: Vec<u8>,
        after_ms: u8,
    },
    CleanInputTimeout {
        request: Vec<u8>,
    },
    FailedQuery {
        request: Vec<u8>,
        error: CapabilityError,
        submitted: bool,
    },
}

/// Where a synthetic Direct HID session should fail its physical recheck.
#[derive(Clone, Copy)]
pub enum MockVerification {
    Unique,
    UniqueAfterOutput,
    AfterWait,
}

pub struct MockHidTransport {
    binding: [u64; 8],
    remaining: VecDeque<MockExchange>,
    mismatch: bool,
    trace: Option<DiagnosticCollector>,
    now: Instant,
    earliest_output: Option<Instant>,
    verification_error: Option<(MockVerification, CapabilityError)>,
    has_output: bool,
    waited: bool,
    #[cfg(feature = "test-fixtures")]
    observation: Option<MockObservation>,
}

#[cfg(feature = "test-fixtures")]
type MockOutputs = Vec<(ExchangeKind, Vec<u8>)>;

#[cfg(feature = "test-fixtures")]
struct MockObservation {
    outputs: MockOutputs,
    finish: Box<dyn FnOnce(MockOutputs, bool)>,
}

impl MockHidTransport {
    pub fn new(binding: [u64; 8], steps: Vec<MockExchange>) -> Self {
        Self {
            binding,
            remaining: steps.into(),
            mismatch: false,
            trace: None,
            now: Instant::now(),
            earliest_output: None,
            verification_error: None,
            has_output: false,
            waited: false,
            #[cfg(feature = "test-fixtures")]
            observation: None,
        }
    }

    /// Observe the fake handle's actual calls and exchange/pace checks when it
    /// closes. Long transactions can exceed the user-visible HID Trace budget.
    #[cfg(feature = "test-fixtures")]
    pub fn observe_session(mut self, finish: impl FnOnce(MockOutputs, bool) + 'static) -> Self {
        self.observation = Some(MockObservation {
            outputs: Vec::new(),
            finish: Box::new(finish),
        });
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: DiagnosticCollector) -> Self {
        self.trace = diagnostics.trace_enabled().then_some(diagnostics);
        self
    }

    pub fn with_verification_error(mut self, at: MockVerification, error: CapabilityError) -> Self {
        self.verification_error = Some((at, error));
        self
    }

    /// Also fails after an unexpected I/O attempt, even if every expected step
    /// is subsequently consumed.
    pub fn is_complete(&self) -> bool {
        self.remaining.is_empty() && !self.mismatch
    }

    pub(crate) fn unexpected<R>(&mut self) -> Result<R, HidQueryError> {
        self.mismatch = true;
        Err(HidQueryError::InvalidReport)
    }

    pub(crate) fn exchange(
        &mut self,
        operation: ExchangeKind,
        request: &[u8],
    ) -> Result<(MockExchange, Option<u32>), HidQueryError> {
        #[cfg(feature = "test-fixtures")]
        if let Some(observation) = &mut self.observation {
            observation.outputs.push((operation, request.to_vec()));
        }
        let expected = self.remaining.pop_front();
        let expected_kind = expected.as_ref().map(MockExchange::kind);
        let exchange = self.trace.as_ref().map(|trace| {
            let index = trace.next_exchange();
            trace.event(trace.stamp(), index, None, false, || TraceKind::Output {
                operation,
                frame: Frame::from_bytes(request),
                expected: expected_kind,
                submitted: true,
            });
            index
        });
        let Some(expected) = expected else {
            if let (Some(trace), Some(index)) = (&self.trace, exchange) {
                trace.event(trace.stamp(), index, None, false, || TraceKind::ExtraCall {
                    operation,
                });
            }
            return self.unexpected();
        };
        if operation != expected.kind() {
            if let (Some(trace), Some(index)) = (&self.trace, exchange) {
                trace.event(trace.stamp(), index, None, false, || {
                    TraceKind::ExchangeTypeMismatch {
                        actual: operation,
                        expected: expected.kind(),
                    }
                });
            }
            return self.unexpected();
        }
        if request != expected.request() {
            if let (Some(trace), Some(index)) = (&self.trace, exchange) {
                trace.event(trace.stamp(), index, None, true, || {
                    difference(request, expected.request())
                });
            }
            return self.unexpected();
        }
        Ok((expected, exchange))
    }
}

impl MockExchange {
    fn kind(&self) -> ExchangeKind {
        match self {
            Self::Query { .. } | Self::CleanInputTimeout { .. } | Self::FailedQuery { .. } => {
                ExchangeKind::Query
            }
            Self::Send { .. } | Self::TimedSend { .. } => ExchangeKind::Send,
        }
    }

    fn request(&self) -> &[u8] {
        match self {
            Self::Query { request, .. }
            | Self::Send { request }
            | Self::TimedSend { request, .. }
            | Self::CleanInputTimeout { request }
            | Self::FailedQuery { request, .. } => request,
        }
    }
}

impl Drop for MockHidTransport {
    fn drop(&mut self) {
        #[cfg(feature = "test-fixtures")]
        if let Some(observation) = self.observation.take() {
            (observation.finish)(observation.outputs, self.is_complete());
        }
        let count = self.remaining.len();
        if count > 0
            && let Some(trace) = &self.trace
        {
            let exchange = trace.next_exchange();
            trace.event(trace.stamp(), exchange, None, false, || {
                TraceKind::Unconsumed { count }
            });
        }
    }
}

impl HidTransport for MockHidTransport {
    fn binding(&self) -> [u64; 8] {
        self.binding
    }

    fn query(
        &mut self,
        request: &[u8],
        accepts: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        self.query_luau(request, &|reply| {
            if accepts(reply) {
                MatchOutcome::Hit
            } else {
                MatchOutcome::Rejected
            }
        })
        .map(|reply| reply.bytes)
    }

    fn query_luau(
        &mut self,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<LuauHidReply, HidQueryError> {
        let (expected, exchange) = self.exchange(ExchangeKind::Query, request)?;
        let MockExchange::Query { replies, .. } = expected else {
            return self.unexpected();
        };
        for (index, reply) in replies.into_iter().enumerate() {
            let outcome = self.candidate(exchange, index, &reply, matches);
            if outcome.stops_wait() {
                return Ok(LuauHidReply {
                    bytes: reply,
                    trace_exchange: exchange,
                });
            }
        }
        self.timeout(exchange);
        Err(HidQueryError::Timeout)
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        let (expected, _) = self.exchange(ExchangeKind::Send, request)?;
        match expected {
            MockExchange::Send { .. } => Ok(()),
            _ => self.unexpected(),
        }
    }

    fn check_query(
        &self,
        _capability: CapabilityId,
        _request: &[u8],
    ) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn check_read_value(
        &self,
        _capability: CapabilityId,
        _value: &Value,
        _context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn check_write(
        &self,
        _setting: &Setting,
        _context: Option<u64>,
        _frames: &[Vec<u8>],
    ) -> Result<(), CapabilityError> {
        Ok(())
    }
}

impl MockHidTransport {
    pub(crate) fn candidate(
        &self,
        exchange: Option<u32>,
        index: usize,
        reply: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> MatchOutcome {
        let stamp = self.trace.as_ref().map(DiagnosticCollector::stamp);
        let outcome = matches(reply);
        if let (Some(trace), Some(stamp), Some(exchange)) = (&self.trace, stamp, exchange) {
            trace.event(stamp, exchange, Some(index as u32 + 1), false, || {
                TraceKind::Candidate {
                    frame: Frame::from_bytes(reply),
                    outcome,
                }
            });
        }
        outcome
    }

    pub(crate) fn timeout(&self, exchange: Option<u32>) {
        if let (Some(trace), Some(exchange)) = (&self.trace, exchange) {
            trace.event(trace.stamp(), exchange, None, false, || TraceKind::Timeout);
        }
    }

    pub(crate) fn now(&self) -> Instant {
        self.now
    }

    pub(crate) fn advance(&mut self, duration: Duration) {
        self.now += duration;
        self.waited |= !duration.is_zero();
    }

    pub(crate) fn verify_current(&self) -> Result<(), CapabilityError> {
        match self.verification_error {
            Some((MockVerification::AfterWait, error)) if self.waited => Err(error),
            _ => Ok(()),
        }
    }

    pub(crate) fn verify_unique(&self) -> Result<(), CapabilityError> {
        match self.verification_error {
            Some((MockVerification::Unique, error)) => Err(error),
            Some((MockVerification::UniqueAfterOutput, error)) if self.has_output => Err(error),
            _ => Ok(()),
        }
    }

    pub(crate) fn verify_first_output(&self) -> Result<(), CapabilityError> {
        if !self.has_output {
            self.verify_unique()?;
        }
        Ok(())
    }

    pub(crate) fn record_output(&mut self, submitted: &mut bool, attempted: bool) {
        self.has_output |= attempted;
        *submitted |= attempted;
    }

    /// Independently checks the time of the next actual fake output.
    pub(crate) fn pace(&mut self, after: Duration) -> Result<(), HidQueryError> {
        if self.earliest_output.is_some_and(|start| self.now < start) {
            return self.unexpected();
        }
        self.earliest_output = Some(self.now + after);
        Ok(())
    }
}
