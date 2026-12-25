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
    CapabilityId, EqBand, EqCurve, EqPreset, PresetGroup, PresetSource, Setting,
};
use rigpanel_presentation as text;

use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER, mono_font,
};

use super::{Command, SettingsPanel, Tab};
use crate::panel::selection::{Choice, ChoiceGroup};
use crate::theme::controls::{
    Button, Field as ControlField, NoticeBar, NoticeTone, busy_spinner, chamfer_backdrop,
    disclosure_toggle, section_heading,
};

mod preview;
mod sliders;
mod state;
use preview::Preview;
use sliders::{BandSliders, SliderField};
#[cfg(test)]
use state::flat_curve;
use state::{
    BAND_FIELDS, EditTarget, EqualizerState, Field, PRESET_COLLAPSE_THRESHOLD, PresetKey,
    device_curve_label, encoding_warning, group_tab_spec, select_visible_preset_indices,
    unstable_bands,
};

struct PresetForm {
    replacing: Option<String>,
    curve: EqCurve,
    name: Entity<InputState>,
    description: Entity<InputState>,
    _subscription: Subscription,
}

#[derive(Default)]
pub(super) struct EqualizerEditor {
    pub(super) state: EqualizerState,
    draft: Option<Draft>,
    form: Option<PresetForm>,
    sliders: Option<BandSliders>,
    suppress_input_undo: bool,
    preview: Option<Preview>,
    plot_cache: RefCell<Option<preview::CachedPlot>>,
    plot_interaction: RefCell<preview::PlotInteraction>,
}

impl EqualizerEditor {
    pub(super) fn new(package_presets_declared: bool) -> Self {
        Self {
            state: EqualizerState::new(package_presets_declared),
            ..Self::default()
        }
    }

    pub(super) fn load_presets(&mut self, presets: Vec<EqPreset>) {
        self.state.load_presets(presets);
    }

    fn follows_device(&self) -> bool {
        self.state.follows_device()
    }

    fn use_curve(&mut self, curve: EqCurve, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        self.plot_interaction.borrow_mut().clear_drag();
        self.state.dragging_plot = false;
        self.state.adjusting_slider = false;
        let active_band = self
            .sliders
            .as_ref()
            .map(|sliders| sliders.band)
            .or_else(|| {
                (self.state.target != EditTarget::PluginPreview && !self.state.table_preferred)
                    .then_some(0)
            });
        self.state.last_valid_curve = Some(curve.clone());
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
            self.state.use_device(curve.clone(), self.draft.is_some());
            self.use_curve(curve, window, cx);
        }
    }

    pub(super) fn clear_device(&mut self) {
        if self.state.clear_device() {
            self.draft = None;
            self.sliders = None;
            self.plot_interaction.borrow_mut().clear_drag();
        }
    }

    fn push_undo(&mut self, snapshot: EqCurve) {
        self.state.push_undo(snapshot);
    }

    fn is_dragging_plot(&self) -> bool {
        self.state.dragging_plot || self.plot_interaction.borrow().dragging.is_some()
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
        self.state.open_form(replacing.clone());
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
        self.state.saved(name);
        self.form = None;
    }

    pub(super) fn deleted(&mut self, name: &str) -> bool {
        let exited = self.state.deleted(name);
        if self.state.selected.is_none() {
            self.form = None;
        }
        if exited {
            self.draft = None;
            self.sliders = None;
        }
        exited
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
        self.state.close_form();
        if closed {
            cx.notify();
        }
        closed
    }
}

fn render_field(
    field: Field,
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
        .accessibility_label(field.label(band))
        .when(field.parse(&input.read(cx).value()).is_none(), |f| {
            f.border_color(color).aria_description(field.error(band))
        })
        .w_full()
}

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
                                if let Some(prev) = view.equalizer.state.last_valid_curve.clone()
                                    && prev != current
                                {
                                    view.equalizer.push_undo(prev);
                                }
                                view.equalizer.state.last_valid_curve = Some(current);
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
                                    .line_height(LH_TELEMETRY_READOUT),
                            )
                        } else {
                            cell.child(render_field(field, Some(index), input, disabled, cx))
                        }
                    })),
            );
        }
        table
    }
}

fn group_tab(group: &PresetGroup) -> (SharedString, SharedString) {
    let (id, label) = group_tab_spec(group);
    (id.into(), label.into())
}

impl SettingsPanel {
    fn eq_sample_rate_hz(&self) -> Option<u32> {
        self.state.eq_sample_rate_hz()
    }

    fn can_edit_eq(&self) -> bool {
        self.equalizer
            .state
            .can_edit(self.can_apply(CapabilityId::AudioPeq))
    }

    fn can_start_local_eq(&self) -> bool {
        self.equalizer.state.can_start_local(
            self.finishing_settings(),
            self.can_apply(CapabilityId::AudioPeq),
        )
    }

    fn new_local_curve_button(&self, cx: &mut Context<Self>) -> Button {
        eq_button("new-local-eq")
            .accessibility_id("new-local-eq")
            .label("新建本地曲线")
            .disabled(!self.can_start_local_eq())
            .on_click(cx.listener(|view, _, window, cx| {
                if view.can_start_local_eq() {
                    let curve = view.equalizer.state.start_local(view.eq_sample_rate_hz());
                    view.equalizer.use_curve(curve, window, cx);
                    cx.notify();
                }
            }))
    }

    fn finish_local_eq(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.equalizer.follows_device() && !self.finishing_settings() {
            self.equalizer.state.exit_to_device();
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
        self.state.device_curve()
    }

    pub(super) fn render_quick_eq(
        &self,
        viewport_width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Palette { border, .. } = Palette::new(cx);
        let has_custom = !self.state.row.custom_settings.is_empty();
        self.preset_picker(viewport_width, true, cx)
            .when(has_custom, |d| d.pb_4().border_b_1().border_color(border))
    }

    pub(super) fn matching_preset(&self) -> Option<&EqPreset> {
        self.equalizer
            .state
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
        let current = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
        let Some(previous) = self.equalizer.state.undo(current) else {
            return false;
        };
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
        let current = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
        let Some(next) = self.equalizer.state.redo(current) else {
            return false;
        };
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
        let current = self.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
        let Some(flat) = self
            .equalizer
            .state
            .reset_flat(self.eq_sample_rate_hz(), current)
        else {
            return;
        };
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
        let adjusting = editor.state.adjusting_slider
            || draft.preamp_slider.is_adjusting()
            || editor
                .sliders
                .as_ref()
                .is_some_and(BandSliders::is_adjusting);
        if editor.form.is_some() || editor.is_dragging_plot() || adjusting {
            return None;
        }
        let curve = draft.curve_for(self.eq_sample_rate_hz(), cx).ok()?;
        editor
            .state
            .device_change(self.eq_sample_rate_hz(), curve, self.device_curve())
    }

    fn choose_eq_preset(&mut self, key: PresetKey, window: &mut Window, cx: &mut Context<Self>) {
        let finishing = self.finishing_settings();
        if let Some(curve) = self.equalizer.state.choose_preset(&key, finishing) {
            self.equalizer.state.start_plugin_preview(key);
            self.equalizer.use_curve(curve, window, cx);
            self.state.tab = Tab::Equalizer;
            cx.notify();
        }
    }

    fn can_apply_plugin_preview(&self) -> bool {
        self.equalizer.state.can_apply_plugin_preview(
            self.state.connected,
            self.state.single_target,
            self.state.connection_unverified,
            self.eq_sample_rate_hz(),
            self.write_grant(CapabilityId::AudioPeq),
            self.can_apply(CapabilityId::AudioPeq),
            self.finishing_settings(),
        )
    }

    fn apply_plugin_preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.can_apply_plugin_preview()
            && let Some(curve) = self.equalizer.state.commit_plugin_preview()
        {
            self.apply(Setting::Peq(curve), window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_eq_save_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.tab == Tab::Equalizer {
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
            let (name, description) = self.equalizer.state.selected_preset().map_or_else(
                || (String::new(), String::new()),
                |preset| (format!("{} 副本", preset.name), preset.description.clone()),
            );
            self.equalizer
                .edit_preset(None, name, description, curve, window, cx);
            self.state.tab = Tab::Equalizer;
        }
    }

    fn rename_preset(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_open_preset_form()
            && let Some(preset) = self
                .equalizer
                .state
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
            self.state.tab = Tab::Equalizer;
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
        let local = editor.state.target == EditTarget::Local;
        let package_preview = editor.state.target == EditTarget::PluginPreview;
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
                        .accessibility_id(id)
                        .ghost()
                        .label(name)
                        .selected(sliders == selected_band.is_some())
                        .toggled(sliders == selected_band.is_some())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if sliders == view.equalizer.sliders.is_some() {
                                return;
                            }
                            if sliders {
                                view.equalizer.state.table_preferred = false;
                                view.equalizer.select_band(0, window, cx);
                            } else {
                                view.equalizer.state.table_preferred = true;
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
                                    match editor.state.target {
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
                                            .disabled(disabled || !editor.state.can_undo())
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
                                            .disabled(disabled || !editor.state.can_redo())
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
                                            .accessibility_id("finish-local-eq")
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
                                        .accessibility_id("eq-save-as")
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
                            .line_height(LH_CAPTION)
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
        let editor = &self.equalizer;
        let busy = self.preset_busy();
        let muted = Palette::new(cx).muted;
        let current = self.matching_preset();
        let selected = editor.state.selected_preset();
        let edit = editor.draft.as_ref().and_then(|draft| draft.curve(cx).ok());
        let source = editor.state.group_source();
        let all_presets: Vec<(usize, &EqPreset)> = editor.state.visible_presets().collect();
        let total = all_presets.len();
        let empty = total == 0;
        let collapsible = total > PRESET_COLLAPSE_THRESHOLD;
        let visible_indices = select_visible_preset_indices(
            all_presets.len(),
            PRESET_COLLAPSE_THRESHOLD,
            editor.state.presets_expanded,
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
                                .accessibility_id("open-advanced-eq")
                                .ghost()
                                .icon(IconName::ChevronRight)
                                .label("打开均衡器")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.tab = Tab::Equalizer;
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
                        .state
                        .preset_groups(self.state.row.package_presets_declared)
                        .into_iter()
                        .map(|group| {
                            let (id, label) = group_tab(&group);
                            Choice::new(id, label, group)
                        }),
                    editor.state.group.clone(),
                )
                .tabs(
                    Palette::new(cx),
                    cx.listener(|view, group, _, cx| {
                        view.equalizer.state.select_group(group);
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
                let expanded = editor.state.presets_expanded;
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
                                view.equalizer.state.presets_expanded =
                                    !view.equalizer.state.presets_expanded;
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
            self.state.row.content_sha256.is_some() || preset.source == PresetSource::Plugin;
        let previewing = self.equalizer.state.target == EditTarget::PluginPreview;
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
        let tile = Button::new(("preset", index))
            .small()
            .px(px(12.))
            .text_size(BODY)
            .outline()
            .min_h(px(52.))
            .py(px(6.))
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
            .when_some(badge, |tile, status| tile.aria_description(status))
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
                                    .line_height(LH_BODY)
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
                                                .line_height(LH_CAPTION),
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
                                .line_height(LH_CAPTION)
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
        self.state.peq_write_available()
    }

    fn eq_status(&self) -> Option<&'static str> {
        if self.state.row.package_presets_declared && !self.peq_write_available() {
            return None;
        }
        match (
            self.state.connected,
            self.permissions_for(CapabilityId::AudioPeq).onboard,
            self.device_curve(),
            self.writable(CapabilityId::AudioPeq),
        ) {
            (false, _, _, _) => Some("设备未连接"),
            (_, _, None, _) if self.state.controls.is_none() || self.state.needs_read => {
                Some("尚未读取设备设置")
            }
            (_, _, None, _) => Some("设备曲线不可用"),
            (_, false, _, _) => Some("当前项仅支持查看"),
            (_, _, _, false) => Some("当前固件只读"),
            _ => None,
        }
    }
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
