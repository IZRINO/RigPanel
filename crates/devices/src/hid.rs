use std::time::Duration;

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
