//! Zero-polling live automation coordinator owning `ForegroundLinkageEngine`,
//! `IrRuntime`, `WindowsHostInputSink`, and `PlatformControlExecutor` (or
//! injectable test doubles).
//!
//! Wakes exclusively on OS/channel events (`FocusChanged`, `ProcessExited`,
//! attributed `RawInputEvent`, `PeripheralPushEvent` `VendorInput` edges, and
//! UI commands) or the exact earliest monotonic deadline (`recv_timeout`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::event_bus::{PeripheralPushEvent, PushCallbackGuard};
use crate::foreground::{
    ForegroundLinkageEngine, LinkageItemDiagnostic, LinkageRule, WindowsForegroundSource,
};
use crate::macros::{
    BindingPermissions, BindingResolver, DeviceControlDispatch, DevicePatchExecutor,
    ExecutionRoute, ForegroundEvent, ForegroundSource, HostInputSink, IrRuntime,
    MacroReleaseReason, OnboardFailureAction, OnboardFlashResult, OnlineDeviceSurface,
    PlannerPolicy, RawDeviceKey, RawInputEvent, RawInputSource, ResolvedRule, ResolverContext,
    RuleBindingState, WindowsHostInputSink, WindowsRawInputSource, flash_onboard_rule,
};
use crate::profiles::{GlobalProfile, PlatformControlExecutor};
use crate::{Dashboard, PlatformContext};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, LogicalDeviceId, MACRO_IR_VERSION, MacroProgram,
    PeripheralPushPayload, PhysicalDeviceKey, UsbId,
};

/// Immutable status snapshot published by [`AutomationHost`] after every state
/// transition so the desktop thread renders state without blocking or polling.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AutomationSnapshot {
    pub running: bool,
    pub global_paused: bool,
    pub foreground_paused: bool,
    pub linkage_enabled: bool,
    pub pinned_profile_id: Option<String>,
    pub active_macro_set: Option<String>,
    pub winning_profiles: BTreeMap<LogicalDeviceId, String>,
    pub resolved_rules: Vec<ResolvedRule>,
    pub held_host_inputs: Vec<CanonicalInputId>,
    pub last_release_reason: Option<MacroReleaseReason>,
    pub linkage_diagnostics: Vec<LinkageItemDiagnostic>,
    pub device_dispatches: Vec<DeviceControlDispatch>,
    pub host_errors: Vec<String>,
    pub onboard_results: Vec<OnboardFlashResult>,
    pub source_errors: Vec<String>,
}

/// Convert an `RGP3` `on_report` [`PeripheralPushEvent`] containing a
/// [`PeripheralPushPayload::VendorInput`] into an attributed [`RawInputEvent`].
pub fn peripheral_push_to_raw_input(
    event: &PeripheralPushEvent,
    timestamp: Instant,
) -> Option<RawInputEvent> {
    let PeripheralPushPayload::VendorInput { input, pressed } = &event.payload else {
        return None;
    };
    let path_hash = fnv1a_push_identity(&event.plugin_id, event.attachment, event.subdevice_slot);
    let device = RawDeviceKey {
        usb: Some(event.usb),
        device_handle: event.attachment[0] ^ u64::from(event.subdevice_slot).rotate_left(32),
        path_hash: path_hash.max(1),
    };
    Some(RawInputEvent {
        device,
        input: input.clone(),
        pressed: *pressed,
        timestamp,
    })
}

fn fnv1a_push_identity(plugin_id: &str, attachment: [u64; 8], subdevice_slot: u16) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in plugin_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for word in attachment {
        for byte in word.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    for byte in subdevice_slot.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

enum HostEvent {
    Foreground(ForegroundEvent),
    RawInput(RawInputEvent),
    PeripheralPush(PeripheralPushEvent),
    UpdateDashboard(Dashboard),
    UpdateSurfaces(Vec<OnlineDeviceSurface>),
    UpdateProfiles(Vec<GlobalProfile>),
    UpdateLinkageRules(Vec<LinkageRule>),
    UpdateMacroPrograms(Vec<MacroProgram>),
    UpdateMacroSets(Vec<(String, MacroProgram)>),
    SetPinnedProfile(Option<String>),
    SetGlobalPause(bool),
    SetLinkageEnabled(bool),
    DeviceDisconnected(RawDeviceKey),
    FlashOnboardRule {
        rule_id: String,
        slot: u16,
        reply: Sender<Result<OnboardFlashResult, OnboardFailureAction>>,
    },
    TriggerReleaseAll(MacroReleaseReason),
    Shutdown(MacroReleaseReason, Sender<()>),
}

enum ExecutorBackend {
    Platform(Box<PlatformControlExecutor>),
    Custom(Box<dyn DevicePatchExecutor + Send>),
}

impl ExecutorBackend {
    fn as_dyn_mut(&mut self) -> &mut dyn DevicePatchExecutor {
        match self {
            Self::Platform(exec) => exec.as_mut(),
            Self::Custom(exec) => exec.as_mut(),
        }
    }

    fn set_dashboard(&mut self, dashboard: Dashboard) {
        if let Self::Platform(exec) = self {
            exec.set_dashboard(dashboard);
        }
    }
}

struct WorkerState {
    ctx: Option<PlatformContext>,
    linkage: ForegroundLinkageEngine,
    runtime: IrRuntime,
    host_sink: Box<dyn HostInputSink + Send>,
    executor: ExecutorBackend,
    dashboard: Dashboard,
    explicit_surfaces: Option<Vec<OnlineDeviceSurface>>,
    previous_online: BTreeMap<LogicalDeviceId, UsbId>,
    known_profile_ids: BTreeSet<String>,
    always_active_programs: Vec<MacroProgram>,
    macro_sets: BTreeMap<String, MacroProgram>,
    planner_policy: PlannerPolicy,
    resolved_rules: Vec<ResolvedRule>,
    global_paused: bool,
    last_release_reason: Option<MacroReleaseReason>,
    linkage_diagnostics: Vec<LinkageItemDiagnostic>,
    device_dispatches: Vec<DeviceControlDispatch>,
    host_errors: Vec<String>,
    onboard_results: Vec<OnboardFlashResult>,
    source_errors: Vec<String>,
    running: bool,
    on_snapshot: Arc<dyn Fn(AutomationSnapshot) + Send + Sync>,
}

impl WorkerState {
    fn current_surfaces(&self) -> Vec<OnlineDeviceSurface> {
        if let Some(surfaces) = &self.explicit_surfaces {
            return surfaces.clone();
        }
        build_surfaces_from_dashboard(&self.dashboard, self.ctx.as_ref())
    }

    fn combined_program(&self) -> Option<MacroProgram> {
        let mut combined_rules = Vec::new();
        let mut seen_ids = BTreeSet::new();
        for program in &self.always_active_programs {
            for rule in &program.rules {
                if seen_ids.insert(rule.id.clone()) {
                    combined_rules.push(rule.clone());
                }
            }
        }
        if let Some(active_set_id) = self.linkage.active_macro_set()
            && let Some(program) = self.macro_sets.get(active_set_id)
        {
            for rule in &program.rules {
                if seen_ids.insert(rule.id.clone()) {
                    combined_rules.push(rule.clone());
                }
            }
        }
        (!combined_rules.is_empty()).then_some(MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "Active Automation".into(),
            description: None,
            rules: combined_rules,
        })
    }

    fn reload_macros(&mut self) {
        let surfaces = self.current_surfaces();
        let foreground_paused = self.linkage.host_macros_paused();
        let program = self.combined_program();
        if let Some(program) = program {
            let resolver_ctx = ResolverContext {
                devices: surfaces.clone(),
                has_standard_keyboard: true,
                has_standard_mouse: true,
                planner_policy: self.planner_policy,
                global_paused: self.global_paused,
                foreground_paused,
            };
            let resolved = BindingResolver::resolve(&program, &resolver_ctx);
            let ev =
                self.runtime
                    .load_resolved(program, &resolved, surfaces, self.host_sink.as_mut());
            self.record_runtime_events(ev);
            self.resolved_rules = resolved;
        } else {
            let ev = self.runtime.load_resolved(
                MacroProgram {
                    ir_version: MACRO_IR_VERSION,
                    name: "Empty".into(),
                    description: None,
                    rules: Vec::new(),
                },
                &[],
                surfaces,
                self.host_sink.as_mut(),
            );
            self.record_runtime_events(ev);
            self.resolved_rules.clear();
        }
    }

    fn sync_foreground_policy(&mut self, previous_paused: bool, previous_set: Option<&str>) {
        let now_paused = self.linkage.host_macros_paused();
        let now_set = self.linkage.active_macro_set().map(str::to_owned);
        if now_paused && !previous_paused {
            let ev = self
                .runtime
                .set_foreground_paused(true, self.host_sink.as_mut());
            self.last_release_reason = Some(MacroReleaseReason::ForegroundPause);
            self.record_runtime_events(ev);
        } else if !now_paused && previous_paused {
            let ev = self
                .runtime
                .set_foreground_paused(false, self.host_sink.as_mut());
            self.record_runtime_events(ev);
        }
        if now_paused != previous_paused || now_set.as_deref() != previous_set {
            self.reload_macros();
        }
    }

    fn record_runtime_events(&mut self, ev: crate::macros::RuntimeEvents) {
        if !ev.device_dispatches.is_empty() {
            self.device_dispatches = ev.device_dispatches;
        }
        if !ev.host_errors.is_empty() {
            self.host_errors = ev.host_errors.into_iter().map(|e| e.to_string()).collect();
        }
        for profile_id in ev.switch_profiles {
            let prev_paused = self.linkage.host_macros_paused();
            let prev_set = self.linkage.active_macro_set().map(str::to_owned);
            let update = self
                .linkage
                .pin_profile(profile_id, self.executor.as_dyn_mut());
            self.linkage_diagnostics = update.diagnostics;
            self.sync_foreground_policy(prev_paused, prev_set.as_deref());
        }
    }

    fn snapshot(&self) -> AutomationSnapshot {
        AutomationSnapshot {
            running: self.running,
            global_paused: self.global_paused,
            foreground_paused: self.linkage.host_macros_paused(),
            linkage_enabled: self.linkage.is_enabled(),
            pinned_profile_id: self.linkage.pinned_profile_id().map(str::to_owned),
            active_macro_set: self.linkage.active_macro_set().map(str::to_owned),
            winning_profiles: self.linkage.winning_profiles().clone(),
            resolved_rules: self.resolved_rules.clone(),
            held_host_inputs: self.runtime.held_host_inputs(),
            last_release_reason: self.last_release_reason,
            linkage_diagnostics: self.linkage_diagnostics.clone(),
            device_dispatches: self.device_dispatches.clone(),
            host_errors: self.host_errors.clone(),
            onboard_results: self.onboard_results.clone(),
            source_errors: self.source_errors.clone(),
        }
    }

    fn publish(&self) {
        (self.on_snapshot)(self.snapshot());
    }

    fn next_deadline(&self) -> Option<Instant> {
        match (self.linkage.next_deadline(), self.runtime.next_deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn advance_due(&mut self, now: Instant) {
        let mut changed = false;
        let prev_paused = self.linkage.host_macros_paused();
        let prev_set = self.linkage.active_macro_set().map(str::to_owned);
        if let Some(update) = self.linkage.advance_to(now, self.executor.as_dyn_mut()) {
            self.linkage_diagnostics = update.diagnostics;
            self.sync_foreground_policy(prev_paused, prev_set.as_deref());
            changed = true;
        }
        if self
            .runtime
            .next_deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            let ev =
                self.runtime
                    .advance_to(now, self.host_sink.as_mut(), self.executor.as_dyn_mut());
            self.record_runtime_events(ev);
            changed = true;
        }
        if changed {
            self.publish();
        }
    }

    fn handle_event(&mut self, event: HostEvent) -> Option<(MacroReleaseReason, Sender<()>)> {
        match event {
            HostEvent::Foreground(fg) => {
                let prev_paused = self.linkage.host_macros_paused();
                let prev_set = self.linkage.active_macro_set().map(str::to_owned);
                if let Some(update) =
                    self.linkage
                        .on_event(fg, Instant::now(), self.executor.as_dyn_mut())
                {
                    self.linkage_diagnostics = update.diagnostics;
                    self.sync_foreground_policy(prev_paused, prev_set.as_deref());
                    self.publish();
                }
            }
            HostEvent::RawInput(raw) => {
                let ev = self.runtime.handle_input(
                    raw,
                    self.host_sink.as_mut(),
                    self.executor.as_dyn_mut(),
                );
                self.record_runtime_events(ev);
                self.publish();
            }
            HostEvent::PeripheralPush(push) => {
                if let Some(raw) = peripheral_push_to_raw_input(&push, Instant::now()) {
                    let ev = self.runtime.handle_input(
                        raw,
                        self.host_sink.as_mut(),
                        self.executor.as_dyn_mut(),
                    );
                    self.record_runtime_events(ev);
                    self.publish();
                }
            }
            HostEvent::UpdateDashboard(dashboard) => {
                let current_online = online_devices_map(&dashboard);
                let disconnected: Vec<LogicalDeviceId> = self
                    .previous_online
                    .keys()
                    .filter(|id| !current_online.contains_key(*id))
                    .cloned()
                    .collect();
                for logical_id in disconnected {
                    self.linkage.on_device_disconnected(&logical_id);
                }
                self.previous_online = current_online;
                self.dashboard = dashboard.clone();
                self.executor.set_dashboard(dashboard);
                self.reload_macros();
                self.publish();
            }
            HostEvent::UpdateSurfaces(surfaces) => {
                self.explicit_surfaces = Some(surfaces);
                self.reload_macros();
                self.publish();
            }
            HostEvent::UpdateProfiles(profiles) => {
                let next_ids: BTreeSet<String> = profiles.iter().map(|p| p.id.clone()).collect();
                let removed: Vec<String> = self
                    .known_profile_ids
                    .difference(&next_ids)
                    .cloned()
                    .collect();
                for profile in profiles {
                    self.linkage.register_profile(profile);
                }
                let prev_paused = self.linkage.host_macros_paused();
                let prev_set = self.linkage.active_macro_set().map(str::to_owned);
                for id in removed {
                    let update = self.linkage.remove_profile(&id, self.executor.as_dyn_mut());
                    self.linkage_diagnostics = update.diagnostics;
                }
                self.known_profile_ids = next_ids;
                self.sync_foreground_policy(prev_paused, prev_set.as_deref());
                self.publish();
            }
            HostEvent::UpdateLinkageRules(rules) => {
                let prev_paused = self.linkage.host_macros_paused();
                let prev_set = self.linkage.active_macro_set().map(str::to_owned);
                let update = self.linkage.set_rules(rules, self.executor.as_dyn_mut());
                self.linkage_diagnostics = update.diagnostics;
                self.sync_foreground_policy(prev_paused, prev_set.as_deref());
                self.publish();
            }
            HostEvent::UpdateMacroPrograms(programs) => {
                self.always_active_programs = programs;
                self.reload_macros();
                self.publish();
            }
            HostEvent::UpdateMacroSets(sets) => {
                self.macro_sets = sets.into_iter().collect();
                self.reload_macros();
                self.publish();
            }
            HostEvent::SetPinnedProfile(profile_id) => {
                let prev_paused = self.linkage.host_macros_paused();
                let prev_set = self.linkage.active_macro_set().map(str::to_owned);
                let update = match profile_id {
                    Some(id) => self.linkage.pin_profile(id, self.executor.as_dyn_mut()),
                    None => self.linkage.unpin_profile(self.executor.as_dyn_mut()),
                };
                self.linkage_diagnostics = update.diagnostics;
                self.sync_foreground_policy(prev_paused, prev_set.as_deref());
                self.publish();
            }
            HostEvent::SetGlobalPause(paused) => {
                self.global_paused = paused;
                let ev = self.runtime.set_paused(paused, self.host_sink.as_mut());
                if paused {
                    self.last_release_reason = Some(MacroReleaseReason::GlobalPause);
                }
                self.record_runtime_events(ev);
                self.reload_macros();
                self.publish();
            }
            HostEvent::SetLinkageEnabled(enabled) => {
                let prev_paused = self.linkage.host_macros_paused();
                let prev_set = self.linkage.active_macro_set().map(str::to_owned);
                let update = self
                    .linkage
                    .set_enabled(enabled, self.executor.as_dyn_mut());
                self.linkage_diagnostics = update.diagnostics;
                self.sync_foreground_policy(prev_paused, prev_set.as_deref());
                self.publish();
            }
            HostEvent::DeviceDisconnected(device) => {
                let ev = self
                    .runtime
                    .on_device_disconnected(device, self.host_sink.as_mut());
                self.last_release_reason = Some(MacroReleaseReason::DeviceDisconnect);
                self.record_runtime_events(ev);
                self.publish();
            }
            HostEvent::FlashOnboardRule {
                rule_id,
                slot,
                reply,
            } => {
                let route = self
                    .resolved_rules
                    .iter()
                    .find(|rule| rule.rule_id == rule_id)
                    .and_then(|rule| match &rule.state {
                        RuleBindingState::Active { route }
                            if matches!(route, ExecutionRoute::OnboardFirmware { .. }) =>
                        {
                            Some(route.clone())
                        }
                        _ => None,
                    });
                let result = match route {
                    Some(route) => {
                        flash_onboard_rule(&rule_id, &route, slot, self.executor.as_dyn_mut())
                    }
                    None => Err(OnboardFailureAction {
                        error: CapabilityError::UnsupportedOperation,
                        fallback_to_host: false,
                        message: format!(
                            "rule '{rule_id}' is not an active onboard firmware rule; refusing fallback to HostOSBackend"
                        ),
                    }),
                };
                if let Ok(ref ok) = result {
                    self.onboard_results.push(ok.clone());
                }
                let _ = reply.send(result);
                self.publish();
            }
            HostEvent::TriggerReleaseAll(reason) => {
                if reason == MacroReleaseReason::PowerSuspend {
                    self.linkage.on_system_suspend();
                }
                let ev = self.runtime.release_all_inputs(self.host_sink.as_mut());
                self.last_release_reason = Some(reason);
                self.record_runtime_events(ev);
                self.publish();
            }
            HostEvent::Shutdown(reason, ack) => {
                return Some((reason, ack));
            }
        }
        None
    }

    fn finish_shutdown(&mut self, reason: MacroReleaseReason) {
        let ev = self.runtime.shutdown(self.host_sink.as_mut());
        self.record_runtime_events(ev);
        if reason == MacroReleaseReason::PowerSuspend {
            self.linkage.on_system_suspend();
        } else {
            let _ = self
                .runtime
                .restore_device_takeovers(self.executor.as_dyn_mut());
            let update = self.linkage.shutdown(self.executor.as_dyn_mut());
            self.linkage_diagnostics = update.diagnostics;
        }
        self.last_release_reason = Some(reason);
        self.running = false;
        self.publish();
    }
}

/// Zero-polling live automation host running on a dedicated coordinator thread.
pub struct AutomationHost {
    tx: Sender<HostEvent>,
    sources: Mutex<Option<LiveSources>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct LiveSources {
    foreground: Box<dyn ForegroundSource + Send>,
    raw_input: Box<dyn RawInputSource + Send>,
    _push_guard: Option<PushCallbackGuard>,
}

impl LiveSources {
    fn stop(&mut self) {
        self.foreground.stop();
        self.raw_input.stop();
        self._push_guard.take();
    }
}

impl AutomationHost {
    /// Start the live Windows automation host backed by `WindowsForegroundSource`,
    /// `WindowsRawInputSource`, `WindowsHostInputSink`, `PlatformControlExecutor`,
    /// and `ctx`'s zero-polling `RGP3` peripheral push hub.
    ///
    /// Hook registration errors are non-fatal and reported in
    /// [`AutomationSnapshot::source_errors`].
    pub fn start(
        ctx: PlatformContext,
        initial_dashboard: Dashboard,
        on_snapshot: impl Fn(AutomationSnapshot) + Send + Sync + 'static,
    ) -> Self {
        let executor = PlatformControlExecutor::new(ctx.clone(), initial_dashboard.clone());
        Self::start_inner(
            Some(ctx),
            Box::new(WindowsForegroundSource::new()),
            Box::new(WindowsRawInputSource::new()),
            Box::new(WindowsHostInputSink::new_windows()),
            ExecutorBackend::Platform(Box::new(executor)),
            initial_dashboard,
            Arc::new(on_snapshot),
        )
    }

    /// Start with injected test doubles (zero real OS hooks, zero real `SendInput`).
    pub fn start_with_backends(
        foreground_source: Box<dyn ForegroundSource + Send>,
        raw_input_source: Box<dyn RawInputSource + Send>,
        host_sink: Box<dyn HostInputSink + Send>,
        device_exec: Box<dyn DevicePatchExecutor + Send>,
        initial_dashboard: Dashboard,
        on_snapshot: impl Fn(AutomationSnapshot) + Send + Sync + 'static,
    ) -> Self {
        Self::start_inner(
            None,
            foreground_source,
            raw_input_source,
            host_sink,
            ExecutorBackend::Custom(device_exec),
            initial_dashboard,
            Arc::new(on_snapshot),
        )
    }

    /// Start with a `PlatformContext` (for `RGP3` peripheral push events) and
    /// injected OS/input/device backends for deterministic integration tests.
    pub fn start_with_context_and_backends(
        ctx: PlatformContext,
        foreground_source: Box<dyn ForegroundSource + Send>,
        raw_input_source: Box<dyn RawInputSource + Send>,
        host_sink: Box<dyn HostInputSink + Send>,
        device_exec: Box<dyn DevicePatchExecutor + Send>,
        initial_dashboard: Dashboard,
        on_snapshot: impl Fn(AutomationSnapshot) + Send + Sync + 'static,
    ) -> Self {
        Self::start_inner(
            Some(ctx),
            foreground_source,
            raw_input_source,
            host_sink,
            ExecutorBackend::Custom(device_exec),
            initial_dashboard,
            Arc::new(on_snapshot),
        )
    }

    fn start_inner(
        ctx: Option<PlatformContext>,
        mut foreground: Box<dyn ForegroundSource + Send>,
        mut raw_input: Box<dyn RawInputSource + Send>,
        host_sink: Box<dyn HostInputSink + Send>,
        executor: ExecutorBackend,
        initial_dashboard: Dashboard,
        on_snapshot: Arc<dyn Fn(AutomationSnapshot) + Send + Sync>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<HostEvent>();
        let mut source_errors = Vec::new();

        let fg_tx = tx.clone();
        if let Err(err) = foreground.start(Box::new(move |ev| {
            let _ = fg_tx.send(HostEvent::Foreground(ev));
        })) {
            source_errors.push(format!("foreground observer unavailable: {err}"));
        }

        let raw_tx = tx.clone();
        if let Err(err) = raw_input.start(Box::new(move |ev| {
            let _ = raw_tx.send(HostEvent::RawInput(ev));
        })) {
            source_errors.push(format!("raw input observer unavailable: {err}"));
        }

        let push_guard = ctx.as_ref().map(|c| {
            let push_tx = tx.clone();
            c.push_hub().subscribe_callback(move |ev| {
                let _ = push_tx.send(HostEvent::PeripheralPush(ev.clone()));
            })
        });

        let previous_online = online_devices_map(&initial_dashboard);
        let mut state = WorkerState {
            ctx,
            linkage: ForegroundLinkageEngine::new(),
            runtime: IrRuntime::new(),
            host_sink,
            executor,
            dashboard: initial_dashboard,
            explicit_surfaces: None,
            previous_online,
            known_profile_ids: BTreeSet::new(),
            always_active_programs: Vec::new(),
            macro_sets: BTreeMap::new(),
            planner_policy: PlannerPolicy::default(),
            resolved_rules: Vec::new(),
            global_paused: false,
            last_release_reason: None,
            linkage_diagnostics: Vec::new(),
            device_dispatches: Vec::new(),
            host_errors: Vec::new(),
            onboard_results: Vec::new(),
            source_errors,
            running: true,
            on_snapshot,
        };
        let on_snapshot_err = Arc::clone(&state.on_snapshot);
        let mut degraded_snapshot = state.snapshot();

        let spawned = thread::Builder::new()
            .name("rigpanel-automation-host".into())
            .spawn(move || {
                state.publish();
                loop {
                    let event = match state.next_deadline() {
                        None => match rx.recv() {
                            Ok(ev) => Some(ev),
                            Err(_) => {
                                state.finish_shutdown(MacroReleaseReason::Shutdown);
                                return;
                            }
                        },
                        Some(deadline) => {
                            let wait = deadline.saturating_duration_since(Instant::now());
                            if wait.is_zero() {
                                None
                            } else {
                                match rx.recv_timeout(wait) {
                                    Ok(ev) => Some(ev),
                                    Err(RecvTimeoutError::Timeout) => None,
                                    Err(RecvTimeoutError::Disconnected) => {
                                        state.finish_shutdown(MacroReleaseReason::Shutdown);
                                        return;
                                    }
                                }
                            }
                        }
                    };
                    match event {
                        Some(ev) => {
                            if let Some((reason, ack)) = state.handle_event(ev) {
                                state.finish_shutdown(reason);
                                let _ = ack.send(());
                                return;
                            }
                            state.advance_due(Instant::now());
                        }
                        None => {
                            state.advance_due(Instant::now());
                        }
                    }
                }
            });

        match spawned {
            Ok(thread) => Self {
                tx,
                sources: Mutex::new(Some(LiveSources {
                    foreground,
                    raw_input,
                    _push_guard: push_guard,
                })),
                thread: Mutex::new(Some(thread)),
            },
            Err(err) => {
                foreground.stop();
                raw_input.stop();
                drop(push_guard);
                degraded_snapshot.running = false;
                degraded_snapshot
                    .source_errors
                    .push(format!("automation host thread unavailable: {err}"));
                (on_snapshot_err)(degraded_snapshot);
                Self {
                    tx,
                    sources: Mutex::new(None),
                    thread: Mutex::new(None),
                }
            }
        }
    }

    pub fn update_dashboard(&self, dashboard: Dashboard) {
        let _ = self.tx.send(HostEvent::UpdateDashboard(dashboard));
    }

    pub fn update_online_surfaces(&self, surfaces: Vec<OnlineDeviceSurface>) {
        let _ = self.tx.send(HostEvent::UpdateSurfaces(surfaces));
    }

    pub fn update_profiles(&self, profiles: Vec<GlobalProfile>) {
        let _ = self.tx.send(HostEvent::UpdateProfiles(profiles));
    }

    pub fn update_linkage_rules(&self, rules: Vec<LinkageRule>) {
        let _ = self.tx.send(HostEvent::UpdateLinkageRules(rules));
    }

    pub fn update_macro_programs(&self, programs: Vec<MacroProgram>) {
        let _ = self.tx.send(HostEvent::UpdateMacroPrograms(programs));
    }

    pub fn update_macro_sets(&self, sets: Vec<(String, MacroProgram)>) {
        let _ = self.tx.send(HostEvent::UpdateMacroSets(sets));
    }

    pub fn set_pinned_profile(&self, profile_id: Option<String>) {
        let _ = self.tx.send(HostEvent::SetPinnedProfile(profile_id));
    }

    pub fn set_global_pause(&self, paused: bool) {
        let _ = self.tx.send(HostEvent::SetGlobalPause(paused));
    }

    pub fn set_linkage_enabled(&self, enabled: bool) {
        let _ = self.tx.send(HostEvent::SetLinkageEnabled(enabled));
    }

    pub fn notify_device_disconnected(&self, device: RawDeviceKey) {
        let _ = self.tx.send(HostEvent::DeviceDisconnected(device));
    }

    pub fn flash_onboard_rule(
        &self,
        rule_id: impl Into<String>,
        slot: u16,
    ) -> Result<OnboardFlashResult, OnboardFailureAction> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(HostEvent::FlashOnboardRule {
                rule_id: rule_id.into(),
                slot,
                reply: reply_tx,
            })
            .map_err(|_| OnboardFailureAction {
                error: CapabilityError::WorkerExited,
                fallback_to_host: false,
                message: "automation host stopped; refusing fallback to HostOSBackend".into(),
            })?;
        reply_rx.recv().map_err(|_| OnboardFailureAction {
            error: CapabilityError::WorkerExited,
            fallback_to_host: false,
            message: "automation host exited during onboard flash; refusing fallback".into(),
        })?
    }

    pub fn trigger_release_all(&self, reason: MacroReleaseReason) {
        let _ = self.tx.send(HostEvent::TriggerReleaseAll(reason));
    }

    /// Gracefully stop OS observers, release 100% of held host inputs, run
    /// safe conditional exit restore, and join the coordinator thread.
    pub fn shutdown(&self, reason: MacroReleaseReason) {
        if let Ok(mut guard) = self.sources.lock()
            && let Some(mut sources) = guard.take()
        {
            sources.stop();
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(HostEvent::Shutdown(reason, ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for AutomationHost {
    fn drop(&mut self) {
        self.shutdown(MacroReleaseReason::Shutdown);
    }
}

fn online_devices_map(dashboard: &Dashboard) -> BTreeMap<LogicalDeviceId, UsbId> {
    dashboard
        .devices
        .iter()
        .filter(|row| row.connected && row.connected_count == 1)
        .map(|row| {
            let id = row
                .telemetry
                .logical_device
                .clone()
                .unwrap_or_else(|| LogicalDeviceId::new(row.plugin_id.clone()));
            (
                id,
                UsbId {
                    vid: row.vendor_id,
                    pid: row.product_id,
                },
            )
        })
        .collect()
}

fn build_surfaces_from_dashboard(
    dashboard: &Dashboard,
    ctx: Option<&PlatformContext>,
) -> Vec<OnlineDeviceSurface> {
    dashboard
        .devices
        .iter()
        .map(|row| {
            let logical_device = row
                .telemetry
                .logical_device
                .clone()
                .unwrap_or_else(|| LogicalDeviceId::new(row.plugin_id.clone()));
            let (input_surface, onboard_macro) = ctx
                .and_then(|c| {
                    let expected_sha = row.content_sha256.as_deref()?;
                    let registry = c.plugin_cache().for_id_verified(&row.plugin_id);
                    let pkg = registry.find(&row.plugin_id)?;
                    (pkg.content_sha256() == expected_sha).then(|| {
                        (
                            pkg.manifest().input_surface.clone(),
                            pkg.manifest().onboard_macro.clone(),
                        )
                    })
                })
                .unwrap_or((None, None));
            let unique_online = row.connected && row.connected_count == 1;
            let verified =
                unique_online && row.content_sha256.is_some() && row.connection_epoch.is_some();
            OnlineDeviceSurface {
                logical_device,
                physical_key: PhysicalDeviceKey::new(row.vendor_id, row.product_id),
                category: row.category,
                connected: unique_online,
                verified,
                permissions: BindingPermissions {
                    read: row.direct_permissions.settings.read,
                    adjust: row.direct_permissions.settings.adjust,
                    onboard: row.direct_permissions.settings.onboard,
                },
                available_capabilities: row.declared_capabilities.iter().copied().collect(),
                input_surface,
                onboard_macro,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macros::{HostInputError, HostInputEvent};
    use crate::profiles::{
        ApplyOutcome, PROFILE_SCHEMA_VERSION, ProfileTarget, TargetAvailability,
    };
    use rigpanel_plugin_api::{
        DeviceCategory, ExecutionPreference, MacroAction, MacroHidAction, MacroRule,
        MacroTriggerMode, Setting, SettingKey, SettingValue,
    };
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    type FgSink = Box<dyn FnMut(ForegroundEvent) + Send>;
    type RawSink = Box<dyn FnMut(RawInputEvent) + Send>;

    struct FakeFgSource {
        tx: Option<Sender<FgSink>>,
    }

    impl FakeFgSource {
        fn pair() -> (Self, Receiver<FgSink>) {
            let (tx, rx) = mpsc::channel();
            (Self { tx: Some(tx) }, rx)
        }
    }

    impl ForegroundSource for FakeFgSource {
        fn start(&mut self, sink: FgSink) -> Result<(), String> {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(sink);
            }
            Ok(())
        }
        fn stop(&mut self) {}
    }

    struct FakeRawSource {
        tx: Option<Sender<RawSink>>,
    }

    impl FakeRawSource {
        fn pair() -> (Self, Receiver<RawSink>) {
            let (tx, rx) = mpsc::channel();
            (Self { tx: Some(tx) }, rx)
        }
    }

    impl RawInputSource for FakeRawSource {
        fn start(&mut self, sink: RawSink) -> Result<(), String> {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(sink);
            }
            Ok(())
        }
        fn stop(&mut self) {}
    }

    struct RecordingSink {
        released_calls: Arc<Mutex<usize>>,
        held: BTreeSet<CanonicalInputId>,
        events: Arc<Mutex<Vec<HostInputEvent>>>,
    }

    impl HostInputSink for RecordingSink {
        fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError> {
            match &event {
                HostInputEvent::KeyDown(id) | HostInputEvent::MouseDown(id) => {
                    self.held.insert(id.clone());
                }
                HostInputEvent::KeyUp(id) | HostInputEvent::MouseUp(id) => {
                    self.held.remove(id);
                }
                HostInputEvent::MouseMoveRel { .. } | HostInputEvent::MouseWheel { .. } => {}
            }
            self.events.lock().unwrap().push(event);
            Ok(())
        }

        fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError> {
            *self.released_calls.lock().unwrap() += 1;
            let released: Vec<_> = self.held.iter().cloned().collect();
            self.held.clear();
            Ok(released)
        }
    }

    struct FakeExec {
        state: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
    }

    impl DevicePatchExecutor for FakeExec {
        fn check_target(&self, _target: &LogicalDeviceId, _key: &SettingKey) -> TargetAvailability {
            TargetAvailability::Ready
        }
        fn read_verified(
            &self,
            target: &LogicalDeviceId,
            key: &SettingKey,
        ) -> Result<Option<SettingValue>, CapabilityError> {
            Ok(self.state.get(&(target.clone(), key.clone())).cloned())
        }
        fn apply_setting(
            &mut self,
            target: &LogicalDeviceId,
            value: &SettingValue,
        ) -> ApplyOutcome {
            self.state
                .insert((target.clone(), value.key()), value.clone());
            ApplyOutcome::verified(value.clone())
        }
    }

    struct FailingSource(&'static str);
    impl ForegroundSource for FailingSource {
        fn start(&mut self, _sink: Box<dyn FnMut(ForegroundEvent) + Send>) -> Result<(), String> {
            Err(self.0.into())
        }
        fn stop(&mut self) {}
    }
    impl RawInputSource for FailingSource {
        fn start(&mut self, _sink: Box<dyn FnMut(RawInputEvent) + Send>) -> Result<(), String> {
            Err(self.0.into())
        }
        fn stop(&mut self) {}
    }

    fn wait_for(
        rx: &Receiver<AutomationSnapshot>,
        pred: impl Fn(&AutomationSnapshot) -> bool,
    ) -> AutomationSnapshot {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let snap = rx
                .recv_timeout(remaining)
                .expect("timed out waiting for expected AutomationSnapshot");
            if pred(&snap) {
                return snap;
            }
        }
    }

    #[test]
    fn host_coordinates_foreground_pause_raw_input_push_and_clean_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = PlatformContext::from_root(temp.path().join("RigPanel")).unwrap();
        let bus = ctx.event_bus().unwrap();

        let (fg_src, fg_rx) = FakeFgSource::pair();
        let (raw_src, raw_rx) = FakeRawSource::pair();
        let release_calls = Arc::new(Mutex::new(0usize));
        let host_events = Arc::new(Mutex::new(Vec::new()));
        let sink = RecordingSink {
            released_calls: Arc::clone(&release_calls),
            held: BTreeSet::new(),
            events: Arc::clone(&host_events),
        };
        let dac = LogicalDeviceId::new("test.dac");
        let mut exec = FakeExec {
            state: BTreeMap::new(),
        };
        exec.state.insert(
            (
                dac.clone(),
                SettingKey::Standard(rigpanel_plugin_api::CapabilityId::AudioDeviceVolume),
            ),
            SettingValue::Standard(Setting::DeviceVolume(40)),
        );

        let (snap_tx, snap_rx) = mpsc::channel();
        let host = AutomationHost::start_with_context_and_backends(
            ctx,
            Box::new(fg_src),
            Box::new(raw_src),
            Box::new(sink),
            Box::new(exec),
            Dashboard {
                devices: Vec::new(),
                connected_models: Vec::new(),
            },
            move |snap| {
                let _ = snap_tx.send(snap);
            },
        );
        let mut fg_sink = fg_rx.recv().unwrap();
        let mut raw_sink = raw_rx.recv().unwrap();

        let hold_rule = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "Hold".into(),
            description: None,
            rules: vec![
                MacroRule {
                    id: "hold_c".into(),
                    name: "Hold C".into(),
                    trigger: CanonicalInputId::parse("mouse_forward").unwrap(),
                    modifiers: Vec::new(),
                    layer: None,
                    trigger_mode: MacroTriggerMode::WhileHeld,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    preference: Some(ExecutionPreference::HostFallbackAllowed),
                    actions: vec![MacroAction::Hid(MacroHidAction::KeyDown {
                        input: CanonicalInputId::parse("KeyC").unwrap(),
                    })],
                },
                MacroRule {
                    id: "push_tap".into(),
                    name: "Push Tap".into(),
                    trigger: CanonicalInputId::parse("encoder_press:0").unwrap(),
                    modifiers: Vec::new(),
                    layer: None,
                    trigger_mode: MacroTriggerMode::OnceOnPress,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    preference: Some(ExecutionPreference::HostFallbackAllowed),
                    actions: vec![MacroAction::Hid(MacroHidAction::KeyTap {
                        input: CanonicalInputId::parse("KeyX").unwrap(),
                        hold_ms: None,
                    })],
                },
            ],
        };
        let surface = OnlineDeviceSurface {
            logical_device: LogicalDeviceId::new("test.kbd"),
            physical_key: PhysicalDeviceKey::new(0x0B05, 0x1D6A),
            category: DeviceCategory::Keyboard,
            connected: true,
            verified: true,
            permissions: BindingPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            available_capabilities: BTreeSet::new(),
            input_surface: Some(rigpanel_plugin_api::InputSurfaceSpec {
                views: Vec::new(),
                triggers: vec![rigpanel_plugin_api::InputTriggerSpec {
                    input: CanonicalInputId::parse("encoder_press:0").unwrap(),
                    label: "Knob".into(),
                    remappable: true,
                    source: rigpanel_plugin_api::TriggerSource::VendorReport,
                    view: None,
                    hotspot_polygon: Vec::new(),
                }],
            }),
            onboard_macro: None,
        };
        host.update_online_surfaces(vec![surface]);
        host.update_profiles(vec![GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: "pinned".into(),
            name: "Pinned".into(),
            description: None,
            macro_set_id: None,
            targets: vec![ProfileTarget {
                logical_device: dac.clone(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(70))],
            }],
        }]);
        host.update_linkage_rules(vec![LinkageRule {
            id: "ac-game".into(),
            name: "AC Game".into(),
            process_names: vec!["ac.exe".into()],
            priority: 10,
            profile_id: None,
            macro_set_id: None,
            pause_host_macros: true,
            enabled: true,
        }]);
        host.set_pinned_profile(Some("pinned".into()));
        host.update_macro_programs(vec![hold_rule]);
        wait_for(&snap_rx, |s| s.resolved_rules.len() == 2);

        // PeripheralPush VendorInput triggers push_tap cleanly via zero-polling hub.
        bus.publish_push(PeripheralPushEvent {
            plugin_id: "test.kbd".into(),
            collection_alias: "event".into(),
            usb: UsbId {
                vid: 0x0B05,
                pid: 0x1D6A,
            },
            subdevice_slot: 0,
            attachment: [1, 2, 3, 4, 5, 6, 7, 8],
            payload: PeripheralPushPayload::VendorInput {
                input: CanonicalInputId::parse("encoder_press:0").unwrap(),
                pressed: true,
            },
        });
        wait_for(&snap_rx, |s| {
            !s.running || !host_events.lock().unwrap().is_empty()
        });
        assert!(
            host_events
                .lock()
                .unwrap()
                .contains(&HostInputEvent::KeyDown(
                    CanonicalInputId::parse("KeyX").unwrap()
                ))
        );

        // Synthetic unattributed RawInput (hDevice == 0) is dropped.
        let count_before_synth = host_events.lock().unwrap().len();
        raw_sink(RawInputEvent {
            device: RawDeviceKey {
                usb: None,
                device_handle: 0,
                path_hash: 0,
            },
            input: CanonicalInputId::parse("mouse_forward").unwrap(),
            pressed: true,
            timestamp: Instant::now(),
        });
        // Real attributed RawInput triggers hold_c.
        raw_sink(RawInputEvent {
            device: RawDeviceKey {
                usb: Some(UsbId {
                    vid: 0x046D,
                    pid: 0xC547,
                }),
                device_handle: 99,
                path_hash: 88,
            },
            input: CanonicalInputId::parse("mouse_forward").unwrap(),
            pressed: true,
            timestamp: Instant::now(),
        });
        wait_for(&snap_rx, |s| {
            s.held_host_inputs
                .contains(&CanonicalInputId::parse("KeyC").unwrap())
        });
        assert_eq!(host_events.lock().unwrap().len(), count_before_synth + 1);

        // Pinned profile + anti-cheat foreground pause still pauses host macros and releases KeyC!
        fg_sink(ForegroundEvent::FocusChanged {
            pid: 500,
            executable: "ac.exe".into(),
        });
        let paused = wait_for(&snap_rx, |s| s.foreground_paused);
        assert_eq!(paused.pinned_profile_id.as_deref(), Some("pinned"));
        assert!(paused.held_host_inputs.is_empty());
        assert_eq!(
            paused.last_release_reason,
            Some(MacroReleaseReason::ForegroundPause)
        );

        host.shutdown(MacroReleaseReason::WindowClose);
        let final_snap = wait_for(&snap_rx, |s| !s.running);
        assert_eq!(
            final_snap.last_release_reason,
            Some(MacroReleaseReason::WindowClose)
        );
        assert!(*release_calls.lock().unwrap() >= 1);
    }

    #[test]
    fn power_suspend_clears_linkage_takeovers_and_releases_held_keys() {
        let (fg_src, fg_rx) = FakeFgSource::pair();
        let (raw_src, raw_rx) = FakeRawSource::pair();
        let release_calls = Arc::new(Mutex::new(0usize));
        let host_events = Arc::new(Mutex::new(Vec::new()));
        let sink = RecordingSink {
            released_calls: Arc::clone(&release_calls),
            held: BTreeSet::new(),
            events: Arc::clone(&host_events),
        };
        let dac = LogicalDeviceId::new("test.dac");
        let vol_key = SettingKey::Standard(rigpanel_plugin_api::CapabilityId::AudioDeviceVolume);
        let shared_exec_state = Arc::new(Mutex::new(BTreeMap::from([(
            (dac.clone(), vol_key.clone()),
            SettingValue::Standard(Setting::DeviceVolume(40)),
        )])));

        struct SharedExec(Arc<Mutex<BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>>>);
        impl DevicePatchExecutor for SharedExec {
            fn check_target(
                &self,
                _target: &LogicalDeviceId,
                _key: &SettingKey,
            ) -> TargetAvailability {
                TargetAvailability::Ready
            }
            fn read_verified(
                &self,
                target: &LogicalDeviceId,
                key: &SettingKey,
            ) -> Result<Option<SettingValue>, CapabilityError> {
                Ok(self
                    .0
                    .lock()
                    .unwrap()
                    .get(&(target.clone(), key.clone()))
                    .cloned())
            }
            fn apply_setting(
                &mut self,
                target: &LogicalDeviceId,
                value: &SettingValue,
            ) -> ApplyOutcome {
                self.0
                    .lock()
                    .unwrap()
                    .insert((target.clone(), value.key()), value.clone());
                ApplyOutcome::verified(value.clone())
            }
        }

        let (snap_tx, snap_rx) = mpsc::channel();
        let host = AutomationHost::start_with_backends(
            Box::new(fg_src),
            Box::new(raw_src),
            Box::new(sink),
            Box::new(SharedExec(Arc::clone(&shared_exec_state))),
            Dashboard {
                devices: Vec::new(),
                connected_models: Vec::new(),
            },
            move |snap| {
                let _ = snap_tx.send(snap);
            },
        );
        let mut fg_sink = fg_rx.recv().unwrap();
        let mut raw_sink = raw_rx.recv().unwrap();

        host.update_profiles(vec![GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: "game".into(),
            name: "Game".into(),
            description: None,
            macro_set_id: None,
            targets: vec![ProfileTarget {
                logical_device: dac.clone(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(75))],
            }],
        }]);
        host.update_linkage_rules(vec![LinkageRule {
            id: "game-rule".into(),
            name: "Game Rule".into(),
            process_names: vec!["game.exe".into()],
            priority: 10,
            profile_id: Some("game".into()),
            macro_set_id: None,
            pause_host_macros: false,
            enabled: true,
        }]);
        host.update_macro_programs(vec![MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "Hold".into(),
            description: None,
            rules: vec![MacroRule {
                id: "hold_c".into(),
                name: "Hold C".into(),
                trigger: CanonicalInputId::parse("mouse_forward").unwrap(),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::WhileHeld,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![MacroAction::Hid(MacroHidAction::KeyDown {
                    input: CanonicalInputId::parse("KeyC").unwrap(),
                })],
            }],
        }]);
        wait_for(&snap_rx, |s| s.resolved_rules.len() == 1);

        fg_sink(ForegroundEvent::FocusChanged {
            pid: 100,
            executable: "game.exe".into(),
        });
        wait_for(&snap_rx, |s| {
            s.winning_profiles.get(&dac).map(String::as_str) == Some("game")
        });
        assert_eq!(
            shared_exec_state
                .lock()
                .unwrap()
                .get(&(dac.clone(), vol_key.clone())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(75)))
        );

        raw_sink(RawInputEvent {
            device: RawDeviceKey {
                usb: Some(UsbId {
                    vid: 0x046D,
                    pid: 0xC547,
                }),
                device_handle: 99,
                path_hash: 88,
            },
            input: CanonicalInputId::parse("mouse_forward").unwrap(),
            pressed: true,
            timestamp: Instant::now(),
        });
        wait_for(&snap_rx, |s| {
            s.held_host_inputs
                .contains(&CanonicalInputId::parse("KeyC").unwrap())
        });

        host.trigger_release_all(MacroReleaseReason::PowerSuspend);
        let suspended = wait_for(&snap_rx, |s| {
            s.last_release_reason == Some(MacroReleaseReason::PowerSuspend)
        });
        assert!(suspended.held_host_inputs.is_empty());
        assert!(suspended.winning_profiles.is_empty());
        assert!(*release_calls.lock().unwrap() >= 1);

        // Shutting down must NOT restore the cleared pre-suspend volume (40).
        host.shutdown(MacroReleaseReason::WindowClose);
        wait_for(&snap_rx, |s| !s.running);
        assert_eq!(
            shared_exec_state.lock().unwrap().get(&(dac, vol_key)),
            Some(&SettingValue::Standard(Setting::DeviceVolume(75)))
        );
    }

    #[test]
    fn source_startup_errors_are_non_fatal_and_reported_in_snapshot() {
        let (snap_tx, snap_rx) = mpsc::channel();
        let host = AutomationHost::start_with_backends(
            Box::new(FailingSource("hook denied")),
            Box::new(FailingSource("raw input denied")),
            Box::new(RecordingSink {
                released_calls: Arc::new(Mutex::new(0)),
                held: BTreeSet::new(),
                events: Arc::new(Mutex::new(Vec::new())),
            }),
            Box::new(FakeExec {
                state: BTreeMap::new(),
            }),
            Dashboard {
                devices: Vec::new(),
                connected_models: Vec::new(),
            },
            move |snap| {
                let _ = snap_tx.send(snap);
            },
        );
        let first = wait_for(&snap_rx, |s| s.running);
        assert_eq!(first.source_errors.len(), 2);
        host.shutdown(MacroReleaseReason::Shutdown);
        wait_for(&snap_rx, |s| !s.running);
    }
}
