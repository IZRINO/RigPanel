//! Pure headless state machines for mouse DPI stage matrix, trigger remapping,
//! and onboard macro slot editing. Zero GPUI dependencies.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rigpanel_platform::{
    CanonicalInputId, CapabilityError, CapabilityId, Controls, InputSurfaceSpec, MACRO_IR_VERSION,
    MacroHidAction, MacroTriggerMode, OnboardMacroIr, OnboardMacroSpec, PatchSelector,
    ReadbackRule, Setting, TriggerBindingValue, Value, ValueSpecView,
};

pub(in crate::panel::controls) const DEFAULT_DPI_MIN: i64 = 10;
pub(in crate::panel::controls) const DEFAULT_DPI_MAX: i64 = 42_000;
pub(in crate::panel::controls) const DPI_SPLIT: i64 = 3_200;
pub(in crate::panel::controls) const DEFAULT_DPI_STEP: i64 = 10;
pub(in crate::panel::controls) const DEFAULT_MAX_STAGES: usize = 6;
pub(in crate::panel::controls) const HARD_MAX_STAGES: usize = 8;

/// Hardware stage LED indicator swatches with Chinese accessible labels.
pub(in crate::panel::controls) const DPI_LED_SWATCHES: &[(&str, u32)] = &[
    ("红", 0xef4444),
    ("橙", 0xf9733a),
    ("绿", 0x38d39f),
    ("青", 0x22d3ee),
    ("蓝", 0x3b82f6),
    ("紫", 0xa855f7),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) enum DpiAxis {
    X,
    Y,
}

/// Two-piece linear calibration matching DESIGN.md:
/// `0.0..=0.5` maps `10..=3200 DPI`, `0.5..=1.0` maps `3200..=42000 DPI`.
pub(in crate::panel::controls) fn dpi_to_slider_fraction(dpi: i64) -> f32 {
    let clamped = dpi.clamp(DEFAULT_DPI_MIN, DEFAULT_DPI_MAX) as f64;
    let frac = if clamped <= DPI_SPLIT as f64 {
        0.5 * (clamped - DEFAULT_DPI_MIN as f64) / (DPI_SPLIT - DEFAULT_DPI_MIN) as f64
    } else {
        0.5 + 0.5 * (clamped - DPI_SPLIT as f64) / (DEFAULT_DPI_MAX - DPI_SPLIT) as f64
    };
    frac.clamp(0.0, 1.0) as f32
}

pub(in crate::panel::controls) fn slider_fraction_to_dpi(fraction: f32, step: i64) -> i64 {
    if !fraction.is_finite() {
        return DEFAULT_DPI_MIN;
    }
    let f = f64::from(fraction.clamp(0.0, 1.0));
    let raw = if f <= 0.5 {
        DEFAULT_DPI_MIN as f64 + (f / 0.5) * (DPI_SPLIT - DEFAULT_DPI_MIN) as f64
    } else {
        DPI_SPLIT as f64 + ((f - 0.5) / 0.5) * (DEFAULT_DPI_MAX - DPI_SPLIT) as f64
    };
    snap_dpi(raw.round() as i64, DEFAULT_DPI_MIN, DEFAULT_DPI_MAX, step)
}

pub(in crate::panel::controls) fn snap_dpi(value: i64, min: i64, max: i64, step: i64) -> i64 {
    let safe_step = step.max(1);
    let clamped = value.clamp(min, max);
    let steps = (clamped - min + safe_step / 2) / safe_step;
    (min + steps * safe_step).clamp(min, max)
}

pub(in crate::panel::controls) fn dpi_stage_setting(x: i64, y: i64) -> Setting {
    let mut fields = BTreeMap::new();
    fields.insert("x".into(), Value::Integer(x));
    fields.insert("y".into(), Value::Integer(y));
    Setting::Canonical {
        capability: CapabilityId::MouseDpiStage,
        value: Value::Record(fields),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct DpiStageDraft {
    pub(in crate::panel::controls) index: u16,
    pub(in crate::panel::controls) confirmed: Option<(i64, i64)>,
    pub(in crate::panel::controls) draft_x: i64,
    pub(in crate::panel::controls) draft_y: i64,
    pub(in crate::panel::controls) split_axes: bool,
    pub(in crate::panel::controls) writable: bool,
    pub(in crate::panel::controls) color_index: usize,
    pub(in crate::panel::controls) error: Option<CapabilityError>,
}

impl DpiStageDraft {
    fn new(index: u16, x: i64, y: i64) -> Self {
        Self {
            index,
            confirmed: None,
            draft_x: x,
            draft_y: y,
            split_axes: x != y,
            writable: false,
            color_index: usize::from(index) % DPI_LED_SWATCHES.len(),
            error: None,
        }
    }

    pub(in crate::panel::controls) fn is_dirty(&self) -> bool {
        self.confirmed
            .is_some_and(|(cx, cy)| cx != self.draft_x || cy != self.draft_y)
    }

    pub(in crate::panel::controls) fn rollback(&mut self) {
        if let Some((cx, cy)) = self.confirmed {
            self.draft_x = cx;
            self.draft_y = cy;
            self.split_axes = cx != cy;
        }
    }

    pub(in crate::panel::controls) fn confirm(&mut self, x: i64, y: i64) {
        self.confirmed = Some((x, y));
        self.draft_x = x;
        self.draft_y = y;
        self.split_axes = x != y;
        self.error = None;
    }

    pub(in crate::panel::controls) fn patch(&self) -> Option<(PatchSelector, Setting, Setting)> {
        let (cx, cy) = self.confirmed?;
        if !self.is_dirty() {
            return None;
        }
        Some((
            PatchSelector::Stage { index: self.index },
            dpi_stage_setting(cx, cy),
            dpi_stage_setting(self.draft_x, self.draft_y),
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct RemapDraft {
    pub(in crate::panel::controls) capability: CapabilityId,
    pub(in crate::panel::controls) trigger: CanonicalInputId,
    pub(in crate::panel::controls) confirmed: Option<TriggerBindingValue>,
    pub(in crate::panel::controls) draft: TriggerBindingValue,
    pub(in crate::panel::controls) writable: bool,
    pub(in crate::panel::controls) error: Option<CapabilityError>,
}

impl RemapDraft {
    pub(in crate::panel::controls) fn new(
        capability: CapabilityId,
        trigger: CanonicalInputId,
    ) -> Self {
        Self {
            capability,
            trigger,
            confirmed: None,
            draft: TriggerBindingValue::Passthrough,
            writable: false,
            error: None,
        }
    }

    pub(in crate::panel::controls) fn is_dirty(&self) -> bool {
        self.confirmed.as_ref().is_some_and(|c| c != &self.draft)
    }

    pub(in crate::panel::controls) fn set_draft(
        &mut self,
        binding: TriggerBindingValue,
    ) -> Result<(), CapabilityError> {
        binding.validate()?;
        if matches!(&binding, TriggerBindingValue::Input { input } if input == &self.trigger) {
            return Err(CapabilityError::ConstraintViolation);
        }
        self.draft = binding;
        Ok(())
    }

    pub(in crate::panel::controls) fn rollback(&mut self) {
        if let Some(confirmed) = &self.confirmed {
            self.draft = confirmed.clone();
        }
    }

    pub(in crate::panel::controls) fn confirm(&mut self, binding: TriggerBindingValue) {
        self.confirmed = Some(binding.clone());
        self.draft = binding;
        self.error = None;
    }

    pub(in crate::panel::controls) fn patch(&self) -> Option<(PatchSelector, Setting, Setting)> {
        let confirmed = self.confirmed.as_ref()?;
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
                capability: self.capability,
                value: Value::TriggerBinding(confirmed.clone()),
            },
            Setting::Canonical {
                capability: self.capability,
                value: Value::TriggerBinding(self.draft.clone()),
            },
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct MacroSlotDraft {
    pub(in crate::panel::controls) slot: u16,
    pub(in crate::panel::controls) confirmed: Option<OnboardMacroIr>,
    pub(in crate::panel::controls) draft: Option<OnboardMacroIr>,
    pub(in crate::panel::controls) writable: bool,
    pub(in crate::panel::controls) readback: ReadbackRule,
    pub(in crate::panel::controls) error: Option<CapabilityError>,
}

impl MacroSlotDraft {
    pub(in crate::panel::controls) fn new(slot: u16, readback: ReadbackRule) -> Self {
        Self {
            slot,
            confirmed: None,
            draft: None,
            writable: false,
            readback,
            error: None,
        }
    }

    pub(in crate::panel::controls) fn is_dirty(&self) -> bool {
        let (Some(confirmed), Some(draft)) = (&self.confirmed, &self.draft) else {
            return false;
        };
        if self.readback == ReadbackRule::Normalized {
            confirmed.normalize() != draft.normalize()
        } else {
            confirmed != draft
        }
    }

    pub(in crate::panel::controls) fn ensure_draft(&mut self, default_mode: MacroTriggerMode) {
        if self.draft.is_none() {
            self.draft = self.confirmed.clone().or_else(|| {
                Some(OnboardMacroIr {
                    ir_version: MACRO_IR_VERSION,
                    trigger_mode: default_mode,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    events: Vec::new(),
                })
            });
        }
    }

    pub(in crate::panel::controls) fn append_action(
        &mut self,
        action: MacroHidAction,
        spec: &OnboardMacroSpec,
    ) -> Result<(), CapabilityError> {
        let default_mode = spec
            .supported_triggers
            .first()
            .copied()
            .unwrap_or(MacroTriggerMode::OnceOnPress);
        self.ensure_draft(default_mode);
        let ir = self
            .draft
            .as_mut()
            .ok_or(CapabilityError::ConstraintViolation)?;
        let mut next = ir.clone();
        next.events.push(action);
        next.validate_against(spec)?;
        *ir = next;
        Ok(())
    }

    pub(in crate::panel::controls) fn remove_action(&mut self, index: usize) -> bool {
        let Some(ir) = self.draft.as_mut() else {
            return false;
        };
        if index >= ir.events.len() {
            return false;
        }
        ir.events.remove(index);
        true
    }

    pub(in crate::panel::controls) fn rollback(&mut self) {
        self.draft = self.confirmed.clone();
    }

    pub(in crate::panel::controls) fn confirm(&mut self, ir: OnboardMacroIr) {
        let stored = if self.readback == ReadbackRule::Normalized {
            ir.normalize()
        } else {
            ir
        };
        self.confirmed = Some(stored.clone());
        self.draft = Some(stored);
        self.error = None;
    }

    pub(in crate::panel::controls) fn patch(
        &self,
        spec: &OnboardMacroSpec,
    ) -> Result<Option<(PatchSelector, Setting, Setting)>, CapabilityError> {
        let (Some(confirmed), Some(draft)) = (&self.confirmed, &self.draft) else {
            return Ok(None);
        };
        if !self.is_dirty() {
            return Ok(None);
        }
        draft.validate_against(spec)?;
        Ok(Some((
            PatchSelector::MacroSlot {
                slot: self.slot,
                profile: None,
            },
            Setting::Canonical {
                capability: CapabilityId::MacroOnboard,
                value: Value::OnboardMacro(confirmed.clone()),
            },
            Setting::Canonical {
                capability: CapabilityId::MacroOnboard,
                value: Value::OnboardMacro(draft.clone()),
            },
        )))
    }
}

/// Count hardware-expanded steps using the same rules as `OnboardMacroIr::validate_against`.
pub(in crate::panel::controls) fn macro_expanded_steps(ir: &OnboardMacroIr) -> usize {
    let mut expanded = 0usize;
    for event in &ir.events {
        match event {
            MacroHidAction::KeyTap { .. } | MacroHidAction::MouseClick { .. } => {
                expanded += 2;
            }
            MacroHidAction::Delay { ms } if *ms == 0 => {}
            MacroHidAction::Delay { .. } if expanded == 0 => expanded = 1,
            MacroHidAction::Delay { .. } => {}
            _ => expanded += 1,
        }
    }
    expanded
}

#[derive(Clone, Debug)]
pub(in crate::panel::controls) struct MouseState {
    pub(in crate::panel::controls) active_stage_confirmed: Option<u16>,
    pub(in crate::panel::controls) active_stage_draft: Option<u16>,
    pub(in crate::panel::controls) max_stages: usize,
    pub(in crate::panel::controls) min_dpi: i64,
    pub(in crate::panel::controls) max_dpi: i64,
    pub(in crate::panel::controls) dpi_step: i64,
    pub(in crate::panel::controls) stages: Vec<DpiStageDraft>,
    pub(in crate::panel::controls) remaps: Vec<RemapDraft>,
    pub(in crate::panel::controls) selected_macro_slot: u16,
    pub(in crate::panel::controls) macro_slots: Vec<MacroSlotDraft>,
}

impl Default for MouseState {
    fn default() -> Self {
        Self {
            active_stage_confirmed: None,
            active_stage_draft: None,
            max_stages: DEFAULT_MAX_STAGES,
            min_dpi: DEFAULT_DPI_MIN,
            max_dpi: DEFAULT_DPI_MAX,
            dpi_step: DEFAULT_DPI_STEP,
            stages: Vec::new(),
            remaps: Vec::new(),
            selected_macro_slot: 0,
            macro_slots: Vec::new(),
        }
    }
}

impl MouseState {
    pub(in crate::panel::controls) fn sync_from_controls(
        &mut self,
        controls: Option<&Controls>,
        surface: Option<&InputSurfaceSpec>,
        onboard_macro: Option<&OnboardMacroSpec>,
        indexed_readings: &HashMap<(CapabilityId, PatchSelector), Result<Setting, CapabilityError>>,
        indexed_writable: &BTreeSet<(CapabilityId, PatchSelector)>,
    ) {
        if let Some(controls) = controls {
            for desc in &controls.descriptors {
                if desc.id == CapabilityId::MouseDpiActive
                    && let ValueSpecView::Integer { max, .. } = desc.value.view()
                {
                    self.max_stages = usize::try_from(max.clamp(1, HARD_MAX_STAGES as i64))
                        .unwrap_or(DEFAULT_MAX_STAGES);
                }
            }
            if controls
                .readings
                .iter()
                .any(|(id, _)| *id == CapabilityId::MouseDpiActive)
            {
                let active = controls.active_dpi_stage_index();
                self.active_stage_confirmed = active;
                if self.active_stage_draft.is_none() || !self.stages.iter().any(|s| s.is_dirty()) {
                    self.active_stage_draft = active;
                }
            }
        }

        // Hydrate DPI stages present in `indexed_readings`.
        for ((cap, selector), reading) in indexed_readings {
            if *cap != CapabilityId::MouseDpiStage {
                continue;
            }
            let PatchSelector::Stage { index } = selector else {
                continue;
            };
            let writable = indexed_writable.contains(&(*cap, selector.clone()));
            let slot = self.ensure_stage_mut(*index);
            slot.writable = writable;
            match reading {
                Ok(Setting::Canonical { value, .. }) => {
                    if let Some((x, y)) = value.as_dpi_stage()
                        && !slot.is_dirty()
                    {
                        slot.confirm(x, y);
                    }
                }
                Err(err) => {
                    slot.error = Some(*err);
                }
                _ => {}
            }
        }
        self.stages.sort_by_key(|stage| stage.index);

        // Hydrate remap drafts from `[input_surface]`.
        if let Some(surface) = surface {
            for trigger in &surface.triggers {
                if !trigger.remappable {
                    continue;
                }
                let selector = PatchSelector::Trigger {
                    input: trigger.input.clone(),
                    profile: None,
                    layer: None,
                };
                let key = (CapabilityId::MouseRemap, selector.clone());
                let entry = match self
                    .remaps
                    .iter_mut()
                    .find(|item| item.trigger == trigger.input)
                {
                    Some(existing) => existing,
                    None => {
                        self.remaps.push(RemapDraft::new(
                            CapabilityId::MouseRemap,
                            trigger.input.clone(),
                        ));
                        self.remaps.last_mut().expect("pushed remap")
                    }
                };
                if let Some(reading) = indexed_readings.get(&key) {
                    entry.writable = indexed_writable.contains(&key);
                    match reading {
                        Ok(Setting::Canonical {
                            value: Value::TriggerBinding(binding),
                            ..
                        }) if !entry.is_dirty() => entry.confirm(binding.clone()),
                        Err(err) => entry.error = Some(*err),
                        _ => {}
                    }
                }
            }
        }

        // Hydrate onboard macro slots.
        if let Some(spec) = onboard_macro {
            for slot in 0..spec.max_slots {
                let selector = PatchSelector::MacroSlot {
                    slot,
                    profile: None,
                };
                let key = (CapabilityId::MacroOnboard, selector);
                let entry = match self.macro_slots.iter_mut().find(|item| item.slot == slot) {
                    Some(existing) => existing,
                    None => {
                        self.macro_slots
                            .push(MacroSlotDraft::new(slot, spec.readback));
                        self.macro_slots.last_mut().expect("pushed macro slot")
                    }
                };
                if let Some(reading) = indexed_readings.get(&key) {
                    entry.writable = indexed_writable.contains(&key);
                    match reading {
                        Ok(Setting::Canonical {
                            value: Value::OnboardMacro(ir),
                            ..
                        }) if !entry.is_dirty() => entry.confirm(ir.clone()),
                        Err(err) => entry.error = Some(*err),
                        _ => {}
                    }
                }
            }
            if self.selected_macro_slot >= spec.max_slots {
                self.selected_macro_slot = 0;
            }
        }
    }

    fn ensure_stage_mut(&mut self, index: u16) -> &mut DpiStageDraft {
        if let Some(pos) = self.stages.iter().position(|s| s.index == index) {
            return &mut self.stages[pos];
        }
        self.stages.push(DpiStageDraft::new(index, 800, 800));
        self.stages.last_mut().expect("pushed stage")
    }

    pub(in crate::panel::controls) fn stage(&self, index: u16) -> Option<&DpiStageDraft> {
        self.stages.iter().find(|s| s.index == index)
    }

    pub(in crate::panel::controls) fn stage_mut(
        &mut self,
        index: u16,
    ) -> Option<&mut DpiStageDraft> {
        self.stages.iter_mut().find(|s| s.index == index)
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

    pub(in crate::panel::controls) fn macro_slot(&self, slot: u16) -> Option<&MacroSlotDraft> {
        self.macro_slots.iter().find(|m| m.slot == slot)
    }

    pub(in crate::panel::controls) fn macro_slot_mut(
        &mut self,
        slot: u16,
    ) -> Option<&mut MacroSlotDraft> {
        self.macro_slots.iter_mut().find(|m| m.slot == slot)
    }

    pub(in crate::panel::controls) fn select_active_stage(&mut self, index: u16) -> bool {
        if usize::from(index) >= self.max_stages {
            return false;
        }
        self.active_stage_draft = Some(index);
        true
    }

    pub(in crate::panel::controls) fn set_axis_dpi(
        &mut self,
        index: u16,
        axis: DpiAxis,
        raw_dpi: i64,
    ) -> bool {
        let (min, max, step) = (self.min_dpi, self.max_dpi, self.dpi_step);
        let Some(stage) = self.stage_mut(index) else {
            return false;
        };
        let snapped = snap_dpi(raw_dpi, min, max, step);
        if stage.split_axes {
            match axis {
                DpiAxis::X => stage.draft_x = snapped,
                DpiAxis::Y => stage.draft_y = snapped,
            }
        } else {
            stage.draft_x = snapped;
            stage.draft_y = snapped;
        }
        true
    }

    pub(in crate::panel::controls) fn nudge_axis_dpi(
        &mut self,
        index: u16,
        axis: DpiAxis,
        delta_steps: i64,
    ) -> bool {
        let step = self.dpi_step;
        let Some(current) = self.stage(index).map(|s| match axis {
            DpiAxis::X => s.draft_x,
            DpiAxis::Y => s.draft_y,
        }) else {
            return false;
        };
        self.set_axis_dpi(index, axis, current.saturating_add(delta_steps * step))
    }

    pub(in crate::panel::controls) fn toggle_split_axes(&mut self, index: u16) -> bool {
        let Some(stage) = self.stage_mut(index) else {
            return false;
        };
        stage.split_axes = !stage.split_axes;
        if !stage.split_axes {
            stage.draft_y = stage.draft_x;
        }
        true
    }

    pub(in crate::panel::controls) fn cycle_stage_color(&mut self, index: u16) -> bool {
        let Some(stage) = self.stage_mut(index) else {
            return false;
        };
        stage.color_index = (stage.color_index + 1) % DPI_LED_SWATCHES.len();
        true
    }

    pub(in crate::panel::controls) fn add_stage(&mut self) -> Option<u16> {
        if self.stages.len() >= self.max_stages {
            return None;
        }
        let next =
            (0..self.max_stages as u16).find(|idx| self.stages.iter().all(|s| s.index != *idx))?;
        let base_dpi = self
            .stages
            .last()
            .map_or(800, |s| (s.draft_x + 400).min(self.max_dpi));
        self.stages
            .push(DpiStageDraft::new(next, base_dpi, base_dpi));
        self.stages.sort_by_key(|s| s.index);
        self.active_stage_draft = Some(next);
        Some(next)
    }

    pub(in crate::panel::controls) fn remove_stage(&mut self, index: u16) -> bool {
        if self.stages.len() <= 1 {
            return false;
        }
        let Some(pos) = self.stages.iter().position(|s| s.index == index) else {
            return false;
        };
        self.stages.remove(pos);
        if self.active_stage_draft == Some(index) {
            self.active_stage_draft = self.stages.first().map(|s| s.index);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::MacroOpKind;

    fn atk_macro_spec() -> OnboardMacroSpec {
        OnboardMacroSpec {
            supported_ops: vec![
                MacroOpKind::KeyDown,
                MacroOpKind::KeyUp,
                MacroOpKind::KeyTap,
                MacroOpKind::MouseDown,
                MacroOpKind::MouseUp,
                MacroOpKind::MouseClick,
                MacroOpKind::Delay,
            ],
            supported_triggers: vec![MacroTriggerMode::OnceOnPress],
            max_slots: 12,
            max_events_per_slot: 70,
            delay_granularity_ms: 1,
            max_delay_ms: 65_535,
            readback: ReadbackRule::Normalized,
        }
    }

    #[test]
    fn two_piece_dpi_slider_round_trips_key_calibration_points() {
        for dpi in [10, 800, 1600, 3200, 10_000, 42_000] {
            let frac = dpi_to_slider_fraction(dpi);
            let round = slider_fraction_to_dpi(frac, 10);
            assert_eq!(round, dpi, "dpi={dpi} frac={frac}");
        }
        assert_eq!(dpi_to_slider_fraction(10), 0.0);
        assert!((dpi_to_slider_fraction(3200) - 0.5).abs() < 1e-6);
        assert_eq!(dpi_to_slider_fraction(42_000), 1.0);
        assert_eq!(slider_fraction_to_dpi(f32::NAN, 10), 10);
    }

    #[test]
    fn dpi_matrix_supports_stages_split_axes_nudge_commit_and_rollback() {
        let mut mouse = MouseState {
            max_stages: 8,
            ..MouseState::default()
        };
        mouse.stages.push(DpiStageDraft::new(0, 800, 800));
        mouse.stage_mut(0).unwrap().confirm(800, 800);
        mouse.stage_mut(0).unwrap().writable = true;

        // Add up to max 8 stages; 9th is rejected.
        for _ in 1..8 {
            assert!(mouse.add_stage().is_some());
        }
        assert_eq!(mouse.stages.len(), 8);
        assert!(mouse.add_stage().is_none());

        // Linked axis updates both X and Y.
        assert!(mouse.nudge_axis_dpi(0, DpiAxis::X, 5));
        assert_eq!(
            (
                mouse.stage(0).unwrap().draft_x,
                mouse.stage(0).unwrap().draft_y
            ),
            (850, 850)
        );
        assert!(mouse.stage(0).unwrap().is_dirty());

        // Splitting axes updates Y independently.
        assert!(mouse.toggle_split_axes(0));
        assert!(mouse.set_axis_dpi(0, DpiAxis::Y, 1600));
        assert_eq!(
            (
                mouse.stage(0).unwrap().draft_x,
                mouse.stage(0).unwrap().draft_y
            ),
            (850, 1600)
        );
        let (sel, expected, desired) = mouse.stage(0).unwrap().patch().unwrap();
        assert_eq!(sel, PatchSelector::Stage { index: 0 });
        assert_eq!(expected, dpi_stage_setting(800, 800));
        assert_eq!(desired, dpi_stage_setting(850, 1600));

        // Rollback restores confirmed values and collapses split flag.
        mouse.stage_mut(0).unwrap().rollback();
        assert!(!mouse.stage(0).unwrap().is_dirty());
        assert!(!mouse.stage(0).unwrap().split_axes);
        assert_eq!(mouse.stage(0).unwrap().draft_y, 800);

        // Removing down to 1 stage is allowed; removing the last stage is blocked.
        for index in 1..8 {
            assert!(mouse.remove_stage(index));
        }
        assert!(!mouse.remove_stage(0));
    }

    #[test]
    fn indexed_only_sync_preserves_confirmed_active_dpi_stage() {
        let mut mouse = MouseState {
            active_stage_confirmed: Some(1),
            active_stage_draft: Some(1),
            max_stages: 8,
            ..MouseState::default()
        };
        let mut indexed = HashMap::new();
        indexed.insert(
            (
                CapabilityId::MouseDpiStage,
                PatchSelector::Stage { index: 0 },
            ),
            Ok(dpi_stage_setting(400, 400)),
        );
        let mut writable = BTreeSet::new();
        writable.insert((
            CapabilityId::MouseDpiStage,
            PatchSelector::Stage { index: 0 },
        ));
        mouse.sync_from_controls(None, None, None, &indexed, &writable);
        assert_eq!(mouse.active_stage_confirmed, Some(1));
        assert_eq!(mouse.active_stage_draft, Some(1));
        assert_eq!(mouse.stage(0).unwrap().confirmed, Some((400, 400)));
    }

    #[test]
    fn remap_rejects_self_mapping_and_supports_draft_commit_rollback() {
        let back = CanonicalInputId::parse("mouse_back").unwrap();
        let fwd = CanonicalInputId::parse("mouse_forward").unwrap();
        let mut draft = RemapDraft::new(CapabilityId::MouseRemap, back.clone());
        draft.confirm(TriggerBindingValue::Passthrough);

        assert_eq!(
            draft.set_draft(TriggerBindingValue::Input {
                input: back.clone(),
            }),
            Err(CapabilityError::ConstraintViolation)
        );
        assert!(!draft.is_dirty());

        draft
            .set_draft(TriggerBindingValue::Input { input: fwd.clone() })
            .unwrap();
        assert!(draft.is_dirty());
        assert!(draft.patch().is_some());

        draft.rollback();
        assert!(!draft.is_dirty());
        assert_eq!(draft.draft, TriggerBindingValue::Passthrough);
    }

    #[test]
    fn onboard_macro_draft_tracks_normalized_equality_and_expanded_step_budget() {
        let spec = atk_macro_spec();
        let mut slot = MacroSlotDraft::new(0, spec.readback);
        let tap = OnboardMacroIr {
            ir_version: MACRO_IR_VERSION,
            trigger_mode: MacroTriggerMode::OnceOnPress,
            repeat_interval_ms: None,
            repeat_count: None,
            events: vec![
                MacroHidAction::KeyTap {
                    input: CanonicalInputId::parse("KeyA").unwrap(),
                    hold_ms: Some(10),
                },
                MacroHidAction::Delay { ms: 20 },
            ],
        };
        assert_eq!(macro_expanded_steps(&tap), 2);
        // Normalized readback matches expanded form without reporting dirty.
        slot.confirm(tap.clone());
        slot.draft = Some(tap);
        assert!(!slot.is_dirty());

        slot.append_action(
            MacroHidAction::KeyTap {
                input: CanonicalInputId::parse("KeyB").unwrap(),
                hold_ms: None,
            },
            &spec,
        )
        .unwrap();
        assert!(slot.is_dirty());
        assert!(slot.patch(&spec).unwrap().is_some());

        slot.rollback();
        assert!(!slot.is_dirty());
    }
}
