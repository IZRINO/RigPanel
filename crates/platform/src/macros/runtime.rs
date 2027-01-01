//! Pure-Rust event-driven `IrRuntime` (zero `on_tick()` polling).
//!
//! Callers feed `RawInputEvent` edges and sleep until `next_deadline()`
//! instead of polling on a fixed timer. All device state (held keys, modifiers,
//! layer stacks, toggle states, and active rule instances) is isolated per
//! [`RawDeviceKey`] so two identical-model physical devices never cross-trigger.

use super::planner::{ExecutionRoute, find_matching_device};
use super::resolver::{OnlineDeviceSurface, ResolvedRule, RuleBindingState};
use super::{
    DevicePatchExecutor, HostInputError, HostInputEvent, HostInputSink, RawDeviceKey, RawInputEvent,
};
use crate::profiles::{ApplyOutcome, ApplyState, TargetAvailability};
use rigpanel_plugin_api::{
    CanonicalInputId, LogicalDeviceId, MacroAction, MacroControlValue, MacroDeviceControlAction,
    MacroHidAction, MacroLayerAction, MacroProgram, MacroRule, MacroTriggerMode, SettingKey,
    SettingValue, Value,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LayerState {
    pub base_layer: u16,
    pub momentary_stack: Vec<(CanonicalInputId, u16)>,
    pub toggled_layers: Vec<u16>,
}

impl LayerState {
    pub fn active_layer(&self) -> u16 {
        self.momentary_stack
            .last()
            .map(|(_, layer)| *layer)
            .or_else(|| self.toggled_layers.last().copied())
            .unwrap_or(self.base_layer)
    }

    pub fn push_momentary(&mut self, trigger: CanonicalInputId, layer: u16) {
        self.momentary_stack
            .retain(|(existing, _)| existing != &trigger);
        self.momentary_stack.push((trigger, layer));
    }

    pub fn pop_momentary(&mut self, trigger: &CanonicalInputId) {
        self.momentary_stack
            .retain(|(existing, _)| existing != trigger);
    }

    pub fn toggle_layer(&mut self, layer: u16) {
        if let Some(idx) = self.toggled_layers.iter().position(|&item| item == layer) {
            self.toggled_layers.remove(idx);
        } else {
            self.toggled_layers.push(layer);
        }
    }

    pub fn set_base(&mut self, layer: u16) {
        self.base_layer = layer;
        self.momentary_stack.clear();
        self.toggled_layers.clear();
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceTakeoverRecord {
    pub original_value: SettingValue,
    pub last_verified_value: SettingValue,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceControlDispatch {
    pub rule_id: String,
    pub target: LogicalDeviceId,
    pub key: SettingKey,
    pub outcome: ApplyOutcome,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeEvents {
    pub device_dispatches: Vec<DeviceControlDispatch>,
    pub switch_profiles: Vec<String>,
    pub host_errors: Vec<HostInputError>,
    pub released_inputs: Vec<CanonicalInputId>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ScheduledEvent {
    deadline: Instant,
    seq: u64,
    kind: ScheduledKind,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum ScheduledKind {
    Step { instance_id: u64 },
    ReleaseTap { instance_id: u64, slot: u64 },
    Repeat { instance_id: u64 },
}

struct ActiveInstance {
    id: u64,
    rule_id: String,
    source_device: RawDeviceKey,
    trigger: CanonicalInputId,
    route: ExecutionRoute,
    mode: MacroTriggerMode,
    actions: Vec<MacroAction>,
    next_action_idx: usize,
    repeat_remaining: Option<u16>,
    repeat_interval: Duration,
    repeat_enabled: bool,
    held_outputs: Vec<CanonicalInputId>,
    deferred_releases: Vec<CanonicalInputId>,
    tap_slots: BTreeMap<u64, CanonicalInputId>,
    awaiting_trigger_release: bool,
}

pub struct IrRuntime {
    program: Option<MacroProgram>,
    routes: BTreeMap<String, ExecutionRoute>,
    devices: Vec<OnlineDeviceSurface>,
    global_paused: bool,
    foreground_paused: bool,
    held_inputs_by_device: BTreeMap<RawDeviceKey, BTreeSet<CanonicalInputId>>,
    layers_by_device: BTreeMap<RawDeviceKey, LayerState>,
    held_host_inputs: BTreeMap<CanonicalInputId, usize>,
    active_instances: BTreeMap<u64, ActiveInstance>,
    deadline_queue: BinaryHeap<Reverse<ScheduledEvent>>,
    takeovers: BTreeMap<(LogicalDeviceId, SettingKey), DeviceTakeoverRecord>,
    next_instance_id: u64,
    next_seq: u64,
}

impl Default for IrRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl IrRuntime {
    pub fn new() -> Self {
        Self {
            program: None,
            routes: BTreeMap::new(),
            devices: Vec::new(),
            global_paused: false,
            foreground_paused: false,
            held_inputs_by_device: BTreeMap::new(),
            layers_by_device: BTreeMap::new(),
            held_host_inputs: BTreeMap::new(),
            active_instances: BTreeMap::new(),
            deadline_queue: BinaryHeap::new(),
            takeovers: BTreeMap::new(),
            next_instance_id: 1,
            next_seq: 1,
        }
    }

    /// Replace the active `MacroProgram`, resolved routes, and online device
    /// inventory. Any currently running instance for a removed/rebound/inactive
    /// rule is stopped and its held host inputs are released immediately.
    pub fn load_resolved(
        &mut self,
        program: MacroProgram,
        resolved: &[ResolvedRule],
        devices: Vec<OnlineDeviceSurface>,
        host_sink: &mut dyn HostInputSink,
    ) -> RuntimeEvents {
        let mut new_routes = BTreeMap::new();
        for item in resolved {
            if let RuleBindingState::Active { route } = &item.state {
                // Onboard firmware rules run on the MCU independently; never
                // execute them via the host runtime.
                if !matches!(route, ExecutionRoute::OnboardFirmware { .. }) {
                    new_routes.insert(item.rule_id.clone(), route.clone());
                }
            }
        }
        let mut events = RuntimeEvents::default();
        let cancel_ids: Vec<u64> = self
            .active_instances
            .values()
            .filter(|inst| new_routes.get(&inst.rule_id) != Some(&inst.route))
            .map(|inst| inst.id)
            .collect();
        for id in cancel_ids {
            self.cancel_instance(id, host_sink, &mut events);
        }
        self.program = Some(program);
        self.routes = new_routes;
        self.devices = devices;
        self.prune_dead_events();
        events
    }

    pub fn active_layer_for(&self, device: RawDeviceKey) -> u16 {
        self.layers_by_device
            .get(&device)
            .map_or(0, LayerState::active_layer)
    }

    pub fn held_host_inputs(&self) -> Vec<CanonicalInputId> {
        self.held_host_inputs
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(input, _)| input.clone())
            .collect()
    }

    pub fn takeovers(&self) -> &BTreeMap<(LogicalDeviceId, SettingKey), DeviceTakeoverRecord> {
        &self.takeovers
    }

    /// Next exact monotonic wakeup timestamp for callers to sleep until.
    /// Returns `None` when idle (zero periodic timer wakeups).
    pub fn next_deadline(&self) -> Option<Instant> {
        self.deadline_queue.peek().map(|entry| entry.0.deadline)
    }

    pub fn set_paused(&mut self, paused: bool, host_sink: &mut dyn HostInputSink) -> RuntimeEvents {
        self.global_paused = paused;
        let mut events = RuntimeEvents::default();
        if paused {
            events.released_inputs = self.release_all(host_sink, &mut events.host_errors);
        }
        events
    }

    /// Suspend or resume `HostOSBackend` software macro rules based on
    /// foreground application policy. Releases 100% of host-held keys on pause.
    pub fn set_foreground_paused(
        &mut self,
        paused: bool,
        host_sink: &mut dyn HostInputSink,
    ) -> RuntimeEvents {
        self.foreground_paused = paused;
        let mut events = RuntimeEvents::default();
        if paused {
            let cancel_ids: Vec<u64> = self
                .active_instances
                .values()
                .filter(|inst| inst.route.uses_host_os())
                .map(|inst| inst.id)
                .collect();
            for id in cancel_ids {
                self.cancel_instance(id, host_sink, &mut events);
            }
            self.prune_dead_events();
        }
        events
    }

    /// Stop and release all macros bound to a specific physical device handle.
    /// Sibling identical-model devices remain completely unaffected.
    pub fn on_device_disconnected(
        &mut self,
        device: RawDeviceKey,
        host_sink: &mut dyn HostInputSink,
    ) -> RuntimeEvents {
        let mut events = RuntimeEvents::default();
        let cancel_ids: Vec<u64> = self
            .active_instances
            .values()
            .filter(|inst| inst.source_device == device)
            .map(|inst| inst.id)
            .collect();
        for id in cancel_ids {
            self.cancel_instance(id, host_sink, &mut events);
        }
        self.held_inputs_by_device.remove(&device);
        self.layers_by_device.remove(&device);
        if let Some(usb) = device.usb {
            let disconnected_logical: Vec<LogicalDeviceId> = self
                .devices
                .iter()
                .filter(|d| d.physical_key.usb() == usb)
                .map(|d| d.logical_device.clone())
                .collect();
            self.takeovers
                .retain(|(target, _), _| !disconnected_logical.contains(target));
        }
        self.prune_dead_events();
        events
    }

    pub fn unbind_rule(
        &mut self,
        rule_id: &str,
        host_sink: &mut dyn HostInputSink,
    ) -> RuntimeEvents {
        self.routes.remove(rule_id);
        let mut events = RuntimeEvents::default();
        let cancel_ids: Vec<u64> = self
            .active_instances
            .values()
            .filter(|inst| inst.rule_id == rule_id)
            .map(|inst| inst.id)
            .collect();
        for id in cancel_ids {
            self.cancel_instance(id, host_sink, &mut events);
        }
        self.prune_dead_events();
        events
    }

    /// Convert and process a read-only `rigpanel_devices::RawInputEvent` edge.
    /// Non-canonical / `VK_*` names are strictly dropped with zero side effects.
    pub fn handle_device_raw_input(
        &mut self,
        event: rigpanel_devices::RawInputEvent,
        timestamp: Instant,
        host_sink: &mut dyn HostInputSink,
        device_exec: &mut dyn DevicePatchExecutor,
    ) -> RuntimeEvents {
        let mut combined = RuntimeEvents::default();
        for converted in super::adapters::convert_raw_input_event(event, timestamp) {
            let step = self.handle_input(converted, host_sink, device_exec);
            combined.device_dispatches.extend(step.device_dispatches);
            combined.switch_profiles.extend(step.switch_profiles);
            combined.host_errors.extend(step.host_errors);
            combined.released_inputs.extend(step.released_inputs);
        }
        combined
    }

    /// Process a single read-only raw input edge event tagged with its physical
    /// source device.
    pub fn handle_input(
        &mut self,
        event: RawInputEvent,
        host_sink: &mut dyn HostInputSink,
        device_exec: &mut dyn DevicePatchExecutor,
    ) -> RuntimeEvents {
        let mut events = RuntimeEvents::default();
        // Drop unattributed/synthetic events (e.g. SendInput with hDevice == 0)
        // so host-injected outputs never self-trigger macro rules.
        if !event.device.is_attributed() {
            return events;
        }
        let now = event.timestamp;

        if event.pressed {
            let cancelled_any_key = self.cancel_toggle_any_key_on_device(
                event.device,
                &event.input,
                host_sink,
                &mut events,
            );
            self.held_inputs_by_device
                .entry(event.device)
                .or_default()
                .insert(event.input.clone());
            if self.global_paused {
                return events;
            }
            if cancelled_any_key {
                self.prune_dead_events();
                return events;
            }
            let matching_rules = self.matching_rules(event.device, &event.input);
            for (rule, route) in matching_rules {
                if self.foreground_paused && route.uses_host_os() {
                    continue;
                }
                match rule.trigger_mode {
                    MacroTriggerMode::OnRelease => {
                        continue;
                    }
                    MacroTriggerMode::ToggleRepeat | MacroTriggerMode::ToggleAnyKey => {
                        if let Some(existing_id) = self.find_active_instance(event.device, &rule.id)
                        {
                            self.cancel_instance(existing_id, host_sink, &mut events);
                            continue;
                        }
                    }
                    MacroTriggerMode::OnceOnPress
                    | MacroTriggerMode::HoldRepeat
                    | MacroTriggerMode::RepeatCount
                    | MacroTriggerMode::WhileHeld => {
                        if self.find_active_instance(event.device, &rule.id).is_some() {
                            continue;
                        }
                    }
                }
                self.start_instance(
                    event.device,
                    &rule,
                    route,
                    now,
                    host_sink,
                    device_exec,
                    &mut events,
                );
            }
        } else {
            // Release momentary layer holds tied to this trigger on this device.
            if let Some(layers) = self.layers_by_device.get_mut(&event.device) {
                layers.pop_momentary(&event.input);
            }

            // Collect instances waiting on trigger release on this device.
            let releasing_ids: Vec<(u64, MacroTriggerMode)> = self
                .active_instances
                .values()
                .filter(|inst| inst.source_device == event.device && inst.trigger == event.input)
                .map(|inst| (inst.id, inst.mode))
                .collect();

            for (id, mode) in releasing_ids {
                match mode {
                    MacroTriggerMode::HoldRepeat | MacroTriggerMode::WhileHeld => {
                        self.cancel_instance(id, host_sink, &mut events);
                    }
                    MacroTriggerMode::OnceOnPress
                    | MacroTriggerMode::ToggleRepeat
                    | MacroTriggerMode::ToggleAnyKey
                    | MacroTriggerMode::RepeatCount
                    | MacroTriggerMode::OnRelease => {}
                }
            }

            let matching_release_rules = if !self.global_paused {
                self.matching_rules(event.device, &event.input)
            } else {
                Vec::new()
            };

            if let Some(held) = self.held_inputs_by_device.get_mut(&event.device) {
                held.remove(&event.input);
            }

            for (rule, route) in matching_release_rules {
                if rule.trigger_mode != MacroTriggerMode::OnRelease {
                    continue;
                }
                if self.foreground_paused && route.uses_host_os() {
                    continue;
                }
                if self.find_active_instance(event.device, &rule.id).is_some() {
                    continue;
                }
                self.start_instance(
                    event.device,
                    &rule,
                    route,
                    now,
                    host_sink,
                    device_exec,
                    &mut events,
                );
            }
        }

        self.prune_dead_events();
        events
    }

    /// Advance all due scheduled macro events with `deadline <= now`.
    pub fn advance_to(
        &mut self,
        now: Instant,
        host_sink: &mut dyn HostInputSink,
        device_exec: &mut dyn DevicePatchExecutor,
    ) -> RuntimeEvents {
        let mut events = RuntimeEvents::default();
        while let Some(peek) = self.deadline_queue.peek() {
            if peek.0.deadline > now {
                break;
            }
            let scheduled = self.deadline_queue.pop().expect("checked peek").0;
            let scheduled_instance_id = match scheduled.kind {
                ScheduledKind::Step { instance_id }
                | ScheduledKind::ReleaseTap { instance_id, .. }
                | ScheduledKind::Repeat { instance_id } => instance_id,
            };
            if !self.active_instances.contains_key(&scheduled_instance_id) {
                continue;
            }
            match scheduled.kind {
                ScheduledKind::Step { instance_id } => {
                    self.run_steps(
                        instance_id,
                        scheduled.deadline,
                        host_sink,
                        device_exec,
                        &mut events,
                    );
                }
                ScheduledKind::ReleaseTap { instance_id, slot } => {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id)
                        && let Some(input) = inst.tap_slots.remove(&slot)
                    {
                        inst.held_outputs.retain(|held| held != &input);
                        self.release_host_input(&input, host_sink, &mut events);
                    }
                }
                ScheduledKind::Repeat { instance_id } => {
                    let should_restart = self
                        .active_instances
                        .get_mut(&instance_id)
                        .map(|inst| {
                            inst.next_action_idx = 0;
                            inst.repeat_enabled || inst.repeat_remaining.is_some()
                        })
                        .unwrap_or(false);
                    if should_restart {
                        self.run_steps(
                            instance_id,
                            scheduled.deadline,
                            host_sink,
                            device_exec,
                            &mut events,
                        );
                    }
                }
            }
        }
        self.prune_dead_events();
        events
    }

    /// Release 100% of host inputs currently held by `IrRuntime`, cancel all
    /// pending deadlines and active rule instances, and clear momentary layers.
    pub fn release_all_inputs(&mut self, host_sink: &mut dyn HostInputSink) -> RuntimeEvents {
        let mut events = RuntimeEvents::default();
        events.released_inputs = self.release_all(host_sink, &mut events.host_errors);
        events
    }

    /// Graceful shutdown alias guaranteeing 100% stuck-key release.
    pub fn shutdown(&mut self, host_sink: &mut dyn HostInputSink) -> RuntimeEvents {
        self.release_all_inputs(host_sink)
    }

    /// Conditionally restore tracked device-control takeovers (only when still
    /// authorized and unmodified since the last verified write).
    pub fn restore_device_takeovers(
        &mut self,
        device_exec: &mut dyn DevicePatchExecutor,
    ) -> Vec<DeviceControlDispatch> {
        let records = std::mem::take(&mut self.takeovers);
        let mut reports = Vec::new();
        for ((target, key), record) in records {
            if device_exec.check_target(&target, &key) != TargetAvailability::Ready {
                reports.push(DeviceControlDispatch {
                    rule_id: "restore".into(),
                    target,
                    key,
                    outcome: ApplyOutcome::not_executed("target unavailable during restore"),
                });
                continue;
            }
            match device_exec.read_verified(&target, &key) {
                Ok(Some(current)) if current == record.last_verified_value => {
                    let outcome = device_exec.apply_setting(&target, &record.original_value);
                    reports.push(DeviceControlDispatch {
                        rule_id: "restore".into(),
                        target,
                        key,
                        outcome,
                    });
                }
                Ok(Some(_)) => {
                    reports.push(DeviceControlDispatch {
                        rule_id: "restore".into(),
                        target,
                        key,
                        outcome: ApplyOutcome::not_executed(
                            "external modification detected; skipping restore",
                        ),
                    });
                }
                Ok(None) | Err(_) => {
                    reports.push(DeviceControlDispatch {
                        rule_id: "restore".into(),
                        target,
                        key,
                        outcome: ApplyOutcome::unverified_not_restored(
                            "uncertain current state; skipping restore",
                        ),
                    });
                }
            }
        }
        reports
    }

    fn release_all(
        &mut self,
        host_sink: &mut dyn HostInputSink,
        errors: &mut Vec<HostInputError>,
    ) -> Vec<CanonicalInputId> {
        self.active_instances.clear();
        self.deadline_queue.clear();
        self.held_inputs_by_device.clear();
        for layers in self.layers_by_device.values_mut() {
            layers.momentary_stack.clear();
        }
        let held: Vec<CanonicalInputId> = self
            .held_host_inputs
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(input, _)| input.clone())
            .collect();
        self.held_host_inputs.clear();
        let mut released = Vec::new();
        for input in held {
            let ev = if input.is_standard_mouse_button() {
                HostInputEvent::MouseUp(input.clone())
            } else {
                HostInputEvent::KeyUp(input.clone())
            };
            match host_sink.emit(ev) {
                Ok(()) => released.push(input),
                Err(err) => errors.push(err),
            }
        }
        match host_sink.release_all() {
            Ok(extra) => {
                for item in extra {
                    if !released.contains(&item) {
                        released.push(item);
                    }
                }
            }
            Err(err) => errors.push(err),
        }
        released
    }

    fn matching_rules(
        &self,
        device: RawDeviceKey,
        trigger: &CanonicalInputId,
    ) -> Vec<(MacroRule, ExecutionRoute)> {
        let Some(program) = &self.program else {
            return Vec::new();
        };
        let active_layer = self.active_layer_for(device);
        let held = self.held_inputs_by_device.get(&device);
        program
            .rules
            .iter()
            .filter_map(|rule| {
                let route = self.routes.get(&rule.id)?;
                if &rule.trigger != trigger {
                    return None;
                }
                if rule.layer.is_some_and(|required| required != active_layer) {
                    return None;
                }
                if !rule
                    .modifiers
                    .iter()
                    .all(|m| held.is_some_and(|set| set.contains(m)))
                {
                    return None;
                }
                Some((rule.clone(), route.clone()))
            })
            .collect()
    }

    fn find_active_instance(&self, device: RawDeviceKey, rule_id: &str) -> Option<u64> {
        self.active_instances
            .values()
            .find(|inst| inst.source_device == device && inst.rule_id == rule_id)
            .map(|inst| inst.id)
    }

    fn cancel_toggle_any_key_on_device(
        &mut self,
        device: RawDeviceKey,
        pressed_input: &CanonicalInputId,
        host_sink: &mut dyn HostInputSink,
        events: &mut RuntimeEvents,
    ) -> bool {
        let ids: Vec<(u64, bool)> = self
            .active_instances
            .values()
            .filter(|inst| {
                inst.source_device == device && inst.mode == MacroTriggerMode::ToggleAnyKey
            })
            .map(|inst| (inst.id, &inst.trigger == pressed_input))
            .collect();
        let mut consumed_self = false;
        for (id, is_self) in ids {
            if is_self {
                consumed_self = true;
            }
            self.cancel_instance(id, host_sink, events);
        }
        consumed_self
    }

    #[allow(clippy::too_many_arguments)]
    fn start_instance(
        &mut self,
        device: RawDeviceKey,
        rule: &MacroRule,
        route: ExecutionRoute,
        now: Instant,
        host_sink: &mut dyn HostInputSink,
        device_exec: &mut dyn DevicePatchExecutor,
        events: &mut RuntimeEvents,
    ) {
        let id = self.next_instance_id;
        self.next_instance_id += 1;
        let repeat_remaining = match rule.trigger_mode {
            MacroTriggerMode::RepeatCount => rule.repeat_count,
            _ => None,
        };
        let repeat_interval =
            Duration::from_millis(u64::from(rule.repeat_interval_ms.unwrap_or(0)));
        let repeat_enabled = rule.trigger_mode.is_repeating();
        let awaiting_trigger_release = rule.trigger_mode == MacroTriggerMode::WhileHeld;
        let instance = ActiveInstance {
            id,
            rule_id: rule.id.clone(),
            source_device: device,
            trigger: rule.trigger.clone(),
            route,
            mode: rule.trigger_mode,
            actions: rule.actions.clone(),
            next_action_idx: 0,
            repeat_remaining,
            repeat_interval,
            repeat_enabled,
            held_outputs: Vec::new(),
            deferred_releases: Vec::new(),
            tap_slots: BTreeMap::new(),
            awaiting_trigger_release,
        };
        self.active_instances.insert(id, instance);
        self.run_steps(id, now, host_sink, device_exec, events);
    }

    fn run_steps(
        &mut self,
        instance_id: u64,
        now: Instant,
        host_sink: &mut dyn HostInputSink,
        device_exec: &mut dyn DevicePatchExecutor,
        events: &mut RuntimeEvents,
    ) {
        loop {
            let (action, source_device, trigger, route, mode, rule_id) = {
                let Some(inst) = self.active_instances.get_mut(&instance_id) else {
                    return;
                };
                if inst.next_action_idx >= inst.actions.len() {
                    break;
                }
                let action = inst.actions[inst.next_action_idx].clone();
                inst.next_action_idx += 1;
                (
                    action,
                    inst.source_device,
                    inst.trigger.clone(),
                    inst.route.clone(),
                    inst.mode,
                    inst.rule_id.clone(),
                )
            };

            match action {
                MacroAction::Hid(hid) => {
                    if !route.uses_host_os() {
                        continue;
                    }
                    if let Some(delay) =
                        self.execute_hid_action(instance_id, hid, mode, now, host_sink, events)
                    {
                        self.schedule(now + delay, ScheduledKind::Step { instance_id });
                        return;
                    }
                }
                MacroAction::Layer(layer_action) => {
                    let state = self.layers_by_device.entry(source_device).or_default();
                    match layer_action {
                        MacroLayerAction::LayerMomentary { layer } => {
                            state.push_momentary(trigger, layer);
                        }
                        MacroLayerAction::LayerToggle { layer } => state.toggle_layer(layer),
                        MacroLayerAction::LayerSet { layer } => state.set_base(layer),
                    }
                }
                MacroAction::DeviceControl(ctrl) => {
                    self.execute_device_control(&rule_id, ctrl, device_exec, events);
                }
            }
        }

        // Sequence completed one pass.
        let finish_decision = {
            let Some(inst) = self.active_instances.get_mut(&instance_id) else {
                return;
            };
            if inst.awaiting_trigger_release {
                // Keep alive until trigger release so deferred releases fire cleanly.
                return;
            }
            if inst.repeat_enabled {
                let total_delay: u64 = inst.actions.iter().map(|a| u64::from(a.delay_ms())).sum();
                let interval = if inst.repeat_interval.is_zero() && total_delay == 0 {
                    Duration::from_millis(1)
                } else {
                    inst.repeat_interval
                };
                Some(interval)
            } else if let Some(remaining) = inst.repeat_remaining.as_mut() {
                if *remaining > 1 {
                    *remaining -= 1;
                    Some(inst.repeat_interval)
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(interval) = finish_decision {
            if interval.is_zero() {
                if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                    inst.next_action_idx = 0;
                }
                self.schedule(now, ScheduledKind::Repeat { instance_id });
            } else {
                self.schedule(now + interval, ScheduledKind::Repeat { instance_id });
            }
        } else {
            // Only remove immediately if no pending tap release slots remain.
            let has_pending_taps = self
                .active_instances
                .get(&instance_id)
                .is_some_and(|inst| !inst.tap_slots.is_empty());
            if !has_pending_taps {
                self.active_instances.remove(&instance_id);
            }
        }
    }

    fn execute_hid_action(
        &mut self,
        instance_id: u64,
        hid: MacroHidAction,
        mode: MacroTriggerMode,
        now: Instant,
        host_sink: &mut dyn HostInputSink,
        events: &mut RuntimeEvents,
    ) -> Option<Duration> {
        let while_held = mode == MacroTriggerMode::WhileHeld;
        match hid {
            MacroHidAction::KeyDown { input } => {
                self.press_host_input(&input, host_sink, events);
                if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                    inst.held_outputs.push(input);
                }
            }
            MacroHidAction::KeyUp { input } => {
                if while_held {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.deferred_releases.push(input);
                    }
                } else {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.retain(|held| held != &input);
                    }
                    self.release_host_input(&input, host_sink, events);
                }
            }
            MacroHidAction::KeyTap { input, hold_ms } => {
                self.press_host_input(&input, host_sink, events);
                if while_held {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.push(input.clone());
                        inst.deferred_releases.push(input);
                    }
                } else if let Some(ms) = hold_ms.filter(|&ms| ms > 0) {
                    let slot = self.next_seq;
                    self.next_seq += 1;
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.push(input.clone());
                        inst.tap_slots.insert(slot, input);
                    }
                    self.schedule(
                        now + Duration::from_millis(u64::from(ms)),
                        ScheduledKind::ReleaseTap { instance_id, slot },
                    );
                } else {
                    self.release_host_input(&input, host_sink, events);
                }
            }
            MacroHidAction::MouseDown { input } => {
                self.press_host_input(&input, host_sink, events);
                if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                    inst.held_outputs.push(input);
                }
            }
            MacroHidAction::MouseUp { input } => {
                if while_held {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.deferred_releases.push(input);
                    }
                } else {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.retain(|held| held != &input);
                    }
                    self.release_host_input(&input, host_sink, events);
                }
            }
            MacroHidAction::MouseClick { input, hold_ms } => {
                self.press_host_input(&input, host_sink, events);
                if while_held {
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.push(input.clone());
                        inst.deferred_releases.push(input);
                    }
                } else if let Some(ms) = hold_ms.filter(|&ms| ms > 0) {
                    let slot = self.next_seq;
                    self.next_seq += 1;
                    if let Some(inst) = self.active_instances.get_mut(&instance_id) {
                        inst.held_outputs.push(input.clone());
                        inst.tap_slots.insert(slot, input);
                    }
                    self.schedule(
                        now + Duration::from_millis(u64::from(ms)),
                        ScheduledKind::ReleaseTap { instance_id, slot },
                    );
                } else {
                    self.release_host_input(&input, host_sink, events);
                }
            }
            MacroHidAction::MouseMoveRel { dx, dy } => {
                if let Err(err) = host_sink.emit(HostInputEvent::MouseMoveRel { dx, dy }) {
                    events.host_errors.push(err);
                }
            }
            MacroHidAction::MouseWheel { delta_x, delta_y } => {
                if let Err(err) = host_sink.emit(HostInputEvent::MouseWheel { delta_x, delta_y }) {
                    events.host_errors.push(err);
                }
            }
            MacroHidAction::Delay { ms } => {
                if ms > 0 {
                    return Some(Duration::from_millis(u64::from(ms)));
                }
            }
        }
        None
    }

    fn execute_device_control(
        &mut self,
        rule_id: &str,
        action: MacroDeviceControlAction,
        device_exec: &mut dyn DevicePatchExecutor,
        events: &mut RuntimeEvents,
    ) {
        match action {
            MacroDeviceControlAction::SwitchProfile { profile_id } => {
                events.switch_profiles.push(profile_id);
            }
            MacroDeviceControlAction::DevicePatch {
                target,
                capability,
                selector,
                value,
            } => {
                let Some(surface) = find_matching_device(&target, &self.devices) else {
                    return;
                };
                let target_id = surface.logical_device.clone();
                let key = SettingKey::standard_with_selector(capability, selector);
                if device_exec.check_target(&target_id, &key) != TargetAvailability::Ready {
                    events.device_dispatches.push(DeviceControlDispatch {
                        rule_id: rule_id.to_owned(),
                        target: target_id,
                        key,
                        outcome: ApplyOutcome::not_executed("device target not ready"),
                    });
                    return;
                }
                let current = device_exec.read_verified(&target_id, &key).ok().flatten();
                let desired_value = match resolve_control_value(&value, current.as_ref()) {
                    Ok(v) => v,
                    Err(reason) => {
                        events.device_dispatches.push(DeviceControlDispatch {
                            rule_id: rule_id.to_owned(),
                            target: target_id,
                            key,
                            outcome: ApplyOutcome::not_executed(reason),
                        });
                        return;
                    }
                };
                let setting_value = match SettingValue::from_key_and_value(&key, &desired_value) {
                    Ok(sv) => sv,
                    Err(err) => {
                        events.device_dispatches.push(DeviceControlDispatch {
                            rule_id: rule_id.to_owned(),
                            target: target_id,
                            key,
                            outcome: ApplyOutcome::not_executed(format!("invalid value: {err}")),
                        });
                        return;
                    }
                };
                let outcome = device_exec.apply_setting(&target_id, &setting_value);
                if outcome.state == ApplyState::Verified
                    && let Some(verified) = outcome.verified_value.clone()
                {
                    let map_key = (target_id.clone(), key.clone());
                    if let Some(record) = self.takeovers.get_mut(&map_key) {
                        record.last_verified_value = verified;
                    } else if let Some(original) = current {
                        self.takeovers.insert(
                            map_key,
                            DeviceTakeoverRecord {
                                original_value: original,
                                last_verified_value: verified,
                            },
                        );
                    }
                }
                events.device_dispatches.push(DeviceControlDispatch {
                    rule_id: rule_id.to_owned(),
                    target: target_id,
                    key,
                    outcome,
                });
            }
        }
    }

    fn cancel_instance(
        &mut self,
        instance_id: u64,
        host_sink: &mut dyn HostInputSink,
        events: &mut RuntimeEvents,
    ) {
        let Some(mut inst) = self.active_instances.remove(&instance_id) else {
            return;
        };
        let mut to_release: Vec<CanonicalInputId> =
            inst.deferred_releases.drain(..).rev().collect();
        for held in inst.held_outputs.drain(..).rev() {
            if !to_release.contains(&held) {
                to_release.push(held);
            }
        }
        for (_, tap) in inst.tap_slots {
            if !to_release.contains(&tap) {
                to_release.push(tap);
            }
        }
        for input in to_release {
            self.release_host_input(&input, host_sink, events);
        }
    }

    fn press_host_input(
        &mut self,
        input: &CanonicalInputId,
        host_sink: &mut dyn HostInputSink,
        events: &mut RuntimeEvents,
    ) {
        let count = self.held_host_inputs.entry(input.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            let ev = if input.is_standard_mouse_button() {
                HostInputEvent::MouseDown(input.clone())
            } else {
                HostInputEvent::KeyDown(input.clone())
            };
            if let Err(err) = host_sink.emit(ev) {
                events.host_errors.push(err);
            }
        }
    }

    fn release_host_input(
        &mut self,
        input: &CanonicalInputId,
        host_sink: &mut dyn HostInputSink,
        events: &mut RuntimeEvents,
    ) {
        let Some(count) = self.held_host_inputs.get_mut(input) else {
            return;
        };
        if *count == 0 {
            return;
        }
        *count -= 1;
        if *count == 0 {
            self.held_host_inputs.remove(input);
            let ev = if input.is_standard_mouse_button() {
                HostInputEvent::MouseUp(input.clone())
            } else {
                HostInputEvent::KeyUp(input.clone())
            };
            match host_sink.emit(ev) {
                Ok(()) => events.released_inputs.push(input.clone()),
                Err(err) => events.host_errors.push(err),
            }
        }
    }

    fn schedule(&mut self, deadline: Instant, kind: ScheduledKind) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.deadline_queue.push(Reverse(ScheduledEvent {
            deadline,
            seq,
            kind,
        }));
    }

    fn prune_dead_events(&mut self) {
        self.deadline_queue.retain(|entry| {
            let id = match entry.0.kind {
                ScheduledKind::Step { instance_id }
                | ScheduledKind::ReleaseTap { instance_id, .. }
                | ScheduledKind::Repeat { instance_id } => instance_id,
            };
            self.active_instances.contains_key(&id)
        });
    }
}

fn resolve_control_value(
    value: &MacroControlValue,
    current: Option<&SettingValue>,
) -> Result<Value, String> {
    match value {
        MacroControlValue::Bool(b) => Ok(Value::Bool(*b)),
        MacroControlValue::Integer(n) => Ok(Value::Integer(*n)),
        MacroControlValue::Choice(choice) if choice == "toggle" => {
            match current.map(SettingValue::to_value) {
                Some(Value::Bool(b)) => Ok(Value::Bool(!b)),
                _ => Err("cannot toggle without verified boolean reading".into()),
            }
        }
        MacroControlValue::Choice(choice) => Ok(Value::Choice(choice.clone())),
        MacroControlValue::Delta { delta } => match current.map(SettingValue::to_value) {
            Some(Value::Integer(base)) => base
                .checked_add(*delta)
                .map(Value::Integer)
                .ok_or_else(|| "delta overflow".into()),
            Some(Value::HalfDecibel(base)) => i64::from(base)
                .checked_add(*delta)
                .and_then(|v| i8::try_from(v).ok())
                .map(Value::HalfDecibel)
                .ok_or_else(|| "half-decibel delta overflow".into()),
            _ => Err("cannot apply delta without verified numeric reading".into()),
        },
    }
}
