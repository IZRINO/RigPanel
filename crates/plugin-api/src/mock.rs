//! Synthetic HID exchange script types shared by tests and offline fixtures.

use crate::{CapabilityError, diagnostics::ExchangeKind};
use serde::{Deserialize, Serialize};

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

impl MockExchange {
    pub fn kind(&self) -> ExchangeKind {
        match self {
            Self::Query { .. } | Self::CleanInputTimeout { .. } | Self::FailedQuery { .. } => {
                ExchangeKind::Query
            }
            Self::Send { .. } | Self::TimedSend { .. } => ExchangeKind::Send,
        }
    }

    pub fn request(&self) -> &[u8] {
        match self {
            Self::Query { request, .. }
            | Self::Send { request }
            | Self::TimedSend { request, .. }
            | Self::CleanInputTimeout { request }
            | Self::FailedQuery { request, .. } => request,
        }
    }
}

/// Where a synthetic Direct HID session should fail its physical recheck.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MockVerification {
    Unique,
    UniqueAfterOutput,
    AfterWait,
}
