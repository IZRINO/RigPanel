//! Pure-Rust headless state machine for the parametric equalizer and presets.
//!
//! Deliberately carries zero `gpui` / `gpui_kit` / `accesskit` dependencies so
//! the complete transition matrix is exercised directly by `cargo test`.

use rigpanel_platform::{
    CapabilityError, EqBand, EqCurve, EqPreset, GrantClass, PresetGroup, PresetSource,
    check_eq_band_encoding,
};

use crate::numeric::decimal_units;

pub(super) const MAX_UNDO: usize = 32;
pub(super) const PRESET_COLLAPSE_THRESHOLD: usize = 8;
pub(super) const BAND_FIELDS: [Field; 3] = [Field::Frequency, Field::Gain, Field::Q];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PresetKey {
    pub(super) name: String,
    pub(super) group: PresetGroup,
}

impl From<&EqPreset> for PresetKey {
    fn from(preset: &EqPreset) -> Self {
        Self {
            name: preset.name.clone(),
            group: preset.group.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditTarget {
    Device,
    Local,
    PluginPreview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Frequency,
    Gain,
    Q,
    Preamp,
}

impl Field {
    pub(super) fn index(self) -> usize {
        match self {
            Self::Frequency => 0,
            Self::Gain => 1,
            Self::Q => 2,
            Self::Preamp => 3,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Frequency => "频率 (Hz)",
            Self::Gain => "增益 (dB)",
            Self::Q => "Q 值",
            Self::Preamp => "全局增益 (dB)",
        }
    }

    pub(super) fn places(self) -> u32 {
        match self {
            Self::Frequency | Self::Preamp => 0,
            Self::Gain | Self::Q => 2,
        }
    }

    pub(super) fn limits(self) -> (i32, i32) {
        match self {
            Self::Frequency => (20, 20_000),
            Self::Gain => (-1_200, 1_200),
            Self::Q => (20, 1_200),
            Self::Preamp => (-12, 8),
        }
    }

    pub(super) fn parse(self, text: &str) -> Option<i32> {
        if text.trim_end().ends_with('.') {
            return None;
        }
        let value = decimal_units(text, self.places())?;
        let (min, max) = self.limits();
        (min..=max).contains(&value).then_some(value)
    }

    pub(super) fn format(self, value: i32) -> String {
        if self.places() == 0 {
            value.to_string()
        } else {
            let sign = if value < 0 { "-" } else { "" };
            let absolute = value.abs();
            format!("{sign}{}.{:02}", absolute / 100, absolute % 100)
        }
    }

    pub(super) fn step(self) -> f64 {
        match self {
            Self::Gain | Self::Q => 0.01,
            Self::Frequency | Self::Preamp => 1.,
        }
    }

    pub(super) fn error(self, band: Option<usize>) -> String {
        let (min, max) = self.limits();
        format!(
            "请将{}设在 {} 至 {} 之间。",
            self.label(band),
            self.format(min),
            self.format(max)
        )
    }

    pub(super) fn label(self, band: Option<usize>) -> String {
        let field_name = self.name();
        match band {
            Some(band) => format!("频段 {} {field_name}", band + 1),
            None => field_name.into(),
        }
    }
}

/// Complete non-GPUI state machine for EQ edit targets, presets, undo/redo,
/// draft preview vs release-commit gating, and group switching.
pub(in crate::panel::controls) struct EqualizerState {
    pub(in crate::panel::controls) presets: Vec<EqPreset>,
    pub(in crate::panel::controls) presets_loaded: bool,
    pub(super) target: EditTarget,
    pub(super) group: PresetGroup,
    pub(super) presets_expanded: bool,
    pub(super) selected: Option<PresetKey>,
    pub(super) table_preferred: bool,
    pub(super) undo_stack: Vec<EqCurve>,
    pub(super) redo_stack: Vec<EqCurve>,
    pub(super) last_valid_curve: Option<EqCurve>,
    pub(super) form_open: bool,
    pub(super) form_replacing: Option<String>,
    pub(super) adjusting_slider: bool,
    pub(super) dragging_plot: bool,
}

impl Default for EqualizerState {
    fn default() -> Self {
        Self {
            presets: Vec::new(),
            presets_loaded: false,
            target: EditTarget::Device,
            group: PresetGroup::Custom,
            presets_expanded: false,
            selected: None,
            table_preferred: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_valid_curve: None,
            form_open: false,
            form_replacing: None,
            adjusting_slider: false,
            dragging_plot: false,
        }
    }
}

impl EqualizerState {
    pub(super) fn new(package_presets_declared: bool) -> Self {
        Self {
            group: if package_presets_declared {
                PresetGroup::Plugin
            } else {
                PresetGroup::Custom
            },
            ..Self::default()
        }
    }

    pub(super) fn load_presets(&mut self, presets: Vec<EqPreset>) {
        if self.group == PresetGroup::Plugin
            && let Some(first) = presets.iter().find(|p| p.source == PresetSource::Plugin)
        {
            self.select_group(&first.group);
        }
        self.presets = presets;
        self.presets_loaded = true;
    }

    pub(super) fn preset_groups(&self, package_presets_declared: bool) -> Vec<PresetGroup> {
        use PresetGroup::{Custom, Plugin};
        let mut groups = Vec::new();
        for preset in &self.presets {
            if preset.source == PresetSource::Plugin && !groups.contains(&preset.group) {
                groups.push(preset.group.clone());
            }
        }
        if groups.is_empty() && package_presets_declared {
            groups.push(Plugin);
        }
        groups.push(Custom);
        groups
    }

    /// Switches the visible preset group tab only. Never alters the active
    /// edit target, selected preset, undo stacks, or dispatches any HID write.
    pub(super) fn select_group(&mut self, group: &PresetGroup) {
        if &self.group != group {
            self.presets_expanded = false;
        }
        self.group.clone_from(group);
    }

    pub(super) fn visible_presets(&self) -> impl Iterator<Item = (usize, &EqPreset)> + Clone {
        self.presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| preset.group == self.group)
    }

    pub(super) fn group_source(&self) -> PresetSource {
        self.visible_presets().next().map_or(
            if self.group == PresetGroup::Custom {
                PresetSource::LocalCustom
            } else {
                PresetSource::Plugin
            },
            |(_, preset)| preset.source,
        )
    }

    pub(super) fn find_preset(&self, key: &PresetKey) -> Option<&EqPreset> {
        self.presets
            .iter()
            .find(|preset| preset.group == key.group && preset.name == key.name)
    }

    pub(super) fn choose_preset(&self, key: &PresetKey, finishing: bool) -> Option<EqCurve> {
        if self.form_open || finishing {
            return None;
        }
        self.find_preset(key).map(|preset| preset.curve.clone())
    }

    pub(super) fn start_plugin_preview(&mut self, key: PresetKey) {
        self.target = EditTarget::PluginPreview;
        self.selected = Some(key);
    }

    pub(super) fn start_local(&mut self, sample_rate_hz: Option<u32>) -> EqCurve {
        let curve = flat_curve_for(sample_rate_hz);
        self.target = EditTarget::Local;
        self.selected = None;
        self.last_valid_curve = Some(curve.clone());
        curve
    }

    pub(super) fn exit_to_device(&mut self) {
        self.target = EditTarget::Device;
    }

    pub(super) fn follows_device(&self) -> bool {
        self.target == EditTarget::Device
    }

    pub(super) fn can_edit(&self, can_apply_peq: bool) -> bool {
        match self.target {
            EditTarget::Device => can_apply_peq,
            EditTarget::Local => true,
            EditTarget::PluginPreview => false,
        }
    }

    pub(super) fn can_start_local(&self, finishing: bool, can_apply_peq: bool) -> bool {
        self.target != EditTarget::Local && !finishing && !can_apply_peq
    }

    pub(super) fn device_change(
        &self,
        sample_rate_hz: Option<u32>,
        curve: EqCurve,
        current: Option<&EqCurve>,
    ) -> Option<EqCurve> {
        if self.follows_device() {
            device_change(sample_rate_hz, curve, current)
        } else {
            None
        }
    }

    /// Returns a curve eligible to commit to the device channel only when no
    /// interactive preview gesture (slider drag, plot drag, save form) is active.
    #[cfg(test)]
    pub(super) fn live_curve_for_commit(
        &self,
        draft: Option<&EqCurve>,
        sample_rate_hz: Option<u32>,
        current_device: Option<&EqCurve>,
    ) -> Option<EqCurve> {
        if self.form_open || self.dragging_plot || self.adjusting_slider {
            return None;
        }
        let curve = draft?.clone();
        if !curve_fits_sample_rate(&curve, sample_rate_hz) {
            return None;
        }
        self.device_change(sample_rate_hz, curve, current_device)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn can_apply_plugin_preview(
        &self,
        connected: bool,
        single_target: bool,
        connection_unverified: bool,
        sample_rate_hz: Option<u32>,
        write_grant: Option<GrantClass>,
        can_apply_peq: bool,
        finishing: bool,
    ) -> bool {
        let Some(preset) = self.selected_preset() else {
            return false;
        };
        self.target == EditTarget::PluginPreview
            && connected
            && single_target
            && !connection_unverified
            && preset.curve.validate().is_ok()
            && curve_fits_sample_rate(&preset.curve, sample_rate_hz)
            && !unstable_bands(sample_rate_hz, preset.curve.bands.map(Some)).contains(&true)
            && write_grant == Some(GrantClass::Onboard)
            && can_apply_peq
            && !finishing
    }

    pub(super) fn commit_plugin_preview(&mut self) -> Option<EqCurve> {
        let curve = self.selected_preset()?.curve.clone();
        self.target = EditTarget::Device;
        Some(curve)
    }

    pub(super) fn use_device(&mut self, curve: EqCurve, had_draft: bool) {
        if self.follows_device() {
            if !had_draft {
                self.undo_stack.clear();
                self.redo_stack.clear();
            }
            self.selected = None;
            self.last_valid_curve = Some(curve);
        }
    }

    pub(super) fn clear_device(&mut self) -> bool {
        if self.follows_device() {
            self.selected = None;
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.last_valid_curve = None;
            self.dragging_plot = false;
            self.adjusting_slider = false;
            true
        } else {
            false
        }
    }

    pub(super) fn push_undo(&mut self, snapshot: EqCurve) {
        if self.undo_stack.last() == Some(&snapshot) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub(super) fn undo(&mut self, current: Option<EqCurve>) -> Option<EqCurve> {
        let previous = self.undo_stack.pop()?;
        if let Some(current) = current {
            self.redo_stack.push(current);
        }
        self.last_valid_curve = Some(previous.clone());
        Some(previous)
    }

    pub(super) fn redo(&mut self, current: Option<EqCurve>) -> Option<EqCurve> {
        let next = self.redo_stack.pop()?;
        if let Some(current) = current {
            self.undo_stack.push(current);
        }
        self.last_valid_curve = Some(next.clone());
        Some(next)
    }

    pub(super) fn reset_flat(
        &mut self,
        sample_rate_hz: Option<u32>,
        current: Option<EqCurve>,
    ) -> Option<EqCurve> {
        let flat = flat_curve_for(sample_rate_hz);
        if let Some(current) = current {
            if current == flat {
                return None;
            }
            self.push_undo(current);
        }
        self.last_valid_curve = Some(flat.clone());
        Some(flat)
    }

    pub(super) fn selected_preset(&self) -> Option<&EqPreset> {
        self.find_preset(self.selected.as_ref()?)
    }

    pub(super) fn matching(
        &self,
        current: &EqCurve,
        sample_rate_hz: Option<u32>,
    ) -> Option<&EqPreset> {
        rigpanel_platform::unique_matching_preset(current, &self.presets, sample_rate_hz)
    }

    pub(super) fn open_form(&mut self, replacing: Option<String>) {
        self.form_open = true;
        self.form_replacing = replacing;
    }

    pub(super) fn close_form(&mut self) -> bool {
        let was_open = self.form_open;
        self.form_open = false;
        self.form_replacing = None;
        was_open
    }

    pub(super) fn saved(&mut self, name: String) {
        self.group = PresetGroup::Custom;
        if let Some(replacing) = self.form_replacing.as_ref()
            && let Some(key) = &mut self.selected
            && key.group == PresetGroup::Custom
            && key.name == *replacing
        {
            key.name = name;
        }
        self.close_form();
    }

    pub(super) fn deleted(&mut self, name: &str) -> bool {
        if self
            .selected
            .as_ref()
            .is_some_and(|p| p.group == PresetGroup::Custom && p.name == name)
        {
            self.selected = None;
            self.close_form();
            if self.target == EditTarget::PluginPreview {
                self.target = EditTarget::Device;
                self.last_valid_curve = None;
                return true;
            }
        }
        false
    }
}

pub(super) fn unstable_bands(
    sample_rate_hz: Option<u32>,
    bands: [Option<EqBand>; 10],
) -> [bool; 10] {
    let Some(sample_rate_hz) = sample_rate_hz else {
        return [false; 10];
    };
    bands.map(|band| {
        band.is_some_and(|band| {
            matches!(
                check_eq_band_encoding(sample_rate_hz, &band),
                Err(CapabilityError::UnsafeWrite | CapabilityError::ConstraintViolation)
            )
        })
    })
}

pub(super) fn encoding_warning(unstable: &[bool; 10]) -> Option<String> {
    let affected = unstable
        .iter()
        .enumerate()
        .filter(|(_, unsafe_band)| **unsafe_band)
        .map(|(index, _)| (index + 1).to_string())
        .collect::<Vec<_>>();
    if affected.is_empty() {
        None
    } else {
        Some(format!(
            "频段 {} 参数超出硬件滤波稳定范围，请微调频率、增益或 Q 值",
            affected.join("、")
        ))
    }
}

pub(super) fn group_tab_spec(group: &PresetGroup) -> (String, String) {
    let id = match group {
        PresetGroup::Music => "music-presets".into(),
        PresetGroup::Game => "game-presets".into(),
        PresetGroup::Custom => "custom-presets".into(),
        PresetGroup::Plugin => "plugin-presets".into(),
        PresetGroup::Named { id, .. } => format!("package-preset-group:{id}"),
    };
    (id, group.display_label().to_owned())
}

pub(super) fn flat_curve() -> EqCurve {
    EqCurve {
        bands: [31, 62, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, 16_000].map(|frequency_hz| {
            EqBand {
                frequency_hz,
                gain_cdb: 0,
                q_centi: 100,
            }
        }),
        preamp_db: 0,
    }
}

pub(super) fn flat_curve_for(sample_rate_hz: Option<u32>) -> EqCurve {
    let mut curve = flat_curve();
    if let Some(rate) = sample_rate_hz {
        let max_hz = u16::try_from(rate.saturating_sub(1) / 2)
            .unwrap_or(20_000)
            .clamp(20, 20_000);
        for band in &mut curve.bands {
            band.frequency_hz = band.frequency_hz.min(max_hz);
        }
    }
    curve
}

pub(super) fn curve_fits_sample_rate(curve: &EqCurve, sample_rate_hz: Option<u32>) -> bool {
    sample_rate_hz.is_none_or(|rate| {
        curve
            .bands
            .iter()
            .all(|band| 2 * u32::from(band.frequency_hz) < rate)
    })
}

pub(super) fn device_change(
    sample_rate_hz: Option<u32>,
    desired: EqCurve,
    current: Option<&EqCurve>,
) -> Option<EqCurve> {
    (current? != &desired
        && desired.validate().is_ok()
        && !unstable_bands(sample_rate_hz, desired.bands.map(Some)).contains(&true))
    .then_some(desired)
}

pub(super) fn select_visible_preset_indices(
    total: usize,
    threshold: usize,
    expanded: bool,
    highlighted: Option<usize>,
) -> Vec<usize> {
    if expanded || total <= threshold {
        return (0..total).collect();
    }
    let mut indices: Vec<usize> = (0..threshold).collect();
    if let Some(pos) = highlighted
        && pos >= threshold
        && pos < total
    {
        indices.push(pos);
    }
    indices
}

pub(super) fn device_curve_label(matching: Option<&EqPreset>) -> String {
    matching.map_or_else(
        || "设备当前：已确认曲线".into(),
        |preset| format!("设备当前预设：{}", preset.name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str, group: PresetGroup, source: PresetSource) -> EqPreset {
        EqPreset {
            name: name.into(),
            description: String::new(),
            group,
            source,
            curve: flat_curve(),
        }
    }

    #[test]
    fn loading_grouped_package_presets_opens_the_first_declared_group() {
        let mut state = EqualizerState::new(true);
        state.load_presets(vec![preset(
            "First packaged game preset",
            PresetGroup::Game,
            PresetSource::Plugin,
        )]);
        assert_eq!(state.group, PresetGroup::Game);
    }

    #[test]
    fn preset_group_switching_emits_zero_hid_writes_and_preserves_target_and_selection() {
        let mut state = EqualizerState::new(true);
        let music = preset("Music A", PresetGroup::Music, PresetSource::Plugin);
        let mut game_curve = flat_curve();
        game_curve.preamp_db = -2;
        let game = EqPreset {
            name: "Game A".into(),
            description: String::new(),
            group: PresetGroup::Game,
            source: PresetSource::Plugin,
            curve: game_curve.clone(),
        };
        let custom = preset("Custom A", PresetGroup::Custom, PresetSource::LocalCustom);
        state.load_presets(vec![music, game.clone(), custom]);
        state.presets_expanded = true;

        // Device target with writable curve: switching group MUST NOT emit a write intent.
        let mut device = flat_curve();
        device.preamp_db = -4;
        state.use_device(device.clone(), false);
        assert_eq!(state.target, EditTarget::Device);
        state.select_group(&PresetGroup::Game);
        assert!(!state.presets_expanded);
        assert_eq!(state.target, EditTarget::Device);
        assert_eq!(
            state.live_curve_for_commit(Some(&device), Some(96_000), Some(&device)),
            None
        );

        // Previewing a preset and switching tabs keeps preview selection intact and zero HID write.
        let key = PresetKey::from(&game);
        state.start_plugin_preview(key.clone());
        state.select_group(&PresetGroup::Custom);
        assert_eq!(state.target, EditTarget::PluginPreview);
        assert_eq!(state.selected, Some(key));
        assert_eq!(
            state.live_curve_for_commit(Some(&game_curve), Some(96_000), Some(&device)),
            None
        );
    }

    #[test]
    fn draft_preview_suppresses_device_commit_until_release() {
        let mut state = EqualizerState::new(true);
        let base = flat_curve();
        let mut edited = base.clone();
        edited.bands[3].gain_cdb = 250;
        state.use_device(base.clone(), false);

        // Dragging slider -> live preview only, commit suppressed.
        state.adjusting_slider = true;
        assert_eq!(
            state.live_curve_for_commit(Some(&edited), Some(96_000), Some(&base)),
            None
        );

        // Release slider -> commit eligible.
        state.adjusting_slider = false;
        assert_eq!(
            state.live_curve_for_commit(Some(&edited), Some(96_000), Some(&base)),
            Some(edited.clone())
        );

        // Dragging plot or opening save form suppresses commit.
        state.dragging_plot = true;
        assert_eq!(
            state.live_curve_for_commit(Some(&edited), Some(96_000), Some(&base)),
            None
        );
        state.dragging_plot = false;
        state.open_form(None);
        assert_eq!(
            state.live_curve_for_commit(Some(&edited), Some(96_000), Some(&base)),
            None
        );
        assert!(state.close_form());
        assert_eq!(
            state.live_curve_for_commit(Some(&edited), Some(96_000), Some(&base)),
            Some(edited)
        );
    }

    #[test]
    fn three_target_switching_handles_local_preview_and_explicit_apply() {
        let mut state = EqualizerState::new(true);
        let mut curve = flat_curve();
        curve.bands[0].gain_cdb = 150;
        let bundled = EqPreset {
            name: "Bundled".into(),
            description: String::new(),
            group: PresetGroup::Music,
            source: PresetSource::Plugin,
            curve: curve.clone(),
        };
        state.load_presets(vec![bundled.clone()]);

        // Device -> Local -> stays editable & survives device clear.
        assert!(state.can_start_local(false, false));
        let local = state.start_local(Some(24_000));
        assert_eq!(state.target, EditTarget::Local);
        assert!(curve_fits_sample_rate(&local, Some(24_000)));
        assert!(state.can_edit(false));
        assert!(!state.clear_device());
        assert_eq!(state.target, EditTarget::Local);
        assert_eq!(
            state.live_curve_for_commit(Some(&curve), Some(96_000), Some(&local)),
            None
        );

        // Local -> PluginPreview -> read-only until explicit commit_plugin_preview.
        let key = PresetKey::from(&bundled);
        assert_eq!(state.choose_preset(&key, false), Some(curve.clone()));
        assert_eq!(state.choose_preset(&key, true), None);
        state.start_plugin_preview(key);
        assert_eq!(state.target, EditTarget::PluginPreview);
        assert!(!state.can_edit(true));
        assert!(!state.can_apply_plugin_preview(
            true,
            true,
            false,
            Some(96_000),
            Some(GrantClass::Adjust),
            true,
            false,
        ));
        assert!(state.can_apply_plugin_preview(
            true,
            true,
            false,
            Some(96_000),
            Some(GrantClass::Onboard),
            true,
            false,
        ));
        assert_eq!(state.commit_plugin_preview(), Some(curve));
        assert_eq!(state.target, EditTarget::Device);
        assert!(state.follows_device());
    }

    #[test]
    fn grouped_package_tabs_and_previews_are_local_even_if_device_writes_are_authorized() {
        use PresetGroup::{Custom, Game, Music, Named};
        let films = Named {
            id: "films".into(),
            label: "电影".into(),
        };
        let night = Named {
            id: "at-night".into(),
            label: "深夜 · Night".into(),
        };
        let mut state = EqualizerState::new(true);
        state.load_presets(vec![
            preset("Game example", Game, PresetSource::Plugin),
            preset("Cinema example", films.clone(), PresetSource::Plugin),
            preset("Music B", Music, PresetSource::Plugin),
            preset("Music A", Music, PresetSource::Plugin),
            preset("Night example", night.clone(), PresetSource::Plugin),
            preset("Local curve", Custom, PresetSource::LocalCustom),
        ]);
        let groups = state.preset_groups(true);
        assert_eq!(groups, [Game, films, Music, night, Custom]);
        let labels: Vec<_> = groups.iter().map(|group| group_tab_spec(group).1).collect();
        assert_eq!(labels, ["游戏", "电影", "音乐", "深夜 · Night", "自定义"]);
        let mut readback = flat_curve();
        readback.preamp_db = -3;
        for (group, names) in groups.iter().zip([
            &["Game example"][..],
            &["Cinema example"],
            &["Music B", "Music A"],
            &["Night example"],
            &["Local curve"],
        ]) {
            state.select_group(group);
            assert_eq!(
                state
                    .visible_presets()
                    .map(|(_, preset)| preset.name.as_str())
                    .collect::<Vec<_>>(),
                names,
            );
            let expected_source = if *group == Custom {
                PresetSource::LocalCustom
            } else {
                PresetSource::Plugin
            };
            assert_eq!(state.group_source(), expected_source);
            for &name in names {
                let key = PresetKey {
                    name: name.into(),
                    group: group.clone(),
                };
                assert_eq!(state.choose_preset(&key, false), Some(flat_curve()));
                assert_eq!(state.choose_preset(&key, true), None);
                state.start_plugin_preview(key);
                assert_eq!(state.selected_preset().unwrap().name, name);
                assert_eq!(state.selected_preset().unwrap().source, expected_source);
                assert_eq!(state.target, EditTarget::PluginPreview);
                assert_eq!(
                    state.device_change(Some(96_000), flat_curve(), Some(&readback)),
                    None
                );
            }
        }
    }

    #[test]
    fn v1_and_local_only_tabs_preserve_distinct_plugin_and_custom_origins() {
        use PresetGroup::{Custom, Plugin};
        let mut package = EqualizerState::new(true);
        package.load_presets(vec![
            preset("V1 B", Plugin, PresetSource::Plugin),
            preset("V1 A", Plugin, PresetSource::Plugin),
            preset("User curve", Custom, PresetSource::LocalCustom),
        ]);
        assert_eq!(package.preset_groups(true), [Plugin, Custom]);
        assert_eq!(group_tab_spec(&package.group).1, "插件附带");
        assert_eq!(package.group_source(), PresetSource::Plugin);
        assert_eq!(
            package
                .visible_presets()
                .map(|(_, preset)| preset.name.as_str())
                .collect::<Vec<_>>(),
            ["V1 B", "V1 A"],
        );
        package.select_group(&Custom);
        assert_eq!(package.group_source(), PresetSource::LocalCustom);

        let mut peq_no_bundled = EqualizerState::new(false);
        assert_eq!(peq_no_bundled.group, Custom);
        assert_eq!(peq_no_bundled.preset_groups(false), [Custom]);
        peq_no_bundled.load_presets(vec![preset(
            "Offline local",
            Custom,
            PresetSource::LocalCustom,
        )]);
        assert_eq!(peq_no_bundled.preset_groups(false), [Custom]);
        assert_eq!(
            peq_no_bundled.choose_preset(&PresetKey::from(&peq_no_bundled.presets[0]), false),
            Some(flat_curve())
        );
    }

    #[test]
    fn sample_rate_clamping_and_deletion_cleanup_follow_declared_limits() {
        let low_rate = flat_curve_for(Some(24_000));
        assert!(curve_fits_sample_rate(&low_rate, Some(24_000)));
        assert!(!curve_fits_sample_rate(&flat_curve(), Some(24_000)));
        assert!(curve_fits_sample_rate(&flat_curve(), Some(96_000)));
        assert!(curve_fits_sample_rate(&flat_curve(), None));

        let mut state = EqualizerState::new(true);
        let custom = preset("自建一", PresetGroup::Custom, PresetSource::LocalCustom);
        state.load_presets(vec![
            preset("包内一", PresetGroup::Plugin, PresetSource::Plugin),
            custom.clone(),
        ]);
        state.start_plugin_preview(PresetKey::from(&custom));
        assert!(state.deleted("自建一"));
        assert!(state.selected_preset().is_none());
        assert_eq!(state.target, EditTarget::Device);
        assert!(!state.deleted("不存在"));
    }

    #[test]
    fn rename_updates_selected_custom_preset_and_closes_form() {
        let mut state = EqualizerState::new(true);
        let custom = preset("旧名称", PresetGroup::Custom, PresetSource::LocalCustom);
        state.load_presets(vec![custom.clone()]);
        state.start_plugin_preview(PresetKey::from(&custom));
        state.open_form(Some("旧名称".into()));
        state.saved("新名称".into());
        assert_eq!(state.group, PresetGroup::Custom);
        assert!(!state.form_open);
        assert_eq!(state.selected.as_ref().unwrap().name, "新名称");
    }

    #[test]
    fn typing_a_decimal_point_does_not_queue_a_partial_edit() {
        assert_eq!(Field::Gain.parse("1."), None);
        assert_eq!(Field::Gain.parse("1.25"), Some(125));
    }

    #[test]
    fn an_unsafe_curve_does_not_send_a_device_change() {
        let current = flat_curve();
        let mut desired = current.clone();
        desired.bands[2] = EqBand {
            frequency_hz: 6336,
            gain_cdb: 1200,
            q_centi: 20,
        };
        assert_eq!(device_change(Some(96_000), desired, Some(&current)), None);
    }

    #[test]
    fn encoding_preflight_marks_each_unsafe_band_even_with_other_fields_incomplete() {
        let mut bands = flat_curve().bands.map(Some);
        bands[1] = None;
        bands[2] = Some(EqBand {
            frequency_hz: 6336,
            gain_cdb: 1200,
            q_centi: 20,
        });
        bands[7] = Some(EqBand {
            frequency_hz: 6335,
            ..bands[2].unwrap()
        });
        let mut expected = [false; 10];
        expected[2] = true;
        assert_eq!(unstable_bands(Some(96_000), bands), expected);
        assert_eq!(unstable_bands(None, bands), [false; 10]);
        assert!(encoding_warning(&expected).unwrap().contains("3"));
    }

    #[test]
    fn matching_requires_a_unique_curve_and_direct_label_falls_back_to_confirmed_curve() {
        let curve = flat_curve();
        let mut other = curve.clone();
        other.preamp_db = -2;

        let mut state = EqualizerState::new(true);
        assert!(!state.presets_loaded);
        state.load_presets(vec![EqPreset {
            name: "其他预设".into(),
            description: String::new(),
            group: PresetGroup::Music,
            source: PresetSource::Plugin,
            curve: other,
        }]);
        assert!(state.presets_loaded);
        assert_eq!(state.matching(&curve, Some(96_000)), None);
        assert_eq!(
            device_curve_label(state.matching(&curve, Some(96_000))),
            "设备当前：已确认曲线"
        );

        let bundled = preset("包内示例", PresetGroup::Music, PresetSource::Plugin);
        state.load_presets(vec![bundled.clone()]);
        assert_eq!(state.matching(&curve, Some(96_000)), Some(&bundled));
        assert_eq!(
            device_curve_label(state.matching(&curve, Some(96_000))),
            "设备当前预设：包内示例"
        );

        let local = preset("本机示例", PresetGroup::Custom, PresetSource::LocalCustom);
        state.load_presets(vec![local.clone()]);
        assert_eq!(state.matching(&curve, Some(96_000)), Some(&local));

        let copy = preset(
            "包内示例 副本",
            PresetGroup::Custom,
            PresetSource::LocalCustom,
        );
        state.load_presets(vec![bundled.clone(), copy.clone()]);
        state.start_plugin_preview(PresetKey::from(&copy));
        assert_eq!(state.matching(&curve, Some(96_000)), None);

        let bundled_dup = preset("包内示例二", PresetGroup::Game, PresetSource::Plugin);
        state.load_presets(vec![bundled, bundled_dup]);
        assert_eq!(state.matching(&curve, Some(96_000)), None);
        let local_dup = preset("本机示例二", PresetGroup::Custom, PresetSource::LocalCustom);
        state.load_presets(vec![local.clone(), local_dup]);
        assert_eq!(state.matching(&curve, Some(96_000)), None);

        let mut renamed_dup = local.clone();
        renamed_dup.name = "改名后本机".into();
        renamed_dup.curve.preamp_db = 2;
        state.load_presets(vec![local.clone(), renamed_dup]);
        assert_eq!(state.matching(&curve, Some(96_000)), Some(&local));
        state.target = EditTarget::Local;
        assert_eq!(state.matching(&curve, Some(96_000)), Some(&local));
        assert_eq!(state.matching(&curve, Some(24_000)), None);
    }

    #[test]
    fn undo_redo_and_reset_flat_deduplicate_and_cap_at_max_undo() {
        let mut state = EqualizerState::default();
        assert!(!state.can_undo());
        assert!(!state.can_redo());

        let base = flat_curve();
        state.push_undo(base.clone());
        state.push_undo(base.clone());
        assert_eq!(state.undo_stack.len(), 1);

        let mut changed = base.clone();
        changed.preamp_db = -1;
        assert_eq!(state.undo(Some(changed.clone())), Some(base.clone()));
        assert!(state.can_redo());
        assert_eq!(state.redo(Some(base.clone())), Some(changed.clone()));
        assert!(state.reset_flat(Some(96_000), Some(changed)).is_some());
        assert!(state.reset_flat(Some(96_000), Some(base)).is_none());

        for step in 0..(MAX_UNDO + 10) {
            let mut curve = flat_curve();
            curve.bands[0].frequency_hz = 20 + step as u16;
            state.push_undo(curve);
        }
        assert_eq!(state.undo_stack.len(), MAX_UNDO);
        assert_eq!(
            state.undo_stack.last().unwrap().bands[0].frequency_hz,
            20 + (MAX_UNDO + 9) as u16
        );
    }

    #[test]
    fn collapsed_preset_list_keeps_highlighted_preset_visible() {
        assert_eq!(
            select_visible_preset_indices(12, PRESET_COLLAPSE_THRESHOLD, false, None),
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert_eq!(
            select_visible_preset_indices(12, PRESET_COLLAPSE_THRESHOLD, false, Some(10)),
            vec![0, 1, 2, 3, 4, 5, 6, 7, 10]
        );
        assert_eq!(
            select_visible_preset_indices(12, PRESET_COLLAPSE_THRESHOLD, true, Some(10)),
            (0..12).collect::<Vec<_>>()
        );
    }
}
