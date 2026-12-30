use std::time::{Duration, Instant};

use super::UsbId;

/// Maximum number of whitelisted HID collections opened per Manifest v4 package.
pub const MAX_HID_COLLECTIONS_V4: usize = 4;
pub const MAX_HID_REPORT_BYTES_V4: u16 = 4096;
pub const MAX_HID_REPORT_IDS_V4: usize = 32;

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

/// Role assigned to a whitelisted Manifest v4 HID top-level collection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HidCollectionRole {
    #[default]
    Control,
    EventPush,
    Auxiliary,
}

/// Role-graded drain, candidate, and async queue budgets (no hardcoded 512 buffers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidQueueBudget {
    pub max_drain: usize,
    pub max_candidates: usize,
    pub max_pending_events: usize,
}

impl HidCollectionRole {
    pub const fn default_queue_budget(self) -> HidQueueBudget {
        match self {
            Self::Control => HidQueueBudget {
                max_drain: 32,
                max_candidates: 32,
                max_pending_events: 0,
            },
            Self::EventPush => HidQueueBudget {
                max_drain: 16,
                max_candidates: 16,
                max_pending_events: 64,
            },
            Self::Auxiliary => HidQueueBudget {
                max_drain: 8,
                max_candidates: 8,
                max_pending_events: 16,
            },
        }
    }
}

/// Returns true for standard OS mouse (`0x0001:0x0002`) and keyboard (`0x0001:0x0006`)
/// top-level collections that device plugins must never intercept or open.
pub const fn is_os_exclusive_hid_tlc(usage_page: u16, usage: u16) -> bool {
    usage_page == 0x0001 && matches!(usage, 0x0002 | 0x0006)
}

/// Extended multi-dimensional matcher used to disambiguate identical
/// `(interface, usage_page, usage)` HID collections on Windows (e.g. report
/// byte lengths, feature report lengths/IDs, and multi-Report-ID arrays).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidCollectionMatcher {
    pub interface_number: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_bytes: u16,
    pub output_report_bytes: u16,
    pub feature_report_bytes: u16,
    pub input_report_id: u8,
    pub output_report_id: u8,
    pub feature_report_id: u8,
    pub input_report_ids: Vec<u8>,
    pub output_report_ids: Vec<u8>,
    pub feature_report_ids: Vec<u8>,
    pub role: HidCollectionRole,
}

pub type HidCollectionMatcherKey = (u8, u16, u16, u16, u16, u16, Vec<u8>, Vec<u8>, Vec<u8>);

fn effective_ids(bytes: u16, singular: u8, plural: &[u8]) -> Vec<u8> {
    if bytes == 0 {
        return Vec::new();
    }
    if plural.is_empty() {
        vec![singular]
    } else {
        let mut ids = plural.to_vec();
        ids.sort_unstable();
        ids
    }
}

fn validate_id_list(bytes: u16, singular: u8, plural: &[u8]) -> Result<(), HidQueryError> {
    if plural.len() > MAX_HID_REPORT_IDS_V4 {
        return Err(HidQueryError::InvalidReport);
    }
    if bytes == 0 && (singular != 0 || !plural.is_empty()) {
        return Err(HidQueryError::InvalidReport);
    }
    if plural.len() > 1 && plural.contains(&0) {
        return Err(HidQueryError::InvalidReport);
    }
    for (idx, id) in plural.iter().enumerate() {
        if plural[..idx].contains(id) {
            return Err(HidQueryError::InvalidReport);
        }
    }
    Ok(())
}

impl From<HidCollection> for HidCollectionMatcher {
    fn from(collection: HidCollection) -> Self {
        Self {
            interface_number: collection.interface_number,
            usage_page: collection.usage_page,
            usage: collection.usage,
            input_report_bytes: collection.input_report_bytes,
            output_report_bytes: collection.output_report_bytes,
            feature_report_bytes: 0,
            input_report_id: collection.input_report_id,
            output_report_id: collection.output_report_id,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Control,
        }
    }
}

impl HidCollectionMatcher {
    pub fn effective_input_report_ids(&self) -> Vec<u8> {
        effective_ids(
            self.input_report_bytes,
            self.input_report_id,
            &self.input_report_ids,
        )
    }

    pub fn effective_output_report_ids(&self) -> Vec<u8> {
        effective_ids(
            self.output_report_bytes,
            self.output_report_id,
            &self.output_report_ids,
        )
    }

    pub fn effective_feature_report_ids(&self) -> Vec<u8> {
        effective_ids(
            self.feature_report_bytes,
            self.feature_report_id,
            &self.feature_report_ids,
        )
    }

    pub fn descriptor_key(&self) -> HidCollectionMatcherKey {
        (
            self.interface_number,
            self.usage_page,
            self.usage,
            self.input_report_bytes,
            self.output_report_bytes,
            self.feature_report_bytes,
            self.effective_input_report_ids(),
            self.effective_output_report_ids(),
            self.effective_feature_report_ids(),
        )
    }

    pub fn queue_budget(&self) -> HidQueueBudget {
        self.role.default_queue_budget()
    }

    pub const fn is_os_exclusive_tlc(&self) -> bool {
        is_os_exclusive_hid_tlc(self.usage_page, self.usage)
    }

    pub fn validate(&self) -> Result<(), HidQueryError> {
        if self.usage_page == 0
            || self.usage == 0
            || self.is_os_exclusive_tlc()
            || self.input_report_bytes > MAX_HID_REPORT_BYTES_V4
            || self.output_report_bytes > MAX_HID_REPORT_BYTES_V4
            || self.feature_report_bytes > MAX_HID_REPORT_BYTES_V4
        {
            return Err(HidQueryError::InvalidReport);
        }
        validate_id_list(
            self.input_report_bytes,
            self.input_report_id,
            &self.input_report_ids,
        )?;
        validate_id_list(
            self.output_report_bytes,
            self.output_report_id,
            &self.output_report_ids,
        )?;
        validate_id_list(
            self.feature_report_bytes,
            self.feature_report_id,
            &self.feature_report_ids,
        )?;
        let valid_lengths = match self.role {
            HidCollectionRole::Control => {
                self.input_report_bytes >= 1 && self.output_report_bytes >= 1
            }
            HidCollectionRole::EventPush => {
                self.input_report_bytes >= 1 && self.output_report_bytes == 0
            }
            HidCollectionRole::Auxiliary => {
                self.input_report_bytes >= 1
                    || self.output_report_bytes >= 1
                    || self.feature_report_bytes >= 1
            }
        };
        if !valid_lengths {
            return Err(HidQueryError::InvalidReport);
        }
        Ok(())
    }

    pub fn to_primary_collection(&self) -> Option<HidCollection> {
        let input_ids = self.effective_input_report_ids();
        let output_ids = self.effective_output_report_ids();
        (self.input_report_bytes >= 1
            && self.output_report_bytes >= 1
            && input_ids.len() == 1
            && output_ids.len() == 1)
            .then(|| HidCollection {
                interface_number: self.interface_number,
                usage_page: self.usage_page,
                usage: self.usage,
                input_report_bytes: self.input_report_bytes,
                output_report_bytes: self.output_report_bytes,
                input_report_id: input_ids[0],
                output_report_id: output_ids[0],
            })
    }
}

/// Outcome of one cancelable Overlapped Interrupt-IN read wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventReadOutcome {
    Report(Vec<u8>),
    Timeout,
    Stopped,
}

/// Thread-safe handle that signals a [`DirectHidEventReader`] to cancel and exit.
#[derive(Clone)]
pub struct HidEventStopHandle {
    #[cfg(windows)]
    inner: super::windows::HidEventStopHandle,
    #[cfg(not(windows))]
    _unsupported: (),
}

impl HidEventStopHandle {
    pub fn stop(&self) {
        #[cfg(windows)]
        self.inner.stop();
    }
}

/// Read-only cancelable Overlapped Interrupt-IN reader bound to one physical
/// USB attachment generation and an `event_push` HID collection.
pub struct DirectHidEventReader {
    #[cfg(windows)]
    inner: super::windows::DirectHidEventReader,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl DirectHidEventReader {
    pub fn binding(&self) -> [u64; 8] {
        #[cfg(windows)]
        {
            self.inner.binding()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID event readers require Windows")
        }
    }

    pub fn budget(&self) -> HidQueueBudget {
        #[cfg(windows)]
        {
            self.inner.budget()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID event readers require Windows")
        }
    }

    pub fn stop_handle(&self) -> HidEventStopHandle {
        #[cfg(windows)]
        {
            HidEventStopHandle {
                inner: self.inner.stop_handle(),
            }
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID event readers require Windows")
        }
    }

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

    pub fn wait_next_report(
        &mut self,
        timeout: Duration,
    ) -> Result<EventReadOutcome, DirectHidError> {
        #[cfg(windows)]
        {
            self.inner.wait_next_report(timeout)
        }
        #[cfg(not(windows))]
        {
            let _ = timeout;
            Err(HidQueryError::UnsupportedPlatform.into())
        }
    }
}

/// Set of up to [`MAX_HID_COLLECTIONS_V4`] whitelisted non-exclusive HID
/// collections opened against the exact same physical USB owner and power epoch.
pub struct DirectHidCollectionSet {
    #[cfg(windows)]
    inner: super::windows::DirectHidCollectionSet,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl DirectHidCollectionSet {
    pub fn owner_binding(&self) -> [u64; 8] {
        #[cfg(windows)]
        {
            self.inner.owner_binding()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID collection sets require Windows")
        }
    }

    pub fn aliases(&self) -> Vec<&str> {
        #[cfg(windows)]
        {
            self.inner.aliases()
        }
        #[cfg(not(windows))]
        {
            unreachable!("HID collection sets require Windows")
        }
    }

    pub fn take_session(&mut self, alias: &str) -> Option<DirectHidSession> {
        #[cfg(windows)]
        {
            self.inner
                .take_session(alias)
                .map(|inner| DirectHidSession { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = alias;
            None
        }
    }

    pub fn take_event_reader(&mut self, alias: &str) -> Option<DirectHidEventReader> {
        #[cfg(windows)]
        {
            self.inner
                .take_event_reader(alias)
                .map(|inner| DirectHidEventReader { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = alias;
            None
        }
    }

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

/// Open one exact Manifest v4 collection matched by [`HidCollectionMatcher`]
/// (including `feature_bytes`, multi-Report-ID arrays, and strict TLC rejection).
pub fn open_direct_hid_matcher(
    model: UsbId,
    matcher: &HidCollectionMatcher,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidSession, DirectHidError> {
    matcher.validate()?;
    if matcher.role == HidCollectionRole::EventPush {
        return Err(HidQueryError::InvalidReport.into());
    }
    #[cfg(windows)]
    {
        Ok(DirectHidSession {
            inner: super::windows::open_direct_hid_matcher(model, matcher, target, deadline)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (model, matcher, target, deadline);
        Err(HidQueryError::UnsupportedPlatform.into())
    }
}

/// Open one read-only cancelable Overlapped Interrupt-IN reader for an
/// `event_push` collection. Strictly rejects standard mouse/keyboard TLCs.
pub fn open_direct_hid_event_reader(
    model: UsbId,
    matcher: &HidCollectionMatcher,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidEventReader, DirectHidError> {
    matcher.validate()?;
    if matcher.role != HidCollectionRole::EventPush {
        return Err(HidQueryError::InvalidReport.into());
    }
    #[cfg(windows)]
    {
        Ok(DirectHidEventReader {
            inner: super::windows::open_direct_hid_event_reader(model, matcher, target, deadline)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (model, matcher, target, deadline);
        Err(HidQueryError::UnsupportedPlatform.into())
    }
}

/// Open up to [`MAX_HID_COLLECTIONS_V4`] whitelisted non-exclusive collections
/// bound to the same physical USB attachment generation and power epoch.
pub fn open_direct_hid_set(
    model: UsbId,
    matchers: &[(String, HidCollectionMatcher)],
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidCollectionSet, DirectHidError> {
    validate_collection_set(matchers)?;
    #[cfg(windows)]
    {
        Ok(DirectHidCollectionSet {
            inner: super::windows::open_direct_hid_set(model, matchers, target, deadline)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (model, matchers, target, deadline);
        Err(HidQueryError::UnsupportedPlatform.into())
    }
}

#[cfg(any(windows, test))]
pub(super) fn validate_collection_set(
    matchers: &[(String, HidCollectionMatcher)],
) -> Result<(), HidQueryError> {
    if matchers.is_empty() || matchers.len() > MAX_HID_COLLECTIONS_V4 {
        return Err(HidQueryError::InvalidReport);
    }
    for (idx, (alias, matcher)) in matchers.iter().enumerate() {
        if alias.is_empty() {
            return Err(HidQueryError::InvalidReport);
        }
        matcher.validate()?;
        if matchers[..idx].iter().any(|(prev_alias, prev)| {
            prev_alias == alias || prev.descriptor_key() == matcher.descriptor_key()
        }) {
            return Err(HidQueryError::AmbiguousCollection);
        }
    }
    Ok(())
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

    #[test]
    fn matcher_rejects_os_exclusive_tlcs_and_enforces_max_collections_and_role_budgets() {
        let valid_ctrl = HidCollectionMatcher {
            interface_number: 2,
            usage_page: 0xFF00,
            usage: 0x0001,
            input_report_bytes: 64,
            output_report_bytes: 65,
            feature_report_bytes: 0,
            input_report_id: 2,
            output_report_id: 2,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Control,
        };
        assert_eq!(valid_ctrl.validate(), Ok(()));
        assert_eq!(
            valid_ctrl.queue_budget(),
            HidQueueBudget {
                max_drain: 32,
                max_candidates: 32,
                max_pending_events: 0
            }
        );

        let valid_event = HidCollectionMatcher {
            interface_number: 3,
            usage_page: 0xFFC0,
            usage: 0x0001,
            input_report_bytes: 21,
            output_report_bytes: 0,
            feature_report_bytes: 0,
            input_report_id: 4,
            output_report_id: 0,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::EventPush,
        };
        assert_eq!(valid_event.validate(), Ok(()));
        assert_eq!(
            valid_event.queue_budget(),
            HidQueueBudget {
                max_drain: 16,
                max_candidates: 16,
                max_pending_events: 64
            }
        );

        for usage in [0x0002u16, 0x0006u16] {
            let os_tlc = HidCollectionMatcher {
                usage_page: 0x0001,
                usage,
                ..valid_ctrl.clone()
            };
            assert!(os_tlc.is_os_exclusive_tlc());
            assert_eq!(os_tlc.validate(), Err(HidQueryError::InvalidReport));
        }

        let bad_event_with_output = HidCollectionMatcher {
            output_report_bytes: 16,
            output_report_id: 1,
            ..valid_event.clone()
        };
        assert_eq!(
            bad_event_with_output.validate(),
            Err(HidQueryError::InvalidReport)
        );

        let aux = |idx: u16| HidCollectionMatcher {
            interface_number: 1,
            usage_page: 0xFF02,
            usage: idx,
            input_report_bytes: 0,
            output_report_bytes: 0,
            feature_report_bytes: 8,
            input_report_id: 0,
            output_report_id: 0,
            feature_report_id: 6,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Auxiliary,
        };
        assert_eq!(
            validate_collection_set(&[
                ("control".into(), valid_ctrl.clone()),
                ("event".into(), valid_event.clone()),
                ("aux1".into(), aux(1)),
                ("aux2".into(), aux(2)),
            ]),
            Ok(())
        );
        assert_eq!(
            validate_collection_set(&[
                ("control".into(), valid_ctrl),
                ("event".into(), valid_event),
                ("aux1".into(), aux(1)),
                ("aux2".into(), aux(2)),
                ("aux3".into(), aux(3)),
            ]),
            Err(HidQueryError::InvalidReport)
        );
        assert_eq!(
            validate_collection_set(&[("a".into(), aux(1)), ("b".into(), aux(1))]),
            Err(HidQueryError::AmbiguousCollection)
        );
    }
}
