use crate::diagnostics::{
    DiagnosticCollector, ExchangeKind, Frame, MatchOutcome, TraceKind, difference,
};
use rigpanel_devices::{HidQueryError, HidSession};
use rigpanel_plugin_api::{CapabilityError, CapabilityId, Setting, Value};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[doc(hidden)]
pub struct LuauHidReply {
    pub(crate) bytes: Vec<u8>,
    pub(crate) trace_exchange: Option<u32>,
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
}

pub struct MockHidTransport {
    binding: [u64; 8],
    remaining: VecDeque<MockExchange>,
    mismatch: bool,
    trace: Option<DiagnosticCollector>,
}

impl MockHidTransport {
    pub fn new(binding: [u64; 8], steps: Vec<MockExchange>) -> Self {
        Self {
            binding,
            remaining: steps.into(),
            mismatch: false,
            trace: None,
        }
    }

    pub fn with_diagnostics(mut self, diagnostics: DiagnosticCollector) -> Self {
        self.trace = diagnostics.trace_enabled().then_some(diagnostics);
        self
    }

    /// Also fails after an unexpected I/O attempt, even if every expected step
    /// is subsequently consumed.
    pub fn is_complete(&self) -> bool {
        self.remaining.is_empty() && !self.mismatch
    }

    fn unexpected<R>(&mut self) -> Result<R, HidQueryError> {
        self.mismatch = true;
        Err(HidQueryError::InvalidReport)
    }

    fn exchange(
        &mut self,
        operation: ExchangeKind,
        request: &[u8],
    ) -> Result<(MockExchange, Option<u32>), HidQueryError> {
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
            Self::Query { .. } => ExchangeKind::Query,
            Self::Send { .. } => ExchangeKind::Send,
        }
    }

    fn request(&self) -> &[u8] {
        match self {
            Self::Query { request, .. } | Self::Send { request } => request,
        }
    }
}

impl Drop for MockHidTransport {
    fn drop(&mut self) {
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
            unreachable!("exchange type already checked")
        };
        for (index, reply) in replies.into_iter().enumerate() {
            let stamp = self.trace.as_ref().map(DiagnosticCollector::stamp);
            let outcome = matches(&reply);
            if let (Some(trace), Some(stamp), Some(exchange)) = (&self.trace, stamp, exchange) {
                trace.event(stamp, exchange, Some(index as u32 + 1), false, || {
                    TraceKind::Candidate {
                        frame: Frame::from_bytes(&reply),
                        outcome,
                    }
                });
            }
            if outcome.stops_wait() {
                return Ok(LuauHidReply {
                    bytes: reply,
                    trace_exchange: exchange,
                });
            }
        }
        if let (Some(trace), Some(exchange)) = (&self.trace, exchange) {
            trace.event(trace.stamp(), exchange, None, false, || TraceKind::Timeout);
        }
        Err(HidQueryError::Timeout)
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        self.exchange(ExchangeKind::Send, request).map(drop)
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
