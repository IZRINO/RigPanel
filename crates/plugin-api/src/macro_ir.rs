//! Unified pure-data Macro IR (`MacroProgram`), device `[onboard_macro]`
//! capabilities, and trigger binding values (Manifest v4 / ADR 0016).

use crate::model::{valid_model_element_id, valid_single_line_text};
use crate::{
    CanonicalInputId, CapabilityError, CapabilityId, DeviceCategory, LogicalDeviceId,
    PatchSelector, ReadbackRule, valid_plugin_id,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MACRO_IR_VERSION: u16 = 1;
pub const MAX_MACRO_RULES: usize = 128;
pub const MAX_MACRO_ACTIONS_PER_RULE: usize = 256;
pub const MAX_MACRO_MODIFIERS: usize = 8;
pub const MAX_ONBOARD_MACRO_SLOTS: u16 = 64;
pub const MAX_ONBOARD_MACRO_EVENTS: u16 = 512;
pub const MAX_ONBOARD_MACRO_IR_EVENTS: usize = MAX_ONBOARD_MACRO_EVENTS as usize * 2;

const MAX_MACRO_NAME_CHARS: usize = 64;
const MAX_MACRO_DESC_CHARS: usize = 240;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroTriggerMode {
    OnceOnPress,
    HoldRepeat,
    ToggleRepeat,
    ToggleAnyKey,
    RepeatCount,
    WhileHeld,
    OnRelease,
}

impl MacroTriggerMode {
    pub const fn is_repeating(self) -> bool {
        matches!(
            self,
            Self::HoldRepeat | Self::ToggleRepeat | Self::ToggleAnyKey
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPreference {
    OnboardOnly,
    PreferOnboard,
    DeviceControlOnly,
    HostFallbackAllowed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroOpKind {
    KeyDown,
    KeyUp,
    KeyTap,
    MouseDown,
    MouseUp,
    MouseClick,
    MouseMoveRel,
    MouseWheel,
    Delay,
}

/// Static capability profile declared in Manifest v4 `[onboard_macro]`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardMacroSpec {
    pub supported_ops: Vec<MacroOpKind>,
    pub supported_triggers: Vec<MacroTriggerMode>,
    pub max_slots: u16,
    pub max_events_per_slot: u16,
    pub delay_granularity_ms: u32,
    pub max_delay_ms: u32,
    pub readback: ReadbackRule,
}

impl OnboardMacroSpec {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.supported_ops.is_empty()
            || self.supported_triggers.is_empty()
            || !(1..=MAX_ONBOARD_MACRO_SLOTS).contains(&self.max_slots)
            || !(1..=MAX_ONBOARD_MACRO_EVENTS).contains(&self.max_events_per_slot)
            || self.delay_granularity_ms == 0
            || self.max_delay_ms < self.delay_granularity_ms
            || !matches!(
                self.readback,
                ReadbackRule::Exact | ReadbackRule::Normalized
            )
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if has_duplicates(&self.supported_ops) || has_duplicates(&self.supported_triggers) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

fn has_duplicates<T: Eq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].contains(item))
}

fn validate_repeat_and_delay(
    trigger_mode: MacroTriggerMode,
    repeat_interval_ms: Option<u32>,
    repeat_count: Option<u16>,
    total_delay_ms: u64,
) -> Result<(), CapabilityError> {
    if trigger_mode == MacroTriggerMode::RepeatCount {
        if !repeat_count.is_some_and(|count| count > 0) {
            return Err(CapabilityError::ConstraintViolation);
        }
    } else if repeat_count.is_some() {
        return Err(CapabilityError::ConstraintViolation);
    }
    if trigger_mode.is_repeating() && repeat_interval_ms.unwrap_or(0) == 0 && total_delay_ms == 0 {
        return Err(CapabilityError::ConstraintViolation);
    }
    Ok(())
}

fn validate_hid_action_pairing<'a>(
    actions: impl IntoIterator<Item = &'a MacroHidAction>,
) -> Result<(), CapabilityError> {
    let mut held_keys = BTreeSet::new();
    let mut held_mouse = BTreeSet::new();
    for action in actions {
        match action {
            MacroHidAction::KeyDown { input } => {
                if !held_keys.insert(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::KeyUp { input } => {
                if !held_keys.remove(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::KeyTap { input, .. } => {
                if held_keys.contains(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::MouseDown { input } => {
                if !held_mouse.insert(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::MouseUp { input } => {
                if !held_mouse.remove(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::MouseClick { input, .. } => {
                if held_mouse.contains(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            MacroHidAction::MouseMoveRel { .. }
            | MacroHidAction::MouseWheel { .. }
            | MacroHidAction::Delay { .. } => {}
        }
    }
    if !held_keys.is_empty() || !held_mouse.is_empty() {
        return Err(CapabilityError::ConstraintViolation);
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceTargetMatcher {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_device_id: Option<LogicalDeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<DeviceCategory>,
}

impl DeviceTargetMatcher {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.logical_device_id.is_none() && self.plugin_id.is_none() && self.category.is_none() {
            return Err(CapabilityError::ConstraintViolation);
        }
        if let Some(id) = &self.logical_device_id {
            id.validate()
                .map_err(|_| CapabilityError::ConstraintViolation)?;
        }
        if let Some(id) = self.plugin_id.as_deref()
            && !valid_plugin_id(id)
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroHidAction {
    KeyDown {
        input: CanonicalInputId,
    },
    KeyUp {
        input: CanonicalInputId,
    },
    KeyTap {
        input: CanonicalInputId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
    },
    MouseDown {
        input: CanonicalInputId,
    },
    MouseUp {
        input: CanonicalInputId,
    },
    MouseClick {
        input: CanonicalInputId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
    },
    MouseMoveRel {
        dx: i16,
        dy: i16,
    },
    MouseWheel {
        #[serde(default)]
        delta_x: i16,
        #[serde(default)]
        delta_y: i16,
    },
    Delay {
        ms: u32,
    },
}

impl MacroHidAction {
    pub const fn op_kind(&self) -> MacroOpKind {
        match self {
            Self::KeyDown { .. } => MacroOpKind::KeyDown,
            Self::KeyUp { .. } => MacroOpKind::KeyUp,
            Self::KeyTap { .. } => MacroOpKind::KeyTap,
            Self::MouseDown { .. } => MacroOpKind::MouseDown,
            Self::MouseUp { .. } => MacroOpKind::MouseUp,
            Self::MouseClick { .. } => MacroOpKind::MouseClick,
            Self::MouseMoveRel { .. } => MacroOpKind::MouseMoveRel,
            Self::MouseWheel { .. } => MacroOpKind::MouseWheel,
            Self::Delay { .. } => MacroOpKind::Delay,
        }
    }

    pub const fn delay_ms(&self) -> u32 {
        match self {
            Self::Delay { ms } => *ms,
            Self::KeyTap {
                hold_ms: Some(ms), ..
            }
            | Self::MouseClick {
                hold_ms: Some(ms), ..
            } => *ms,
            _ => 0,
        }
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        match self {
            Self::KeyDown { input } | Self::KeyUp { input } | Self::KeyTap { input, .. } => {
                if !CanonicalInputId::is_valid(input.as_str()) {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::MouseDown { input }
            | Self::MouseUp { input }
            | Self::MouseClick { input, .. } => {
                if !input.is_standard_mouse_button() {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::MouseMoveRel { dx, dy } => {
                if *dx == 0 && *dy == 0 {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::MouseWheel { delta_x, delta_y } => {
                if *delta_x == 0 && *delta_y == 0 {
                    return Err(CapabilityError::ConstraintViolation);
                }
            }
            Self::Delay { .. } => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroLayerAction {
    LayerMomentary { layer: u16 },
    LayerToggle { layer: u16 },
    LayerSet { layer: u16 },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MacroControlValue {
    Bool(bool),
    Integer(i64),
    Choice(String),
    Delta { delta: i64 },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroDeviceControlAction {
    DevicePatch {
        target: DeviceTargetMatcher,
        capability: CapabilityId,
        #[serde(default)]
        selector: Option<PatchSelector>,
        value: MacroControlValue,
    },
    SwitchProfile {
        profile_id: String,
    },
}

impl MacroDeviceControlAction {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        match self {
            Self::DevicePatch {
                target, selector, ..
            } => {
                target.validate()?;
                if let Some(selector) = selector {
                    selector.validate()?;
                }
                Ok(())
            }
            Self::SwitchProfile { profile_id } => {
                if !valid_model_element_id(profile_id) {
                    return Err(CapabilityError::ConstraintViolation);
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MacroAction {
    Hid(MacroHidAction),
    Layer(MacroLayerAction),
    DeviceControl(MacroDeviceControlAction),
}

impl MacroAction {
    pub const fn delay_ms(&self) -> u32 {
        match self {
            Self::Hid(action) => action.delay_ms(),
            Self::Layer(_) | Self::DeviceControl(_) => 0,
        }
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        match self {
            Self::Hid(action) => action.validate(),
            Self::Layer(_) => Ok(()),
            Self::DeviceControl(action) => action.validate(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroRule {
    pub id: String,
    pub name: String,
    pub trigger: CanonicalInputId,
    #[serde(default)]
    pub modifiers: Vec<CanonicalInputId>,
    #[serde(default)]
    pub layer: Option<u16>,
    pub trigger_mode: MacroTriggerMode,
    #[serde(default)]
    pub repeat_interval_ms: Option<u32>,
    #[serde(default)]
    pub repeat_count: Option<u16>,
    #[serde(default)]
    pub preference: Option<ExecutionPreference>,
    pub actions: Vec<MacroAction>,
}

impl MacroRule {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_element_id(&self.id)
            || !valid_single_line_text(&self.name, MAX_MACRO_NAME_CHARS)
            || !CanonicalInputId::is_valid(self.trigger.as_str())
            || self.modifiers.len() > MAX_MACRO_MODIFIERS
            || has_duplicates(&self.modifiers)
            || self
                .modifiers
                .iter()
                .any(|m| !CanonicalInputId::is_valid(m.as_str()))
            || self.actions.is_empty()
            || self.actions.len() > MAX_MACRO_ACTIONS_PER_RULE
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        let mut total_delay_ms = 0_u64;
        for action in &self.actions {
            action.validate()?;
            total_delay_ms = total_delay_ms.saturating_add(u64::from(action.delay_ms()));
        }
        validate_hid_action_pairing(self.actions.iter().filter_map(|action| match action {
            MacroAction::Hid(hid) => Some(hid),
            MacroAction::Layer(_) | MacroAction::DeviceControl(_) => None,
        }))?;
        validate_repeat_and_delay(
            self.trigger_mode,
            self.repeat_interval_ms,
            self.repeat_count,
            total_delay_ms,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroProgram {
    pub ir_version: u16,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub rules: Vec<MacroRule>,
}

impl MacroProgram {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.ir_version != MACRO_IR_VERSION
            || !valid_single_line_text(&self.name, MAX_MACRO_NAME_CHARS)
            || self
                .description
                .as_deref()
                .is_some_and(|text| !valid_single_line_text(text, MAX_MACRO_DESC_CHARS))
            || self.rules.is_empty()
            || self.rules.len() > MAX_MACRO_RULES
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        for (index, rule) in self.rules.iter().enumerate() {
            rule.validate()?;
            if self.rules[..index]
                .iter()
                .any(|previous| previous.id == rule.id)
            {
                return Err(CapabilityError::ConstraintViolation);
            }
        }
        Ok(())
    }
}

/// Onboard-compilable pure HID subset handed to device plugins via v4 `encode`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardMacroIr {
    pub ir_version: u16,
    pub trigger_mode: MacroTriggerMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_interval_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_count: Option<u16>,
    pub events: Vec<MacroHidAction>,
}

impl OnboardMacroIr {
    /// Validate an onboard macro IR without a device-specific `[onboard_macro]`
    /// spec (used by schema validation and Luau boundary decoding).
    pub fn validate_standalone(&self) -> Result<(), CapabilityError> {
        if self.ir_version != MACRO_IR_VERSION
            || self.events.is_empty()
            || self.events.len() > MAX_ONBOARD_MACRO_IR_EVENTS
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        let mut total_delay_ms = 0_u64;
        for event in &self.events {
            event.validate()?;
            total_delay_ms = total_delay_ms.saturating_add(u64::from(event.delay_ms()));
        }
        validate_hid_action_pairing(&self.events)?;
        validate_repeat_and_delay(
            self.trigger_mode,
            self.repeat_interval_ms,
            self.repeat_count,
            total_delay_ms,
        )
    }

    pub fn validate_against(&self, spec: &OnboardMacroSpec) -> Result<(), CapabilityError> {
        spec.validate()?;
        self.validate_standalone()?;
        let max_steps = usize::from(spec.max_events_per_slot);
        if !spec.supported_triggers.contains(&self.trigger_mode) {
            return Err(CapabilityError::ConstraintViolation);
        }
        let max_delay = u64::from(spec.max_delay_ms);
        let mut expanded_steps = 0usize;
        let mut pending_delay = 0u64;
        for event in &self.events {
            if !spec.supported_ops.contains(&event.op_kind()) {
                return Err(CapabilityError::ConstraintViolation);
            }
            match event {
                MacroHidAction::Delay { ms }
                | MacroHidAction::KeyTap {
                    hold_ms: Some(ms), ..
                }
                | MacroHidAction::MouseClick {
                    hold_ms: Some(ms), ..
                } if *ms > spec.max_delay_ms || !ms.is_multiple_of(spec.delay_granularity_ms) => {
                    return Err(CapabilityError::ConstraintViolation);
                }
                _ => {}
            }
            match event {
                MacroHidAction::KeyTap { hold_ms, .. }
                | MacroHidAction::MouseClick { hold_ms, .. } => {
                    expanded_steps += 2;
                    pending_delay = 0;
                    if u64::from(hold_ms.unwrap_or(0)) > max_delay {
                        return Err(CapabilityError::ConstraintViolation);
                    }
                }
                MacroHidAction::Delay { ms } => {
                    if *ms > 0 {
                        if expanded_steps == 0 {
                            expanded_steps = 1;
                            pending_delay = u64::from(*ms);
                        } else {
                            pending_delay = pending_delay.saturating_add(u64::from(*ms));
                        }
                        if pending_delay > max_delay {
                            return Err(CapabilityError::ConstraintViolation);
                        }
                    }
                }
                _ => {
                    expanded_steps += 1;
                    pending_delay = 0;
                }
            }
            if expanded_steps > max_steps {
                return Err(CapabilityError::ConstraintViolation);
            }
        }
        if expanded_steps == 0 || self.normalize().events.len() > max_steps.saturating_mul(2) {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(())
    }

    /// Canonical form used by `ReadbackRule::Normalized`: expands taps/clicks
    /// into explicit down/up pairs, merges consecutive delays, removes zero
    /// delays, and normalizes `repeat_interval_ms: Some(0)` to `None`.
    pub fn normalize(&self) -> Self {
        let mut expanded = Vec::with_capacity(self.events.len());
        let push_delay = |out: &mut Vec<MacroHidAction>, ms: u32| {
            if ms == 0 {
                return;
            }
            if let Some(MacroHidAction::Delay { ms: previous }) = out.last_mut() {
                *previous = previous.saturating_add(ms);
            } else {
                out.push(MacroHidAction::Delay { ms });
            }
        };
        for event in &self.events {
            match event {
                MacroHidAction::KeyTap { input, hold_ms } => {
                    expanded.push(MacroHidAction::KeyDown {
                        input: input.clone(),
                    });
                    if let Some(ms) = hold_ms {
                        push_delay(&mut expanded, *ms);
                    }
                    expanded.push(MacroHidAction::KeyUp {
                        input: input.clone(),
                    });
                }
                MacroHidAction::MouseClick { input, hold_ms } => {
                    expanded.push(MacroHidAction::MouseDown {
                        input: input.clone(),
                    });
                    if let Some(ms) = hold_ms {
                        push_delay(&mut expanded, *ms);
                    }
                    expanded.push(MacroHidAction::MouseUp {
                        input: input.clone(),
                    });
                }
                MacroHidAction::Delay { ms } => push_delay(&mut expanded, *ms),
                other => expanded.push(other.clone()),
            }
        }
        Self {
            ir_version: self.ir_version,
            trigger_mode: self.trigger_mode,
            repeat_interval_ms: self.repeat_interval_ms.filter(|ms| *ms > 0),
            repeat_count: self.repeat_count,
            events: expanded,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TriggerBindingValue {
    Disabled,
    Passthrough,
    Input { input: CanonicalInputId },
    MacroSlot { slot: u16 },
    LayerMomentary { layer: u16 },
    LayerToggle { layer: u16 },
}

impl TriggerBindingValue {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if let Self::Input { input } = self
            && !CanonicalInputId::is_valid(input.as_str())
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(())
    }
}
