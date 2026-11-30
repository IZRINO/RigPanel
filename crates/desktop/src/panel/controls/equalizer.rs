use gpui_kit::{
    component::{
        ActiveTheme, Disableable, IconName, Selectable, Sizable,
        button::*,
        input::{Input, InputState, NumberInput},
        label::Label,
    },
    prelude::*,
    *,
};
use rigpanel_platform::{CapabilityId, EqBand, EqCurve, EqPreset, PresetGroup, Setting};
use rigpanel_presentation as text;

use crate::numeric::decimal_units;

use super::{Command, SettingsPanel, Tab};

mod preview;
mod sliders;
use preview::Preview;
use sliders::BandSliders;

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

    pub(super) fn applied(&mut self, curve: &EqCurve) {
        if self.selected.is_none()
            && let Some(draft) = &mut self.draft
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
        let label = self.label(band);
        format!(
            "{label}请填写 {} 至 {}。",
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
        busy: bool,
        cx: &App,
    ) -> NumberInput {
        NumberInput::new(input)
            .small()
            .stepper(false)
            .accessibility_label(self.label(band))
            .disabled(busy)
            .when(self.parse(&input.read(cx).value()).is_none(), |field| {
                field.border_color(cx.theme().danger)
            })
            .w_full()
    }
}

const BAND_FIELDS: [Field; 3] = [Field::Frequency, Field::Gain, Field::Q];

pub(super) struct Draft {
    base: EqCurve,
    bands: [[Entity<InputState>; 3]; 10],
    preamp: Entity<InputState>,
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
        let preamp = create_input(Field::Preamp, i32::from(base.preamp_db));
        Self {
            base,
            bands,
            preamp,
            _subscriptions: subscriptions,
        }
    }

    fn curve(&self, cx: &App) -> Result<EqCurve, String> {
        let mut curve = self.base.clone();
        for (index, (band, inputs)) in curve.bands.iter_mut().zip(&self.bands).enumerate() {
            let parse = |column: usize| {
                let field = BAND_FIELDS[column];
                field
                    .parse(&inputs[column].read(cx).value())
                    .ok_or_else(|| field.error(Some(index)))
            };
            *band = EqBand {
                frequency_hz: parse(0)? as u16,
                gain_cdb: parse(1)? as i16,
                q_centi: parse(2)? as u16,
            };
        }
        curve.preamp_db = Field::Preamp
            .parse(&self.preamp.read(cx).value())
            .ok_or_else(|| Field::Preamp.error(None))? as i8;
        curve
            .validate()
            .map_err(|err| text::error(err).to_string())?;
        Ok(curve)
    }

    fn table(&self, busy: bool, cx: &App) -> impl IntoElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let mut table = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pb_2()
                .border_b_1()
                .border_color(border)
                .child(Label::new("频段").text_sm().text_color(muted).w_12())
                .children(BAND_FIELDS.map(|field| {
                    div()
                        .id(("eq-table-heading", field.index()))
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(field.name()).text_sm().text_color(muted))
                })),
        );
        for (index, row) in self.bands.iter().enumerate() {
            table = table.child(
                div()
                    .id(("eq-table-row", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new(format!("{:02}", index + 1))
                            .text_sm()
                            .text_color(muted)
                            .w_12(),
                    )
                    .children(row.iter().zip(BAND_FIELDS).map(|(input, field)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(field.render(Some(index), input, busy, cx))
                    })),
            );
        }
        table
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

impl SettingsPanel {
    fn device_curve(&self) -> Option<&EqCurve> {
        match self.reading(CapabilityId::AudioPeq) {
            Some(Ok(Setting::Peq(curve))) => Some(curve),
            _ => None,
        }
    }

    pub(super) fn render_quick_eq(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let active_preset = self.matching_preset();
        let selected = self.equalizer.selected_preset();
        self.preset_picker(cx)
            .pb_4()
            .border_b_1()
            .border_color(border)
            .when_some(active_preset, |d, preset| {
                d.child(
                    Label::new(format!("设备曲线匹配 {}", preset.name))
                        .text_sm()
                        .text_color(muted),
                )
            })
            .when_some(selected, |d, preset| {
                let draft = self
                    .equalizer
                    .draft
                    .as_ref()
                    .and_then(|draft| draft.curve(cx).ok());
                let can_apply = self.can_apply(CapabilityId::AudioPeq)
                    && draft.as_ref() == Some(&preset.curve)
                    && self.device_curve() != Some(&preset.curve);
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(Label::new(format!("已选择 {}", preset.name)).text_sm())
                        .child(
                            Button::new("apply-picked-preset")
                                .small()
                                .primary()
                                .label("应用到设备")
                                .tooltip("应用整条曲线并请求板载存储")
                                .disabled(!can_apply)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    if let Some(preset) = view.equalizer.selected_preset() {
                                        view.apply(Setting::Peq(preset.curve.clone()), window, cx);
                                    }
                                })),
                        ),
                )
                .child(self.eq_status(cx))
            })
            .child(
                Button::new("open-advanced-eq")
                    .small()
                    .ghost()
                    .label("编辑均衡器")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.tab = Tab::Equalizer;
                        cx.notify();
                    })),
            )
    }

    fn matching_preset(&self) -> Option<&EqPreset> {
        let curve = self.device_curve()?;
        self.equalizer
            .presets
            .iter()
            .find(|preset| &preset.curve == curve)
    }

    pub(super) fn render_equalizer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let disabled = self.busy.is_some();
        let editor = &self.equalizer;
        let current = self.device_curve();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.preset_picker(cx));
        if let Some(preset) = self.matching_preset() {
            content = content.child(
                Label::new(format!("设备曲线匹配 {}", preset.name))
                    .text_sm()
                    .text_color(muted),
            );
        }
        let Some(draft) = &editor.draft else {
            return content
                .child(
                    Label::new("选择一套预设开始编辑，也可新建平直曲线。")
                        .text_sm()
                        .text_color(muted),
                )
                .child(
                    Button::new("new-flat-eq")
                        .label("新建平直曲线")
                        .disabled(disabled)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.equalizer.use_device(flat_curve(), window, cx);
                            cx.notify();
                        })),
                );
        };
        let curve = draft.curve(cx);
        if let Some(form) = &editor.form {
            return div().child(self.save_preset_form(form, curve.as_ref().ok(), cx));
        }
        let changed = curve.as_ref() != Ok(&draft.base);
        let has_sliders = editor.sliders.is_some();
        let can_apply = self.can_apply(CapabilityId::AudioPeq)
            && curve.as_ref().is_ok_and(|curve| Some(curve) != current);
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
                            Label::new(editor.selected.as_ref().map_or_else(
                                || "曲线草稿".into(),
                                |p| format!("曲线草稿 · {}", p.name),
                            ))
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(self.eq_actions(can_apply, changed, &curve, cx)),
                )
                .child(self.eq_preview(curve.as_ref().ok(), current, cx))
                .when_some(curve.as_ref().err(), |d, err| {
                    d.child(
                        Label::new(err.clone())
                            .text_sm()
                            .text_color(cx.theme().danger),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .child(div().flex().items_center().gap_2().children(
                            [("eq-table", "表格", false), ("eq-sliders", "滑块", true)].map(
                                |(id, name, sliders)| {
                                    Button::new(id)
                                        .small()
                                        .ghost()
                                        .label(name)
                                        .selected(sliders == has_sliders)
                                        .toggled(sliders == has_sliders)
                                        .disabled(disabled)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.equalizer.sliders = if sliders {
                                                view.equalizer.draft.as_ref().map(|draft| {
                                                    BandSliders::new(draft, 0, window, cx)
                                                })
                                            } else {
                                                None
                                            };
                                            cx.notify();
                                        }))
                                },
                            ),
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Label::new(Field::Preamp.name()).text_sm())
                                .child(div().w_20().child(Field::Preamp.render(
                                    None,
                                    &draft.preamp,
                                    disabled,
                                    cx,
                                ))),
                        ),
                )
                .child(match &editor.sliders {
                    Some(sliders) => sliders.render(disabled, cx).into_any_element(),
                    None => draft.table(disabled, cx).into_any_element(),
                })
                .child(self.eq_status(cx)),
        )
    }

    fn preset_picker(&self, cx: &mut Context<Self>) -> Div {
        let editor = &self.equalizer;
        let busy = self.busy.is_some();
        let muted = cx.theme().muted_foreground;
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
                Button::new(("preset", index))
                    .small()
                    .label(name.clone())
                    .selected(selected)
                    .toggled(selected)
                    .disabled(busy)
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
                    "暂无本地官方预设。点击「刷新官方预设」从官方来源加载。"
                })
                .text_sm()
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
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Button::new("refresh-official-presets")
                            .small()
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
                        Button::new(id)
                            .small()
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
        let busy = self.busy.is_some();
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
                Button::new("eq-use-current")
                    .small()
                    .ghost()
                    .label("载入设备曲线")
                    .disabled(busy || self.device_curve().is_none())
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(curve) = view.device_curve().cloned() {
                            view.equalizer.use_device(curve, window, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("eq-reset")
                    .small()
                    .ghost()
                    .label("重置草稿")
                    .disabled(busy || !changed)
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
                    Button::new("eq-delete")
                        .small()
                        .ghost()
                        .label("删除预设")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.confirm(
                                &format!("删除「{name}」？"),
                                "删除本机保存的自定义预设。",
                                "删除",
                                Command::DeletePreset { name: name.clone() },
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("eq-save")
                        .small()
                        .label("保存")
                        .disabled(busy || curve.is_err())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.equalizer.edit_preset(true, window, cx);
                        })),
                )
            })
            .child(
                Button::new("eq-save-as")
                    .small()
                    .label("另存为")
                    .disabled(busy || curve.is_err())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.equalizer.edit_preset(false, window, cx);
                    })),
            )
            .child(
                Button::new("eq-apply")
                    .small()
                    .primary()
                    .label("应用到设备")
                    .disabled(!can_apply)
                    .tooltip("应用整条曲线并请求板载存储")
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(curve) =
                            view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok())
                        {
                            view.apply(Setting::Peq(curve), window, cx);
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
        let disabled = self.busy.is_some();
        let name_empty = form.name.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(540.))
            .child(
                Label::new(if form.replacing.is_some() {
                    "保存自定义预设"
                } else {
                    "另存为自定义预设"
                })
                .font_weight(FontWeight::SEMIBOLD)
                .text_lg(),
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
                        Button::new("cancel-save-preset")
                            .small()
                            .ghost()
                            .label("取消")
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.equalizer.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirm-save-preset")
                            .small()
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

    fn eq_status(&self, cx: &App) -> impl IntoElement {
        let detail = if !self.permissions.read || !self.permissions.onboard {
            "在「操作授权」中开启读取设备设置及板载均衡器授权，即可应用。"
        } else if self.controls.is_none() {
            "连接一台设备并读取设置后才能应用。"
        } else if self.device_curve().is_none() {
            "未读到完整的设备曲线。"
        } else if !self.writable(CapabilityId::AudioPeq) {
            "当前设备只提供均衡器读回。"
        } else {
            "应用会请求板载存储。另存为仅保存到本机。"
        };
        Label::new(detail)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
    }
}
