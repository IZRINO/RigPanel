//! ADR 0016 `ExecutionPlanner` implementing the exact routing table across
//! all four `ExecutionPreference` values and action kinds, with strict
//! no-silent-fallback guarantees.

use super::DevicePatchExecutor;
use super::resolver::{OnlineDeviceSurface, ResolvedRule, RuleBindingState};
use crate::profiles::{ApplyOutcome, ApplyState};
use rigpanel_plugin_api::{
    CapabilityError, CapabilityId, DeviceTargetMatcher, ExecutionPreference, LogicalDeviceId,
    MACRO_IR_VERSION, MacroAction, MacroDeviceControlAction, MacroRule, OnboardMacroIr,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleActionKind {
    PureDeviceControl,
    PureHid,
    Mixed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendBadge {
    OnboardFirmware,
    DeviceControl,
    HostSimulation,
    HostAndDeviceControl,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OnboardIncompatibility {
    ModifiersOrLayerUnsupported,
    ContainsNonHidActions,
    NoOnboardCapability,
    MissingOnboardGrant,
    SpecExceeded(CapabilityError),
    TargetOfflineOrUnverified,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockReason {
    CrossDeviceNotOnboard,
    HostInjectionDisabled,
    MixedRequiresHostFallback,
    OnboardUnavailable(OnboardIncompatibility),
    HostFallbackNotAllowed(OnboardIncompatibility),
    DeviceTargetUnavailable(LogicalDeviceId),
    DeviceTargetUnauthorized(LogicalDeviceId),
    CapabilityUnsupported {
        device: LogicalDeviceId,
        capability: CapabilityId,
    },
    NoMatchingDeviceTarget,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionRoute {
    OnboardFirmware {
        target: LogicalDeviceId,
        ir: OnboardMacroIr,
    },
    DeviceControl {
        targets: Vec<LogicalDeviceId>,
    },
    HostOs,
    HostAndDeviceControl {
        targets: Vec<LogicalDeviceId>,
    },
}

impl ExecutionRoute {
    pub const fn badge(&self) -> BackendBadge {
        match self {
            Self::OnboardFirmware { .. } => BackendBadge::OnboardFirmware,
            Self::DeviceControl { .. } => BackendBadge::DeviceControl,
            Self::HostOs => BackendBadge::HostSimulation,
            Self::HostAndDeviceControl { .. } => BackendBadge::HostAndDeviceControl,
        }
    }

    pub const fn uses_host_os(&self) -> bool {
        matches!(self, Self::HostOs | Self::HostAndDeviceControl { .. })
    }

    pub const fn requires_anti_cheat_disclaimer(&self) -> bool {
        self.uses_host_os()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlannedOutcome {
    Planned(ExecutionRoute),
    Blocked(BlockReason),
}

/// Returned after an `OnboardFirmware` compile/write attempt fails.
/// Strictly NEVER recommends or triggers fallback to `HostOSBackend`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OnboardFailureAction {
    pub error: CapabilityError,
    pub fallback_to_host: bool,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlannerPolicy {
    /// Preference used when a rule does not declare an explicit `preference`.
    /// Defaults to `OnboardOnly` (never silently defaults to host injection).
    pub default_preference: ExecutionPreference,
    /// Required for `PreferOnboard` to route to `HostOSBackend` when no
    /// compatible onboard target is available. Never enables fallback after an
    /// onboard compile or write failure, and never overrides `OnboardOnly`.
    pub allow_host_fallback_on_prefer_onboard: bool,
    /// For `HostFallbackAllowed` pure-HID rules, route to `OnboardFirmware`
    /// when a compatible authorized target is present.
    pub explicit_onboard_when_host_allowed: bool,
}

impl Default for PlannerPolicy {
    fn default() -> Self {
        Self {
            default_preference: ExecutionPreference::OnboardOnly,
            allow_host_fallback_on_prefer_onboard: false,
            explicit_onboard_when_host_allowed: false,
        }
    }
}

pub fn classify_actions(actions: &[MacroAction]) -> RuleActionKind {
    let mut has_hid = false;
    let mut has_device_control = false;
    let mut has_layer = false;
    for action in actions {
        match action {
            MacroAction::Hid(_) => has_hid = true,
            MacroAction::DeviceControl(_) => has_device_control = true,
            MacroAction::Layer(_) => has_layer = true,
        }
    }
    if has_layer {
        return RuleActionKind::Mixed;
    }
    match (has_hid, has_device_control) {
        (true, false) => RuleActionKind::PureHid,
        (false, true) => RuleActionKind::PureDeviceControl,
        _ => RuleActionKind::Mixed,
    }
}

/// Extract the pure-HID `OnboardMacroIr` subset from a `MacroRule`.
pub fn to_onboard_macro_ir(rule: &MacroRule) -> Result<OnboardMacroIr, OnboardIncompatibility> {
    if !rule.modifiers.is_empty() || rule.layer.is_some() {
        return Err(OnboardIncompatibility::ModifiersOrLayerUnsupported);
    }
    let mut events = Vec::with_capacity(rule.actions.len());
    for action in &rule.actions {
        match action {
            MacroAction::Hid(hid) => events.push(hid.clone()),
            MacroAction::Layer(_) | MacroAction::DeviceControl(_) => {
                return Err(OnboardIncompatibility::ContainsNonHidActions);
            }
        }
    }
    Ok(OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: rule.trigger_mode,
        repeat_interval_ms: rule.repeat_interval_ms,
        repeat_count: rule.repeat_count,
        events,
    })
}

pub struct ExecutionPlanner;

impl ExecutionPlanner {
    pub fn plan_rule(
        rule: &MacroRule,
        devices: &[OnlineDeviceSurface],
        trigger_sources: &[LogicalDeviceId],
        policy: PlannerPolicy,
    ) -> PlannedOutcome {
        let preference = rule.preference.unwrap_or(policy.default_preference);
        match classify_actions(&rule.actions) {
            RuleActionKind::PureDeviceControl => match preference {
                ExecutionPreference::OnboardOnly => {
                    PlannedOutcome::Blocked(BlockReason::CrossDeviceNotOnboard)
                }
                ExecutionPreference::DeviceControlOnly
                | ExecutionPreference::PreferOnboard
                | ExecutionPreference::HostFallbackAllowed => {
                    match resolve_device_control_targets(&rule.actions, devices) {
                        Ok(targets) => {
                            PlannedOutcome::Planned(ExecutionRoute::DeviceControl { targets })
                        }
                        Err(reason) => PlannedOutcome::Blocked(reason),
                    }
                }
            },
            RuleActionKind::PureHid => match preference {
                ExecutionPreference::DeviceControlOnly => {
                    PlannedOutcome::Blocked(BlockReason::HostInjectionDisabled)
                }
                ExecutionPreference::OnboardOnly => {
                    match find_onboard_candidate(rule, devices, trigger_sources) {
                        Ok((target, ir)) => {
                            PlannedOutcome::Planned(ExecutionRoute::OnboardFirmware { target, ir })
                        }
                        Err(incompat) => {
                            PlannedOutcome::Blocked(BlockReason::OnboardUnavailable(incompat))
                        }
                    }
                }
                ExecutionPreference::PreferOnboard => {
                    match find_onboard_candidate(rule, devices, trigger_sources) {
                        Ok((target, ir)) => {
                            PlannedOutcome::Planned(ExecutionRoute::OnboardFirmware { target, ir })
                        }
                        Err(incompat) => {
                            if policy.allow_host_fallback_on_prefer_onboard {
                                PlannedOutcome::Planned(ExecutionRoute::HostOs)
                            } else {
                                PlannedOutcome::Blocked(BlockReason::HostFallbackNotAllowed(
                                    incompat,
                                ))
                            }
                        }
                    }
                }
                ExecutionPreference::HostFallbackAllowed => {
                    if policy.explicit_onboard_when_host_allowed
                        && let Ok((target, ir)) =
                            find_onboard_candidate(rule, devices, trigger_sources)
                    {
                        PlannedOutcome::Planned(ExecutionRoute::OnboardFirmware { target, ir })
                    } else {
                        PlannedOutcome::Planned(ExecutionRoute::HostOs)
                    }
                }
            },
            RuleActionKind::Mixed => match preference {
                ExecutionPreference::HostFallbackAllowed => {
                    match resolve_device_control_targets(&rule.actions, devices) {
                        Ok(targets) => {
                            PlannedOutcome::Planned(ExecutionRoute::HostAndDeviceControl {
                                targets,
                            })
                        }
                        Err(reason) => PlannedOutcome::Blocked(reason),
                    }
                }
                ExecutionPreference::OnboardOnly
                | ExecutionPreference::PreferOnboard
                | ExecutionPreference::DeviceControlOnly => {
                    PlannedOutcome::Blocked(BlockReason::MixedRequiresHostFallback)
                }
            },
        }
    }

    /// Enforce ADR 0016's strict rule: if onboard compile or write fails, stop
    /// and report the error — never fall back silently to `HostOSBackend`.
    pub fn handle_onboard_failure(
        route: &ExecutionRoute,
        error: CapabilityError,
    ) -> OnboardFailureAction {
        debug_assert!(matches!(route, ExecutionRoute::OnboardFirmware { .. }));
        OnboardFailureAction {
            error,
            fallback_to_host: false,
            message: format!(
                "onboard macro compile/write failed ({error}); refusing fallback to HostOSBackend"
            ),
        }
    }
}

fn find_onboard_candidate(
    rule: &MacroRule,
    devices: &[OnlineDeviceSurface],
    trigger_sources: &[LogicalDeviceId],
) -> Result<(LogicalDeviceId, OnboardMacroIr), OnboardIncompatibility> {
    let ir = to_onboard_macro_ir(rule)?;
    let candidates: Vec<&OnlineDeviceSurface> = if trigger_sources.is_empty() {
        devices.iter().collect()
    } else {
        devices
            .iter()
            .filter(|device| trigger_sources.contains(&device.logical_device))
            .collect()
    };
    if candidates.is_empty() {
        return Err(OnboardIncompatibility::TargetOfflineOrUnverified);
    }

    let mut first_error = None;
    for device in candidates {
        if !device.connected || !device.verified {
            first_error.get_or_insert(OnboardIncompatibility::TargetOfflineOrUnverified);
            continue;
        }
        let Some(spec) = device.onboard_macro.as_ref() else {
            first_error.get_or_insert(OnboardIncompatibility::NoOnboardCapability);
            continue;
        };
        if let Err(err) = ir.validate_against(spec) {
            first_error.get_or_insert(OnboardIncompatibility::SpecExceeded(err));
            continue;
        }
        if !device.permissions.onboard {
            first_error.get_or_insert(OnboardIncompatibility::MissingOnboardGrant);
            continue;
        }
        return Ok((device.logical_device.clone(), ir));
    }

    Err(first_error.unwrap_or(OnboardIncompatibility::NoOnboardCapability))
}

/// Outcome of explicitly flashing a single `OnboardFirmware`-planned rule.
/// Any failure populates `failure_action` with `fallback_to_host == false`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OnboardFlashResult {
    pub rule_id: String,
    pub target: LogicalDeviceId,
    pub slot: u16,
    pub outcome: ApplyOutcome,
    pub failure_action: Option<OnboardFailureAction>,
}

/// Flash one `ExecutionRoute::OnboardFirmware` rule through `executor`.
/// On ANY validation or write failure, calls
/// [`ExecutionPlanner::handle_onboard_failure`] and strictly refuses fallback
/// to `HostOSBackend`.
pub fn flash_onboard_rule(
    rule_id: &str,
    route: &ExecutionRoute,
    slot: u16,
    executor: &mut dyn DevicePatchExecutor,
) -> Result<OnboardFlashResult, OnboardFailureAction> {
    let ExecutionRoute::OnboardFirmware { target, ir } = route else {
        return Err(OnboardFailureAction {
            error: CapabilityError::UnsupportedOperation,
            fallback_to_host: false,
            message: "only onboard firmware routes may be flashed".into(),
        });
    };
    if let Err(err) = ir.validate_standalone() {
        return Err(ExecutionPlanner::handle_onboard_failure(route, err));
    }
    let outcome = executor.apply_onboard_macro(target, slot, ir);
    let failure_action = match outcome.state {
        ApplyState::Verified => None,
        ApplyState::UnverifiedNotRestored => Some(ExecutionPlanner::handle_onboard_failure(
            route,
            CapabilityError::Unconfirmed,
        )),
        ApplyState::NotExecuted => Some(ExecutionPlanner::handle_onboard_failure(
            route,
            CapabilityError::WorkerFailed,
        )),
    };
    Ok(OnboardFlashResult {
        rule_id: rule_id.to_owned(),
        target: target.clone(),
        slot,
        outcome,
        failure_action,
    })
}

/// Flash all active `OnboardFirmware` rules returned by `BindingResolver`.
/// Non-onboard rules are skipped untouched; failed flashes never fall back to
/// `HostOSBackend`.
pub fn apply_onboard_rules(
    resolved: &[ResolvedRule],
    slot_for: impl Fn(&str) -> Option<u16>,
    executor: &mut dyn DevicePatchExecutor,
) -> Vec<OnboardFlashResult> {
    let mut results = Vec::new();
    for rule in resolved {
        let RuleBindingState::Active { route } = &rule.state else {
            continue;
        };
        let ExecutionRoute::OnboardFirmware { target, .. } = route else {
            continue;
        };
        let Some(slot) = slot_for(&rule.rule_id) else {
            let failure_action = ExecutionPlanner::handle_onboard_failure(
                route,
                CapabilityError::ConstraintViolation,
            );
            results.push(OnboardFlashResult {
                rule_id: rule.rule_id.clone(),
                target: target.clone(),
                slot: 0,
                outcome: ApplyOutcome::not_executed("missing onboard macro slot assignment"),
                failure_action: Some(failure_action),
            });
            continue;
        };
        match flash_onboard_rule(&rule.rule_id, route, slot, executor) {
            Ok(result) => results.push(result),
            Err(failure_action) => results.push(OnboardFlashResult {
                rule_id: rule.rule_id.clone(),
                target: target.clone(),
                slot,
                outcome: ApplyOutcome::not_executed(failure_action.message.clone()),
                failure_action: Some(failure_action),
            }),
        }
    }
    results
}

fn resolve_device_control_targets(
    actions: &[MacroAction],
    devices: &[OnlineDeviceSurface],
) -> Result<Vec<LogicalDeviceId>, BlockReason> {
    let mut resolved = Vec::new();
    for action in actions {
        let MacroAction::DeviceControl(MacroDeviceControlAction::DevicePatch {
            target,
            capability,
            ..
        }) = action
        else {
            continue;
        };
        let matched =
            find_matching_device(target, devices).ok_or(BlockReason::NoMatchingDeviceTarget)?;
        if !matched.connected || !matched.verified {
            return Err(BlockReason::DeviceTargetUnavailable(
                matched.logical_device.clone(),
            ));
        }
        if !matched.available_capabilities.contains(capability) {
            return Err(BlockReason::CapabilityUnsupported {
                device: matched.logical_device.clone(),
                capability: *capability,
            });
        }
        if !matched.permissions.adjust && !matched.permissions.onboard {
            return Err(BlockReason::DeviceTargetUnauthorized(
                matched.logical_device.clone(),
            ));
        }
        if !resolved.contains(&matched.logical_device) {
            resolved.push(matched.logical_device.clone());
        }
    }
    Ok(resolved)
}

pub(crate) fn find_matching_device<'a>(
    matcher: &DeviceTargetMatcher,
    devices: &'a [OnlineDeviceSurface],
) -> Option<&'a OnlineDeviceSurface> {
    devices.iter().find(|device| {
        if let Some(logical_id) = &matcher.logical_device_id
            && &device.logical_device != logical_id
        {
            return false;
        }
        if let Some(plugin_id) = matcher.plugin_id.as_deref()
            && device.logical_device.plugin_id != plugin_id
        {
            return false;
        }
        if let Some(category) = matcher.category
            && device.category != category
        {
            return false;
        }
        true
    })
}
