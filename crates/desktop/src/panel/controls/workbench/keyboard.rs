//! Pure headless state machine for magnetic/analog keyboard controls:
//! actuation point, deadzone, rapid trigger, SOCD, polling rate, profile/layer,
//! and per-trigger remapping. Zero GPUI dependencies.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rigpanel_platform::{
    CanonicalInputId, CapabilityError, CapabilityId, Controls, InputSurfaceSpec, PatchSelector,
    Setting, Value, ValueSpecView,
};

use super::mouse::RemapDraft;

pub(in crate::panel::controls) const DEFAULT_ACTUATION_MIN_UM: i64 = 100;
pub(in crate::panel::controls) const DEFAULT_ACTUATION_MAX_UM: i64 = 4_000;
pub(in crate::panel::controls) const DEFAULT_ACTUATION_STEP_UM: i64 = 10;
pub(in crate::panel::controls) const DEFAULT_DEADZONE_MIN_UM: i64 = 0;
pub(in crate::panel::controls) const DEFAULT_DEADZONE_MAX_UM: i64 = 1_000;
pub(in crate::panel::controls) const DEFAULT_RT_MIN_UM: i64 = 10;
pub(in crate::panel::controls) const DEFAULT_RT_MAX_UM: i64 = 4_000;

pub(in crate::panel::controls) fn um_to_fraction(um: i64, min: i64, max: i64) -> f32 {
    if max <= min {
        return 0.0;
    }
    ((um.clamp(min, max) - min) as f64 / (max - min) as f64).clamp(0.0, 1.0) as f32
}

pub(in crate::panel::controls) fn fraction_to_um(
    fraction: f32,
    min: i64,
    max: i64,
    step: i64,
) -> i64 {
    if !fraction.is_finite() || max <= min {
        return min;
    }
    let safe_step = step.max(1);
    let raw = min as f64 + f64::from(fraction.clamp(0.0, 1.0)) * (max - min) as f64;
    let steps = ((raw - min as f64) / safe_step as f64).round() as i64;
    (min + steps * safe_step).clamp(min, max)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct RapidTriggerValues {
    pub(in crate::panel::controls) enabled: bool,
    pub(in crate::panel::controls) continuous: bool,
    pub(in crate::panel::controls) press_um: i64,
    pub(in crate::panel::controls) release_um: i64,
}

impl Default for RapidTriggerValues {
    fn default() -> Self {
        Self {
            enabled: false,
            continuous: false,
            press_um: 300,
            release_um: 300,
        }
    }
}

impl RapidTriggerValues {
    pub(in crate::panel::controls) fn to_value(self) -> Value {
        let mut fields = BTreeMap::new();
        fields.insert("enabled".into(), Value::Bool(self.enabled));
        fields.insert("continuous".into(), Value::Bool(self.continuous));
        fields.insert(
            "press_um".into(),
            Value::Integer(self.press_um.clamp(DEFAULT_RT_MIN_UM, DEFAULT_RT_MAX_UM)),
        );
        fields.insert(
            "release_um".into(),
            Value::Integer(self.release_um.clamp(DEFAULT_RT_MIN_UM, DEFAULT_RT_MAX_UM)),
        );
        Value::Record(fields)
    }

    pub(in crate::panel::controls) fn from_value(value: &Value) -> Option<Self> {
        let Value::Record(fields) = value else {
            return None;
        };
        match (
            fields.get("enabled"),
            fields.get("continuous"),
            fields.get("press_um"),
            fields.get("release_um"),
        ) {
            (
                Some(Value::Bool(enabled)),
                Some(Value::Bool(continuous)),
                Some(Value::Integer(press_um)),
                Some(Value::Integer(release_um)),
            ) => Some(Self {
                enabled: *enabled,
                continuous: *continuous,
                press_um: *press_um,
                release_um: *release_um,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct RapidTriggerDraft {
    pub(in crate::panel::controls) trigger: CanonicalInputId,
    pub(in crate::panel::controls) confirmed: Option<RapidTriggerValues>,
    pub(in crate::panel::controls) draft: RapidTriggerValues,
    pub(in crate::panel::controls) writable: bool,
    pub(in crate::panel::controls) error: Option<CapabilityError>,
}

impl RapidTriggerDraft {
    pub(in crate::panel::controls) fn new(trigger: CanonicalInputId) -> Self {
        Self {
            trigger,
            confirmed: None,
            draft: RapidTriggerValues::default(),
            writable: false,
            error: None,
        }
    }

    pub(in crate::panel::controls) fn is_dirty(&self) -> bool {
        self.confirmed.is_some_and(|c| c != self.draft)
    }

    pub(in crate::panel::controls) fn rollback(&mut self) {
        if let Some(confirmed) = self.confirmed {
            self.draft = confirmed;
        }
    }

    pub(in crate::panel::controls) fn confirm(&mut self, values: RapidTriggerValues) {
        self.confirmed = Some(values);
        self.draft = values;
        self.error = None;
    }

    pub(in crate::panel::controls) fn patch(&self) -> Option<(PatchSelector, Setting, Setting)> {
        let confirmed = self.confirmed?;
        if !self.is_dirty() {
            return None;
        }
        Some((
            PatchSelector::Trigger {
                input: self.trigger.clone(),
                profile: None,
                layer: None,
            },
            Setting::Canonical {
                capability: CapabilityId::KeyboardRapidTrigger,
                value: confirmed.to_value(),
            },
            Setting::Canonical {
                capability: CapabilityId::KeyboardRapidTrigger,
                value: self.draft.to_value(),
            },
        ))
    }
}

#[derive(Clone, Debug)]
pub(in crate::panel::controls) struct KeyboardState {
    pub(in crate::panel::controls) actuation_confirmed: Option<i64>,
    pub(in crate::panel::controls) actuation_draft: Option<i64>,
    pub(in crate::panel::controls) actuation_bounds: (i64, i64, i64),
    pub(in crate::panel::controls) dead_zone_confirmed: Option<i64>,
    pub(in crate::panel::controls) dead_zone_draft: Option<i64>,
    pub(in crate::panel::controls) dead_zone_bounds: (i64, i64, i64),
    pub(in crate::panel::controls) rapid_triggers: Vec<RapidTriggerDraft>,
    pub(in crate::panel::controls) remaps: Vec<RemapDraft>,
}

impl Default for KeyboardState {
    fn default() -> Self {
        Self {
            actuation_confirmed: None,
            actuation_draft: None,
            actuation_bounds: (
                DEFAULT_ACTUATION_MIN_UM,
                DEFAULT_ACTUATION_MAX_UM,
                DEFAULT_ACTUATION_STEP_UM,
            ),
            dead_zone_confirmed: None,
            dead_zone_draft: None,
            dead_zone_bounds: (
                DEFAULT_DEADZONE_MIN_UM,
                DEFAULT_DEADZONE_MAX_UM,
                DEFAULT_ACTUATION_STEP_UM,
            ),
            rapid_triggers: Vec::new(),
            remaps: Vec::new(),
        }
    }
}

impl KeyboardState {
    pub(in crate::panel::controls) fn sync_from_controls(
        &mut self,
        controls: Option<&Controls>,
        surface: Option<&InputSurfaceSpec>,
        indexed_readings: &HashMap<(CapabilityId, PatchSelector), Result<Setting, CapabilityError>>,
        indexed_writable: &BTreeSet<(CapabilityId, PatchSelector)>,
    ) {
        if let Some(controls) = controls {
            for desc in &controls.descriptors {
                match (desc.id, desc.value.view()) {
                    (
                        CapabilityId::KeyboardActuation,
                        ValueSpecView::Integer { min, max, step, .. },
                    ) => {
                        self.actuation_bounds = (min, max, step.max(1));
                    }
                    (
                        CapabilityId::KeyboardDeadZone,
                        ValueSpecView::Integer { min, max, step, .. },
                    ) => {
                        self.dead_zone_bounds = (min, max, step.max(1));
                    }
                    _ => {}
                }
            }
            for (cap, reading) in &controls.readings {
                let Ok(Setting::Canonical {
                    value: Value::Integer(um),
                    ..
                }) = reading
                else {
                    continue;
                };
                match cap {
                    CapabilityId::KeyboardActuation => {
                        let dirty = self
                            .actuation_confirmed
                            .zip(self.actuation_draft)
                            .is_some_and(|(c, d)| c != d);
                        self.actuation_confirmed = Some(*um);
                        if !dirty {
                            self.actuation_draft = Some(*um);
                        }
                    }
                    CapabilityId::KeyboardDeadZone => {
                        let dirty = self
                            .dead_zone_confirmed
                            .zip(self.dead_zone_draft)
                            .is_some_and(|(c, d)| c != d);
                        self.dead_zone_confirmed = Some(*um);
                        if !dirty {
                            self.dead_zone_draft = Some(*um);
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(surface) = surface {
            for trigger in &surface.triggers {
                let selector = PatchSelector::Trigger {
                    input: trigger.input.clone(),
                    profile: None,
                    layer: None,
                };

                // Rapid Trigger per trigger.
                let rt_key = (CapabilityId::KeyboardRapidTrigger, selector.clone());
                let rt = match self
                    .rapid_triggers
                    .iter_mut()
                    .find(|item| item.trigger == trigger.input)
                {
                    Some(existing) => existing,
                    None => {
                        self.rapid_triggers
                            .push(RapidTriggerDraft::new(trigger.input.clone()));
                        self.rapid_triggers.last_mut().expect("pushed rt")
                    }
                };
                if let Some(reading) = indexed_readings.get(&rt_key) {
                    rt.writable = indexed_writable.contains(&rt_key);
                    match reading {
                        Ok(Setting::Canonical { value, .. }) => {
                            if let Some(parsed) = RapidTriggerValues::from_value(value)
                                && !rt.is_dirty()
                            {
                                rt.confirm(parsed);
                            }
                        }
                        Err(err) => rt.error = Some(*err),
                        _ => {}
                    }
                }

                // Remap per remappable trigger.
                if trigger.remappable {
                    let remap_key = (CapabilityId::KeyboardRemap, selector);
                    let remap = match self
                        .remaps
                        .iter_mut()
                        .find(|item| item.trigger == trigger.input)
                    {
                        Some(existing) => existing,
                        None => {
                            self.remaps.push(RemapDraft::new(
                                CapabilityId::KeyboardRemap,
                                trigger.input.clone(),
                            ));
                            self.remaps.last_mut().expect("pushed remap")
                        }
                    };
                    if let Some(reading) = indexed_readings.get(&remap_key) {
                        remap.writable = indexed_writable.contains(&remap_key);
                        match reading {
                            Ok(Setting::Canonical {
                                value: Value::TriggerBinding(binding),
                                ..
                            }) if !remap.is_dirty() => remap.confirm(binding.clone()),
                            Err(err) => remap.error = Some(*err),
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    pub(in crate::panel::controls) fn set_actuation(&mut self, um: i64) {
        let (min, max, step) = self.actuation_bounds;
        self.actuation_draft = Some(fraction_to_um(um_to_fraction(um, min, max), min, max, step));
    }

    pub(in crate::panel::controls) fn actuation_dirty(&self) -> bool {
        self.actuation_confirmed
            .zip(self.actuation_draft)
            .is_some_and(|(c, d)| c != d)
    }

    pub(in crate::panel::controls) fn rollback_actuation(&mut self) {
        self.actuation_draft = self.actuation_confirmed;
    }

    pub(in crate::panel::controls) fn set_dead_zone(&mut self, um: i64) {
        let (min, max, step) = self.dead_zone_bounds;
        self.dead_zone_draft = Some(fraction_to_um(um_to_fraction(um, min, max), min, max, step));
    }

    pub(in crate::panel::controls) fn dead_zone_dirty(&self) -> bool {
        self.dead_zone_confirmed
            .zip(self.dead_zone_draft)
            .is_some_and(|(c, d)| c != d)
    }

    pub(in crate::panel::controls) fn rollback_dead_zone(&mut self) {
        self.dead_zone_draft = self.dead_zone_confirmed;
    }

    pub(in crate::panel::controls) fn rapid_trigger(
        &self,
        input: &CanonicalInputId,
    ) -> Option<&RapidTriggerDraft> {
        self.rapid_triggers.iter().find(|r| &r.trigger == input)
    }

    pub(in crate::panel::controls) fn rapid_trigger_mut(
        &mut self,
        input: &CanonicalInputId,
    ) -> Option<&mut RapidTriggerDraft> {
        self.rapid_triggers.iter_mut().find(|r| &r.trigger == input)
    }

    pub(in crate::panel::controls) fn remap(
        &self,
        input: &CanonicalInputId,
    ) -> Option<&RemapDraft> {
        self.remaps.iter().find(|r| &r.trigger == input)
    }

    pub(in crate::panel::controls) fn remap_mut(
        &mut self,
        input: &CanonicalInputId,
    ) -> Option<&mut RemapDraft> {
        self.remaps.iter_mut().find(|r| &r.trigger == input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn travel_ruler_maps_micrometers_and_snaps_to_step() {
        let frac = um_to_fraction(1_750, 100, 3_400);
        assert_eq!(fraction_to_um(frac, 100, 3_400, 10), 1_750);
        assert_eq!(fraction_to_um(0.0, 100, 3_400, 10), 100);
        assert_eq!(fraction_to_um(1.0, 100, 3_400, 10), 3_400);
        assert_eq!(fraction_to_um(f32::NAN, 100, 3_400, 10), 100);
    }

    #[test]
    fn keyboard_state_handles_actuation_deadzone_and_rapid_trigger_draft_commit_rollback() {
        let key_w = CanonicalInputId::parse("KeyW").unwrap();
        let mut kb = KeyboardState {
            actuation_bounds: (100, 3_400, 10),
            actuation_confirmed: Some(1_200),
            actuation_draft: Some(1_200),
            ..Default::default()
        };
        kb.set_actuation(450);
        assert!(kb.actuation_dirty());
        assert_eq!(kb.actuation_draft, Some(450));
        kb.rollback_actuation();
        assert!(!kb.actuation_dirty());

        let mut rt = RapidTriggerDraft::new(key_w.clone());
        let initial = RapidTriggerValues {
            enabled: false,
            continuous: false,
            press_um: 300,
            release_um: 300,
        };
        rt.confirm(initial);
        rt.draft.enabled = true;
        rt.draft.press_um = 150;
        assert!(rt.is_dirty());
        let (sel, expected, desired) = rt.patch().unwrap();
        assert_eq!(
            sel,
            PatchSelector::Trigger {
                input: key_w,
                profile: None,
                layer: None,
            }
        );
        assert_ne!(expected, desired);
        rt.rollback();
        assert!(!rt.is_dirty());
        assert_eq!(rt.draft, initial);
    }
}
