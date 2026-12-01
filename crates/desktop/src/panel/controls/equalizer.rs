use gpui_kit::{
    component::{
        Disableable, IconName, Selectable, Sizable,
        button::*,
        input::{Input, InputState, NumberInput},
        label::Label,
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    CapabilityError, CapabilityId, EqBand, EqCurve, EqPreset, PresetGroup, Setting,
    check_eq_band_encoding,
};
use rigpanel_presentation as text;

use crate::{
    numeric::decimal_units,
    theme::{BODY, CAPTION, Palette, RADIUS_MD, RADIUS_SM, SECTION_TITLE, mono_font},
};

use super::{Command, GrantClass, SettingsPanel, Tab};

mod preview;
mod sliders;
use preview::Preview;
use sliders::{BandSliders, SliderField};

#[derive(Clone)]
struct PresetKey {
    name: String,
    group: PresetGroup,
}

struct PresetForm {
    replacing: Option<String>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    _subscription: Subscription,
}

pub(super) struct EqualizerEditor {
    pub(super) presets: Vec<EqPreset>,
    pub(super) draft: Option<Draft>,
    group: PresetGroup,
    selected: Option<PresetKey>,
    form: Option<PresetForm>,
    sliders: Option<BandSliders>,
    preview: Option<Preview>,
}

impl Default for EqualizerEditor {
    fn default() -> Self {
        Self {
            presets: Vec::new(),
            draft: None,
            group: PresetGroup::Music,
            selected: None,
            form: None,
            sliders: None,
            preview: None,
        }
    }
}

impl EqualizerEditor {
    fn use_curve(&mut self, curve: EqCurve, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        self.draft = Some(Draft::new(curve, window, cx));
        if let Some(sliders) = &self.sliders {
            self.sliders = self
                .draft
                .as_ref()
                .map(|draft| BandSliders::new(draft, sliders.band, window, cx));
        }
        self.form = None;
    }

    pub(super) fn use_device(
        &mut self,
        curve: EqCurve,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        self.selected = None;
        self.use_curve(curve, window, cx);
    }

    fn use_preset(
        &mut self,
        name: &str,
        group: PresetGroup,
        window: &mut Window,
        cx: &mut Context<SettingsPanel>,
    ) {
        if let Some(preset) = self
            .presets
            .iter()
            .find(|p| p.name == name && p.group == group)
        {
            let curve = preset.curve.clone();
            self.selected = Some(PresetKey {
                name: name.into(),
                group,
            });
            self.use_curve(curve, window, cx);
        }
    }

    fn selected_preset(&self) -> Option<&EqPreset> {
        let key = self.selected.as_ref()?;
        self.presets
            .iter()
            .find(|p| p.group == key.group && p.name == key.name)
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

    fn edit_preset(&mut self, replace: bool, window: &mut Window, cx: &mut Context<SettingsPanel>) {
        let current = self.selected_preset();
        let (replacing, name) = match current {
            Some(preset) if replace && preset.group == PresetGroup::Custom => {
                (Some(preset.name.clone()), preset.name.clone())
            }
            Some(preset) => (None, format!("{} 副本", preset.name)),
            None => (None, String::new()),
        };
        let description = current.map_or_else(String::new, |preset| preset.description.clone());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("预设名称")
                .default_value(name)
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.form = Some(PresetForm {
            replacing,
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
        if let Some(preset) = self
            .presets
            .iter()
            .find(|p| p.group == self.group && p.name == name)
        {
            self.selected = Some(PresetKey {
                name: preset.name.clone(),
                group: preset.group,
            });
            if let Some(draft) = &mut self.draft {
                draft.base = preset.curve.clone();
            }
        }
        self.form = None;
    }

    pub(super) fn deleted(&mut self, name: &str) {
        if self
            .selected
            .as_ref()
            .is_some_and(|p| p.group == PresetGroup::Custom && p.name == name)
        {
            self.selected = None;
            self.form = None;
        }
    }

    pub(super) fn applied(&mut self, curve: &EqCurve, cx: &App) {
        if self.selected.is_none()
            && let Some(draft) = &mut self.draft
            && draft.curve(cx).as_ref() == Ok(curve)
        {
            draft.base = curve.clone();
        }
    }

    pub(super) fn changed(&self, cx: &App) -> bool {
        self.form.is_some()
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.curve(cx).as_ref() != Ok(&draft.base))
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

    fn render(self, band: Option<usize>, input: &Entity<InputState>, cx: &App) -> NumberInput {
        let color = Palette::new(cx).danger;
        NumberInput::new(input)
            .small()
            .stepper(false)
            .font(mono_font(cx))
            .accessibility_label(self.label(band))
            .when(self.parse(&input.read(cx).value()).is_none(), |field| {
                field.border_color(color)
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
            subscriptions.push(cx.observe(&input, |_, _, cx| cx.notify()));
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

    fn table(&self, unstable: &[bool; 10], cx: &App) -> impl IntoElement {
        let Palette {
            border,
            muted,
            danger,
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
                                .text_color(muted),
                        )
                })),
        );
        for (index, row) in self.bands.iter().enumerate() {
            let unsafe_band = unstable[index];
            table = table.child(
                div()
                    .id(("eq-table-row", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w_12()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Label::new((index + 1).to_string())
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .text_color(muted),
                            )
                            .when(unsafe_band, |d| {
                                d.child(div().size(px(5.)).rounded_full().bg(danger))
                            }),
                    )
                    .children(row.iter().zip(BAND_FIELDS).map(|(input, field)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(field.render(Some(index), input, cx))
                    })),
            );
        }
        table
    }
}

fn unstable_bands(plugin_id: &str, bands: [Option<EqBand>; 10]) -> [bool; 10] {
    bands.map(|band| {
        band.is_some_and(|band| {
            matches!(
                check_eq_band_encoding(plugin_id, &band),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickPresetAction {
    ReviewDraft,
    ApplyPreset,
    AlreadyOnDevice,
}

fn quick_preset_action(
    preset: &EqCurve,
    draft: Option<&EqCurve>,
    current: Option<&EqCurve>,
) -> QuickPresetAction {
    if draft != Some(preset) {
        QuickPresetAction::ReviewDraft
    } else if current == Some(preset) {
        QuickPresetAction::AlreadyOnDevice
    } else {
        QuickPresetAction::ApplyPreset
    }
}

impl SettingsPanel {
    fn device_curve(&self) -> Option<&EqCurve> {
        match self.reading(CapabilityId::AudioPeq) {
            Some(Ok(Setting::Peq(curve))) => Some(curve),
            _ => None,
        }
    }

    pub(super) fn render_quick_eq(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Palette { muted, border, .. } = Palette::new(cx);
        let active_preset = self.matching_preset();
        let selected = self.equalizer.selected_preset();
        let action = selected.map(|preset| self.quick_preset_action(preset, cx));
        let warning = selected
            .filter(|_| action == Some(QuickPresetAction::ApplyPreset))
            .and_then(|preset| {
                encoding_warning(&unstable_bands(
                    &self.plugin_id,
                    preset.curve.bands.map(Some),
                ))
            });
        self.preset_picker(cx)
            .pb_4()
            .border_b_1()
            .border_color(border)
            .when_some(active_preset, |d, preset| {
                d.child(
                    Label::new(format!("设备当前预设：{}", preset.name))
                        .text_size(CAPTION)
                        .text_color(muted),
                )
            })
            .when_some(selected, |d, preset| {
                let label = match action {
                    Some(QuickPresetAction::ReviewDraft) => {
                        format!("已选择 {}（草稿已修改）", preset.name)
                    }
                    Some(QuickPresetAction::AlreadyOnDevice) => {
                        format!("已选择 {} · 设备已是此曲线", preset.name)
                    }
                    _ => format!("已选择 {}", preset.name),
                };
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(Label::new(label).text_size(BODY))
                        .when(action == Some(QuickPresetAction::ApplyPreset), |row| {
                            row.child(
                                eq_button("apply-picked-preset")
                                    .primary()
                                    .label("写入预设到设备")
                                    .disabled(
                                        !self.can_apply(CapabilityId::AudioPeq)
                                            || warning.is_some(),
                                    )
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if let Some(preset) = view.equalizer.selected_preset()
                                            && view.quick_preset_action(preset, cx)
                                                == QuickPresetAction::ApplyPreset
                                        {
                                            view.submit_eq(preset.curve.clone(), window, cx);
                                        }
                                    })),
                            )
                        }),
                )
            })
            .child(
                eq_button("open-advanced-eq")
                    .ghost()
                    .label(if action == Some(QuickPresetAction::ReviewDraft) {
                        "查看均衡器草稿"
                    } else {
                        "打开均衡器"
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.tab = Tab::Equalizer;
                        cx.notify();
                    })),
            )
            .when_some(warning, |d, warning| {
                d.child(eq_warning("eq-quick-encoding-warning", warning, cx))
            })
    }

    fn quick_preset_action(&self, preset: &EqPreset, cx: &App) -> QuickPresetAction {
        let draft = self
            .equalizer
            .draft
            .as_ref()
            .and_then(|draft| draft.curve(cx).ok());
        quick_preset_action(&preset.curve, draft.as_ref(), self.device_curve())
    }

    pub(super) fn matching_preset(&self) -> Option<&EqPreset> {
        let curve = self.device_curve()?;
        self.equalizer
            .presets
            .iter()
            .find(|preset| &preset.curve == curve)
    }

    fn submit_eq(&mut self, curve: EqCurve, window: &Window, cx: &mut Context<Self>) {
        if Some(&curve) != self.device_curve()
            && !unstable_bands(&self.plugin_id, curve.bands.map(Some)).contains(&true)
        {
            self.apply(Setting::Peq(curve), window, cx);
        }
    }

    pub(super) fn open_eq_save_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Equalizer {
            self.open_preset_form(true, window, cx);
        }
    }

    fn open_preset_form(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preset_busy()
            && self.equalizer.form.is_none()
            && self
                .equalizer
                .draft
                .as_ref()
                .is_some_and(|draft| draft.curve(cx).is_ok())
        {
            self.equalizer.edit_preset(replace, window, cx);
        }
    }

    pub(super) fn render_equalizer(
        &self,
        viewport_width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Palette {
            muted,
            border,
            warning: changed_color,
            ..
        } = Palette::new(cx);
        let wide = viewport_width >= px(1120.);
        let editor = &self.equalizer;
        let current = self.device_curve();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.preset_picker(cx));
        if let Some(preset) = self.matching_preset() {
            content = content.child(
                Label::new(format!("设备当前预设：{}", preset.name))
                    .text_size(CAPTION)
                    .text_color(muted),
            );
        }
        let Some(draft) = &editor.draft else {
            return content
                .child(self.eq_status(cx))
                .child(
                    Label::new("选择一套预设开始编辑，也可新建平直曲线。")
                        .text_size(BODY)
                        .text_color(muted),
                )
                .child(
                    div().child(eq_button("new-flat-eq").label("新建平直曲线").on_click(
                        cx.listener(|view, _, window, cx| {
                            view.equalizer.use_device(flat_curve(), window, cx);
                            cx.notify();
                        }),
                    )),
                );
        };
        let curve = draft.curve(cx);
        if let Some(form) = &editor.form {
            return div().child(self.save_preset_form(form, curve.as_ref().ok(), cx));
        }
        let bands = std::array::from_fn(|index| draft.band(index, cx).ok());
        let unstable = unstable_bands(&self.plugin_id, bands);
        let warning = encoding_warning(&unstable);
        let changed = curve.as_ref() != Ok(&draft.base);
        let selected_band = editor.sliders.as_ref().map(|sliders| sliders.band);
        let can_apply = self.can_apply(CapabilityId::AudioPeq)
            && curve.as_ref().is_ok_and(|curve| Some(curve) != current)
            && warning.is_none();
        let preview = div()
            .min_w_0()
            .when(wide, |d| d.flex_1())
            .when(!wide, |d| d.w_full())
            .child(self.eq_preview(curve.as_ref().ok(), current, selected_band, cx));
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
                                view.equalizer.select_band(0, window, cx);
                            } else {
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
            .aria_label("频段设置")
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
                    .child(
                        Label::new("频段设置")
                            .text_size(SECTION_TITLE)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(mode_switch),
            )
            .child(draft.preamp_slider.render(Field::Preamp, None, cx))
            .child(match &editor.sliders {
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
                    .child(sliders.render(cx))
                    .into_any_element(),
                None => draft.table(&unstable, cx).into_any_element(),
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
                                .child(
                                    Label::new(editor.selected.as_ref().map_or_else(
                                        || "曲线草稿".into(),
                                        |p| format!("曲线草稿 · {}", p.name),
                                    ))
                                    .text_size(SECTION_TITLE)
                                    .font_weight(FontWeight::SEMIBOLD),
                                )
                                .when(changed, |d| {
                                    d.child(
                                        div()
                                            .size(px(6.))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(changed_color),
                                    )
                                    .child(
                                        Label::new("未保存")
                                            .text_size(CAPTION)
                                            .text_color(muted)
                                            .flex_shrink_0(),
                                    )
                                }),
                        )
                        .child(self.eq_actions(can_apply, changed, &curve, cx)),
                )
                .child(self.eq_status(cx))
                .when_some(curve.as_ref().err(), |d, err| {
                    d.child(eq_warning("eq-input-warning", err.clone(), cx))
                })
                .when_some(warning, |d, warning| {
                    d.child(eq_warning("eq-encoding-warning", warning, cx))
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

    fn preset_picker(&self, cx: &mut Context<Self>) -> Div {
        let editor = &self.equalizer;
        let busy = self.preset_busy();
        let muted = Palette::new(cx).muted;
        let mut presets = div().flex().flex_wrap().gap_2();
        let group = editor.group;
        let mut empty = true;
        for (index, preset) in editor
            .presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| preset.group == group)
        {
            empty = false;
            let name = preset.name.clone();
            let selected = editor
                .selected
                .as_ref()
                .is_some_and(|p| p.group == group && p.name == name);
            presets = presets.child(
                eq_button(("preset", index))
                    .label(name.clone())
                    .selected(selected)
                    .toggled(selected)
                    .disabled(busy && editor.form.is_some())
                    .when(!preset.description.is_empty(), |b| {
                        b.tooltip(preset.description.clone())
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.equalizer.changed(cx) {
                            let name = name.clone();
                            view.confirm_action(
                                "切换到另一条预设曲线？",
                                "当前草稿中有未保存的修改。",
                                "切换预设",
                                window,
                                cx,
                                move |view, window, cx| {
                                    view.equalizer.use_preset(&name, group, window, cx);
                                    cx.notify();
                                },
                            );
                        } else {
                            view.equalizer.use_preset(&name, group, window, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        if empty {
            presets = presets.child(
                Label::new(if group == PresetGroup::Custom {
                    "保存当前草稿，即可在这里找到自己的预设。"
                } else {
                    "暂无官方预设"
                })
                .text_size(CAPTION)
                .text_color(muted),
            );
        }
        div()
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
                        Label::new("均衡器预设")
                            .text_size(SECTION_TITLE)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        eq_button("refresh-official-presets")
                            .icon(IconName::RefreshCw)
                            .label("刷新官方预设")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.begin(Command::RefreshPresets, window, cx);
                            })),
                    ),
            )
            .child(
                div().flex().gap_2().children(
                    [
                        ("music-presets", "音乐", PresetGroup::Music),
                        ("game-presets", "游戏", PresetGroup::Game),
                        ("custom-presets", "自定义", PresetGroup::Custom),
                    ]
                    .map(|(id, name, tab)| {
                        eq_button(id)
                            .ghost()
                            .label(name)
                            .selected(tab == group)
                            .toggled(tab == group)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.equalizer.group = tab;
                                cx.notify();
                            }))
                    }),
                ),
            )
            .child(presets)
    }

    fn eq_actions(
        &self,
        can_apply: bool,
        changed: bool,
        curve: &Result<EqCurve, String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.preset_busy();
        let eq = &self.equalizer;
        let selected = eq
            .selected_preset()
            .filter(|p| p.group == PresetGroup::Custom);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                eq_button("eq-use-current")
                    .ghost()
                    .label("载入设备曲线")
                    .disabled(self.device_busy() || self.device_curve().is_none())
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(curve) = view.device_curve().cloned() {
                            view.equalizer.use_device(curve, window, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(
                eq_button("eq-reset")
                    .ghost()
                    .label("重置草稿")
                    .disabled(!changed)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(draft) = &view.equalizer.draft {
                            view.equalizer.use_curve(draft.base.clone(), window, cx);
                            cx.notify();
                        }
                    })),
            )
            .when_some(selected, |d, preset| {
                let name = preset.name.clone();
                d.child(
                    eq_button("eq-delete")
                        .ghost()
                        .label("删除预设")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.confirm(
                                &format!("删除「{name}」？"),
                                "删除本机保存的自定义预设。",
                                "删除预设",
                                Command::DeletePreset { name: name.clone() },
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    eq_button("eq-save")
                        .label("保存")
                        .disabled(busy || curve.is_err())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_preset_form(true, window, cx);
                        })),
                )
            })
            .child(
                eq_button("eq-save-as")
                    .label("另存为")
                    .disabled(busy || curve.is_err())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.open_preset_form(false, window, cx);
                    })),
            )
            .child(
                eq_button("eq-apply")
                    .primary()
                    .label("写入设备")
                    .disabled(!can_apply)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(curve) =
                            view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok())
                        {
                            view.submit_eq(curve, window, cx);
                        }
                    })),
            )
    }

    fn save_preset_form(
        &self,
        form: &PresetForm,
        curve: Option<&EqCurve>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.preset_busy();
        let name_empty = form.name.read(cx).value().trim().is_empty();
        let Palette {
            surface, border, ..
        } = Palette::new(cx);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(540.))
            .bg(surface)
            .border_1()
            .border_color(border)
            .rounded(RADIUS_MD)
            .p_4()
            .child(
                Label::new(if form.replacing.is_some() {
                    "保存自定义预设"
                } else {
                    "另存为自定义预设"
                })
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(SECTION_TITLE),
            )
            .child(
                Input::new(&form.name)
                    .aria_label("预设名称")
                    .disabled(disabled),
            )
            .child(
                Input::new(&form.description)
                    .aria_label("预设描述")
                    .disabled(disabled),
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
                            .disabled(disabled || name_empty || curve.is_none())
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let (Some(form), Some(curve)) = (
                                    &view.equalizer.form,
                                    view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()),
                                ) {
                                    let name = form.name.read(cx).value().trim().to_string();
                                    let description =
                                        form.description.read(cx).value().trim().to_string();
                                    if !name.is_empty() {
                                        view.begin(
                                            Command::SavePreset {
                                                replacing: form.replacing.clone(),
                                                name,
                                                description,
                                                curve,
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

    fn eq_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.permissions.read {
            return div().child(self.permission_hint(
                "eq-permissions",
                GrantClass::Inspect,
                "开启读取权限后，才能查看或写入设备曲线。",
                cx,
            ));
        }
        let detail = if self.controls.is_none() {
            "连接一台设备并读取设置后，才能写入设备。"
        } else if self.device_curve().is_none() {
            "没有读到完整的设备曲线，请重新读取。"
        } else if !self.writable(CapabilityId::AudioPeq) {
            "当前固件仅支持查看，暂不支持修改"
        } else if !self.permissions.onboard {
            return div().child(self.permission_hint(
                "eq-permissions",
                GrantClass::Onboard,
                "开启控制权限后，才能将均衡器写入设备。",
                cx,
            ));
        } else {
            "写入设备后断电保留；另存为仅保存在本机。"
        };
        div().child(
            Label::new(detail)
                .text_size(CAPTION)
                .text_color(Palette::new(cx).muted),
        )
    }
}

fn eq_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .h(px(32.))
        .px(px(12.))
        .text_size(BODY)
}

fn eq_warning(id: &'static str, message: String, cx: &App) -> impl IntoElement {
    let Palette { danger, raised, .. } = Palette::new(cx);
    div()
        .id(id)
        .flex()
        .items_start()
        .gap_2()
        .rounded(RADIUS_SM)
        .bg(raised)
        .px_3()
        .py_2()
        .child(
            div()
                .mt(px(7.))
                .size(px(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(danger),
        )
        .child(Label::new(message).min_w_0().text_size(BODY))
}

#[cfg(test)]
mod tests {
    use super::{EqBand, QuickPresetAction, flat_curve, quick_preset_action, unstable_bands};

    #[test]
    fn a_quick_preset_with_a_modified_or_invalid_draft_leads_to_advanced_editing() {
        let preset = flat_curve();
        let mut modified = preset.clone();
        modified.preamp_db = -3;
        assert_eq!(
            quick_preset_action(&preset, Some(&modified), Some(&preset)),
            QuickPresetAction::ReviewDraft
        );
        assert_eq!(
            quick_preset_action(&preset, None, Some(&modified)),
            QuickPresetAction::ReviewDraft
        );
        assert_eq!(
            quick_preset_action(&preset, Some(&preset), Some(&modified)),
            QuickPresetAction::ApplyPreset
        );
        assert_eq!(
            quick_preset_action(&preset, Some(&preset), Some(&preset)),
            QuickPresetAction::AlreadyOnDevice
        );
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
        assert_eq!(unstable_bands("nicehck.pureaural", bands), expected);
    }
}
