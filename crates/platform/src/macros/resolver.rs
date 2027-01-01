//! `BindingResolver`: intersects each rule's canonical trigger/modifier inputs
//! with currently online `[input_surface]` declarations and standard HID
//! observation sets, degrading missing keys cleanly to `Dormant` without
//! blocking sibling `Active` rules.

use super::planner::{
    BackendBadge, BlockReason, ExecutionPlanner, ExecutionRoute, PlannedOutcome, PlannerPolicy,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityId, DeviceCategory, InputSurfaceSpec, LogicalDeviceId,
    MacroProgram, OnboardMacroSpec, PhysicalDeviceKey,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BindingPermissions {
    pub read: bool,
    pub adjust: bool,
    pub onboard: bool,
}

#[derive(Clone, Debug)]
pub struct OnlineDeviceSurface {
    pub logical_device: LogicalDeviceId,
    pub physical_key: PhysicalDeviceKey,
    pub category: DeviceCategory,
    pub connected: bool,
    pub verified: bool,
    pub permissions: BindingPermissions,
    pub available_capabilities: BTreeSet<CapabilityId>,
    pub input_surface: Option<InputSurfaceSpec>,
    pub onboard_macro: Option<OnboardMacroSpec>,
}

impl OnlineDeviceSurface {
    pub fn provides_input(&self, input: &CanonicalInputId) -> bool {
        self.connected
            && self
                .input_surface
                .as_ref()
                .and_then(|surface| surface.trigger(input))
                .is_some()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuspendReason {
    GlobalPause,
    ForegroundPolicy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleBindingState {
    Active { route: ExecutionRoute },
    Dormant { missing_input: CanonicalInputId },
    Blocked { reason: BlockReason },
    Suspended { reason: SuspendReason },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedRule {
    pub rule_id: String,
    pub state: RuleBindingState,
    pub trigger_sources: Vec<LogicalDeviceId>,
    pub route: Option<ExecutionRoute>,
    pub badge: Option<BackendBadge>,
    pub anti_cheat_disclaimer_required: bool,
}

#[derive(Clone, Debug)]
pub struct ResolverContext {
    pub devices: Vec<OnlineDeviceSurface>,
    pub has_standard_keyboard: bool,
    pub has_standard_mouse: bool,
    pub planner_policy: PlannerPolicy,
    pub global_paused: bool,
    pub foreground_paused: bool,
}

impl Default for ResolverContext {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            has_standard_keyboard: true,
            has_standard_mouse: true,
            planner_policy: PlannerPolicy::default(),
            global_paused: false,
            foreground_paused: false,
        }
    }
}

/// Returns `true` for standard USB HID keyboard, mouse, wheel, and media
/// inputs observed via read-only OS `Raw Input`. Extended inputs (`mouse_aux:*`,
/// `device_aux:*`, `encoder_*`) require explicit `[input_surface]` declaration.
pub fn is_standard_hid_input(input: &CanonicalInputId) -> bool {
    input.extended_kind().is_none()
}

pub struct BindingResolver;

impl BindingResolver {
    /// Resolve every rule in `program` independently. A missing physical input
    /// marks only that rule `Dormant` and never errors or blocks sibling rules.
    pub fn resolve(program: &MacroProgram, ctx: &ResolverContext) -> Vec<ResolvedRule> {
        program
            .rules
            .iter()
            .map(|rule| {
                if let Some(missing) = first_missing_input(&rule.trigger, &rule.modifiers, ctx) {
                    return ResolvedRule {
                        rule_id: rule.id.clone(),
                        state: RuleBindingState::Dormant {
                            missing_input: missing,
                        },
                        trigger_sources: Vec::new(),
                        route: None,
                        badge: None,
                        anti_cheat_disclaimer_required: false,
                    };
                }

                let trigger_sources: Vec<LogicalDeviceId> = ctx
                    .devices
                    .iter()
                    .filter(|device| device.provides_input(&rule.trigger))
                    .map(|device| device.logical_device.clone())
                    .collect();

                match ExecutionPlanner::plan_rule(
                    rule,
                    &ctx.devices,
                    &trigger_sources,
                    ctx.planner_policy,
                ) {
                    PlannedOutcome::Blocked(reason) => ResolvedRule {
                        rule_id: rule.id.clone(),
                        state: RuleBindingState::Blocked { reason },
                        trigger_sources,
                        route: None,
                        badge: None,
                        anti_cheat_disclaimer_required: false,
                    },
                    PlannedOutcome::Planned(route) => {
                        let badge = Some(route.badge());
                        let disclaimer = route.requires_anti_cheat_disclaimer();
                        let state = if ctx.global_paused {
                            RuleBindingState::Suspended {
                                reason: SuspendReason::GlobalPause,
                            }
                        } else if ctx.foreground_paused && route.uses_host_os() {
                            RuleBindingState::Suspended {
                                reason: SuspendReason::ForegroundPolicy,
                            }
                        } else {
                            RuleBindingState::Active {
                                route: route.clone(),
                            }
                        };
                        ResolvedRule {
                            rule_id: rule.id.clone(),
                            state,
                            trigger_sources,
                            route: Some(route),
                            badge,
                            anti_cheat_disclaimer_required: disclaimer,
                        }
                    }
                }
            })
            .collect()
    }
}

fn first_missing_input(
    trigger: &CanonicalInputId,
    modifiers: &[CanonicalInputId],
    ctx: &ResolverContext,
) -> Option<CanonicalInputId> {
    std::iter::once(trigger)
        .chain(modifiers.iter())
        .find(|input| !input_is_available(input, ctx))
        .cloned()
}

fn input_is_available(input: &CanonicalInputId, ctx: &ResolverContext) -> bool {
    if ctx
        .devices
        .iter()
        .any(|device| device.provides_input(input))
    {
        return true;
    }
    if !is_standard_hid_input(input) {
        return false;
    }
    if input.is_standard_mouse() {
        ctx.has_standard_mouse
    } else {
        ctx.has_standard_keyboard
    }
}
