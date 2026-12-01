use gpui_kit::{
    component::{
        ActiveTheme, Selectable, Sizable,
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

    fn controls(&self, anchor_valid: bool, cx: &mut Context<SettingsPanel>) -> impl IntoElement {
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
                                        .accessibility_label("标准化参考频率，赫兹"),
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
                                        .accessibility_label("标准化参考频响，分贝"),
                                ),
                            ),
                    )
                    .child(
                        Button::new("reset-normalization")
                            .small()
                            .ghost()
                            .label("恢复参考值")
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
                Label::new("各条曲线分别上下平移，使它们在参考频率与平直参考线对齐。仅影响预览。")
                    .text_xs()
                    .text_color(muted),
            )
            .when(!anchor_valid, |d| {
                d.child(
                    Label::new(
                        "暂未标准化。参考频率须为 20–20 000 Hz，参考频响须为 −120 至 120 dB。",
                    )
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
        selected_band: Option<usize>,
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
                                    "采样率 {rate} Hz{} · 理论频响",
                                    if sample_rate.is_some() {
                                        ""
                                    } else {
                                        "（预览）"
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
            .child(graph(draft, current, rate, anchor, selected_band, cx))
            .when_some(self.equalizer.preview.as_ref(), |d, preview| {
                d.child(preview.controls(anchor.is_some(), cx))
            })
    }
}

struct CurveSamples {
    line: Vec<(f32, f64)>,
    nodes: [(f32, f64); 10],
}

impl CurveSamples {
    fn sample(curve: &EqCurve, rate: u32, anchor: Option<(f64, f64)>) -> Self {
        const INTERVALS: u16 = 192;
        let response = |frequency| curve.response_db(frequency, rate);
        let (original_db, reference_db) = match anchor {
            Some((frequency, reference_db)) => (response(frequency), reference_db),
            None => (0., 0.),
        };
        let sample = |frequency| {
            (
                log_position(frequency),
                response(frequency) - original_db + reference_db,
            )
        };
        let nodes = curve.bands.map(|band| sample(f64::from(band.frequency_hz)));
        let mut line = Vec::with_capacity(usize::from(INTERVALS) + nodes.len() + 2);
        line.extend(
            (0..=INTERVALS)
                .map(|i| sample(20. * 1000_f64.powf(f64::from(i) / f64::from(INTERVALS)))),
        );
        // The polyline passes through the exact band frequencies and anchor.
        line.extend(nodes);
        if let Some((frequency, reference_db)) = anchor {
            line.push((log_position(frequency), reference_db));
        }
        line.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
        line.dedup();
        Self { line, nodes }
    }
}

struct Plot {
    center: f64,
    span: f64,
    draft: Option<CurveSamples>,
    current: Option<CurveSamples>,
}

impl Plot {
    fn sample(
        draft: Option<&EqCurve>,
        current: Option<&EqCurve>,
        rate: u32,
        anchor: Option<(f64, f64)>,
    ) -> Self {
        let center = anchor.map_or(0., |(_, db)| db);
        let [draft, current] = [draft, current]
            .map(|curve| curve.map(|curve| CurveSamples::sample(curve, rate, anchor)));
        let peak = [&draft, &current]
            .into_iter()
            .filter_map(Option::as_ref)
            .flat_map(|curve| &curve.line)
            .fold(0_f64, |peak, &(_, db)| peak.max((db - center).abs()));
        let span = ((peak / 6.).ceil() * 6.).max(12.);
        Self {
            center,
            span,
            draft,
            current,
        }
    }

    fn axis_labels(&self) -> [f64; 3] {
        [
            self.center + self.span,
            self.center,
            self.center - self.span,
        ]
    }

    fn vertical_fraction(&self, db: f64) -> f32 {
        ((self.center + self.span - db) / (2. * self.span)) as f32
    }
}

fn plot_position(bounds: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
}

fn centered_marker(bounds: Bounds<Pixels>, x: f32, y: f32, diameter: Pixels) -> Bounds<Pixels> {
    let half = diameter * 0.5;
    Bounds::new(
        plot_position(bounds, x, y) - point(half, half),
        size(diameter, diameter),
    )
}

fn legend_entry(id: &'static str, label: &'static str, key: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(key)
        .child(Label::new(label).id(id).text_xs())
}

fn graph(
    draft: Option<&EqCurve>,
    current: Option<&EqCurve>,
    rate: u32,
    anchor: Option<(f64, f64)>,
    selected_band: Option<usize>,
    cx: &App,
) -> impl IntoElement {
    const HEIGHT: Pixels = px(200.);
    const TICKS: [(f64, &str); 5] = [
        (20., "20"),
        (100., "100"),
        (1_000., "1k"),
        (10_000., "10k"),
        (20_000., "20k Hz"),
    ];
    let selected = selected_band.and_then(|index| {
        draft
            .and_then(|curve| curve.bands.get(index))
            .map(|band| (index, band.frequency_hz))
    });
    let plot = Plot::sample(draft, current, rate, anchor);
    let axis_y = plot.axis_labels();
    let anchor_x = anchor.map(|(frequency, _)| log_position(frequency));
    let border = cx.theme().border;
    let neutral = cx.theme().muted_foreground;
    let accent = cx.theme().primary;
    let focus = cx.theme().foreground;
    let guide = neutral.opacity(0.7);
    let chart_bg = cx.theme().background;
    let plot_canvas = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let width = bounds.size.width;
            let height = bounds.size.height;
            for (frequency, _) in TICKS {
                window.paint_quad(fill(
                    Bounds::new(
                        plot_position(bounds, log_position(frequency), 0.),
                        size(px(1.), height),
                    ),
                    border,
                ));
            }
            for fraction in [0., 0.25, 0.75, 1.] {
                window.paint_quad(fill(
                    Bounds::new(plot_position(bounds, 0., fraction), size(width, px(1.))),
                    border,
                ));
            }
            let mut reference = PathBuilder::stroke(px(1.)).dash_array(&[px(5.), px(4.)]);
            reference.move_to(plot_position(bounds, 0., 0.5));
            reference.line_to(plot_position(bounds, 1., 0.5));
            if let Ok(path) = reference.build() {
                window.paint_path(path, guide);
            }
            for (curve, color, stroke) in [
                (plot.current.as_ref(), neutral, px(1.5)),
                (plot.draft.as_ref(), accent, px(2.)),
            ] {
                if let Some(samples) = curve {
                    let mut path = PathBuilder::stroke(stroke);
                    for (i, &(x, db)) in samples.line.iter().enumerate() {
                        let position = plot_position(bounds, x, plot.vertical_fraction(db));
                        if i == 0 {
                            path.move_to(position);
                        } else {
                            path.line_to(position);
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            }
            let nodes = plot.draft.as_ref().or(plot.current.as_ref());
            if let Some(curve) = nodes {
                let color = if plot.draft.is_some() {
                    accent
                } else {
                    neutral
                };
                for (x, db) in curve.nodes {
                    window.paint_quad(
                        fill(
                            centered_marker(bounds, x, plot.vertical_fraction(db), px(5.)),
                            color,
                        )
                        .corner_radii(Corners::all(px(2.5))),
                    );
                }
                if let Some((index, _)) = selected {
                    let (x, db) = curve.nodes[index];
                    let y = plot.vertical_fraction(db);
                    window.paint_quad(
                        fill(centered_marker(bounds, x, y, px(12.)), chart_bg)
                            .corner_radii(Corners::all(px(6.)))
                            .border_color(focus)
                            .border_widths(Edges::all(px(1.))),
                    );
                    window.paint_quad(
                        fill(centered_marker(bounds, x, y, px(6.)), accent)
                            .corner_radii(Corners::all(px(3.))),
                    );
                }
            }
            if let Some(anchor_x) = anchor_x {
                window.paint_quad(
                    fill(centered_marker(bounds, anchor_x, 0.5, px(5.)), chart_bg)
                        .border_color(guide)
                        .border_widths(Edges::all(px(1.))),
                );
            }
        },
    );
    let line_key = |color, stroke| div().w(px(18.)).h(stroke).rounded_full().bg(color);
    let draft_key = div()
        .relative()
        .w(px(18.))
        .h(px(6.))
        .flex()
        .items_center()
        .child(line_key(accent, px(2.)))
        .child(
            div()
                .absolute()
                .left(px(6.))
                .size(px(6.))
                .rounded_full()
                .bg(accent),
        );
    let reference_key = div()
        .flex()
        .items_center()
        .gap_1()
        .children((0..2).map(|_| div().w(px(7.)).h(px(1.)).bg(guide)));
    div()
        .id("eq-response-chart")
        .role(accesskit::Role::Group)
        .aria_label("频响图")
        .aria_description("横轴为 20 至 20 000 Hz 的对数刻度。纵轴为 dB。圆点标示频段的中心频率。")
        .flex()
        .flex_col()
        .gap_3()
        .border_1()
        .border_color(border)
        .rounded(cx.theme().radius)
        .bg(chart_bg)
        .p_3()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_1()
                .child(legend_entry(
                    "eq-legend-draft",
                    if draft.is_some() {
                        "草稿曲线"
                    } else {
                        "草稿曲线（暂无）"
                    },
                    draft_key,
                ))
                .child(legend_entry(
                    "eq-legend-current",
                    if current.is_some() {
                        "设备当前曲线"
                    } else {
                        "设备当前曲线（未读取）"
                    },
                    line_key(neutral, px(1.5)),
                ))
                .child(legend_entry(
                    "eq-legend-reference",
                    "平直参考线",
                    reference_key,
                ))
                .when_some(selected, |d, (index, frequency)| {
                    d.child(
                        Label::new(format!("选中频段 {} · {frequency} Hz", index + 1))
                            .text_xs()
                            .text_color(neutral),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(div().relative().h(HEIGHT).w_16().flex_shrink_0().children(
                    axis_y.into_iter().enumerate().map(|(index, db)| {
                        div()
                            .id(("eq-response-tick", index))
                            .absolute()
                            .right_0()
                            .top(HEIGHT * (index as f32 * 0.5))
                            .mt(px(-8.))
                            .child(
                                Label::new(format!("{db:.1} dB"))
                                    .text_xs()
                                    .text_color(neutral),
                            )
                    }),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(plot_canvas.h(HEIGHT).w_full())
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
                ),
        )
}

fn log_position(frequency: f64) -> f32 {
    ((frequency / 20.).log10() / 3.) as f32
}

#[cfg(test)]
mod tests {
    use super::{Plot, centered_marker, log_position};
    use gpui_kit::{Bounds, point, px, size};
    use rigpanel_platform::{EqBand, EqCurve};

    #[test]
    fn normalization_aligns_each_curve_independently_at_the_chosen_frequency() {
        let current = EqCurve {
            bands: [EqBand {
                frequency_hz: 1000,
                gain_cdb: 0,
                q_centi: 100,
            }; 10],
            preamp_db: -3,
        };
        let mut draft = current.clone();
        draft.bands[0].gain_cdb = 600;
        let at_peak = Plot::sample(Some(&draft), Some(&current), 96_000, Some((1000., 60.)));
        let at_low = Plot::sample(Some(&draft), Some(&current), 96_000, Some((20., 60.)));
        let raw = Plot::sample(Some(&draft), Some(&current), 96_000, None);
        assert_eq!(at_peak.axis_labels(), [72., 60., 48.]);
        assert!((at_peak.draft.unwrap().nodes[0].1 - 60.).abs() < 1e-10);
        assert!((at_peak.current.unwrap().nodes[0].1 - 60.).abs() < 1e-10);
        assert!(at_low.draft.unwrap().nodes[0].1 > 65.9);
        assert!((raw.draft.unwrap().nodes[0].1 - 3.).abs() < 1e-9);
    }

    #[test]
    fn plot_bounds_fit_stacked_bands_and_center_the_five_pixel_anchor() {
        let curve = EqCurve {
            bands: [EqBand {
                frequency_hz: 1893,
                gain_cdb: 1200,
                q_centi: 1200,
            }; 10],
            preamp_db: 8,
        };
        let plot = Plot::sample(Some(&curve), None, 96_000, None);
        let point_at_peak = plot.draft.as_ref().unwrap().nodes[0];
        assert!((point_at_peak.1 - 128.).abs() < 1e-8);
        assert_eq!(plot.axis_labels(), [132., 0., -132.]);
        assert_eq!(plot.vertical_fraction(132.), 0.);
        assert_eq!(plot.vertical_fraction(0.), 0.5);
        assert_eq!(plot.vertical_fraction(-132.), 1.);
        let bounds = Bounds::new(point(px(15.), px(20.)), size(px(300.), px(200.)));
        assert_eq!(
            centered_marker(bounds, log_position(200.), 0.5, px(5.)),
            Bounds::new(point(px(112.5), px(117.5)), size(px(5.), px(5.)))
        );
    }
}
