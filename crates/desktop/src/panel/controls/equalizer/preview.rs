use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::*,
        input::{InputState, NumberInput},
        label::Label,
    },
    prelude::*,
    *,
};
use rigpanel_platform::EqCurve;

use super::{Field, SettingsPanel, decimal_units};

pub(super) struct Preview {
    frequency: Entity<InputState>,
    response: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl Preview {
    fn new(window: &mut Window, cx: &mut Context<SettingsPanel>) -> Self {
        let frequency = cx.new(|cx| InputState::new(window, cx).default_value("600").step(1.));
        let response = cx.new(|cx| InputState::new(window, cx).default_value("60").step(0.1));
        Self {
            _subscriptions: [
                cx.observe(&frequency, |_, _, cx| cx.notify()),
                cx.observe(&response, |_, _, cx| cx.notify()),
            ],
            frequency,
            response,
        }
    }

    fn anchor(&self, cx: &App) -> Option<(f64, f64)> {
        let frequency = Field::Frequency.parse(&self.frequency.read(cx).value())?;
        let response = decimal_units(&self.response.read(cx).value(), 1)?;
        (-1200..=1200)
            .contains(&response)
            .then_some((f64::from(frequency), f64::from(response) / 10.))
    }

    fn controls(&self, busy: bool, cx: &mut Context<SettingsPanel>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        div()
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius)
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Label::new("参考频率 (Hz)").text_sm())
                            .child(
                                div().w_20().child(
                                    NumberInput::new(&self.frequency)
                                        .small()
                                        .stepper(false)
                                        .accessibility_label("标准化参考频率，赫兹")
                                        .disabled(busy),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Label::new("参考频响 (dB)").text_sm())
                            .child(
                                div().w_20().child(
                                    NumberInput::new(&self.response)
                                        .small()
                                        .stepper(false)
                                        .accessibility_label("标准化参考频响，分贝")
                                        .disabled(busy),
                                ),
                            ),
                    )
                    .child(
                        Button::new("reset-normalization")
                            .small()
                            .ghost()
                            .label("恢复参考值")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(preview) = &view.equalizer.preview {
                                    preview.frequency.update(cx, |input, cx| {
                                        input.set_value("600", window, cx);
                                    });
                                    preview.response.update(cx, |input, cx| {
                                        input.set_value("60", window, cx);
                                    });
                                }
                            })),
                    ),
            )
            .child(
                Label::new("用参考频率和参考频响设置图表的参考点。")
                    .text_xs()
                    .text_color(muted),
            )
            .when(self.anchor(cx).is_none(), |d| {
                d.child(
                    Label::new("参考频率须为 20–20 000 Hz，参考频响须为 −120 至 120 dB。")
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
    }
}

impl SettingsPanel {
    pub(super) fn eq_preview(
        &self,
        draft: Option<&EqCurve>,
        current: Option<&EqCurve>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_preview = self.equalizer.preview.is_some();
        let anchor = self.equalizer.preview.as_ref().and_then(|p| p.anchor(cx));
        let sample_rate = self
            .controls
            .as_ref()
            .map(|controls| controls.eq_sample_rate_hz)
            .or(self.eq_sample_rate_hz)
            .filter(|rate| *rate > 40_000);
        let rate = sample_rate.unwrap_or(48_000);
        let busy = self.busy.is_some();
        let muted = cx.theme().muted_foreground;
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
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Label::new("频响预览").font_weight(FontWeight::SEMIBOLD))
                            .child(
                                Label::new(format!(
                                    "{} kHz 计算 · {}",
                                    rate / 1000,
                                    if current.is_some() {
                                        "草稿、设备读回及参考线"
                                    } else if sample_rate.is_some() {
                                        "草稿与平直参考线"
                                    } else {
                                        "草稿与平直参考线 · 预览采样率"
                                    }
                                ))
                                .text_xs()
                                .text_color(muted),
                            ),
                    )
                    .child(
                        Button::new("eq-normalization")
                            .small()
                            .ghost()
                            .label("标准化")
                            .selected(has_preview)
                            .toggled(has_preview)
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.equalizer.preview = if view.equalizer.preview.is_some() {
                                    None
                                } else {
                                    Some(Preview::new(window, cx))
                                };
                                cx.notify();
                            })),
                    ),
            )
            .when(draft.is_none(), |d| {
                d.child(
                    Label::new("修正草稿数值后可查看整条草稿曲线。")
                        .text_sm()
                        .text_color(muted),
                )
            })
            .child(graph(draft, current, rate, anchor, cx))
            .when_some(self.equalizer.preview.as_ref(), |d, preview| {
                d.child(preview.controls(busy, cx))
            })
    }
}

fn graph(
    draft: Option<&EqCurve>,
    current: Option<&EqCurve>,
    rate: u32,
    anchor: Option<(f64, f64)>,
    cx: &App,
) -> impl IntoElement {
    const INTERVALS: u16 = 192;
    const TICKS: [(f64, &str); 5] = [
        (20., "20"),
        (100., "100"),
        (1_000., "1k"),
        (10_000., "10k"),
        (20_000., "20k"),
    ];
    let center = anchor.map_or(0., |(_, db)| db);
    let anchor_x = anchor.map(|(frequency, _)| log_position(frequency));
    let frequencies =
        (0..=INTERVALS).map(|i| 20. * 1000_f64.powf(f64::from(i) / f64::from(INTERVALS)));
    let curves = [current, draft].map(|curve| {
        if let Some(curve) = curve {
            frequencies
                .clone()
                .map(|frequency| curve.response_db(frequency, rate) + center)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    });
    let peak = curves
        .iter()
        .flatten()
        .fold(0_f64, |peak, db| peak.max((db - center).abs()));
    let span = ((peak / 6.).ceil() * 6.).max(12.);
    let axis_y = [center + span, center, center - span];
    let border = cx.theme().border;
    let neutral = cx.theme().muted_foreground;
    let accent = cx.theme().primary;
    let plot = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = bounds.origin.x;
            let y = bounds.origin.y;
            let width = bounds.size.width;
            let height = bounds.size.height;
            for (frequency, _) in TICKS {
                let position = x + width * log_position(frequency);
                window.paint_quad(fill(
                    Bounds::new(point(position, y), size(px(1.), height)),
                    border,
                ));
            }
            for fraction in [0., 0.5, 1.] {
                window.paint_quad(fill(
                    Bounds::new(point(x, y + height * fraction), size(width, px(1.))),
                    border,
                ));
            }
            if let Some(anchor_x) = anchor_x {
                window.paint_quad(fill(
                    Bounds::new(
                        point(x + width * anchor_x, y + height * 0.5 - px(2.)),
                        size(px(5.), px(5.)),
                    ),
                    neutral,
                ));
            }
            for (index, samples) in curves.into_iter().enumerate() {
                if samples.is_empty() {
                    continue;
                }
                let mut path = PathBuilder::stroke(if index == 0 { px(1.) } else { px(2.) });
                let plot_y = |db| ((center + span - db) / (2. * span)) as f32;
                for (i, db) in samples.into_iter().enumerate() {
                    let position = point(
                        x + width * (i as f32 / f32::from(INTERVALS)),
                        y + height * plot_y(db),
                    );
                    if i == 0 {
                        path.move_to(position);
                    } else {
                        path.line_to(position);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, if index == 0 { neutral } else { accent });
                }
            }
        },
    );
    div()
        .flex()
        .gap_2()
        .rounded(cx.theme().radius)
        .bg(cx.theme().muted.opacity(0.5))
        .p_3()
        .child(
            div()
                .h(px(144.))
                .w_16()
                .pr_1()
                .flex()
                .flex_col()
                .justify_between()
                .children(axis_y.into_iter().enumerate().map(|(index, db)| {
                    Label::new(format!("{db:.1} dB"))
                        .id(("eq-response-tick", index))
                        .text_xs()
                        .text_right()
                        .text_color(neutral)
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(plot.h(px(144.)).w_full())
                .child(
                    div()
                        .relative()
                        .h_4()
                        .children(TICKS.into_iter().enumerate().map(
                            |(index, (frequency, label))| {
                                let tick = div()
                                    .id(("eq-frequency-tick", index))
                                    .absolute()
                                    .top_1()
                                    .child(Label::new(label).text_xs().text_color(neutral));
                                if frequency == 20_000. {
                                    tick.right_0()
                                } else if frequency == 20. {
                                    tick.left_0()
                                } else {
                                    tick.left(relative(log_position(frequency))).ml(px(-8.))
                                }
                            },
                        )),
                ),
        )
}

fn log_position(frequency: f64) -> f32 {
    ((frequency / 20.).log10() / 3.) as f32
}
