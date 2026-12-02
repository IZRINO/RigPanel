use rigpanel_devices::{HidQueryError, HidSession};
use rigpanel_plugin_api::{CapabilityError, CapabilityId, Setting, Value};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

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
}

impl MockHidTransport {
    pub fn new(binding: [u64; 8], steps: Vec<MockExchange>) -> Self {
        Self {
            binding,
            remaining: steps.into(),
            mismatch: false,
        }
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
        match self.remaining.pop_front() {
            Some(MockExchange::Query {
                request: expected,
                replies,
            }) if request == expected => replies
                .into_iter()
                .find(|reply| accepts(reply))
                .ok_or(HidQueryError::Timeout),
            _ => self.unexpected(),
        }
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        match self.remaining.pop_front() {
            Some(MockExchange::Send { request: expected }) if request == expected => Ok(()),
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
