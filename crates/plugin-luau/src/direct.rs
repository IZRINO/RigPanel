//! Frame, timing, and retry limits for one explicitly authorized HID session.

use crate::{
    DEVICE_BUDGET,
    diagnostics::{ExchangeKind, MatchOutcome},
    transport::{
        HidPhase, HidTransport, LuauHidReply, MockExchange, MockHidTransport, PlannedReport,
        hid_error,
    },
};
use rigpanel_devices::{
    DirectHidError, DirectHidQuery, DirectHidSession, HidCollectionMatcher, HidCollectionRole,
    HidQueryError,
};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, HidCollectionSpec, SettingKey, SettingValue, Value,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const QUERY_LIMIT: usize = 64;
const SETTING_LIMIT: usize = 32;
const OUTPUT_LIMIT: usize = 96;
const INPUT_LIMIT: usize = 512;
const CANDIDATE_LIMIT: usize = 32;
const RETRY_LIMIT: usize = 3;
const EXCHANGE_BUDGET: Duration = Duration::from_millis(650);

/// Tiered frame, delay, and query limits enforced by the scoped transport.
/// Manifest v1-v3 and all non-macro capabilities stay on `STANDARD`.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteBudget {
    pub(crate) max_write_frames: usize,
    pub(crate) max_frame_after_ms: u8,
    pub(crate) max_plan_wait_ms: u16,
    pub(crate) max_queries: usize,
    pub(crate) max_outputs: usize,
    pub(crate) max_inputs: usize,
}

impl WriteBudget {
    pub(crate) const STANDARD: Self = Self {
        max_write_frames: SETTING_LIMIT,
        max_frame_after_ms: 50,
        max_plan_wait_ms: 500,
        max_queries: QUERY_LIMIT,
        max_outputs: OUTPUT_LIMIT,
        max_inputs: INPUT_LIMIT,
    };

    pub(crate) const V4_ONBOARD_MACRO: Self = Self {
        max_write_frames: 64,
        max_frame_after_ms: 50,
        max_plan_wait_ms: 1200,
        max_queries: 128,
        max_outputs: 192,
        max_inputs: 1024,
    };
}

/// The device backend proves handle identity and accounts for each observed
/// input frame, including cleanup. This layer limits the Luau entry points
/// and freezes the only reports that may be sent in the setting phase.
pub struct ScopedDirectHidTransport<B = DirectHidSession> {
    backend: B,
    report: HidCollectionSpec,
    primary_input_ids: Vec<u8>,
    primary_output_ids: Vec<u8>,
    extra_collections: BTreeMap<String, ExtraCollection<B>>,
    binding: [u64; 8],
    deadline: Instant,
    budget: WriteBudget,
    phase: Option<(SettingKey, HidPhase)>,
    stopped: Option<CapabilityError>,
    matched_in_phase: bool,
    next_output: Option<Instant>,
    queries: usize,
    phase_start_queries: usize,
    sends: usize,
    input_remaining: usize,
    output_may_have_submitted: bool,
    setting_may_have_submitted: bool,
    timed_out: Option<Vec<u8>>,
    retry_phases: Vec<(SettingKey, HidPhase)>,
    plan: Option<WritePlan>,
}

struct ExtraCollection<B> {
    backend: B,
    matcher: HidCollectionMatcher,
    input_ids: Vec<u8>,
    output_ids: Vec<u8>,
}

struct WritePlan {
    reports: Vec<PlannedReport>,
    wait: Duration,
    max_frames: usize,
}

pub trait ScopedBackend {
    fn binding(&self) -> [u64; 8];
    fn now(&self) -> Instant;
    fn wait_until(&mut self, until: Instant);
    fn verify_current(&self) -> Result<(), CapabilityError>;
    fn verify_unique(&self) -> Result<(), CapabilityError>;
    // Output entry points must prove uniqueness immediately before the
    // session's first actual output. A query proves it after draining input.
    fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining: &mut usize,
        submitted: &mut bool,
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<Option<LuauHidReply>, CapabilityError>;
    fn send(
        &mut self,
        report: &PlannedReport,
        deadline: Instant,
        submitted: &mut bool,
    ) -> Result<(), CapabilityError>;
}

impl ScopedDirectHidTransport {
    pub fn new(session: DirectHidSession, report: HidCollectionSpec, deadline: Instant) -> Self {
        Self::initialize(session, report, deadline)
    }
}

impl ScopedDirectHidTransport<MockHidTransport> {
    pub(crate) fn offline(
        mock: MockHidTransport,
        report: HidCollectionSpec,
        deadline: Instant,
    ) -> Self {
        Self::initialize(mock, report, deadline)
    }
}

impl<B> ScopedDirectHidTransport<B> {
    pub fn into_inner(self) -> B {
        self.backend
    }
}

impl<B: ScopedBackend> ScopedDirectHidTransport<B> {
    pub(crate) fn initialize(backend: B, report: HidCollectionSpec, deadline: Instant) -> Self {
        Self {
            deadline: deadline.min(backend.now() + DEVICE_BUDGET),
            binding: backend.binding(),
            backend,
            report,
            primary_input_ids: vec![report.input_report_id],
            primary_output_ids: vec![report.output_report_id],
            extra_collections: BTreeMap::new(),
            budget: WriteBudget::STANDARD,
            phase: None,
            stopped: None,
            matched_in_phase: false,
            next_output: None,
            queries: 0,
            phase_start_queries: 0,
            sends: 0,
            input_remaining: WriteBudget::STANDARD.max_inputs,
            output_may_have_submitted: false,
            setting_may_have_submitted: false,
            timed_out: None,
            retry_phases: Vec::new(),
            plan: None,
        }
    }

    /// Construct a Manifest v4 multi-collection transport bound to one physical
    /// USB attachment owner and power generation.
    pub fn with_collections(
        control_backend: B,
        control_matcher: HidCollectionMatcher,
        extras: Vec<(String, B, HidCollectionMatcher)>,
        deadline: Instant,
    ) -> Result<Self, CapabilityError> {
        let control_spec = control_matcher
            .to_primary_collection()
            .ok_or(CapabilityError::InvalidDescriptor)?;
        let report = HidCollectionSpec {
            interface: control_spec.interface_number,
            usage_page: control_spec.usage_page,
            usage: control_spec.usage,
            input_bytes: control_spec.input_report_bytes,
            output_bytes: control_spec.output_report_bytes,
            input_report_id: control_spec.input_report_id,
            output_report_id: control_spec.output_report_id,
        };
        let mut transport = Self::initialize(control_backend, report, deadline);
        transport.primary_input_ids = control_matcher.effective_input_report_ids();
        transport.primary_output_ids = control_matcher.effective_output_report_ids();
        let owner = [transport.binding[0], transport.binding[1]];
        let power = [transport.binding[6], transport.binding[7]];
        for (alias, extra_backend, matcher) in extras {
            if matcher.role == HidCollectionRole::EventPush {
                return Err(CapabilityError::PermissionDenied);
            }
            let extra_binding = extra_backend.binding();
            if extra_binding[0..2] != owner || extra_binding[6..8] != power {
                return Err(CapabilityError::TargetInvalid);
            }
            let input_ids = matcher.effective_input_report_ids();
            let output_ids = matcher.effective_output_report_ids();
            transport.extra_collections.insert(
                alias,
                ExtraCollection {
                    backend: extra_backend,
                    matcher,
                    input_ids,
                    output_ids,
                },
            );
        }
        Ok(transport)
    }

    fn verify_current(&self) -> Result<(), CapabilityError> {
        if let Some(error) = self.stopped {
            return Err(error);
        }
        if self.backend.now() >= self.deadline {
            return Err(CapabilityError::TimedOut);
        }
        if self.backend.binding() != self.binding {
            return Err(CapabilityError::TargetInvalid);
        }
        self.backend.verify_current()?;
        if self.backend.now() >= self.deadline {
            return Err(CapabilityError::TimedOut);
        }
        Ok(())
    }

    fn before_output(&mut self) -> Result<Instant, CapabilityError> {
        self.verify_current()?;
        if let Some(until) = self.next_output.take() {
            if until >= self.deadline {
                return Err(CapabilityError::TimedOut);
            }
            if until > self.backend.now() {
                self.backend.wait_until(until);
                self.verify_current()?;
            }
        }
        Ok(self.deadline.min(self.backend.now() + EXCHANGE_BUDGET))
    }

    fn verify_output(&self, bytes: &[u8]) -> Result<(), CapabilityError> {
        let Some(&first) = bytes.first() else {
            return Err(CapabilityError::UnsafeWrite);
        };
        if !self.primary_output_ids.contains(&first)
            || bytes.len() > usize::from(self.report.output_bytes)
        {
            return Err(CapabilityError::UnsafeWrite);
        }
        Ok(())
    }

    fn reserve_wait(&self, wait: Duration) -> Result<(), CapabilityError> {
        if self.backend.now() + wait >= self.deadline {
            return Err(CapabilityError::TimedOut);
        }
        Ok(())
    }

    fn query_once(
        &mut self,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
        try_query: bool,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        if self.phase.is_none() {
            return Err(CapabilityError::PermissionDenied);
        }
        self.verify_output(request)
            .map_err(|_| CapabilityError::InvalidResponse)?;
        self.check_query_budget()?;
        if self.plan.as_ref().is_some_and(|plan| {
            plan.reports
                .iter()
                .any(|report| zero_padded(&report.bytes) == zero_padded(request))
        }) {
            return Err(CapabilityError::UnsafeWrite);
        }
        let retry = if let Some(pending) = self.timed_out.take() {
            if pending != request {
                return Err(CapabilityError::InvalidResponse);
            }
            true
        } else {
            false
        };
        let deadline = self.before_output()?;
        self.queries += 1;
        let result = self.backend.query(
            request,
            deadline,
            &mut self.input_remaining,
            &mut self.output_may_have_submitted,
            matches,
        )?;
        self.verify_current()?;
        let phase = self
            .phase
            .as_ref()
            .ok_or(CapabilityError::PermissionDenied)?;
        match result {
            Some(reply) => {
                self.matched_in_phase = true;
                Ok(Some(reply))
            }
            None if try_query
                && !retry
                && self.input_remaining > 0
                && self.queries < self.budget.max_queries
                && self.queries + self.sends < self.budget.max_outputs
                && self.retry_phases.len() < RETRY_LIMIT
                && !self.retry_phases.contains(phase) =>
            {
                self.retry_phases.push(phase.clone());
                self.timed_out = Some(request.to_vec());
                Ok(None)
            }
            None => Err(CapabilityError::TimedOut),
        }
    }

    fn send_once(&mut self, report: &PlannedReport) -> Result<(), CapabilityError> {
        if !matches!(self.phase, Some((_, HidPhase::Write))) {
            return Err(CapabilityError::PermissionDenied);
        }
        if self.timed_out.is_some() {
            return Err(CapabilityError::TimedOut);
        }
        let (max_frames, plan_wait) = {
            let plan = self.plan.as_ref().ok_or(CapabilityError::UnsafeWrite)?;
            let planned = plan
                .reports
                .get(self.sends)
                .ok_or(CapabilityError::UnsafeWrite)?;
            if planned.bytes != report.bytes || planned.after_ms != report.after_ms {
                return Err(CapabilityError::UnsafeWrite);
            }
            (plan.max_frames, plan.wait)
        };
        if self.sends == 0 {
            self.verify_direct_target()?;
            self.reserve_wait(plan_wait)?;
        }
        // Every setting report still needs at least one input and one
        // query for confirmation. Never write when readback is impossible.
        self.check_query_budget()?;
        if self.sends >= max_frames || self.queries + self.sends >= self.budget.max_outputs {
            return Err(CapabilityError::UnsafeWrite);
        }
        let deadline = self.before_output()?;
        self.sends += 1;
        let mut submitted = false;
        let result = self.backend.send(report, deadline, &mut submitted);
        self.output_may_have_submitted |= submitted;
        self.setting_may_have_submitted |= submitted;
        result?;
        self.next_output = Some(self.backend.now() + Duration::from_millis(report.after_ms.into()));
        self.verify_current()
    }

    fn query_collection_once(
        &mut self,
        alias: &str,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
        try_query: bool,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        if self.phase.is_none() {
            return Err(CapabilityError::PermissionDenied);
        }
        if self.timed_out.is_some() {
            return Err(CapabilityError::TimedOut);
        }
        {
            let Some(extra) = self.extra_collections.get(alias) else {
                return Err(CapabilityError::PermissionDenied);
            };
            if extra.matcher.role == HidCollectionRole::EventPush
                || extra.output_ids.is_empty()
                || extra.input_ids.is_empty()
                || extra.matcher.output_report_bytes == 0
                || extra.matcher.input_report_bytes == 0
            {
                return Err(CapabilityError::PermissionDenied);
            }
            let Some(&first) = request.first() else {
                return Err(CapabilityError::InvalidResponse);
            };
            if !extra.output_ids.contains(&first)
                || request.len() > usize::from(extra.matcher.output_report_bytes)
            {
                return Err(CapabilityError::InvalidResponse);
            }
        }
        self.check_query_budget()?;
        if self.plan.as_ref().is_some_and(|plan| {
            plan.reports
                .iter()
                .any(|report| zero_padded(&report.bytes) == zero_padded(request))
        }) {
            return Err(CapabilityError::UnsafeWrite);
        }
        let deadline = self.before_output()?;
        self.verify_direct_target()?;
        let Some(extra) = self.extra_collections.get_mut(alias) else {
            return Err(CapabilityError::PermissionDenied);
        };
        extra.backend.verify_unique()?;
        let expected_input_bytes = usize::from(extra.matcher.input_report_bytes);
        let allowed_input_ids = extra.input_ids.clone();
        self.queries += 1;
        let result = extra.backend.query(
            request,
            deadline,
            &mut self.input_remaining,
            &mut self.output_may_have_submitted,
            &|reply| {
                if reply
                    .first()
                    .is_some_and(|id| allowed_input_ids.contains(id))
                    && reply.len() == expected_input_bytes
                {
                    matches(reply)
                } else {
                    MatchOutcome::Skipped
                }
            },
        )?;
        self.verify_current()?;
        if let Some(extra) = self.extra_collections.get(alias) {
            extra.backend.verify_current()?;
        }
        match result {
            Some(reply) => {
                self.matched_in_phase = true;
                Ok(Some(reply))
            }
            None if try_query => Ok(None),
            None => Err(CapabilityError::TimedOut),
        }
    }

    fn send_collection_once(
        &mut self,
        alias: &str,
        report: &PlannedReport,
    ) -> Result<(), CapabilityError> {
        if !matches!(self.phase, Some((_, HidPhase::Write))) {
            return Err(CapabilityError::PermissionDenied);
        }
        if self.timed_out.is_some() {
            return Err(CapabilityError::TimedOut);
        }
        let (max_frames, plan_wait) = {
            let plan = self.plan.as_ref().ok_or(CapabilityError::UnsafeWrite)?;
            let planned = plan
                .reports
                .get(self.sends)
                .ok_or(CapabilityError::UnsafeWrite)?;
            if planned.bytes != report.bytes || planned.after_ms != report.after_ms {
                return Err(CapabilityError::UnsafeWrite);
            }
            (plan.max_frames, plan.wait)
        };
        {
            let Some(extra) = self.extra_collections.get(alias) else {
                return Err(CapabilityError::PermissionDenied);
            };
            if extra.matcher.role == HidCollectionRole::EventPush
                || extra.output_ids.is_empty()
                || extra.matcher.output_report_bytes == 0
            {
                return Err(CapabilityError::PermissionDenied);
            }
            let Some(&first) = report.bytes.first() else {
                return Err(CapabilityError::UnsafeWrite);
            };
            if !extra.output_ids.contains(&first)
                || report.bytes.len() > usize::from(extra.matcher.output_report_bytes)
            {
                return Err(CapabilityError::UnsafeWrite);
            }
        }
        if self.sends == 0 {
            self.verify_direct_target()?;
            if let Some(extra) = self.extra_collections.get(alias) {
                extra.backend.verify_unique()?;
            }
            self.reserve_wait(plan_wait)?;
        }
        self.check_query_budget()?;
        if self.sends >= max_frames || self.queries + self.sends >= self.budget.max_outputs {
            return Err(CapabilityError::UnsafeWrite);
        }
        let deadline = self.before_output()?;
        let Some(extra) = self.extra_collections.get_mut(alias) else {
            return Err(CapabilityError::PermissionDenied);
        };
        self.sends += 1;
        let mut submitted = false;
        let result = extra.backend.send(report, deadline, &mut submitted);
        self.output_may_have_submitted |= submitted;
        self.setting_may_have_submitted |= submitted;
        result?;
        self.next_output = Some(self.backend.now() + Duration::from_millis(report.after_ms.into()));
        self.verify_current()?;
        if let Some(extra) = self.extra_collections.get(alias) {
            extra.backend.verify_current()?;
        }
        Ok(())
    }

    fn check_query_budget(&self) -> Result<(), CapabilityError> {
        if self.queries >= self.budget.max_queries
            || self.queries + self.sends >= self.budget.max_outputs
            || self.input_remaining == 0
        {
            Err(CapabilityError::ResponseTooLarge)
        } else {
            Ok(())
        }
    }
}

pub(crate) fn zero_padded(bytes: &[u8]) -> &[u8] {
    let length = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(1, |i| i + 1);
    &bytes[..length]
}

impl<B: ScopedBackend> HidTransport for ScopedDirectHidTransport<B> {
    fn binding(&self) -> [u64; 8] {
        self.binding
    }

    fn query(
        &mut self,
        _request: &[u8],
        _accepts: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        Err(HidQueryError::InvalidReport)
    }

    fn send(&mut self, _request: &[u8]) -> Result<(), HidQueryError> {
        Err(HidQueryError::InvalidReport)
    }

    fn is_direct(&self) -> bool {
        true
    }

    fn begin_hid_phase(
        &mut self,
        key: &SettingKey,
        phase: HidPhase,
    ) -> Result<(), CapabilityError> {
        self.verify_current()?;
        if self.phase.is_some() || self.timed_out.is_some() {
            return Err(CapabilityError::UnsafeWrite);
        }
        self.phase = Some((key.clone(), phase));
        self.matched_in_phase = false;
        self.phase_start_queries = self.queries;
        Ok(())
    }

    fn complete_hid_phase(&mut self) -> Result<(), CapabilityError> {
        self.verify_current()?;
        if self.timed_out.is_some() {
            self.halt_hid(CapabilityError::TimedOut);
            return Err(CapabilityError::TimedOut);
        }
        if !matches!(self.phase, Some((_, HidPhase::Write))) && !self.matched_in_phase {
            self.halt_hid(CapabilityError::InvalidResponse);
            return Err(CapabilityError::InvalidResponse);
        }
        self.phase = None;
        Ok(())
    }

    fn halt_hid(&mut self, error: CapabilityError) {
        self.stopped.get_or_insert(error);
    }

    fn discard_pre_io_rejection(&mut self, phase: HidPhase, error: CapabilityError) -> bool {
        if !matches!(phase, HidPhase::BatchRead | HidPhase::Compatibility)
            || !error.is_item_read_rejection()
            || self.stopped != Some(error)
            || !matches!(self.phase, Some((_, active)) if active == phase)
            || self.queries != self.phase_start_queries
            || self.timed_out.is_some()
        {
            return false;
        }
        self.stopped = None;
        self.phase = None;
        true
    }

    fn hid_failure(&self) -> Option<CapabilityError> {
        self.stopped
    }

    fn query_scoped(
        &mut self,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
        try_query: bool,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        let result = self.query_once(request, matches, try_query);
        if let Err(error) = result {
            self.halt_hid(error);
        }
        result
    }

    fn check_key_query(&self, _key: &SettingKey, _request: &[u8]) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn check_read_value(
        &self,
        _capability: CapabilityId,
        _value: &Value,
        _context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn check_key_read_value(
        &self,
        _key: &SettingKey,
        _value: &Value,
        _context: Option<u64>,
    ) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn check_setting_write(
        &self,
        _setting: &SettingValue,
        _context: Option<u64>,
        _frames: &[Vec<u8>],
    ) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn configure_budget(&mut self, budget: WriteBudget) {
        // Per-key write-plan limits reset on each call; cumulative session I/O
        // pool limits widen monotonically so earlier macro writes never underflow
        // remaining allowance on subsequent reads/writes in the same session.
        if budget.max_inputs > self.budget.max_inputs {
            self.input_remaining += budget.max_inputs - self.budget.max_inputs;
        }
        self.budget = WriteBudget {
            max_write_frames: budget.max_write_frames,
            max_frame_after_ms: budget.max_frame_after_ms,
            max_plan_wait_ms: budget.max_plan_wait_ms,
            max_queries: self.budget.max_queries.max(budget.max_queries),
            max_outputs: self.budget.max_outputs.max(budget.max_outputs),
            max_inputs: self.budget.max_inputs.max(budget.max_inputs),
        };
    }

    fn freeze_write_plan(&mut self, reports: &[PlannedReport]) -> Result<(), CapabilityError> {
        self.verify_current()?;
        self.check_query_budget()?;
        if self.plan.is_some()
            || reports.is_empty()
            || reports.len() > self.budget.max_write_frames
            || self.queries + reports.len() > self.budget.max_outputs
        {
            return Err(CapabilityError::UnsafeWrite);
        }
        let mut wait = Duration::ZERO;
        for report in reports {
            self.verify_output(&report.bytes)?;
            if report.after_ms > self.budget.max_frame_after_ms {
                return Err(CapabilityError::UnsafeWrite);
            }
            wait += Duration::from_millis(report.after_ms.into());
        }
        if wait > Duration::from_millis(u64::from(self.budget.max_plan_wait_ms)) {
            return Err(CapabilityError::UnsafeWrite);
        }
        self.reserve_wait(wait)?;
        self.plan = Some(WritePlan {
            reports: reports.to_vec(),
            wait,
            max_frames: self.budget.max_write_frames,
        });
        Ok(())
    }

    fn send_planned(&mut self, report: &PlannedReport) -> Result<(), CapabilityError> {
        let result = self.send_once(report);
        if let Err(error) = result {
            self.halt_hid(error);
        }
        result
    }

    fn output_may_have_submitted(&self) -> bool {
        self.output_may_have_submitted
    }

    fn setting_may_have_submitted(&self) -> bool {
        self.setting_may_have_submitted
    }

    fn verify_direct_target(&self) -> Result<(), CapabilityError> {
        self.verify_current()?;
        self.backend.verify_unique()?;
        for extra in self.extra_collections.values() {
            extra.backend.verify_current()?;
        }
        self.verify_current()
    }

    fn has_collection(&self, alias: &str) -> bool {
        self.extra_collections.contains_key(alias)
    }

    fn query_collection(
        &mut self,
        alias: &str,
        request: &[u8],
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
        try_query: bool,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        let result = self.query_collection_once(alias, request, matches, try_query);
        if let Err(error) = result {
            self.halt_hid(error);
        }
        result
    }

    fn send_collection(
        &mut self,
        alias: &str,
        report: &PlannedReport,
    ) -> Result<(), CapabilityError> {
        let result = self.send_collection_once(alias, report);
        if let Err(error) = result {
            self.halt_hid(error);
        }
        result
    }
}

pub fn direct_hid_error(error: DirectHidError) -> CapabilityError {
    match error {
        DirectHidError::Transport(error) => hid_error(error),
        DirectHidError::CleanupPending => CapabilityError::CleanupPending,
        DirectHidError::InputBudgetExceeded => CapabilityError::ResponseTooLarge,
    }
}

impl ScopedBackend for DirectHidSession {
    fn binding(&self) -> [u64; 8] {
        self.binding()
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wait_until(&mut self, until: Instant) {
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
    }

    fn verify_current(&self) -> Result<(), CapabilityError> {
        self.verify_current().map_err(direct_hid_error)
    }

    fn verify_unique(&self) -> Result<(), CapabilityError> {
        self.verify_unique().map_err(direct_hid_error)
    }

    fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining: &mut usize,
        submitted: &mut bool,
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        let result = self
            .query(request, deadline, remaining, submitted, &mut |frame| {
                matches(frame).stops_wait()
            })
            .map_err(direct_hid_error)?;
        Ok(match result {
            DirectHidQuery::Matched(bytes) => Some(LuauHidReply {
                bytes,
                trace_exchange: None,
            }),
            DirectHidQuery::CleanInputTimeout => None,
        })
    }

    fn send(
        &mut self,
        report: &PlannedReport,
        deadline: Instant,
        submitted: &mut bool,
    ) -> Result<(), CapabilityError> {
        self.send(&report.bytes, deadline, submitted)
            .map_err(direct_hid_error)
    }
}

impl ScopedBackend for MockHidTransport {
    fn binding(&self) -> [u64; 8] {
        HidTransport::binding(self)
    }

    fn now(&self) -> Instant {
        self.now()
    }

    fn wait_until(&mut self, until: Instant) {
        self.advance(until.saturating_duration_since(self.now()));
    }

    fn verify_current(&self) -> Result<(), CapabilityError> {
        self.verify_current()
    }

    fn verify_unique(&self) -> Result<(), CapabilityError> {
        self.verify_unique()
    }

    fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining: &mut usize,
        submitted: &mut bool,
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        self.verify_first_output()?;
        self.pace(Duration::ZERO).map_err(hid_error)?;
        let (step, exchange) = self
            .exchange(ExchangeKind::Query, request)
            .map_err(hid_error)?;
        match step {
            MockExchange::Query { replies, .. } => {
                self.record_output(submitted, true);
                let candidate_count = replies.len().min(CANDIDATE_LIMIT);
                for (index, reply) in replies.into_iter().enumerate() {
                    if index == CANDIDATE_LIMIT || *remaining == 0 {
                        return Err(CapabilityError::ResponseTooLarge);
                    }
                    *remaining -= 1;
                    if self
                        .candidate(exchange, index, &reply, matches)
                        .stops_wait()
                    {
                        return Ok(Some(LuauHidReply {
                            bytes: reply,
                            trace_exchange: exchange,
                        }));
                    }
                }
                if candidate_count == CANDIDATE_LIMIT || *remaining == 0 {
                    return Err(CapabilityError::ResponseTooLarge);
                }
                self.timeout(exchange);
                Err(CapabilityError::TimedOut)
            }
            MockExchange::CleanInputTimeout { .. } => {
                self.record_output(submitted, true);
                self.wait_until(deadline);
                self.timeout(exchange);
                Ok(None)
            }
            MockExchange::FailedQuery {
                error,
                submitted: attempted,
                ..
            } => {
                self.record_output(submitted, attempted);
                Err(error)
            }
            MockExchange::Send { .. } | MockExchange::TimedSend { .. } => unreachable!(),
        }
    }

    fn send(
        &mut self,
        report: &PlannedReport,
        _deadline: Instant,
        submitted: &mut bool,
    ) -> Result<(), CapabilityError> {
        self.verify_first_output()?;
        let (step, _) = self
            .exchange(ExchangeKind::Send, &report.bytes)
            .map_err(hid_error)?;
        let after = match step {
            MockExchange::TimedSend { after_ms, .. } => after_ms,
            MockExchange::Send { .. } => 0,
            _ => unreachable!(),
        };
        if report.after_ms != after {
            return self.unexpected().map_err(hid_error);
        }
        self.pace(Duration::from_millis(after.into()))
            .map_err(hid_error)?;
        self.record_output(submitted, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_macro_plan_keeps_frame_limit_after_standard_budget_reset() {
        let report = HidCollectionSpec {
            interface: 1,
            usage_page: 0xff02,
            usage: 2,
            input_bytes: 17,
            output_bytes: 17,
            input_report_id: 0x08,
            output_report_id: 0x08,
        };
        let planned: Vec<PlannedReport> = (0_u8..39)
            .map(|index| {
                let mut bytes = vec![0_u8; 17];
                bytes[0] = 0x08;
                bytes[1] = index;
                PlannedReport { bytes, after_ms: 0 }
            })
            .collect();
        let exchanges: Vec<MockExchange> = planned
            .iter()
            .map(|item| MockExchange::Send {
                request: item.bytes.clone(),
            })
            .collect();

        let mock = MockHidTransport::new([1; 8], exchanges);
        let mut transport =
            ScopedDirectHidTransport::offline(mock, report, Instant::now() + DEVICE_BUDGET);
        assert_eq!(
            transport.freeze_write_plan(&planned),
            Err(CapabilityError::UnsafeWrite)
        );
        transport.configure_budget(WriteBudget::V4_ONBOARD_MACRO);
        transport.freeze_write_plan(&planned).unwrap();
        transport.configure_budget(WriteBudget::STANDARD);
        transport
            .begin_hid_phase(
                &SettingKey::Standard(CapabilityId::MacroOnboard),
                HidPhase::Write,
            )
            .unwrap();
        for item in &planned {
            transport.send_planned(item).unwrap();
        }
        transport.complete_hid_phase().unwrap();
        assert!(transport.into_inner().is_complete());
    }

    fn aux_pair_matchers() -> (
        HidCollectionMatcher,
        HidCollectionMatcher,
        HidCollectionSpec,
    ) {
        let ctrl = HidCollectionMatcher {
            interface_number: 1,
            usage_page: 0xff02,
            usage: 2,
            input_report_bytes: 17,
            output_report_bytes: 17,
            input_report_id: 0x08,
            output_report_id: 0x08,
            feature_report_bytes: 0,
            feature_report_id: 0,
            input_report_ids: vec![],
            output_report_ids: vec![],
            feature_report_ids: vec![],
            role: HidCollectionRole::Control,
        };
        let aux = HidCollectionMatcher {
            role: HidCollectionRole::Auxiliary,
            ..ctrl.clone()
        };
        let spec = HidCollectionSpec {
            interface: 1,
            usage_page: 0xff02,
            usage: 2,
            input_bytes: 17,
            output_bytes: 17,
            input_report_id: 0x08,
            output_report_id: 0x08,
        };
        (ctrl, aux, spec)
    }

    #[test]
    fn aux_send_rejects_unplanned_mismatched_and_over_budget_and_halts() {
        let binding = [1, 2, 3, 4, 5, 6, 7, 8];
        let (ctrl, aux, _) = aux_pair_matchers();
        let mut frame1 = vec![0u8; 17];
        frame1[0..3].copy_from_slice(&[0x08, 0x11, 0x01]);
        let mut frame2 = vec![0u8; 17];
        frame2[0..3].copy_from_slice(&[0x08, 0x11, 0x02]);

        // 1. Unplanned aux send is rejected and halts the transport.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl.clone(),
            vec![(
                "aux".into(),
                MockHidTransport::new(binding, vec![]),
                aux.clone(),
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Write,
        )
        .unwrap();
        assert_eq!(
            tx.send_collection(
                "aux",
                &PlannedReport {
                    bytes: frame1.clone(),
                    after_ms: 0,
                },
            ),
            Err(CapabilityError::UnsafeWrite)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::UnsafeWrite));

        // 2. Frozen plan mismatch on `after_ms` is rejected and halts.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl.clone(),
            vec![(
                "aux".into(),
                MockHidTransport::new(binding, vec![]),
                aux.clone(),
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.freeze_write_plan(&[PlannedReport {
            bytes: frame1.clone(),
            after_ms: 20,
        }])
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Write,
        )
        .unwrap();
        assert_eq!(
            tx.send_collection(
                "aux",
                &PlannedReport {
                    bytes: frame1.clone(),
                    after_ms: 0,
                },
            ),
            Err(CapabilityError::UnsafeWrite)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::UnsafeWrite));

        // 3. Matching planned frame succeeds once; second frame exceeds write-frame budget and halts.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl,
            vec![(
                "aux".into(),
                MockHidTransport::new(
                    binding,
                    vec![MockExchange::TimedSend {
                        request: frame1.clone(),
                        after_ms: 20,
                    }],
                ),
                aux,
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.configure_budget(WriteBudget {
            max_write_frames: 1,
            ..WriteBudget::STANDARD
        });
        assert_eq!(
            tx.freeze_write_plan(&[
                PlannedReport {
                    bytes: frame1.clone(),
                    after_ms: 20,
                },
                PlannedReport {
                    bytes: frame2.clone(),
                    after_ms: 0,
                },
            ]),
            Err(CapabilityError::UnsafeWrite)
        );
        tx.freeze_write_plan(&[PlannedReport {
            bytes: frame1.clone(),
            after_ms: 20,
        }])
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Write,
        )
        .unwrap();
        tx.send_collection(
            "aux",
            &PlannedReport {
                bytes: frame1,
                after_ms: 20,
            },
        )
        .unwrap();
        assert_eq!(
            tx.send_collection(
                "aux",
                &PlannedReport {
                    bytes: frame2,
                    after_ms: 0,
                },
            ),
            Err(CapabilityError::UnsafeWrite)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::UnsafeWrite));
    }

    #[test]
    fn aux_query_rejects_plan_replay_checks_uniqueness_and_halts_on_error() {
        let binding = [1, 2, 3, 4, 5, 6, 7, 8];
        let (ctrl, aux, _) = aux_pair_matchers();
        let mut req = vec![0u8; 17];
        req[0..2].copy_from_slice(&[0x08, 0x21]);

        // 1. Replaying a frozen write-plan frame through query_collection is rejected and halts.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl.clone(),
            vec![(
                "aux".into(),
                MockHidTransport::new(binding, vec![]),
                aux.clone(),
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.freeze_write_plan(&[PlannedReport {
            bytes: req.clone(),
            after_ms: 0,
        }])
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Read,
        )
        .unwrap();
        assert_eq!(
            tx.query_collection("aux", &req, &|_| MatchOutcome::Hit, false)
                .err(),
            Some(CapabilityError::UnsafeWrite)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::UnsafeWrite));

        // 2. Non-unique extra handle fails before output and halts.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl.clone(),
            vec![(
                "aux".into(),
                MockHidTransport::new(binding, vec![]).with_verification_error(
                    rigpanel_plugin_api::mock::MockVerification::Unique,
                    CapabilityError::TargetAmbiguous,
                ),
                aux.clone(),
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Read,
        )
        .unwrap();
        assert_eq!(
            tx.query_collection("aux", &req, &|_| MatchOutcome::Hit, false)
                .err(),
            Some(CapabilityError::TargetAmbiguous)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::TargetAmbiguous));

        // 3. Query error latches into hid_failure so subsequent operations fail immediately.
        let mut tx = ScopedDirectHidTransport::with_collections(
            MockHidTransport::new(binding, vec![]),
            ctrl,
            vec![(
                "aux".into(),
                MockHidTransport::new(
                    binding,
                    vec![MockExchange::FailedQuery {
                        request: req.clone(),
                        error: CapabilityError::WorkerIo,
                        submitted: true,
                    }],
                ),
                aux,
            )],
            Instant::now() + DEVICE_BUDGET,
        )
        .unwrap();
        tx.begin_hid_phase(
            &SettingKey::Standard(CapabilityId::MouseMotionSync),
            HidPhase::Read,
        )
        .unwrap();
        assert_eq!(
            tx.query_collection("aux", &req, &|_| MatchOutcome::Hit, false)
                .err(),
            Some(CapabilityError::WorkerIo)
        );
        assert_eq!(tx.hid_failure(), Some(CapabilityError::WorkerIo));
        assert_eq!(
            tx.query_collection("aux", &req, &|_| MatchOutcome::Hit, false)
                .err(),
            Some(CapabilityError::WorkerIo)
        );
    }
}
