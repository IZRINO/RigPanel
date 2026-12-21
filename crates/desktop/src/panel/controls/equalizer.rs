use std::cell::RefCell;

use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        Disableable, Icon, IconName, Selectable, Sizable,
        input::{InputEvent, InputState},
        label::Label,
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    CapabilityError, CapabilityId, EqBand, EqCurve, EqPreset, GrantClass, PresetGroup,
    PresetSource, Setting, check_eq_band_encoding,
};
use rigpanel_presentation as text;

use crate::{
    numeric::decimal_units,
    theme::{
        BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
        mono_font,
    },
};

use super::{Command, SettingsPanel, Tab};
use crate::panel::selection::{Choice, ChoiceGroup};
use crate::theme::controls::{
    Button, Field as ControlField, NoticeBar, NoticeTone, busy_spinner, chamfer_backdrop,
    disclosure_toggle, section_heading,
};

mod preview;
mod sliders;
use preview::Preview;
use sliders::{BandSliders, SliderField};

#[derive(Clone)]
struct PresetKey {
    name: String,
    group: PresetGroup,
}

impl From<&EqPreset> for PresetKey {
    fn from(preset: &EqPreset) -> Self {
        Self {
            name: preset.name.clone(),
            group: preset.group.clone(),
        }
    }
}

struct PresetForm {
    replacing: Option<String>,
    curve: EqCurve,
    name: Entity<InputState>,
    description: Entity<InputState>,
    _subscription: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditTarget {
    Device,
    Local,
    PluginPreview,
}

const MAX_UNDO: usize = 32;

pub(super) struct EqualizerEditor {
    pub(super) presets: Vec<EqPreset>,
    pub(super) presets_loaded: bool,
    draft: Option<Draft>,
    target: EditTarget,
    group: PresetGroup,
    presets_expanded: bool,
    selected: Option<PresetKey>,
    form: Option<PresetForm>,
    sliders: Option<BandSliders>,
    table_preferred: bool,
    undo_stack: Vec<EqCurve>,
    redo_stack: Vec<EqCurve>,
    last_valid_curve: Option<EqCurve>,
    suppress_input_undo: bool,
    preview: Option<Preview>,
    plot_cache: RefCell<Option<preview::CachedPlot>>,
    plot_interaction: RefCell<preview::PlotInteraction>,
}

impl Default for EqualizerEditor {
    fn default() -> Self {
        Self {
            presets: Vec::new(),
            presets_loaded: false,
            draft: None,
            target: EditTarget::Device,
            group: PresetGroup::Custom,
            presets_expanded: false,
            selected: None,
            form: None,
            sliders: None,
            table_preferred: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_valid_curve: None,
            suppress_input_undo: false,
            preview: None,
            plot_cache: RefCell::new(None),
            plot_interaction: RefCell::new(preview::PlotInteraction::default()),
        }
    }
}

impl EqualizerEditor {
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

    fn preset_groups(&self, package_presets_declared: bool) -> Vec<PresetGroup> {
        use PresetGroup::{Custom, Plugin};
        let mut groups = Vec::new();
        // Package resources arrive in declaration order with non-empty groups.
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

    fn select_group(&mut self, group: &PresetGroup) {
        if &self.group != group {
            self.presets_expanded = false;
        }
        self.group.clone_from(group);
    }

    fn visible_presets(&self) -> impl Iterator<Item = (usize, &EqPreset)> + Clone {
        self.presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| preset.group == self.group)
    }

    fn group_source(&self) -> PresetSource {
        // Empty lists still need a loading/empty label. Populated groups use the data origin.
        self.visible_presets().next().map_or(
            if self.group == PresetGroup::Custom {
                PresetSource::LocalCustom
            } else {
                PresetSource::Plugin
            },
            |(_, preset)| preset.source,
        )
    }

    fn find_preset(&self, key: &PresetKey) -> Option<&EqPreset> {
        self.presets
            .iter()
            .find(|preset| preset.group == key.group && preset.name == key.name)
    }

    fn choose_preset(&self, key: &PresetKey, finishing: bool) -> Option<EqCurve> {
        if self.form.is_some() || finishing {
            return None;
        }
        self.find_preset(key).map(|preset| preset.curve.clone())
    }

    fn start_plugin_preview(&mut self, key: PresetKey) {
        self.target = EditTarget::PluginPreview;
        self.selected = Some(key);
    }

    fn follows_device(&self) -> bool {
        self.target == EditTarget::Device
    }

    fn device_change(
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

    fn use_curve(&mut self, curve: EqCurve, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        self.plot_interaction.borrow_mut().clear_drag();
        let active_band = self
            .sliders
            .as_ref()
            .map(|sliders| sliders.band)
            .or_else(|| {
                (self.target != EditTarget::PluginPreview && !self.table_preferred).then_some(0)
            });
        self.last_valid_curve = Some(curve.clone());
        self.draft = Some(Draft::new(curve, window, cx));
        self.sliders = active_band.and_then(|band| {
            self.draft
                .as_ref()
                .map(|draft| BandSliders::new(draft, band, window, cx))
        });
    }

    pub(super) fn use_device(
        &mut self,
        curve: EqCurve,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        if self.follows_device() {
            if self.draft.is_none() {
                self.undo_stack.clear();
                self.redo_stack.clear();
            }
            self.selected = None;
            self.use_curve(curve, window, cx);
        }
    }

    pub(super) fn clear_device(&mut self) {
        if self.follows_device() {
            self.draft = None;
            self.selected = None;
            self.sliders = None;
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.last_valid_curve = None;
            self.plot_interaction.borrow_mut().clear_drag();
        }
    }

    fn push_undo(&mut self, snapshot: EqCurve) {
        if self.undo_stack.last() == Some(&snapshot) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }

    fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn is_dragging_plot(&self) -> bool {
        self.plot_interaction.borrow().dragging.is_some()
    }

    fn selected_preset(&self) -> Option<&EqPreset> {
        self.find_preset(self.selected.as_ref()?)
    }

    fn matching(&self, current: &EqCurve, sample_rate_hz: Option<u32>) -> Option<&EqPreset> {
        rigpanel_platform::unique_matching_preset(current, &self.presets, sample_rate_hz)
    }

    fn select_band(&mut self, band: usize, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        if self
            .sliders
            .as_ref()
            .is_some_and(|sliders| sliders.band == band)
        {
            return;
        }
        if let Some(draft) = &self.draft
            && draft.bands.get(band).is_some()
        {
            self.sliders = Some(BandSliders::new(draft, band, window, cx));
            cx.notify();
        }
    }

    fn edit_preset(
        &mut self,
        replacing: Option<String>,
        name: String,
        description: String,
        curve: EqCurve,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("预设名称")
                .default_value(name)
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.form = Some(PresetForm {
            replacing,
            curve,
            _subscription: cx.observe(&name, |_, _, cx| cx.notify()),
            name,
            description: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("描述（可选）")
                    .default_value(description)
            }),
        });
        cx.notify();
    }

    pub(super) fn saved(&mut self, name: String) {
        self.group = PresetGroup::Custom;
        if let Some(replacing) = self.form.as_ref().and_then(|form| form.replacing.as_ref())
            && let Some(key) = &mut self.selected
            && key.group == PresetGroup::Custom
            && key.name == *replacing
        {
            key.name = name;
        }
        self.form = None;
    }

    pub(super) fn deleted(&mut self, name: &str) -> bool {
        if self
            .selected
            .as_ref()
            .is_some_and(|p| p.group == PresetGroup::Custom && p.name == name)
        {
            self.selected = None;
            self.form = None;
            if self.target == EditTarget::PluginPreview {
                self.target = EditTarget::Device;
                self.draft = None;
                self.sliders = None;
                return true;
            }
        }
        false
    }

    pub(super) fn applied(&mut self, curve: &EqCurve, cx: &App) {
        if self.follows_device()
            && let Some(draft) = &mut self.draft
            && draft.curve(cx).as_ref() == Ok(curve)
        {
            draft.base = curve.clone();
        }
    }

    pub(super) fn form_open(&self) -> bool {
        self.form.is_some()
    }

    pub(super) fn close_form(&mut self, cx: &mut Context<SettingsPanel>) -> bool {
        let closed = self.form.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }
}

#[derive(Clone, Copy)]
enum Field {
    Frequency,
    Gain,
    Q,
    Preamp,
}

impl Field {
    fn index(self) -> usize {
        match self {
            Self::Frequency => 0,
            Self::Gain => 1,
            Self::Q => 2,
            Self::Preamp => 3,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Frequency => "频率 (Hz)",
            Self::Gain => "增益 (dB)",
            Self::Q => "Q 值",
            Self::Preamp => "全局增益 (dB)",
        }
    }

    fn places(self) -> u32 {
        match self {
            Self::Frequency | Self::Preamp => 0,
            Self::Gain | Self::Q => 2,
        }
    }

    fn limits(self) -> (i32, i32) {
        match self {
            Self::Frequency => (20, 20_000),
            Self::Gain => (-1_200, 1_200),
            Self::Q => (20, 1_200),
            Self::Preamp => (-12, 8),
        }
    }

    fn parse(self, text: &str) -> Option<i32> {
        if text.trim_end().ends_with('.') {
            return None;
        }
        let value = decimal_units(text, self.places())?;
        let (min, max) = self.limits();
        (min..=max).contains(&value).then_some(value)
    }

    fn format(self, value: i32) -> String {
        if self.places() == 0 {
            value.to_string()
        } else {
            let sign = if value < 0 { "-" } else { "" };
            let absolute = value.abs();
            format!("{sign}{}.{:02}", absolute / 100, absolute % 100)
        }
    }

    fn step(self) -> f64 {
        match self {
            Self::Gain | Self::Q => 0.01,
            Self::Frequency | Self::Preamp => 1.,
        }
    }

    fn error(self, band: Option<usize>) -> String {
        let (min, max) = self.limits();
        format!(
            "请将{}设在 {} 至 {} 之间。",
            self.label(band),
            self.format(min),
            self.format(max)
        )
    }

    fn label(self, band: Option<usize>) -> String {
        let field_name = self.name();
        match band {
            Some(band) => format!("频段 {} {field_name}", band + 1),
            None => field_name.into(),
        }
    }

    fn render(
        self,
        band: Option<usize>,
        input: &Entity<InputState>,
        disabled: bool,
        cx: &App,
    ) -> ControlField {
        let color = Palette::new(cx).danger_ink;
        ControlField::number(input)
            .small()
            .font(mono_font(cx))
            .disabled(disabled)
            .accessibility_label(self.label(band))
            .when(self.parse(&input.read(cx).value()).is_none(), |field| {
                field.border_color(color).aria_description(self.error(band))
            })
            .w_full()
    }
}

const BAND_FIELDS: [Field; 3] = [Field::Frequency, Field::Gain, Field::Q];

pub(super) struct Draft {
    base: EqCurve,
    bands: [[Entity<InputState>; 3]; 10],
    preamp: Entity<InputState>,
    preamp_slider: SliderField,
    _subscriptions: Vec<Subscription>,
}

impl Draft {
    fn new(base: EqCurve, window: &mut Window, cx: &mut Context<SettingsPanel>) -> Self {
        let mut subscriptions = Vec::new();
        let mut create_input = |field: Field, value: i32| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(field.format(value))
                    .step(field.step())
            });
            subscriptions.push(
                cx.subscribe_in(&input, window, |view, _, event, window, cx| {
                    match event {
                        InputEvent::Change => {
                            if view.equalizer.suppress_input_undo
                                || view.equalizer.is_dragging_plot()
                            {
                                return;
                            }
                            if let Some(current) =
                                view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok())
                            {
                                if let Some(prev) = view.equalizer.last_valid_curve.clone()
                                    && prev != current
                                {
                                    view.equalizer.push_undo(prev);
                                }
                                view.equalizer.last_valid_curve = Some(current);
                            }
                            if view.equalizer.follows_device() {
                                view.stage_eq_change(window, cx);
                            }
                        }
                        InputEvent::PressEnter { .. } => {
                            if let Some(curve) = view.live_eq_curve(cx) {
                                view.apply(Setting::Peq(curve), window, cx);
                            }
                        }
                        _ => return,
                    }
                    cx.notify();
                }),
            );
            input
        };
        let bands = std::array::from_fn(|index| {
            let band = &base.bands[index];
            [
                create_input(Field::Frequency, i32::from(band.frequency_hz)),
                create_input(Field::Gain, i32::from(band.gain_cdb)),
                create_input(Field::Q, i32::from(band.q_centi)),
            ]
        });
        let preamp_value = i32::from(base.preamp_db);
        let preamp = create_input(Field::Preamp, preamp_value);
        let preamp_slider = SliderField::new(Field::Preamp, &preamp, preamp_value, window, cx);
        Self {
            base,
            bands,
            preamp,
            preamp_slider,
            _subscriptions: subscriptions,
        }
    }

    fn band(&self, index: usize, cx: &App) -> Result<EqBand, String> {
        let parse = |column: usize| {
            let field = BAND_FIELDS[column];
            field
                .parse(&self.bands[index][column].read(cx).value())
                .ok_or_else(|| field.error(Some(index)))
        };
        Ok(EqBand {
            frequency_hz: parse(0)? as u16,
            gain_cdb: parse(1)? as i16,
            q_centi: parse(2)? as u16,
        })
    }

    fn curve(&self, cx: &App) -> Result<EqCurve, String> {
        let mut curve = self.base.clone();
        for (index, band) in curve.bands.iter_mut().enumerate() {
            *band = self.band(index, cx)?;
        }
        curve.preamp_db = Field::Preamp
            .parse(&self.preamp.read(cx).value())
            .ok_or_else(|| Field::Preamp.error(None))? as i8;
        curve
            .validate()
            .map_err(|err| text::error(err).to_string())?;
        Ok(curve)
    }

    fn curve_for(&self, sample_rate_hz: Option<u32>, cx: &App) -> Result<EqCurve, String> {
        let curve = self.curve(cx)?;
        if let Some(rate) = sample_rate_hz
            && let Some((index, _)) = curve
                .bands
                .iter()
                .enumerate()
                .find(|(_, band)| 2 * u32::from(band.frequency_hz) >= rate)
        {
            return Err(format!(
                "频段 {} 频率须低于当前采样率的一半（{} Hz）。",
                index + 1,
                rate / 2
            ));
        }
        Ok(curve)
    }

    fn table(
        &self,
        unstable: &[bool; 10],
        disabled: bool,
        package_preview: bool,
        cx: &App,
    ) -> impl IntoElement {
        let Palette {
            border,
            muted,
            danger_ink,
            ..
        } = Palette::new(cx);
        let mut table = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pb_2()
                .border_b_1()
                .border_color(border)
                .child(
                    Label::new("频段")
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(muted)
                        .w_12(),
                )
                .children(BAND_FIELDS.map(|field| {
                    div()
                        .id(("eq-table-heading", field.index()))
                        .flex_1()
                        .min_w_0()
                        .child(
                            Label::new(field.name())
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(muted),
                        )
                })),
        );
        for (index, row) in self.bands.iter().enumerate() {
            let unsafe_band = unstable[index];
            table = table.child(
                div()
                    .id(("eq-table-row", index))
                    .when(unsafe_band, |d| {
                        d.aria_description(format!(
                            "频段 {} 参数超出硬件滤波稳定范围，请微调频率、增益或 Q 值",
                            index + 1
                        ))
                    })
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w_12()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Label::new((index + 1).to_string())
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .line_height(LH_TELEMETRY_READOUT)
                                    .text_color(if unsafe_band { danger_ink } else { muted }),
                            )
                            .when(unsafe_band, |d| {
                                d.child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size(px(12.))
                                        .flex_shrink_0()
                                        .text_color(danger_ink),
                                )
                            }),
                    )
                    .children(row.iter().zip(BAND_FIELDS).map(|(input, field)| {
                        let cell = div().flex_1().min_w_0();
                        if package_preview {
                            cell.child(
                                Label::new(input.read(cx).value())
                                    .id((
                                        "eq-preview-value",
                                        index * BAND_FIELDS.len() + field.index(),
                                    ))
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .line_height(px(23.)),
                            )
                        } else {
                            cell.child(field.render(Some(index), input, disabled, cx))
                        }
                    })),
            );
        }
        table
    }
}

fn unstable_bands(sample_rate_hz: Option<u32>, bands: [Option<EqBand>; 10]) -> [bool; 10] {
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

fn encoding_warning(unstable: &[bool; 10]) -> Option<String> {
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

fn group_tab(group: &PresetGroup) -> (SharedString, SharedString) {
    let id = match group {
        PresetGroup::Music => "music-presets".into(),
        PresetGroup::Game => "game-presets".into(),
        PresetGroup::Custom => "custom-presets".into(),
        PresetGroup::Plugin => "plugin-presets".into(),
        PresetGroup::Named { id, .. } => format!("package-preset-group:{id}").into(),
    };
    (id, group.display_label().to_owned().into())
}

fn flat_curve() -> EqCurve {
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

fn flat_curve_for(sample_rate_hz: Option<u32>) -> EqCurve {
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

fn curve_fits_sample_rate(curve: &EqCurve, sample_rate_hz: Option<u32>) -> bool {
    sample_rate_hz.is_none_or(|rate| {
        curve
            .bands
            .iter()
            .all(|band| 2 * u32::from(band.frequency_hz) < rate)
    })
}

fn device_change(
    sample_rate_hz: Option<u32>,
    desired: EqCurve,
    current: Option<&EqCurve>,
) -> Option<EqCurve> {
    (current? != &desired
        && desired.validate().is_ok()
        && !unstable_bands(sample_rate_hz, desired.bands.map(Some)).contains(&true))
    .then_some(desired)
}

impl SettingsPanel {
    fn eq_sample_rate_hz(&self) -> Option<u32> {
        self.controls
            .as_ref()
            .and_then(|controls| controls.eq_sample_rate_hz)
            .or(self.row.eq_sample_rate_hz)
    }

    fn can_edit_eq(&self) -> bool {
        match self.equalizer.target {
            EditTarget::Device => self.can_apply(CapabilityId::AudioPeq),
            EditTarget::Local => true,
            EditTarget::PluginPreview => false,
        }
    }

    fn can_start_local_eq(&self) -> bool {
        self.equalizer.target != EditTarget::Local
            && !self.finishing_settings()
            && !self.can_apply(CapabilityId::AudioPeq)
    }

    fn new_local_curve_button(&self, cx: &mut Context<Self>) -> Button {
        eq_button("new-local-eq")
            .label("新建本地曲线")
            .disabled(!self.can_start_local_eq())
            .on_click(cx.listener(|view, _, window, cx| {
                if view.can_start_local_eq() {
                    let curve = flat_curve_for(view.eq_sample_rate_hz());
                    view.equalizer.target = EditTarget::Local;
                    view.equalizer.selected = None;
                    view.equalizer.use_curve(curve, window, cx);
                    cx.notify();
                }
            }))
    }

    fn finish_local_eq(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.equalizer.follows_device() && !self.finishing_settings() {
            self.equalizer.target = EditTarget::Device;
            self.restore_device_eq(window, cx);
        }
    }

    pub(super) fn restore_device_eq(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(curve) = self.device_curve().cloned() {
            self.equalizer.use_device(curve, window, cx);
        } else {
            self.equalizer.clear_device();
        }
        cx.notify();
    }

    fn device_curve(&self) -> Option<&EqCurve> {
        if !self.permissions_for(CapabilityId::AudioPeq).read || self.needs_read {
            return None;
        }
        match self.reading(CapabilityId::AudioPeq) {
            Some(Ok(Setting::Peq(curve))) => Some(curve),
            _ => None,
        }
    }

    pub(super) fn render_quick_eq(
        &self,
        viewport_width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Palette { border, .. } = Palette::new(cx);
        let has_custom = !self.row.custom_settings.is_empty();
        self.preset_picker(viewport_width, true, cx)
            .when(has_custom, |d| d.pb_4().border_b_1().border_color(border))
    }

    pub(super) fn matching_preset(&self) -> Option<&EqPreset> {
        self.equalizer
            .matching(self.device_curve()?, self.eq_sample_rate_hz())
    }

    fn set_band_inputs(
        &mut self,
        band: usize,
        freq_hz: Option<u16>,
        gain_cdb: Option<i16>,
        q_centi: Option<u16>,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        self.equalizer.suppress_input_undo = true;
        if let Some(draft) = &self.equalizer.draft
            && let Some(row) = draft.bands.get(band)
        {
            if let Some(hz) = freq_hz {
                let text = Field::Frequency.format(i32::from(hz));
                if row[0].read(cx).value().as_ref() != text.as_str() {
                    row[0].update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            if let Some(gain) = gain_cdb {
                let text = Field::Gain.format(i32::from(gain));
                if row[1].read(cx).value().as_ref() != text.as_str() {
                    row[1].update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            if let Some(q) = q_centi {
                let text = Field::Q.format(i32::from(q));
                if row[2].read(cx).value().as_ref() != text.as_str() {
                    row[2].update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
        }
        self.equalizer.suppress_input_undo = false;
    }

    pub(super) fn undo_eq(&mut self, window: &mut Window, cx: &mut Context<SettingsPanel>) -> bool {
        if !self.can_edit_eq() || self.equalizer.form.is_some() {
            return false;
        }
        let Some(previous) = self.equalizer.undo_stack.pop() else {
            return false;
        };
        if let Some(current) = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()) {
            self.equalizer.redo_stack.push(current);
        }
        self.equalizer.suppress_input_undo = true;
        self.equalizer.use_curve(previous, window, cx);
        self.equalizer.suppress_input_undo = false;
        if self.equalizer.follows_device() {
            self.stage_eq_change(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn redo_eq(&mut self, window: &mut Window, cx: &mut Context<SettingsPanel>) -> bool {
        if !self.can_edit_eq() || self.equalizer.form.is_some() {
            return false;
        }
        let Some(next) = self.equalizer.redo_stack.pop() else {
            return false;
        };
        if let Some(current) = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()) {
            self.equalizer.undo_stack.push(current);
        }
        self.equalizer.suppress_input_undo = true;
        self.equalizer.use_curve(next, window, cx);
        self.equalizer.suppress_input_undo = false;
        if self.equalizer.follows_device() {
            self.stage_eq_change(window, cx);
        }
        cx.notify();
        true
    }

    fn reset_eq_flat(&mut self, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        if !self.can_edit_eq() || self.equalizer.form.is_some() {
            return;
        }
        let flat = flat_curve_for(self.eq_sample_rate_hz());
        if let Some(current) = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()) {
            if current == flat {
                return;
            }
            self.equalizer.push_undo(current);
        }
        self.equalizer.suppress_input_undo = true;
        self.equalizer.use_curve(flat, window, cx);
        self.equalizer.suppress_input_undo = false;
        if self.equalizer.follows_device() {
            self.stage_eq_change(window, cx);
        }
        cx.notify();
    }

    pub(super) fn live_eq_curve(&self, cx: &App) -> Option<EqCurve> {
        let editor = &self.equalizer;
        let draft = editor.draft.as_ref()?;
        if editor.form.is_some()
            || editor.is_dragging_plot()
            || draft.preamp_slider.is_adjusting()
            || editor
                .sliders
                .as_ref()
                .is_some_and(BandSliders::is_adjusting)
        {
            return None;
        }
        let curve = draft.curve_for(self.eq_sample_rate_hz(), cx).ok()?;
        editor.device_change(self.eq_sample_rate_hz(), curve, self.device_curve())
    }

    fn choose_eq_preset(&mut self, key: PresetKey, window: &mut Window, cx: &mut Context<Self>) {
        let finishing = self.finishing_settings();
        if let Some(curve) = self.equalizer.choose_preset(&key, finishing) {
            self.equalizer.start_plugin_preview(key);
            self.equalizer.use_curve(curve, window, cx);
            self.tab = Tab::Equalizer;
            cx.notify();
        }
    }

    fn can_apply_plugin_preview(&self) -> bool {
        let Some(preset) = self.equalizer.selected_preset() else {
            return false;
        };
        self.equalizer.target == EditTarget::PluginPreview
            && self.connected
            && self.single_target
            && !self.connection_unverified
            && preset.curve.validate().is_ok()
            && curve_fits_sample_rate(&preset.curve, self.eq_sample_rate_hz())
            && !unstable_bands(self.eq_sample_rate_hz(), preset.curve.bands.map(Some))
                .contains(&true)
            && self.write_grant(CapabilityId::AudioPeq) == Some(GrantClass::Onboard)
            && self.can_apply(CapabilityId::AudioPeq)
            && !self.finishing_settings()
    }

    fn apply_plugin_preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.can_apply_plugin_preview()
            && let Some(preset) = self.equalizer.selected_preset()
        {
            let curve = preset.curve.clone();
            self.equalizer.target = EditTarget::Device;
            self.apply(Setting::Peq(curve), window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_eq_save_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Equalizer {
            self.open_preset_form(window, cx);
        }
    }

    fn can_open_preset_form(&self) -> bool {
        !self.preset_busy() && !self.finishing_settings() && self.equalizer.form.is_none()
    }

    fn open_preset_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sample_rate_hz = self.eq_sample_rate_hz();
        if self.can_open_preset_form()
            && let Some(curve) = self
                .equalizer
                .draft
                .as_ref()
                .and_then(|draft| draft.curve_for(sample_rate_hz, cx).ok())
        {
            let (name, description) = self.equalizer.selected_preset().map_or_else(
                || (String::new(), String::new()),
                |preset| (format!("{} 副本", preset.name), preset.description.clone()),
            );
            self.equalizer
                .edit_preset(None, name, description, curve, window, cx);
            self.tab = Tab::Equalizer;
        }
    }

    fn rename_preset(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_open_preset_form()
            && let Some(preset) = self
                .equalizer
                .presets
                .iter()
                .find(|preset| preset.name == name && preset.source == PresetSource::LocalCustom)
                .cloned()
        {
            self.equalizer.edit_preset(
                Some(preset.name.clone()),
                preset.name,
                preset.description,
                preset.curve,
                window,
                cx,
            );
            self.tab = Tab::Equalizer;
        }
    }

    pub(super) fn render_equalizer(&self, viewport_width: Pixels, cx: &mut Context<Self>) -> Div {
        let Palette {
            border,
            muted,
            warning_mark,
            ..
        } = Palette::new(cx);
        let wide = viewport_width >= px(1120.);
        let editor = &self.equalizer;
        if let Some(form) = &editor.form {
            return div().child(self.save_preset_form(form, cx));
        }
        let current = self.device_curve();
        let content =
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(self.preset_picker(viewport_width, false, cx));

        let Some(draft) = &editor.draft else {
            return content.when(self.can_start_local_eq(), |content| {
                content.child(div().flex().child(self.new_local_curve_button(cx)))
            });
        };
        let local = editor.target == EditTarget::Local;
        let package_preview = editor.target == EditTarget::PluginPreview;
        let curve = draft.curve_for(self.eq_sample_rate_hz(), cx);
        let bands = std::array::from_fn(|index| draft.band(index, cx).ok());
        let unstable = unstable_bands(self.eq_sample_rate_hz(), bands);
        let warning = encoding_warning(&unstable);
        let unconfirmed = editor.follows_device()
            && curve
                .as_ref()
                .ok()
                .zip(current)
                .is_none_or(|(edit, device)| edit != device);
        let selected_band = editor.sliders.as_ref().map(|sliders| sliders.band);
        let disabled = !self.can_edit_eq();
        let readonly_reason = if disabled {
            self.eq_status().or(if package_preview {
                Some("预设预览期间仅可查看")
            } else {
                None
            })
        } else {
            None
        };
        let preview = div()
            .min_w_0()
            .when(wide, |d| d.flex_1())
            .when(!wide, |d| d.w_full())
            .child(self.eq_preview(
                curve.as_ref().ok(),
                current,
                selected_band,
                &unstable,
                !disabled,
                readonly_reason,
                warning.as_deref(),
                cx,
            ));
        let mode_switch = div().flex().items_center().gap_1().children(
            [("eq-table", "表格", false), ("eq-sliders", "滑块", true)].map(
                |(id, name, sliders)| {
                    eq_button(id)
                        .ghost()
                        .label(name)
                        .selected(sliders == selected_band.is_some())
                        .toggled(sliders == selected_band.is_some())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if sliders == view.equalizer.sliders.is_some() {
                                return;
                            }
                            if sliders {
                                view.equalizer.table_preferred = false;
                                view.equalizer.select_band(0, window, cx);
                            } else {
                                view.equalizer.table_preferred = true;
                                view.equalizer.sliders = None;
                                cx.notify();
                            }
                        }))
                },
            ),
        );
        let parameters = div()
            .id("eq-parameters")
            .role(accesskit::Role::Group)
            .aria_label(if package_preview {
                "频段参数"
            } else {
                "频段设置"
            })
            .when_some(warning.as_ref(), |d, note| d.aria_description(note.clone()))
            .flex()
            .flex_col()
            .min_w_0()
            .gap_3()
            .border_color(border)
            .when(wide, |d| d.w(px(420.)).flex_shrink_0().border_l_1().pl_4())
            .when(!wide, |d| d.w_full().border_t_1().pt_4())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(section_heading(
                        "eq-parameters-heading",
                        if package_preview {
                            "频段参数"
                        } else {
                            "频段设置"
                        },
                        cx,
                    ))
                    .when(!package_preview, |d| d.child(mode_switch)),
            )
            .when(package_preview, |d| {
                d.child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(Label::new("全局增益").text_size(BODY).line_height(LH_BODY))
                        .child(
                            Label::new(format!("{} dB", draft.preamp.read(cx).value()))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .font_weight(FontWeight::MEDIUM)
                                .line_height(LH_TELEMETRY_READOUT),
                        ),
                )
            })
            .when(!package_preview, |d| {
                d.child(
                    draft
                        .preamp_slider
                        .render(Field::Preamp, None, disabled, cx),
                )
            })
            .child(match editor.sliders.as_ref().filter(|_| !package_preview) {
                Some(sliders) => div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(sliders.overview(
                        draft,
                        &unstable,
                        !wide && viewport_width >= px(960.),
                        cx,
                    ))
                    .child(sliders.render(disabled, cx))
                    .into_any_element(),
                None => draft
                    .table(&unstable, disabled, package_preview, cx)
                    .into_any_element(),
            });
        content.child(
            div()
                .border_t_1()
                .border_color(border)
                .pt_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .min_w_0()
                                .gap_2()
                                .child(section_heading(
                                    "eq-editor-heading",
                                    match editor.target {
                                        EditTarget::Local => "本地曲线",
                                        EditTarget::PluginPreview => "预设预览",
                                        EditTarget::Device => "参数均衡器",
                                    },
                                    cx,
                                ))
                                .when(unconfirmed, |d| {
                                    d.child(
                                        div()
                                            .size(px(6.))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(warning_mark),
                                    )
                                    .child(
                                        Label::new("未确认")
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .text_color(muted)
                                            .flex_shrink_0(),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .when(!package_preview, |d| {
                                    d.child(
                                        eq_button("eq-undo")
                                            .accessibility_id("eq-undo")
                                            .accessibility_label("撤销均衡器修改")
                                            .tooltip("撤销 (Ctrl+Z)")
                                            .ghost()
                                            .icon(AssetIcon::Undo2)
                                            .px_2()
                                            .disabled(disabled || !editor.can_undo())
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.undo_eq(window, cx);
                                            })),
                                    )
                                    .child(
                                        eq_button("eq-redo")
                                            .accessibility_id("eq-redo")
                                            .accessibility_label("重做均衡器修改")
                                            .tooltip("重做 (Ctrl+Y)")
                                            .ghost()
                                            .icon(AssetIcon::Redo2)
                                            .px_2()
                                            .disabled(disabled || !editor.can_redo())
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.redo_eq(window, cx);
                                            })),
                                    )
                                    .child(
                                        eq_button("eq-reset-flat")
                                            .accessibility_id("eq-reset-flat")
                                            .icon(AssetIcon::RotateCcw)
                                            .label("恢复平直")
                                            .tooltip(if local {
                                                "将所有频段与全局增益归零"
                                            } else {
                                                "将所有频段与全局增益归零并同步到设备"
                                            })
                                            .disabled(disabled)
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.reset_eq_flat(window, cx);
                                            })),
                                    )
                                })
                                .when(local, |d| {
                                    d.child(
                                        eq_button("finish-local-eq")
                                            .ghost()
                                            .label("放弃本地编辑")
                                            .disabled(self.finishing_settings())
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.finish_local_eq(window, cx);
                                            })),
                                    )
                                })
                                .when(self.can_start_local_eq(), |d| {
                                    d.child(self.new_local_curve_button(cx))
                                })
                                .child(
                                    eq_button("eq-save-as")
                                        .label("另存为")
                                        .disabled(!self.can_open_preset_form() || curve.is_err())
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.open_preset_form(window, cx);
                                        })),
                                )
                                .when(package_preview, |d| {
                                    d.child(
                                        eq_button("apply-plugin-preset")
                                            .accessibility_id("apply-plugin-preset")
                                            .primary()
                                            .label("应用预设")
                                            .disabled(!self.can_apply_plugin_preview())
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.apply_plugin_preview(window, cx);
                                            })),
                                    )
                                }),
                        ),
                )
                .when(local, |d| {
                    d.child(
                        Label::new("在本机编辑并另存为预设。")
                            .text_size(CAPTION)
                            .text_color(muted),
                    )
                })
                .when_some(curve.as_ref().err(), |d, err| {
                    d.child(eq_warning("eq-input-warning", err.clone()))
                })
                .when_some(warning, |d, warning| {
                    d.child(eq_warning("eq-encoding-warning", warning))
                })
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_4()
                        .when(!wide, |d| d.flex_col())
                        .child(preview)
                        .child(parameters),
                ),
        )
    }

    fn preset_picker(&self, viewport_width: Pixels, quick: bool, cx: &mut Context<Self>) -> Div {
        const PRESET_COLLAPSE_THRESHOLD: usize = 8;
        let editor = &self.equalizer;
        let busy = self.preset_busy();
        let muted = Palette::new(cx).muted;
        let current = self.matching_preset();
        let selected = editor.selected_preset();
        let edit = editor.draft.as_ref().and_then(|draft| draft.curve(cx).ok());
        let source = editor.group_source();
        let all_presets: Vec<(usize, &EqPreset)> = editor.visible_presets().collect();
        let total = all_presets.len();
        let empty = total == 0;
        let collapsible = total > PRESET_COLLAPSE_THRESHOLD;
        let visible_indices = select_visible_preset_indices(
            all_presets.len(),
            PRESET_COLLAPSE_THRESHOLD,
            editor.presets_expanded,
            all_presets.iter().position(|(_, preset)| {
                current.is_some_and(|p| std::ptr::eq(p, *preset))
                    || selected.is_some_and(|p| std::ptr::eq(p, *preset))
            }),
        );
        let cols = if viewport_width >= px(1120.) {
            4
        } else if viewport_width >= px(640.) {
            2
        } else {
            1
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(section_heading("eq-presets-heading", "均衡器预设", cx))
                    .when(quick, |d| {
                        d.child(
                            eq_button("open-advanced-eq")
                                .ghost()
                                .icon(IconName::ChevronRight)
                                .label("打开均衡器")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.tab = Tab::Equalizer;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                ChoiceGroup::new(
                    "preset-groups",
                    "均衡器预设分组",
                    editor
                        .preset_groups(self.row.package_presets_declared)
                        .into_iter()
                        .map(|group| {
                            let (id, label) = group_tab(&group);
                            Choice::new(id, label, group)
                        }),
                    editor.group.clone(),
                )
                .tabs(
                    Palette::new(cx),
                    cx.listener(|view, group, _, cx| {
                        view.equalizer.select_group(group);
                        cx.notify();
                    }),
                ),
            )
            .child(
                Label::new(match source {
                    PresetSource::Plugin => "来源：插件附带 · 选择预设开始预览",
                    PresetSource::LocalCustom => text::preset_source(source),
                })
                .text_size(CAPTION)
                .line_height(LH_CAPTION)
                .text_color(muted),
            )
            .when_some(self.device_curve(), |d, _| {
                d.child(
                    Label::new(device_curve_label(current))
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(muted),
                )
            })
            .when(!empty, |d| {
                d.child(div().grid().grid_cols(cols).gap_2().children(
                    visible_indices.into_iter().map(|pos| {
                        let (index, preset) = all_presets[pos];
                        let active = current.is_some_and(|p| std::ptr::eq(p, preset));
                        let unconfirmed = !active
                            && selected.is_some_and(|p| std::ptr::eq(p, preset))
                            && edit.as_ref() == Some(&preset.curve);
                        self.preset_tile(index, preset, active, unconfirmed, cx)
                    }),
                ))
            })
            .when(collapsible, |d| {
                let expanded = editor.presets_expanded;
                let toggle_label = if expanded {
                    "收起预设".to_owned()
                } else {
                    format!("展开全部预设 ({total})")
                };
                d.child(
                    div().flex().child(
                        disclosure_toggle(
                            "eq-presets-toggle",
                            toggle_label,
                            expanded,
                            cx.listener(|view, _, _, cx| {
                                view.equalizer.presets_expanded = !view.equalizer.presets_expanded;
                                cx.notify();
                            }),
                        )
                        .small()
                        .h(px(32.))
                        .px(px(12.)),
                    ),
                )
            })
            .when(empty, |d| {
                let label = match (source, busy) {
                    (PresetSource::Plugin, true) => "正在读取插件附带的预设…",
                    (PresetSource::Plugin, false) => "没有可预览的插件预设",
                    (PresetSource::LocalCustom, _) => "尚无自定义预设",
                };
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(if busy {
                            busy_spinner("eq-presets-loading-spin", px(14.), muted)
                        } else {
                            Icon::new(IconName::Info)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(muted)
                                .into_any_element()
                        })
                        .child(
                            Label::new(label)
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(muted),
                        ),
                )
            })
            .when_some(self.eq_status(), |d, status| {
                d.child(
                    Label::new(status)
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(muted),
                )
            })
    }

    fn preset_tile(
        &self,
        index: usize,
        preset: &EqPreset,
        active: bool,
        unconfirmed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::new(cx);
        let name = preset.name.clone();
        let key = PresetKey::from(preset);
        let preview_only =
            self.row.content_sha256.is_some() || preset.source == PresetSource::Plugin;
        let previewing = self.equalizer.target == EditTarget::PluginPreview;
        let unsafe_curve =
            unstable_bands(self.eq_sample_rate_hz(), preset.curve.bands.map(Some)).contains(&true);
        let tinted = active || (preview_only && unconfirmed);
        let (badge, badge_color) = if active {
            (Some("设备当前"), palette.accent_ink)
        } else if unconfirmed && preview_only && previewing {
            (Some("预览中"), palette.accent_ink)
        } else if unconfirmed {
            (
                Some("未确认"),
                if tinted {
                    palette.accent_ink
                } else {
                    palette.warning_ink
                },
            )
        } else if unsafe_curve {
            (Some("超出稳定范围"), palette.danger_ink)
        } else {
            (None, palette.muted)
        };
        let tile = eq_button(("preset", index))
            .outline()
            .min_h(px(44.))
            .py(px(4.))
            .flex_1()
            .min_w_0()
            .bg(if tinted {
                palette.accent_subtle
            } else {
                palette.well
            })
            .border_color(if tinted {
                palette.accent
            } else if unsafe_curve {
                palette.danger_ink
            } else {
                palette.control_border
            })
            .accessibility_label(if unsafe_curve {
                format!("{name}，超出硬件滤波稳定范围")
            } else {
                name.clone()
            })
            .selected(active)
            .toggled(tinted)
            .disabled(if preview_only {
                self.finishing_settings()
            } else {
                !self.equalizer.follows_device()
                    || !self.can_apply(CapabilityId::AudioPeq)
                    || unsafe_curve
            })
            .when(!preset.description.is_empty(), |tile| {
                tile.tooltip(preset.description.clone())
            })
            .child(
                div()
                    .size_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                Label::new(name.clone())
                                    .min_w_0()
                                    .truncate()
                                    .text_size(BODY)
                                    .line_height(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .when_some(badge, |d, badge| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .flex_shrink_0()
                                        .when(unsafe_curve && !active, |row| {
                                            row.child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .size(px(12.))
                                                    .text_color(palette.danger_ink),
                                            )
                                        })
                                        .child(
                                            Label::new(badge)
                                                .text_color(badge_color)
                                                .text_size(CAPTION)
                                                .line_height(px(16.)),
                                        ),
                                )
                            }),
                    )
                    .when(!preset.description.is_empty(), |row| {
                        row.child(
                            Label::new(preset.description.clone())
                                .w_full()
                                .text_size(CAPTION)
                                .text_color(if tinted { palette.ink } else { palette.muted })
                                .line_height(px(16.))
                                .truncate(),
                        )
                    }),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.choose_eq_preset(key.clone(), window, cx);
            }));
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_2()
            .child(tile)
            .when(preset.source == PresetSource::LocalCustom, |d| {
                d.child(self.preset_actions(index, &preset.name, cx))
            })
    }

    fn preset_actions(&self, index: usize, name: &str, cx: &Context<Self>) -> impl IntoElement {
        let label = format!("{name} 的更多操作");
        let name = name.to_owned();
        let panel = cx.entity().downgrade();
        let can_rename = self.can_open_preset_form();
        eq_button(("custom-preset-actions", index))
            .ghost()
            .size(px(32.))
            .px_0()
            .icon(IconName::Ellipsis)
            .tooltip("预设操作")
            .accessibility_label(label)
            .disabled(self.preset_busy())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let rename_view = panel.clone();
                let rename = name.clone();
                let delete_view = panel.clone();
                let delete = name.clone();
                menu.item(
                    PopupMenuItem::new("重命名预设")
                        .disabled(!can_rename)
                        .on_click(move |_, window, cx| {
                            let _ = rename_view
                                .update(cx, |view, cx| view.rename_preset(&rename, window, cx));
                        }),
                )
                .item(
                    PopupMenuItem::new("删除预设").on_click(move |_, window, cx| {
                        let _ = delete_view.update(cx, |view, cx| {
                            view.confirm(
                                format!("删除「{delete}」？"),
                                "删除本机保存的自定义预设。",
                                "删除预设",
                                Command::DeletePreset {
                                    name: delete.clone(),
                                },
                                window,
                                cx,
                            );
                        });
                    }),
                )
            })
    }

    fn save_preset_form(&self, form: &PresetForm, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.preset_busy();
        let name_empty = form.name.read(cx).value().trim().is_empty();
        let palette = Palette::new(cx);
        div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
            ))
            .child(section_heading(
                "eq-save-preset-heading",
                if form.replacing.is_some() {
                    "重命名预设"
                } else {
                    "另存为自定义预设"
                },
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("预设名称")
                                    .text_size(BODY)
                                    .line_height(LH_BODY)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(
                                ControlField::text(&form.name)
                                    .aria_label("预设名称")
                                    .disabled(disabled),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("预设描述（可选）")
                                    .text_size(BODY)
                                    .line_height(LH_BODY)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(
                                ControlField::text(&form.description)
                                    .aria_label("预设描述")
                                    .disabled(disabled),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        eq_button("cancel-save-preset")
                            .ghost()
                            .label("取消")
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.equalizer.close_form(cx);
                            })),
                    )
                    .child(
                        eq_button("confirm-save-preset")
                            .primary()
                            .label("保存到本机")
                            .disabled(disabled || name_empty)
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(form) = &view.equalizer.form {
                                    let name = form.name.read(cx).value().trim().to_string();
                                    let description =
                                        form.description.read(cx).value().trim().to_string();
                                    if !name.is_empty() {
                                        view.begin(
                                            Command::SavePreset {
                                                replacing: form.replacing.clone(),
                                                name,
                                                description,
                                                curve: form.curve.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            })),
                    ),
            )
    }

    pub(super) fn peq_write_available(&self) -> bool {
        self.row.direct_settings.iter().any(|setting| {
            setting.capability == CapabilityId::AudioPeq
                && setting.write == Some(rigpanel_platform::GrantClass::Onboard)
        })
    }

    fn eq_status(&self) -> Option<&'static str> {
        if self.row.package_presets_declared && !self.peq_write_available() {
            return None;
        }
        match (
            self.connected,
            self.permissions_for(CapabilityId::AudioPeq).onboard,
            self.device_curve(),
            self.writable(CapabilityId::AudioPeq),
        ) {
            (false, _, _, _) => Some("设备未连接"),
            (_, _, None, _) if self.controls.is_none() || self.needs_read => {
                Some("尚未读取设备设置")
            }
            (_, _, None, _) => Some("设备曲线不可用"),
            (_, false, _, _) => Some("当前项仅支持查看"),
            (_, _, _, false) => Some("当前固件只读"),
            _ => None,
        }
    }
}

fn select_visible_preset_indices(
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

fn device_curve_label(matching: Option<&EqPreset>) -> String {
    matching.map_or_else(
        || "设备当前：已确认曲线".into(),
        |preset| format!("设备当前预设：{}", preset.name),
    )
}

fn eq_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .h(px(32.))
        .px(px(12.))
        .text_size(BODY)
}

fn eq_warning(id: &'static str, message: String) -> impl IntoElement {
    NoticeBar::new(id, NoticeTone::Warning, message).alert(true)
}

#[cfg(test)]
mod tests {
    use super::{
        EditTarget, EqBand, EqPreset, EqualizerEditor, Field, PresetGroup, PresetKey, PresetSource,
        device_change, flat_curve, group_tab, unstable_bands,
    };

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
        let mut editor = EqualizerEditor::new(true);
        editor.load_presets(vec![preset(
            "First packaged game preset",
            PresetGroup::Game,
            PresetSource::Plugin,
        )]);
        assert_eq!(editor.group, PresetGroup::Game);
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
        let mut editor = EqualizerEditor::new(true);
        // The package loader hands the editor its declaration order, not a built-in tab order.
        editor.load_presets(vec![
            preset("Game example", Game, PresetSource::Plugin),
            preset("Cinema example", films.clone(), PresetSource::Plugin),
            preset("Music B", Music, PresetSource::Plugin),
            preset("Music A", Music, PresetSource::Plugin),
            preset("Night example", night.clone(), PresetSource::Plugin),
            preset("Local curve", Custom, PresetSource::LocalCustom),
        ]);
        let groups = editor.preset_groups(true);
        assert_eq!(groups, [Game, films, Music, night, Custom]);
        let labels: Vec<_> = groups.iter().map(|group| group_tab(group).1).collect();
        assert_eq!(
            labels
                .iter()
                .map(|label| label.as_str())
                .collect::<Vec<_>>(),
            ["游戏", "电影", "音乐", "深夜 · Night", "自定义"],
        );
        let mut readback = flat_curve();
        readback.preamp_db = -3;
        for (group, names) in groups.iter().zip([
            &["Game example"][..],
            &["Cinema example"],
            &["Music B", "Music A"],
            &["Night example"],
            &["Local curve"],
        ]) {
            editor.select_group(group);
            assert_eq!(
                editor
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
            assert_eq!(editor.group_source(), expected_source);
            for &name in names {
                let key = PresetKey {
                    name: name.into(),
                    group: group.clone(),
                };
                // Only explicit Apply intents dispatch to the device. Both bundled and local
                // presets stay preview-only even when writes are allowed.
                assert_eq!(editor.choose_preset(&key, false), Some(flat_curve()));
                assert_eq!(editor.choose_preset(&key, true), None);
                editor.start_plugin_preview(key.clone());
                let selected = editor.selected_preset().unwrap();
                assert_eq!(selected.name, name);
                assert_eq!(selected.source, expected_source);
                assert_eq!(editor.target, EditTarget::PluginPreview);
                assert_eq!(
                    editor.device_change(Some(96_000), flat_curve(), Some(&readback)),
                    None,
                );
            }
        }
    }

    #[test]
    fn v1_and_local_only_tabs_preserve_distinct_plugin_and_custom_origins() {
        use PresetGroup::{Custom, Plugin};
        let mut package = EqualizerEditor::new(true);
        package.load_presets(vec![
            preset("V1 B", Plugin, PresetSource::Plugin),
            preset("V1 A", Plugin, PresetSource::Plugin),
            preset("User curve", Custom, PresetSource::LocalCustom),
        ]);
        assert_eq!(package.preset_groups(true), [Plugin, Custom]);
        assert_eq!(group_tab(&package.group).1.as_str(), "插件附带");
        assert_eq!(package.group_source(), PresetSource::Plugin);
        assert_eq!(
            package
                .visible_presets()
                .map(|(_, preset)| preset.name.as_str())
                .collect::<Vec<_>>(),
            ["V1 B", "V1 A"],
        );
        assert_eq!(
            package.choose_preset(&PresetKey::from(&package.presets[0]), false),
            Some(flat_curve()),
        );
        package.select_group(&Custom);
        assert_eq!(package.group_source(), PresetSource::LocalCustom);
        assert_eq!(
            package.choose_preset(&PresetKey::from(&package.presets[2]), false),
            Some(flat_curve()),
        );

        // Package without declared package presets exposes only Custom.
        let mut peq_no_bundled = EqualizerEditor::new(false);
        assert_eq!(peq_no_bundled.group, Custom);
        assert_eq!(peq_no_bundled.preset_groups(false), [Custom]);
        assert_eq!(peq_no_bundled.group_source(), PresetSource::LocalCustom);
        peq_no_bundled.load_presets(vec![preset(
            "Offline local",
            Custom,
            PresetSource::LocalCustom,
        )]);
        assert_eq!(peq_no_bundled.preset_groups(false), [Custom]);
        assert_eq!(
            peq_no_bundled.choose_preset(&PresetKey::from(&peq_no_bundled.presets[0]), false),
            Some(flat_curve()),
        );
    }

    #[test]
    fn sample_rate_clamping_and_deletion_cleanup_follow_declared_limits() {
        use super::{curve_fits_sample_rate, flat_curve_for};
        let low_rate = flat_curve_for(Some(24_000));
        assert!(curve_fits_sample_rate(&low_rate, Some(24_000)));
        assert!(!curve_fits_sample_rate(&flat_curve(), Some(24_000)));
        assert!(curve_fits_sample_rate(&flat_curve(), Some(96_000)));
        assert!(curve_fits_sample_rate(&flat_curve(), None));

        let mut editor = EqualizerEditor::new(true);
        let custom = preset("自建一", PresetGroup::Custom, PresetSource::LocalCustom);
        editor.load_presets(vec![
            preset("包内一", PresetGroup::Plugin, PresetSource::Plugin),
            custom.clone(),
        ]);
        editor.start_plugin_preview(PresetKey::from(&custom));
        assert!(editor.deleted("自建一"));
        assert!(editor.selected_preset().is_none());
        assert!(!editor.deleted("不存在"));
    }

    #[test]
    fn a_local_editor_survives_device_invalidation_and_cannot_preflight_a_write() {
        let mut editor = EqualizerEditor {
            target: EditTarget::Local,
            ..EqualizerEditor::default()
        };
        let reading = flat_curve();
        let mut local_curve = reading.clone();
        local_curve.preamp_db = -3;

        editor.clear_device();
        assert_eq!(editor.target, EditTarget::Local);
        assert!(!editor.follows_device());
        assert_eq!(
            editor.device_change(Some(96_000), local_curve.clone(), Some(&reading)),
            None
        );

        editor.target = EditTarget::Device;
        assert!(editor.follows_device());
        assert_eq!(
            editor.device_change(Some(96_000), local_curve.clone(), Some(&reading)),
            Some(local_curve)
        );
    }

    #[test]
    fn typing_a_decimal_point_does_not_queue_a_partial_edit() {
        assert_eq!(Field::Gain.parse("1."), None);
        assert_eq!(Field::Gain.parse("1.25"), Some(125));
    }

    #[test]
    fn selecting_a_preset_submits_that_curve_against_the_current_readback() {
        let rate = Some(96_000);
        let preset = flat_curve();
        let mut device = preset.clone();
        device.preamp_db = -3;
        assert_eq!(
            device_change(rate, preset.clone(), Some(&device)),
            Some(preset.clone())
        );
        assert_eq!(device_change(rate, preset.clone(), Some(&preset)), None);
        assert_eq!(device_change(rate, preset, None), None);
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
    }

    #[test]
    fn matching_requires_a_unique_curve_and_direct_label_falls_back_to_confirmed_curve() {
        use super::device_curve_label;

        let curve = flat_curve();
        let mut other = curve.clone();
        other.preamp_db = -2;

        // 0 matches -> None, unified fallback label is "设备当前：已确认曲线".
        let mut editor = EqualizerEditor::new(true);
        assert!(!editor.presets_loaded);
        editor.load_presets(vec![EqPreset {
            name: "其他预设".into(),
            description: String::new(),
            group: PresetGroup::Music,
            source: PresetSource::Plugin,
            curve: other,
        }]);
        assert!(editor.presets_loaded);
        assert_eq!(editor.matching(&curve, Some(96_000)), None);
        assert_eq!(
            device_curve_label(editor.matching(&curve, Some(96_000))),
            "设备当前：已确认曲线"
        );

        // Unique match works for both bundled plugin presets and local custom curves.
        let bundled = preset("包内示例", PresetGroup::Music, PresetSource::Plugin);
        editor.load_presets(vec![bundled.clone()]);
        assert_eq!(editor.matching(&curve, Some(96_000)), Some(&bundled));
        assert_eq!(
            device_curve_label(editor.matching(&curve, Some(96_000))),
            "设备当前预设：包内示例"
        );

        let local = preset("本机示例", PresetGroup::Custom, PresetSource::LocalCustom);
        editor.load_presets(vec![local.clone()]);
        assert_eq!(editor.matching(&curve, Some(96_000)), Some(&local));
        assert_eq!(
            device_curve_label(editor.matching(&curve, Some(96_000))),
            "设备当前预设：本机示例"
        );

        // Any field difference (preamp_db, frequency_hz, gain_cdb, q_centi) falls back.
        let mut diff_preamp = curve.clone();
        diff_preamp.preamp_db = 1;
        let mut diff_freq = curve.clone();
        diff_freq.bands[0].frequency_hz = 32;
        let mut diff_gain = curve.clone();
        diff_gain.bands[5].gain_cdb = 1;
        let mut diff_q = curve.clone();
        diff_q.bands[9].q_centi = 101;
        for variant in [&diff_preamp, &diff_freq, &diff_gain, &diff_q] {
            assert_eq!(editor.matching(variant, Some(96_000)), None);
            assert_eq!(
                device_curve_label(editor.matching(variant, Some(96_000))),
                "设备当前：已确认曲线"
            );
        }

        // Duplicate across bundled + local custom, even when previewing or editing locally -> None.
        let copy = preset(
            "包内示例 副本",
            PresetGroup::Custom,
            PresetSource::LocalCustom,
        );
        editor.load_presets(vec![bundled.clone(), copy.clone()]);
        editor.start_plugin_preview(PresetKey::from(&copy));
        assert_eq!(editor.matching(&curve, Some(96_000)), None);
        assert_eq!(
            device_curve_label(editor.matching(&curve, Some(96_000))),
            "设备当前：已确认曲线"
        );

        // Same-source duplicates (2 bundled or 2 local) -> None.
        let bundled_dup = preset("包内示例二", PresetGroup::Game, PresetSource::Plugin);
        editor.load_presets(vec![bundled, bundled_dup]);
        assert_eq!(editor.matching(&curve, Some(96_000)), None);
        let local_dup = preset("本机示例二", PresetGroup::Custom, PresetSource::LocalCustom);
        editor.load_presets(vec![local.clone(), local_dup]);
        assert_eq!(editor.matching(&curve, Some(96_000)), None);

        // Dynamic recomputation: deleting or renaming the duplicate restores the unique match.
        let mut renamed_dup = local.clone();
        renamed_dup.name = "改名后本机".into();
        renamed_dup.curve.preamp_db = 2;
        editor.load_presets(vec![local.clone(), renamed_dup]);
        assert_eq!(editor.matching(&curve, Some(96_000)), Some(&local));
        assert_eq!(
            device_curve_label(editor.matching(&curve, Some(96_000))),
            "设备当前预设：本机示例"
        );

        // Preview / Local targets never change the confirmed curve match, and Nyquist-invalid curves never match.
        editor.target = EditTarget::Local;
        assert_eq!(editor.matching(&curve, Some(96_000)), Some(&local));
        assert_eq!(editor.matching(&curve, Some(24_000)), None);
    }

    #[test]
    fn deleting_previewed_custom_preset_unconditionally_exits_plugin_preview() {
        let mut editor = EqualizerEditor::new(true);
        let custom = preset("自建预览", PresetGroup::Custom, PresetSource::LocalCustom);
        editor.load_presets(vec![
            preset("包内一", PresetGroup::Plugin, PresetSource::Plugin),
            custom.clone(),
        ]);
        editor.start_plugin_preview(PresetKey::from(&custom));
        assert_eq!(editor.target, EditTarget::PluginPreview);
        assert!(editor.selected_preset().is_some());

        // Deleting the currently previewed custom preset exits PluginPreview immediately
        // without waiting on device channel availability.
        assert!(editor.deleted("自建预览"));
        assert_eq!(editor.target, EditTarget::Device);
        assert!(editor.follows_device());
        assert!(editor.selected_preset().is_none());
        assert!(editor.draft.is_none());
        assert!(editor.sliders.is_none());
    }

    #[test]
    fn undo_stack_deduplicates_clears_redo_and_caps_at_max_undo() {
        use super::MAX_UNDO;
        let mut editor = EqualizerEditor::default();
        assert!(!editor.can_undo());
        assert!(!editor.can_redo());

        let base = flat_curve();
        editor.push_undo(base.clone());
        editor.push_undo(base.clone());
        assert_eq!(editor.undo_stack.len(), 1);
        assert!(editor.can_undo());

        editor.redo_stack.push(base);
        assert!(editor.can_redo());
        let mut changed = flat_curve();
        changed.preamp_db = -1;
        editor.push_undo(changed);
        assert!(!editor.can_redo());

        for step in 0..(MAX_UNDO + 10) {
            let mut curve = flat_curve();
            curve.bands[0].frequency_hz = 20 + step as u16;
            editor.push_undo(curve);
        }
        assert_eq!(editor.undo_stack.len(), MAX_UNDO);
        assert_eq!(
            editor.undo_stack.last().unwrap().bands[0].frequency_hz,
            20 + (MAX_UNDO + 9) as u16
        );
    }

    #[test]
    fn collapsed_preset_list_keeps_highlighted_preset_visible() {
        use super::select_visible_preset_indices;
        assert_eq!(
            select_visible_preset_indices(12, 8, false, None),
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert_eq!(
            select_visible_preset_indices(12, 8, false, Some(10)),
            vec![0, 1, 2, 3, 4, 5, 6, 7, 10]
        );
        assert_eq!(
            select_visible_preset_indices(12, 8, true, Some(10)),
            (0..12).collect::<Vec<_>>()
        );
    }
}
