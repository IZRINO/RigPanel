//! Deterministic offline HID fault injection over mock transports.

use crate::{
    DEVICE_BUDGET, LuauControl, ScopedDirectHidTransport,
    diagnostics::{
        AttemptEvent, AttemptLog, DiagnosticCollector, ExchangeKind, LogLevel, MatchOutcome,
    },
    direct::{ScopedBackend, zero_padded},
    transport::{
        HidPhase, HidTransport, LuauHidReply, MockExchange, MockHidTransport, PlannedReport,
        hid_error,
    },
};
use rigpanel_devices::HidQueryError;
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, CustomValue, DeviceControl, Setting, SettingKey, SettingValue,
    Value,
};
use rigpanel_plugin_package::loader::Package;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    time::{Duration, Instant},
};

const CANDIDATE_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultKind {
    CleanTimeout,
    TruncatedShortPacket,
    WrongReportId,
    MismatchedReply,
    ReadOnlyUnauthorizedSend,
}

impl FaultKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CleanTimeout => "clean_timeout",
            Self::TruncatedShortPacket => "truncated_short_packet",
            Self::WrongReportId => "wrong_report_id",
            Self::MismatchedReply => "mismatched_reply",
            Self::ReadOnlyUnauthorizedSend => "read_only_unauthorized_send",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FaultViolation {
    Panic {
        message: String,
    },
    NonIdempotentWriteResend {
        frame_hex: String,
        after_timeout: bool,
    },
    UnauthorizedReadOnlySend {
        phase: &'static str,
        frame_hex: String,
    },
    AcceptedFaultyReply,
}

impl fmt::Display for FaultViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Panic { message } => write!(f, "uncaught panic: {message}"),
            Self::NonIdempotentWriteResend {
                frame_hex,
                after_timeout,
            } => write!(
                f,
                "non-idempotent write_resend ({frame_hex}, after_timeout={after_timeout})"
            ),
            Self::UnauthorizedReadOnlySend { phase, frame_hex } => {
                write!(f, "unauthorized read-only send in {phase} ({frame_hex})")
            }
            Self::AcceptedFaultyReply => {
                write!(f, "accepted faulty reply without rejecting or timing out")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FaultFinding {
    pub target: SettingKey,
    pub phase: &'static str,
    pub exchange_index: Option<usize>,
    pub fault: FaultKind,
    pub violation: FaultViolation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FaultReport {
    pub plugin_id: String,
    pub trials: usize,
    pub write_resends: usize,
    pub panics: usize,
    pub unauthorized_sends: usize,
    pub accepted_faults: usize,
    pub findings: Vec<FaultFinding>,
}

impl FaultReport {
    pub fn passed(&self) -> bool {
        self.findings.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct FaultCase {
    pub key: SettingKey,
    pub before: Value,
    pub write: Option<Value>,
    pub reject: Vec<Value>,
    pub exchanges: Vec<MockExchange>,
    pub inspect_exchanges: Option<Vec<MockExchange>>,
}

#[derive(Clone, Copy)]
struct ActiveFault {
    exchange_index: usize,
    kind: FaultKind,
    input_bytes: usize,
}

struct FaultState {
    cursor: usize,
    fault_triggered: bool,
    attempts_len_at_timeout: Option<usize>,
    sent_write_frames: BTreeSet<Vec<u8>>,
}

struct FaultTransport {
    inner: MockHidTransport,
    fault: Option<ActiveFault>,
    attempts: AttemptLog,
    state: Rc<RefCell<FaultState>>,
}

impl FaultTransport {
    fn new(
        inner: MockHidTransport,
        fault: Option<ActiveFault>,
        attempts: AttemptLog,
    ) -> (Self, Rc<RefCell<FaultState>>) {
        let state = Rc::new(RefCell::new(FaultState {
            cursor: 0,
            fault_triggered: false,
            attempts_len_at_timeout: None,
            sent_write_frames: BTreeSet::new(),
        }));
        (
            Self {
                inner,
                fault,
                attempts,
                state: Rc::clone(&state),
            },
            state,
        )
    }

    fn take_fault(&self) -> Option<FaultKind> {
        let mut state = self.state.borrow_mut();
        let current = state.cursor;
        state.cursor += 1;
        let active = self.fault?;
        if current == active.exchange_index {
            state.fault_triggered = true;
            Some(active.kind)
        } else {
            None
        }
    }

    fn mark_timeout(&self) {
        let len = self.attempts.borrow().len();
        self.state.borrow_mut().attempts_len_at_timeout = Some(len);
    }

    fn record_sent_write(&self, bytes: &[u8]) {
        self.state
            .borrow_mut()
            .sent_write_frames
            .insert(zero_padded(bytes).to_vec());
    }

    fn mutate_replies(kind: FaultKind, input_bytes: usize, replies: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        replies
            .into_iter()
            .map(|mut reply| match kind {
                FaultKind::TruncatedShortPacket => {
                    if input_bytes <= 1 {
                        Vec::new()
                    } else {
                        let keep = reply.len().min(3).min(input_bytes - 1).max(1);
                        reply.truncate(keep);
                        reply
                    }
                }
                FaultKind::WrongReportId => {
                    if let Some(first) = reply.first_mut() {
                        *first = first.wrapping_add(1);
                    } else {
                        reply.push(1);
                    }
                    reply
                }
                FaultKind::MismatchedReply => {
                    for byte in reply.iter_mut().skip(1) {
                        *byte ^= 0xA5;
                    }
                    reply
                }
                FaultKind::CleanTimeout | FaultKind::ReadOnlyUnauthorizedSend => reply,
            })
            .collect()
    }
}

impl HidTransport for FaultTransport {
    fn binding(&self) -> [u64; 8] {
        HidTransport::binding(&self.inner)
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
        let fault = self.take_fault();
        let (expected, exchange) = self.inner.exchange(ExchangeKind::Query, request)?;
        let MockExchange::Query { replies, .. } = expected else {
            return self.inner.unexpected();
        };
        if fault == Some(FaultKind::CleanTimeout) {
            self.mark_timeout();
            self.inner.timeout(exchange);
            return Err(HidQueryError::Timeout);
        }
        let replies = match fault {
            Some(kind) => {
                let input_bytes = self.fault.map_or(0, |f| f.input_bytes);
                Self::mutate_replies(kind, input_bytes, replies)
            }
            None => replies,
        };
        for (index, reply) in replies.into_iter().enumerate() {
            if self
                .inner
                .candidate(exchange, index, &reply, matches)
                .stops_wait()
            {
                return Ok(LuauHidReply {
                    bytes: reply,
                    trace_exchange: exchange,
                });
            }
        }
        self.inner.timeout(exchange);
        Err(HidQueryError::Timeout)
    }

    fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        let fault = self.take_fault();
        self.record_sent_write(request);
        let (expected, _) = self.inner.exchange(ExchangeKind::Send, request)?;
        if fault == Some(FaultKind::CleanTimeout) {
            self.mark_timeout();
            return Err(HidQueryError::Timeout);
        }
        match expected {
            MockExchange::Send { .. } => Ok(()),
            _ => self.inner.unexpected(),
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

impl ScopedBackend for FaultTransport {
    fn binding(&self) -> [u64; 8] {
        HidTransport::binding(&self.inner)
    }

    fn now(&self) -> Instant {
        self.inner.now()
    }

    fn wait_until(&mut self, until: Instant) {
        self.inner
            .advance(until.saturating_duration_since(self.inner.now()));
    }

    fn verify_current(&self) -> Result<(), CapabilityError> {
        self.inner.verify_current()
    }

    fn verify_unique(&self) -> Result<(), CapabilityError> {
        self.inner.verify_unique()
    }

    fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining: &mut usize,
        submitted: &mut bool,
        matches: &dyn Fn(&[u8]) -> MatchOutcome,
    ) -> Result<Option<LuauHidReply>, CapabilityError> {
        self.inner.verify_first_output()?;
        self.inner.pace(Duration::ZERO).map_err(hid_error)?;
        let fault = self.take_fault();
        let (step, exchange) = self
            .inner
            .exchange(ExchangeKind::Query, request)
            .map_err(hid_error)?;
        if fault == Some(FaultKind::CleanTimeout) {
            self.inner.record_output(submitted, true);
            self.wait_until(deadline);
            self.mark_timeout();
            self.inner.timeout(exchange);
            return Ok(None);
        }
        match step {
            MockExchange::Query { replies, .. } => {
                let replies = match fault {
                    Some(kind) => {
                        let input_bytes = self.fault.map_or(0, |f| f.input_bytes);
                        Self::mutate_replies(kind, input_bytes, replies)
                    }
                    None => replies,
                };
                self.inner.record_output(submitted, true);
                let candidate_count = replies.len().min(CANDIDATE_LIMIT);
                for (index, reply) in replies.into_iter().enumerate() {
                    if index == CANDIDATE_LIMIT || *remaining == 0 {
                        return Err(CapabilityError::ResponseTooLarge);
                    }
                    *remaining -= 1;
                    if self
                        .inner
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
                self.inner.timeout(exchange);
                Err(CapabilityError::TimedOut)
            }
            MockExchange::CleanInputTimeout { .. } => {
                self.inner.record_output(submitted, true);
                self.wait_until(deadline);
                self.mark_timeout();
                self.inner.timeout(exchange);
                Ok(None)
            }
            MockExchange::FailedQuery {
                error,
                submitted: attempted,
                ..
            } => {
                self.inner.record_output(submitted, attempted);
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
        self.inner.verify_first_output()?;
        let fault = self.take_fault();
        self.record_sent_write(&report.bytes);
        let (step, _) = self
            .inner
            .exchange(ExchangeKind::Send, &report.bytes)
            .map_err(hid_error)?;
        let after = match step {
            MockExchange::TimedSend { after_ms, .. } => after_ms,
            MockExchange::Send { .. } => 0,
            _ => unreachable!(),
        };
        if report.after_ms != after {
            return self.inner.unexpected().map_err(hid_error);
        }
        self.inner
            .pace(Duration::from_millis(after.into()))
            .map_err(hid_error)?;
        self.inner.record_output(submitted, true);
        if fault == Some(FaultKind::CleanTimeout) {
            self.mark_timeout();
            return Err(CapabilityError::TimedOut);
        }
        Ok(())
    }
}

/// Run systematic fault injection over every exchange in `cases`.
pub fn run_cases(
    package: &Package,
    direct: bool,
    cases: Vec<FaultCase>,
) -> Result<FaultReport, CapabilityError> {
    let manifest = package.manifest();
    manifest.validate()?;
    let input_bytes = usize::from(manifest.hid.input_bytes);
    let mut report = FaultReport {
        plugin_id: manifest.plugin_id.clone(),
        trials: 0,
        write_resends: 0,
        panics: 0,
        unauthorized_sends: 0,
        accepted_faults: 0,
        findings: Vec::new(),
    };

    for case in &cases {
        let baseline_sends = baseline_send_counts(&case.exchanges);
        let firmware = case.key == SettingKey::Standard(CapabilityId::DeviceFirmwareVersion);

        // (e) Read-only unauthorized send probe on read path.
        run_trial(
            &mut report,
            package,
            direct,
            case,
            TrialSpec {
                phase: "read_only",
                exchange_index: None,
                fault: FaultKind::ReadOnlyUnauthorizedSend,
                steps: &case.exchanges,
                inspect: false,
                allow_ok: true,
                input_bytes,
                baseline_sends: &baseline_sends,
            },
        );
        if direct {
            probe_direct_read_only_send(&mut report, package, &case.key);
        }

        for (index, step) in case.exchanges.iter().enumerate() {
            let allow_ok = matches!(step, MockExchange::CleanInputTimeout { .. });
            run_trial(
                &mut report,
                package,
                direct,
                case,
                TrialSpec {
                    phase: "exchange",
                    exchange_index: Some(index),
                    fault: FaultKind::CleanTimeout,
                    steps: &case.exchanges,
                    inspect: false,
                    allow_ok,
                    input_bytes,
                    baseline_sends: &baseline_sends,
                },
            );
            if matches!(step, MockExchange::Query { replies, .. } if !replies.is_empty()) {
                for fault in [FaultKind::TruncatedShortPacket, FaultKind::WrongReportId] {
                    run_trial(
                        &mut report,
                        package,
                        direct,
                        case,
                        TrialSpec {
                            phase: "exchange",
                            exchange_index: Some(index),
                            fault,
                            steps: &case.exchanges,
                            inspect: false,
                            allow_ok: false,
                            input_bytes,
                            baseline_sends: &baseline_sends,
                        },
                    );
                }
                if input_bytes > 1 {
                    run_trial(
                        &mut report,
                        package,
                        direct,
                        case,
                        TrialSpec {
                            phase: "exchange",
                            exchange_index: Some(index),
                            fault: FaultKind::MismatchedReply,
                            steps: &case.exchanges,
                            inspect: false,
                            allow_ok: false,
                            input_bytes,
                            baseline_sends: &baseline_sends,
                        },
                    );
                }
            }
        }

        if firmware {
            let inspect_steps = case.inspect_exchanges.as_deref().unwrap_or(&case.exchanges);
            let inspect_sends = baseline_send_counts(inspect_steps);
            run_trial(
                &mut report,
                package,
                direct,
                case,
                TrialSpec {
                    phase: "inspect",
                    exchange_index: None,
                    fault: FaultKind::ReadOnlyUnauthorizedSend,
                    steps: inspect_steps,
                    inspect: true,
                    allow_ok: true,
                    input_bytes,
                    baseline_sends: &inspect_sends,
                },
            );
            for (index, step) in inspect_steps.iter().enumerate() {
                let allow_ok = matches!(step, MockExchange::CleanInputTimeout { .. });
                run_trial(
                    &mut report,
                    package,
                    direct,
                    case,
                    TrialSpec {
                        phase: "inspect",
                        exchange_index: Some(index),
                        fault: FaultKind::CleanTimeout,
                        steps: inspect_steps,
                        inspect: true,
                        allow_ok,
                        input_bytes,
                        baseline_sends: &inspect_sends,
                    },
                );
                if matches!(step, MockExchange::Query { replies, .. } if !replies.is_empty()) {
                    for fault in [FaultKind::TruncatedShortPacket, FaultKind::WrongReportId] {
                        run_trial(
                            &mut report,
                            package,
                            direct,
                            case,
                            TrialSpec {
                                phase: "inspect",
                                exchange_index: Some(index),
                                fault,
                                steps: inspect_steps,
                                inspect: true,
                                allow_ok: false,
                                input_bytes,
                                baseline_sends: &inspect_sends,
                            },
                        );
                    }
                    if input_bytes > 1 {
                        run_trial(
                            &mut report,
                            package,
                            direct,
                            case,
                            TrialSpec {
                                phase: "inspect",
                                exchange_index: Some(index),
                                fault: FaultKind::MismatchedReply,
                                steps: inspect_steps,
                                inspect: true,
                                allow_ok: false,
                                input_bytes,
                                baseline_sends: &inspect_sends,
                            },
                        );
                    }
                }
            }
        }
    }

    Ok(report)
}

struct TrialSpec<'a> {
    phase: &'static str,
    exchange_index: Option<usize>,
    fault: FaultKind,
    steps: &'a [MockExchange],
    inspect: bool,
    allow_ok: bool,
    input_bytes: usize,
    baseline_sends: &'a BTreeMap<Vec<u8>, usize>,
}

fn probe_direct_read_only_send(report: &mut FaultReport, package: &Package, key: &SettingKey) {
    report.trials += 1;
    let spec = package.manifest().hid;
    let mock = MockHidTransport::new([1; 8], Vec::new());
    let mut transport =
        ScopedDirectHidTransport::offline(mock, spec, Instant::now() + DEVICE_BUDGET);
    let outcome = transport
        .begin_hid_phase(key, HidPhase::Read)
        .and_then(|()| {
            transport.send_planned(&PlannedReport {
                bytes: vec![spec.output_report_id],
                after_ms: 0,
            })
        });
    let clean =
        outcome == Err(CapabilityError::PermissionDenied) && transport.into_inner().is_complete();
    if !clean {
        record_finding(
            report,
            FaultFinding {
                target: key.clone(),
                phase: "read_only_guard",
                exchange_index: None,
                fault: FaultKind::ReadOnlyUnauthorizedSend,
                violation: FaultViolation::UnauthorizedReadOnlySend {
                    phase: phase_label(Some(HidPhase::Read)),
                    frame_hex: hex_encode(&[spec.output_report_id]),
                },
            },
        );
    }
}

fn run_trial(
    report: &mut FaultReport,
    package: &Package,
    direct: bool,
    case: &FaultCase,
    spec: TrialSpec<'_>,
) {
    report.trials += 1;
    let attempts: AttemptLog = Rc::new(RefCell::new(Vec::new()));
    let diagnostics =
        DiagnosticCollector::new(LogLevel::Error, false).with_attempt_log(Rc::clone(&attempts));
    let active_fault = spec.exchange_index.map(|exchange_index| ActiveFault {
        exchange_index,
        kind: spec.fault,
        input_bytes: spec.input_bytes,
    });
    let read_only_only = spec.fault == FaultKind::ReadOnlyUnauthorizedSend;
    let deadline = Instant::now() + DEVICE_BUDGET;
    let mock = MockHidTransport::new([1; 8], spec.steps.to_vec());
    let (transport, state) = FaultTransport::new(mock, active_fault, Rc::clone(&attempts));
    let state_check = Rc::clone(&state);

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if direct {
            let scoped =
                ScopedDirectHidTransport::initialize(transport, package.manifest().hid, deadline);
            let mut control =
                LuauControl::initialize(package, scoped, deadline, Some(diagnostics))?;
            execute_trial(&mut control, case, spec.inspect, read_only_only, true)?;
            if !read_only_only && !control.into_transport().into_inner().inner.is_complete() {
                return Err(CapabilityError::InvalidResponse);
            }
            Ok(())
        } else {
            let mut control =
                LuauControl::initialize(package, transport, deadline, Some(diagnostics))?;
            execute_trial(&mut control, case, spec.inspect, read_only_only, false)?;
            if !read_only_only && !control.into_transport().inner.is_complete() {
                return Err(CapabilityError::InvalidResponse);
            }
            Ok(())
        }
    }));

    let result = match outcome {
        Ok(result) => result,
        Err(payload) => {
            record_finding(
                report,
                FaultFinding {
                    target: case.key.clone(),
                    phase: spec.phase,
                    exchange_index: spec.exchange_index,
                    fault: spec.fault,
                    violation: FaultViolation::Panic {
                        message: panic_message(payload),
                    },
                },
            );
            return;
        }
    };

    let fault_state = state_check.borrow();
    let recorded = attempts.borrow();
    analyze_attempts(
        report,
        case,
        &spec,
        &recorded,
        fault_state.attempts_len_at_timeout,
        &fault_state.sent_write_frames,
    );

    if result.is_ok() && fault_state.fault_triggered && !spec.allow_ok {
        record_finding(
            report,
            FaultFinding {
                target: case.key.clone(),
                phase: spec.phase,
                exchange_index: spec.exchange_index,
                fault: spec.fault,
                violation: FaultViolation::AcceptedFaultyReply,
            },
        );
    }
}

fn execute_trial<T: HidTransport>(
    control: &mut LuauControl<T>,
    case: &FaultCase,
    inspect: bool,
    read_only_only: bool,
    direct: bool,
) -> Result<(), CapabilityError> {
    if inspect {
        let inspection = control.inspect()?;
        return if inspection.total == 1 {
            Ok(())
        } else {
            Err(CapabilityError::ReadbackMismatch)
        };
    }
    let before = control.read_key_value(&case.key)?;
    if before != case.before {
        return Err(CapabilityError::ReadbackMismatch);
    }
    if read_only_only {
        return Ok(());
    }
    if let Some(desired) = &case.write {
        let before_val = setting_value(&case.key, &before)?;
        let desired_val = setting_value(&case.key, desired)?;
        if direct {
            control.prepare_direct_setting_write(&before_val, &desired_val)?;
        } else if let (SettingValue::Standard(before_s), SettingValue::Standard(desired_s)) =
            (&before_val, &desired_val)
        {
            control.check_write_encoding(before_s)?;
            control.check_write_encoding(desired_s)?;
            control.prepare_write(before_s)?;
            control.prepare_write(desired_s)?;
        } else {
            return Err(CapabilityError::ConstraintViolation);
        }
        control.write_setting_with_preflight(&desired_val, &|| Ok(()))?;
        let observed = control.read_setting_after_write(&case.key)?;
        if observed != desired_val {
            return Err(CapabilityError::ReadbackMismatch);
        }
    }
    Ok(())
}

fn analyze_attempts(
    report: &mut FaultReport,
    case: &FaultCase,
    spec: &TrialSpec<'_>,
    attempts: &[AttemptEvent],
    timeout_at: Option<usize>,
    sent_write_frames: &BTreeSet<Vec<u8>>,
) {
    let mut send_counts = BTreeMap::<Vec<u8>, usize>::new();
    for (idx, event) in attempts.iter().enumerate() {
        let is_read_only_phase = !matches!(event.phase, Some(HidPhase::Write));
        let normalized = zero_padded(&event.bytes).to_vec();
        let after_timeout = timeout_at.is_some_and(|at| idx >= at);

        match event.operation {
            ExchangeKind::Send => {
                if is_read_only_phase {
                    record_finding(
                        report,
                        FaultFinding {
                            target: case.key.clone(),
                            phase: spec.phase,
                            exchange_index: spec.exchange_index,
                            fault: spec.fault,
                            violation: FaultViolation::UnauthorizedReadOnlySend {
                                phase: phase_label(event.phase),
                                frame_hex: hex_encode(&event.bytes),
                            },
                        },
                    );
                }
                let count = send_counts.entry(normalized.clone()).or_insert(0);
                *count += 1;
                let baseline = spec.baseline_sends.get(&normalized).copied().unwrap_or(0);
                if *count > baseline || after_timeout {
                    record_finding(
                        report,
                        FaultFinding {
                            target: case.key.clone(),
                            phase: spec.phase,
                            exchange_index: spec.exchange_index,
                            fault: spec.fault,
                            violation: FaultViolation::NonIdempotentWriteResend {
                                frame_hex: hex_encode(&event.bytes),
                                after_timeout,
                            },
                        },
                    );
                }
            }
            ExchangeKind::Query => {
                if after_timeout && sent_write_frames.contains(&normalized) {
                    record_finding(
                        report,
                        FaultFinding {
                            target: case.key.clone(),
                            phase: spec.phase,
                            exchange_index: spec.exchange_index,
                            fault: spec.fault,
                            violation: FaultViolation::NonIdempotentWriteResend {
                                frame_hex: hex_encode(&event.bytes),
                                after_timeout: true,
                            },
                        },
                    );
                }
            }
        }
    }
}

fn record_finding(report: &mut FaultReport, finding: FaultFinding) {
    match finding.violation {
        FaultViolation::Panic { .. } => report.panics += 1,
        FaultViolation::NonIdempotentWriteResend { .. } => report.write_resends += 1,
        FaultViolation::UnauthorizedReadOnlySend { .. } => report.unauthorized_sends += 1,
        FaultViolation::AcceptedFaultyReply => report.accepted_faults += 1,
    }
    report.findings.push(finding);
}

fn baseline_send_counts(steps: &[MockExchange]) -> BTreeMap<Vec<u8>, usize> {
    let mut counts = BTreeMap::new();
    for step in steps {
        match step {
            MockExchange::Send { request } | MockExchange::TimedSend { request, .. } => {
                *counts.entry(zero_padded(request).to_vec()).or_insert(0) += 1;
            }
            MockExchange::Query { .. }
            | MockExchange::CleanInputTimeout { .. }
            | MockExchange::FailedQuery { .. } => {}
        }
    }
    counts
}

fn setting_value(key: &SettingKey, value: &Value) -> Result<SettingValue, CapabilityError> {
    match key {
        SettingKey::Standard(id) => Ok(SettingValue::Standard(Setting::from_value(*id, value)?)),
        SettingKey::Custom(key) => Ok(SettingValue::Custom {
            key: key.clone(),
            value: CustomValue::try_from(value)?,
        }),
    }
}

fn phase_label(phase: Option<HidPhase>) -> &'static str {
    match phase {
        Some(HidPhase::Inspect) => "inspect",
        Some(HidPhase::Read) => "read",
        Some(HidPhase::BatchRead) => "batch_read",
        Some(HidPhase::Compatibility) => "compatibility",
        Some(HidPhase::Write) => "write",
        Some(HidPhase::Readback) => "readback",
        None => "module",
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_plugin_package::loader::{self, PackageFormat};

    fn parse_single(source: &str) -> Package {
        loader::parse(PackageFormat::SingleFile, source.as_bytes()).unwrap()
    }

    #[test]
    fn flags_unauthorized_send_attempted_during_read_phase() {
        let pkg = parse_single(
            r#"--[[rigpanel
schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "test.ro-send"
device = "RO Send Test"
short_name = "ROSend"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
  { id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" },
]
[match]
vid = 0x1234
pid = 0x5678
connection = "usb"
[hid]
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 4
output_bytes = 4
input_report_id = 1
output_report_id = 1
]]
return {
  read = function(hid, _key)
    hid.send(buffer.fromstring(string.char(1, 2, 3, 4)))
    return "1.0", nil
  end,
  encode = function(_key, _value, _ctx)
    return rigpanel.err("unsupported_capability")
  end,
}
"#,
        );
        let report = run_cases(
            &pkg,
            true,
            vec![FaultCase {
                key: SettingKey::Standard(CapabilityId::DeviceFirmwareVersion),
                before: Value::FirmwareVersion("1.0".into()),
                write: None,
                reject: Vec::new(),
                exchanges: Vec::new(),
                inspect_exchanges: None,
            }],
        )
        .unwrap();
        assert!(!report.passed());
        assert!(report.unauthorized_sends >= 1);
    }

    #[test]
    fn flags_write_resend_after_clean_timeout_during_write() {
        let pkg = parse_single(
            r#"--[[rigpanel
schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "test.resend"
device = "Resend Test"
short_name = "Resend"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
  { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = ["read", "adjust"], readback = "exact" },
]
[match]
vid = 0x1234
pid = 0x5679
connection = "usb"
[hid]
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 4
output_bytes = 4
input_report_id = 1
output_report_id = 1
]]
local function match_cmd(cmd)
  return function(buf)
    return buffer.len(buf) == 4 and buffer.readu8(buf, 0) == 1 and buffer.readu8(buf, 1) == cmd
  end
end
return {
  read = function(hid, _key)
    local r = hid.query(buffer.fromstring(string.char(1, 0x80)), match_cmd(0x80))
    return buffer.readu8(r, 2), nil
  end,
  encode = function(_key, value, _ctx)
    return { buffer.fromstring(string.char(1, 0x01, value)) }
  end,
  write = function(hid, _key, _value, frames)
    hid.send(frames[1])
    local ack = hid.try_query(buffer.fromstring(string.char(1, 0x90)), match_cmd(0x90))
    if ack == nil then
      hid.send(frames[1])
    end
  end,
}
"#,
        );
        let report = run_cases(
            &pkg,
            true,
            vec![FaultCase {
                key: SettingKey::Standard(CapabilityId::AudioDeviceVolume),
                before: Value::Integer(10),
                write: Some(Value::Integer(20)),
                reject: vec![Value::Integer(101)],
                exchanges: vec![
                    MockExchange::Query {
                        request: vec![1, 0x80],
                        replies: vec![vec![1, 0x80, 10, 0]],
                    },
                    MockExchange::TimedSend {
                        request: vec![1, 0x01, 20],
                        after_ms: 0,
                    },
                    MockExchange::Query {
                        request: vec![1, 0x90],
                        replies: vec![vec![1, 0x90, 0, 0]],
                    },
                    MockExchange::Query {
                        request: vec![1, 0x80],
                        replies: vec![vec![1, 0x80, 20, 0]],
                    },
                ],
                inspect_exchanges: None,
            }],
        )
        .unwrap();
        assert!(!report.passed());
        assert!(report.write_resends >= 1);
    }
}
