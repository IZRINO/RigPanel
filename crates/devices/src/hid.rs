use std::time::{Duration, Instant};

use super::UsbId;

/// Expected descriptor of a verified Windows HID top-level collection on a
/// composite USB device. Native report lengths include the report ID byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidCollection {
    pub interface_number: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_bytes: u16,
    pub output_report_bytes: u16,
    pub input_report_id: u8,
    pub output_report_id: u8,
}

/// Transport errors contain no paths, instance IDs, or report contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidQueryError {
    UnsupportedPlatform,
    NoMatchingCollection,
    AmbiguousCollection,
    Disconnected,
    Timeout,
    InvalidReport,
    Windows { operation: &'static str, code: u32 },
}

impl std::fmt::Display for HidQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("HID queries require Windows"),
            Self::NoMatchingCollection => f.write_str("verified HID collection not found"),
            Self::AmbiguousCollection => {
                f.write_str("more than one matching device or HID collection")
            }
            Self::Disconnected => f.write_str("device connection changed"),
            Self::Timeout => f.write_str("HID query timed out"),
            Self::InvalidReport => f.write_str("invalid HID report"),
            Self::Windows { operation, code } => write!(f, "{operation}: Windows error {code}"),
        }
    }
}

impl std::error::Error for HidQueryError {}

/// A terminal direct exchange result. These errors contain no target or report data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectHidError {
    Transport(HidQueryError),
    InputBudgetExceeded,
    CleanupPending,
}

impl From<HidQueryError> for DirectHidError {
    fn from(error: HidQueryError) -> Self {
        Self::Transport(error)
    }
}

impl std::fmt::Display for DirectHidError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(f),
            Self::InputBudgetExceeded => f.write_str("HID input report budget exhausted"),
            Self::CleanupPending => f.write_str("HID I/O cleanup not confirmed"),
        }
    }
}

impl std::error::Error for DirectHidError {}

/// A query either gets a matching input or proves that only its input wait
/// timed out and was reaped. In both cases its output was fully submitted.
pub enum DirectHidQuery {
    Matched(Vec<u8>),
    CleanInputTimeout,
}

/// A uniquely bound community DirectHid collection. Keep it inside the
/// separately supervised worker; neither it nor its binding goes to a plugin.
pub struct DirectHidSession {
    #[cfg(windows)]
    inner: super::windows::DirectHidSession,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl DirectHidSession {
    pub fn binding(&self) -> [u64; 8] {
        #[cfg(windows)]
        {
            self.inner.binding()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID sessions require Windows")
        }
    }

    /// Recheck the original handle's attachment and the worker deadline.
    pub fn verify_current(&self) -> Result<(), DirectHidError> {
        #[cfg(windows)]
        {
            self.inner.verify_current()
        }
        #[cfg(not(windows))]
        {
            Err(HidQueryError::UnsupportedPlatform.into())
        }
    }

    /// Re-enumerate to prove one model and one exact collection still match
    /// the existing handle. Does not reopen the I/O handle or send reports.
    pub fn verify_unique(&self) -> Result<(), DirectHidError> {
        #[cfg(windows)]
        {
            self.inner.verify_unique()
        }
        #[cfg(not(windows))]
        {
            Err(HidQueryError::UnsupportedPlatform.into())
        }
    }

    /// Send one report and match its input on the original handle.
    /// Remaining input is debited even for discarded frames. The caller
    /// must impose a worker-wide output budget and decide whether to retry.
    pub fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining_input: &mut usize,
        output_may_have_submitted: &mut bool,
        accepts: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<DirectHidQuery, DirectHidError> {
        #[cfg(windows)]
        {
            self.inner.query(
                request,
                deadline,
                remaining_input,
                output_may_have_submitted,
                accepts,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = (
                request,
                deadline,
                remaining_input,
                output_may_have_submitted,
                accepts,
            );
            Err(HidQueryError::UnsupportedPlatform.into())
        }
    }

    /// Send one authorized setting report. An attempted submission sets the
    /// caller's flag, including when completion is unknown.
    pub fn send(
        &mut self,
        request: &[u8],
        deadline: Instant,
        output_may_have_submitted: &mut bool,
    ) -> Result<(), DirectHidError> {
        #[cfg(windows)]
        {
            self.inner
                .send(request, deadline, output_may_have_submitted)
        }
        #[cfg(not(windows))]
        {
            let _ = (request, deadline, output_may_have_submitted);
            Err(HidQueryError::UnsupportedPlatform.into())
        }
    }
}

/// Evidence used to open one DirectHid control collection.
#[derive(Clone, Copy)]
pub enum DirectHidTarget<'a> {
    /// Find a unique collection using the manifest.
    Discover,
    /// Reopen an established binding.
    Bound([u64; 8]),
    /// Require the complete PnP collection set of the composite USB interface.
    Topology(&'a [[u64; 8]]),
}

/// Open one exact control collection. Initial bind and reopen both require
/// exactly one physical device of the model. Reopen never substitutes another
/// attachment. The absolute deadline covers discovery and all reports.
pub fn open_direct_hid(
    model: UsbId,
    collection: HidCollection,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidSession, DirectHidError> {
    #[cfg(windows)]
    {
        Ok(DirectHidSession {
            inner: super::windows::open_direct_hid(model, collection, target, deadline)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (model, collection, target, deadline);
        Err(HidQueryError::UnsupportedPlatform.into())
    }
}

pub struct HidQueryResults {
    pub devices: Vec<Result<Vec<u8>, HidQueryError>>,
    pub total_devices: usize,
}

/// An opened, physically bound HID top-level collection. Keep it in a
/// supervised worker because Windows discovery and I/O cancellation can block.
pub struct HidSession {
    #[cfg(windows)]
    inner: super::windows::HidSession,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl HidSession {
    /// A transient identifier for an already-authorized application session.
    /// Keep it in memory and private to worker exchange.
    pub fn binding(&self) -> [u64; 8] {
        #[cfg(windows)]
        {
            self.inner.binding()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID sessions require Windows")
        }
    }

    /// Send one query and read its matching response on this handle.
    pub fn query(
        &mut self,
        request: &[u8],
        accepts: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        #[cfg(windows)]
        {
            self.inner.query(request, accepts)
        }
        #[cfg(not(windows))]
        {
            let _ = (request, accepts);
            Err(HidQueryError::UnsupportedPlatform)
        }
    }

    /// Send one authorized report. The caller independently reads back any
    /// setting change. Report completion describes the transfer alone.
    pub fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        #[cfg(windows)]
        {
            self.inner.send(request)
        }
        #[cfg(not(windows))]
        {
            let _ = request;
            Err(HidQueryError::UnsupportedPlatform)
        }
    }
}

/// Open an existing verified collection in a separately supervised worker.
/// A new binding requires exactly one physical device. A supplied binding
/// requires the same attachment and Windows sleep/wake generation.
/// `timeout` covers discovery and all reports sent on this handle.
pub fn open_hid(
    model: UsbId,
    collection: HidCollection,
    target: Option<[u64; 8]>,
    timeout: Duration,
) -> Result<HidSession, HidQueryError> {
    #[cfg(windows)]
    {
        Ok(HidSession {
            inner: super::windows::open_hid(model, collection, target, timeout)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (model, collection, target, timeout);
        Err(HidQueryError::UnsupportedPlatform)
    }
}

/// Run one already-authorized, device-protocol read query per matching
/// physical device, up to `max_devices`. There is no automatic retry.
///
/// `request` starts with the native output report ID and is zero-padded to
/// the specified length. The response supplied to `accepts_response` and
/// returned to the caller includes the input report ID. The predicate selects
/// a response to inspect from unrelated reports on that same collection.
///
/// The timeout is shared by discovery and all queries. Run this in a separately
/// supervised worker because Windows discovery and I/O cancellation can block.
pub fn query_hid(
    model: UsbId,
    collection: HidCollection,
    request: &[u8],
    accepts_response: impl Fn(&[u8]) -> bool,
    max_devices: usize,
    timeout: Duration,
) -> Result<HidQueryResults, HidQueryError> {
    #[cfg(windows)]
    {
        super::windows::query_hid(
            model,
            collection,
            request,
            accepts_response,
            max_devices,
            timeout,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (
            model,
            collection,
            request,
            accepts_response,
            max_devices,
            timeout,
        );
        Err(HidQueryError::UnsupportedPlatform)
    }
}

#[cfg(any(windows, test))]
pub(super) fn unique_collection<T>(
    candidates: impl IntoIterator<Item = Result<Option<T>, HidQueryError>>,
) -> Result<T, HidQueryError> {
    let mut selected = None;
    for candidate in candidates {
        if let Some(candidate) = candidate? {
            if selected.is_some() {
                return Err(HidQueryError::AmbiguousCollection);
            }
            selected = Some(candidate);
        }
    }
    selected.ok_or(HidQueryError::NoMatchingCollection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_selection_requires_one_proven_match() {
        assert_eq!(unique_collection([Ok(None), Ok(Some(42))]), Ok(42));
        assert_eq!(
            unique_collection([Ok(Some(42)), Ok(Some(43))]),
            Err(HidQueryError::AmbiguousCollection)
        );
        assert_eq!(
            unique_collection([Ok(None::<u8>)]),
            Err(HidQueryError::NoMatchingCollection)
        );
        assert_eq!(
            unique_collection([Ok(Some(42)), Err(HidQueryError::Disconnected)]),
            Err(HidQueryError::Disconnected)
        );
    }
}
