use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    component::{Icon, IconName, Selectable, Sizable, input::InputState, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{EqBand, EqCurve};

use crate::theme::controls::{
    Field as ControlField, NoticeTone, chamfer_recessed_backdrop, disclosure_toggle,
    mixed_telemetry_text, section_heading,
};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
    RADIUS_CONTROL, RADIUS_SHARP, mono_font,
};

use super::{Field, SettingsPanel, eq_button};
use crate::numeric::decimal_units;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone)]
pub(super) struct DragState {
    pub(super) band: usize,
    last_pos: Point<Pixels>,
    log_x: f64,
    gain_cdb_f: f64,
    locked_axis: Option<DragAxis>,
    undo_snapshot: EqCurve,
    changed: bool,
}

#[derive(Default)]
pub(super) struct PlotInteraction {
    pub(super) hovered_band: Option<usize>,
    pub(super) hover_coords: Option<(f32, f32)>,
    pub(super) dragging: Option<DragState>,
    pub(super) last_plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl PlotInteraction {
    pub(super) fn clear_drag(&mut self) {
        self.dragging = None;
    }
}

fn finish_plot_drag(
    view: &mut SettingsPanel,
    window: &mut Window,
    cx: &mut Context<SettingsPanel>,
) {
    let finished = view.equalizer.plot_interaction.borrow_mut().dragging.take();
    view.equalizer.state.dragging_plot = false;
    if let Some(drag) = finished {
        if drag.changed {
            view.equalizer.push_undo(drag.undo_snapshot);
            if let Some(current) = view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()) {
                view.equalizer.state.last_valid_curve = Some(current);
            }
            if view.equalizer.follows_device() {
                view.stage_eq_change(window, cx);
            }
        }
        cx.notify();
    }
}

pub(super) fn freq_from_log_pos(log_pos: f64, max_hz: f64) -> u16 {
    let clamped = log_pos.clamp(0., 1.);
    let hz = (20. * 1000_f64.powf(clamped)).round();
    hz.clamp(20., max_hz.min(20_000.)) as u16
}

pub(super) fn gain_cdb_from_delta(current_cdb: f64, dy_px: f32, plot_h: f32, span_db: f64) -> f64 {
    if plot_h <= 0. {
        return current_cdb;
    }
    let db_per_px = (2. * span_db) / f64::from(plot_h);
    (current_cdb - f64::from(dy_px) * db_per_px * 100.).clamp(-1200., 1200.)
}

pub(super) fn step_q_centi(current: u16, scroll_y_px: f32, fine: bool) -> u16 {
    let step = if fine { 5_i32 } else { 25_i32 };
    let direction = if scroll_y_px > 0. {
        1
    } else if scroll_y_px < 0. {
        -1
    } else {
        0
    };
    (i32::from(current) + direction * step).clamp(20, 1200) as u16
}

pub(super) fn format_crosshair_hz(hz: u16) -> String {
    if hz >= 1_000 {
        format!("{:.1}k Hz", f32::from(hz) / 1_000.)
    } else {
        format!("{hz} Hz")
    }
}

pub(super) fn format_crosshair_db(db: f64) -> String {
    if db.abs() < 0.05 {
        "0.0 dB".to_owned()
    } else {
        format!("{db:+.1} dB")
    }
}

fn sample_isolated_band(band: &EqBand, rate: u32, center_db: f64) -> Vec<(f32, f64)> {
    const INTERVALS: usize = 128;
    if band.gain_cdb == 0 || rate == 0 {
        return Vec::new();
    }
    let (b, a) = band.peaking_biquad(rate);
    let limit = preview_max_frequency(rate);
    let ratio = (limit / 20.).max(1.);
    let mut freqs = Vec::with_capacity(INTERVALS + 2);
    for i in 0..=INTERVALS {
        freqs.push(20. * ratio.powf(i as f64 / INTERVALS as f64));
    }
    freqs.push(f64::from(band.frequency_hz).clamp(20., limit));
    let mut points = Vec::with_capacity(freqs.len());
    for freq in freqs {
        let w = std::f64::consts::TAU * freq / f64::from(rate);
        let (sin, cos) = w.sin_cos();
        let sin2 = 2.0 * sin * cos;
        let cos2 = cos * cos - sin * sin;
        let re_b = b[0] + b[1] * cos + b[2] * cos2;
        let im_b = b[1] * sin + b[2] * sin2;
        let re_a = a[0] + a[1] * cos + a[2] * cos2;
        let im_a = a[1] * sin + a[2] * sin2;
        let num = re_b * re_b + im_b * im_b;
        let den = (re_a * re_a + im_a * im_a).max(f64::MIN_POSITIVE);
        let db = 10.0 * (num / den).max(f64::MIN_POSITIVE).log10();
        points.push((log_position(freq), center_db + db));
    }
    points.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
    points.dedup_by(|right, left| (right.0 - left.0).abs() < 1e-6);
    points
}

pub(super) fn floating_readout_origin(
    node: Point<Pixels>,
    bounds: Bounds<Pixels>,
    pill_w: Pixels,
    pill_h: Pixels,
) -> Point<Pixels> {
    let gap = px(12.);
    let x = (node.x - pill_w * 0.5)
        .max(bounds.origin.x + px(4.))
        .min((bounds.origin.x + bounds.size.width - pill_w - px(4.)).max(bounds.origin.x + px(4.)));
    let above_y = node.y - pill_h - gap;
    let y = if above_y >= bounds.origin.y + px(4.) {
        above_y
    } else {
        (node.y + gap).min(
            (bounds.origin.y + bounds.size.height - pill_h - px(4.)).max(bounds.origin.y + px(4.)),
        )
    };
    point(x, y)
}

pub(super) fn floating_readout_origin_avoiding_curve(
    node: Point<Pixels>,
    bounds: Bounds<Pixels>,
    pill_w: Pixels,
    pill_h: Pixels,
    curve: &[Point<Pixels>],
) -> Point<Pixels> {
    if curve.is_empty() {
        return floating_readout_origin(node, bounds, pill_w, pill_h);
    }
    let min_x = bounds.origin.x + px(4.);
    let max_x = (bounds.origin.x + bounds.size.width - pill_w - px(4.)).max(min_x);
    let min_y = bounds.origin.y + px(4.);
    let max_y = (bounds.origin.y + bounds.size.height - pill_h - px(4.)).max(min_y);
    let centered_x = (node.x - pill_w * 0.5).max(min_x).min(max_x);
    let left_x = min_x;
    let right_x = max_x;
    let gap = px(12.);
    let mut candidates = Vec::with_capacity(8);
    let above_y = node.y - pill_h - gap;
    if above_y >= min_y {
        candidates.push(point(centered_x, above_y));
    }
    let below_y = node.y + gap;
    if below_y <= max_y {
        candidates.push(point(centered_x, below_y));
    }
    candidates.extend([
        point(centered_x, max_y),
        point(centered_x, min_y),
        point(left_x, min_y),
        point(left_x, max_y),
        point(right_x, min_y),
        point(right_x, max_y),
    ]);
    let pad = px(4.);
    let mut best = candidates[0];
    let mut best_score = usize::MAX;
    for candidate in candidates {
        let left = candidate.x - pad;
        let right = candidate.x + pill_w + pad;
        let top = candidate.y - pad;
        let bottom = candidate.y + pill_h + pad;
        let mut score = if node.x >= left && node.x <= right && node.y >= top && node.y <= bottom {
            10_000
        } else {
            0
        };
        score += curve
            .iter()
            .filter(|pt| pt.x >= left && pt.x <= right && pt.y >= top && pt.y <= bottom)
            .count();
        if score < best_score {
            best_score = score;
            best = candidate;
            if best_score == 0 {
                break;
            }
        }
    }
    best
}

type PlotCacheKey = (Option<EqCurve>, Option<EqCurve>, u32, Option<(u64, u64)>);

pub(super) struct CachedPlot {
    key: PlotCacheKey,
    plot: Rc<Plot>,
    recompute_count: u64,
}

impl CachedPlot {
    fn get_or_compute(
        slot: &std::cell::RefCell<Option<Self>>,
        draft: Option<&EqCurve>,
        current: Option<&EqCurve>,
        rate: u32,
        anchor: Option<(f64, f64)>,
    ) -> Rc<Plot> {
        let key = (
            draft.cloned(),
            current.cloned(),
            rate,
            anchor.map(|(f, db)| (f.to_bits(), db.to_bits())),
        );
        if let Some(cached) = slot.borrow().as_ref()
            && cached.key == key
        {
            return Rc::clone(&cached.plot);
        }
        let recompute_count = slot
            .borrow()
            .as_ref()
            .map_or(0, |cached| cached.recompute_count)
            + 1;
        let plot = Rc::new(Plot::sample(draft, current, rate, anchor));
        *slot.borrow_mut() = Some(Self {
            key,
            plot: Rc::clone(&plot),
            recompute_count,
        });
        plot
    }

    #[cfg(test)]
    fn recompute_count(slot: &std::cell::RefCell<Option<Self>>) -> u64 {
        slot.borrow()
            .as_ref()
            .map_or(0, |cached| cached.recompute_count)
    }
}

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
        let palette = Palette::new(cx);
        let warning_paint = NoticeTone::Warning.paint(palette);
        div()
            .border_1()
            .border_color(palette.border)
            .rounded(RADIUS_CONTROL)
            .bg(palette.well)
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
                            .child(
                                Label::new("参考频率（Hz）")
                                    .text_size(BODY)
                                    .line_height(LH_BODY),
                            )
                            .child(
                                div().w(px(80.)).child(
                                    ControlField::number(&self.frequency)
                                        .small()
                                        .accessibility_label("标准化参考频率，赫兹"),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("参考频响（dB）")
                                    .text_size(BODY)
                                    .line_height(LH_BODY),
                            )
                            .child(
                                div().w(px(80.)).child(
                                    ControlField::number(&self.response)
                                        .small()
                                        .accessibility_label("标准化参考频响，分贝"),
                                ),
                            ),
                    )
                    .child(
                        eq_button("reset-normalization")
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
                Label::new("参考值仅影响频响预览。")
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(palette.muted),
            )
            .when(!anchor_valid, |d| {
                d.child(
                    div()
                        .id("eq-normalization-error")
                        .role(Role::Alert)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .rounded(RADIUS_SHARP)
                        .border_1()
                        .border_color(warning_paint.border)
                        .bg(warning_paint.fill)
                        .px_3()
                        .py_2()
                        .text_color(warning_paint.detail)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size_4()
                                .flex_shrink_0()
                                .text_color(warning_paint.icon),
                        )
                        .child(
                            Label::new("未标准化，请将参考值设在")
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(warning_paint.detail),
                        )
                        .child(
                            Label::new("20–20 000 Hz · −120–120 dB")
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_TELEMETRY_READOUT)
                                .text_color(warning_paint.detail),
                        ),
                )
            })
    }
}

impl SettingsPanel {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eq_preview(
        &self,
        draft: Option<&EqCurve>,
        current: Option<&EqCurve>,
        selected_band: Option<usize>,
        unstable: &[bool; 10],
        interactive: bool,
        readonly_reason: Option<&'static str>,
        unstable_note: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_preview = self.equalizer.preview.is_some();
        let anchor = self.equalizer.preview.as_ref().and_then(|p| p.anchor(cx));
        let sample_rate = self
            .state
            .controls
            .as_ref()
            .and_then(|controls| controls.eq_sample_rate_hz)
            .or(self.state.row.eq_sample_rate_hz);
        let rate = sample_rate.unwrap_or(48_000);
        let anchor = anchor.filter(|(frequency, _)| *frequency <= preview_max_frequency(rate));
        let plot =
            CachedPlot::get_or_compute(&self.equalizer.plot_cache, draft, current, rate, anchor);
        let (hovered_band, hover_coords, dragging_band, last_plot_bounds) = {
            let interaction = self.equalizer.plot_interaction.borrow();
            (
                interaction.hovered_band,
                interaction.hover_coords,
                interaction.dragging.as_ref().map(|d| d.band),
                Rc::clone(&interaction.last_plot_bounds),
            )
        };
        let muted = Palette::new(cx).muted;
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
                            .child(section_heading("eq-preview-heading", "频响预览", cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Label::new(if sample_rate.is_some() {
                                            "计算采样率"
                                        } else {
                                            "预览采样率"
                                        })
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .text_color(muted),
                                    )
                                    .child(
                                        Label::new(format!("{rate} Hz"))
                                            .font(mono_font(cx))
                                            .text_size(CAPTION)
                                            .line_height(LH_TELEMETRY_READOUT)
                                            .text_color(muted),
                                    ),
                            ),
                    )
                    .child(
                        disclosure_toggle(
                            "eq-normalization",
                            "标准化",
                            has_preview,
                            cx.listener(|view, _, window, cx| {
                                view.equalizer.preview = if view.equalizer.preview.is_some() {
                                    None
                                } else {
                                    Some(Preview::new(window, cx))
                                };
                                cx.notify();
                            }),
                        )
                        .small()
                        .h(px(32.))
                        .px(px(12.))
                        .selected(has_preview)
                        .toggled(has_preview),
                    ),
            )
            .when(draft.is_none(), |d| {
                d.child(
                    Label::new("修正参数后可查看整条编辑曲线。")
                        .text_size(BODY)
                        .line_height(LH_BODY)
                        .text_color(muted),
                )
            })
            .child(graph(
                plot,
                draft,
                current,
                rate,
                anchor,
                selected_band,
                *unstable,
                interactive,
                readonly_reason,
                unstable_note,
                hovered_band,
                hover_coords,
                dragging_band,
                last_plot_bounds,
                cx,
            ))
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
        const INTERVALS: usize = 192;
        let prepared = curve.prepare(rate);
        let (original_db, reference_db) = match anchor {
            Some((frequency, reference_db)) => (prepared.response_db(frequency), reference_db),
            None => (0., 0.),
        };
        let limit = preview_max_frequency(rate);
        let node_count = curve.bands.len();
        let grid_count = INTERVALS + 1;
        let mut frequencies = Vec::with_capacity(node_count + grid_count);
        for band in &curve.bands {
            frequencies.push(f64::from(band.frequency_hz));
        }
        let ratio = limit / 20.;
        for i in 0..INTERVALS {
            frequencies.push(20. * ratio.powf(i as f64 / INTERVALS as f64));
        }
        frequencies.push(limit);

        let mut responses = vec![0.0_f64; frequencies.len()];
        prepared.response_db_batch(&frequencies, &mut responses);
        let offset = reference_db - original_db;

        let mut nodes = [(0.0_f32, 0.0_f64); 10];
        for (i, slot) in nodes.iter_mut().enumerate() {
            *slot = (log_position(frequencies[i]), responses[i] + offset);
        }
        let mut line = Vec::with_capacity(frequencies.len() + 1);
        for (&frequency, &db) in frequencies[node_count..]
            .iter()
            .zip(&responses[node_count..])
        {
            line.push((log_position(frequency), db + offset));
        }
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

fn preview_max_frequency(rate: u32) -> f64 {
    (f64::from(rate) / 2.).min(20_000.)
}

struct Plot {
    center: f64,
    span: f64,
    draft: Option<CurveSamples>,
    current: Option<CurveSamples>,
    isolated_bands: [Vec<(f32, f64)>; 10],
}

impl Plot {
    fn sample(
        draft: Option<&EqCurve>,
        current: Option<&EqCurve>,
        rate: u32,
        anchor: Option<(f64, f64)>,
    ) -> Self {
        let center = anchor.map_or(0., |(_, db)| db);
        let isolated_bands = match draft {
            Some(curve) => {
                std::array::from_fn(|i| sample_isolated_band(&curve.bands[i], rate, center))
            }
            None => std::array::from_fn(|_| Vec::new()),
        };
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
            isolated_bands,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn axis_labels(&self) -> [f64; 3] {
        [
            self.center + self.span,
            self.center,
            self.center - self.span,
        ]
    }

    fn axis_ticks_5(&self) -> [f64; 5] {
        [
            self.center + self.span,
            self.center + self.span * 0.5,
            self.center,
            self.center - self.span * 0.5,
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

fn centered_marker(center: Point<Pixels>, diameter: Pixels) -> Bounds<Pixels> {
    let half = diameter * 0.5;
    Bounds::new(center - point(half, half), size(diameter, diameter))
}

fn hit_band(nodes: &[Point<Pixels>], click: Point<Pixels>) -> Option<usize> {
    const HIT_RADIUS: f32 = 10.;
    nodes
        .iter()
        .enumerate()
        .filter_map(|(index, &node)| {
            let offset = click - node;
            let squared = f32::from(offset.x).powi(2) + f32::from(offset.y).powi(2);
            (squared <= HIT_RADIUS * HIT_RADIUS).then_some((index, squared))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

fn legend_entry(id: &'static str, label: &'static str, key: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(key)
        .child(Label::new(label).id(id).text_size(CAPTION))
}

const PLOT_HEIGHT: Pixels = px(268.);
const PLOT_INSET: Pixels = px(12.);
const AXIS_WIDTH: Pixels = px(80.);

#[allow(clippy::too_many_arguments)]
fn graph(
    plot: Rc<Plot>,
    draft: Option<&EqCurve>,
    current: Option<&EqCurve>,
    rate: u32,
    anchor: Option<(f64, f64)>,
    selected_band: Option<usize>,
    unstable: [bool; 10],
    interactive: bool,
    readonly_reason: Option<&'static str>,
    unstable_note: Option<&str>,
    hovered_band: Option<usize>,
    hover_coords: Option<(f32, f32)>,
    dragging_band: Option<usize>,
    last_plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    cx: &mut Context<SettingsPanel>,
) -> impl IntoElement {
    const TICKS: [(f64, &str); 5] = [
        (20., "20"),
        (100., "100"),
        (1_000., "1k"),
        (10_000., "10k"),
        (20_000., "20k"),
    ];
    let selected = selected_band.and_then(|index| {
        draft
            .and_then(|curve| curve.bands.get(index))
            .map(|band| (index, band.frequency_hz))
    });
    let axis_y = plot.axis_ticks_5();
    let anchor_x = anchor.map(|(frequency, _)| log_position(frequency));
    let palette = Palette::new(cx);
    let Palette {
        ink,
        muted: neutral,
        accent,
        danger,
        danger_ink,
        eq_canvas_bottom: marker_bg,
        ..
    } = palette;
    let grid_line = ink.opacity(0.08);
    let area_fill = accent.opacity(0.10);
    let guide = palette.chart_guide();
    let draft_nodes = plot
        .draft
        .as_ref()
        .map(|curve| curve.nodes.map(|(x, db)| (x, plot.vertical_fraction(db))));
    let active_overlay_band = dragging_band.or(hovered_band).filter(|_| interactive);
    let overlay_label = active_overlay_band.and_then(|index| {
        let band = draft?.bands.get(index)?;
        let gain_sign = if band.gain_cdb > 0 { "+" } else { "" };
        let gain_abs = band.gain_cdb.abs();
        let gain_str = format!(
            "{}{}.{:02} dB",
            if band.gain_cdb < 0 { "-" } else { gain_sign },
            gain_abs / 100,
            gain_abs % 100
        );
        Some(format!(
            "频段 {} · {} Hz · {} · Q {}.{:02}",
            index + 1,
            band.frequency_hz,
            gain_str,
            band.q_centi / 100,
            band.q_centi % 100
        ))
    });
    let click_nodes = Rc::new(Cell::new(None));
    let plot_rect = Rc::new(Cell::new(Bounds::default()));
    let plot_rect_layout = Rc::clone(&plot_rect);
    let persisted_bounds_layout = Rc::clone(&last_plot_bounds);
    let paint_plot = Rc::clone(&plot);
    let selected_idx = selected.map(|(index, _)| index);
    let active_crosshair =
        hover_coords.filter(|_| interactive && draft.is_some() && dragging_band.is_none());
    let crosshair_color = neutral.opacity(0.38);
    let plot_canvas = canvas(
        {
            let click_nodes = Rc::clone(&click_nodes);
            move |bounds, _, _| {
                let plot_bounds = Bounds::new(
                    bounds.origin + point(PLOT_INSET, PLOT_INSET),
                    size(
                        (bounds.size.width - PLOT_INSET * 2.).max(px(0.)),
                        PLOT_HEIGHT,
                    ),
                );
                let nodes =
                    draft_nodes.map(|nodes| nodes.map(|(x, y)| plot_position(plot_bounds, x, y)));
                click_nodes.set(nodes);
                plot_rect_layout.set(plot_bounds);
                persisted_bounds_layout.set(Some(plot_bounds));
                (plot_bounds, nodes)
            }
        },
        move |_, (bounds, nodes), window, _| {
            let width = bounds.size.width;
            let height = bounds.size.height;
            for (frequency, _) in TICKS {
                let pos = plot_position(bounds, log_position(frequency), 0.);
                let x = if frequency == 20_000. {
                    (pos.x - px(1.)).max(bounds.origin.x)
                } else {
                    pos.x
                };
                window.paint_quad(fill(
                    Bounds::new(point(x, pos.y), size(px(1.), height)),
                    grid_line,
                ));
            }
            for fraction in [0., 0.25, 0.75, 1.] {
                let pos = plot_position(bounds, 0., fraction);
                let y = if fraction == 1. {
                    (pos.y - px(1.)).max(bounds.origin.y)
                } else {
                    pos.y
                };
                window.paint_quad(fill(
                    Bounds::new(point(pos.x, y), size(width, px(1.))),
                    grid_line,
                ));
            }
            let mut reference = PathBuilder::stroke(px(1.)).dash_array(&[px(5.), px(4.)]);
            reference.move_to(plot_position(bounds, 0., 0.5));
            reference.line_to(plot_position(bounds, 1., 0.5));
            if let Ok(path) = reference.build() {
                window.paint_path(path, guide);
            }
            // Isolated biquad bell/shelf sub-envelope & vertical drop-line for the selected band.
            if let Some(sel_idx) = selected_idx {
                let sel_color = if unstable[sel_idx] { danger } else { accent };
                let iso = &paint_plot.isolated_bands[sel_idx];
                if let (Some(&(first_x, _)), Some(&(last_x, _))) = (iso.first(), iso.last()) {
                    let mut iso_fill = PathBuilder::fill();
                    iso_fill.move_to(plot_position(bounds, first_x, 0.5));
                    for &(x, db) in iso {
                        iso_fill.line_to(plot_position(
                            bounds,
                            x,
                            paint_plot.vertical_fraction(db),
                        ));
                    }
                    iso_fill.line_to(plot_position(bounds, last_x, 0.5));
                    iso_fill.close();
                    if let Ok(path) = iso_fill.build() {
                        window.paint_path(path, sel_color.opacity(0.08));
                    }
                    let mut iso_stroke =
                        PathBuilder::stroke(px(1.25)).dash_array(&[px(4.), px(3.)]);
                    for (i, &(x, db)) in iso.iter().enumerate() {
                        let pt = plot_position(bounds, x, paint_plot.vertical_fraction(db));
                        if i == 0 {
                            iso_stroke.move_to(pt);
                        } else {
                            iso_stroke.line_to(pt);
                        }
                    }
                    if let Ok(path) = iso_stroke.build() {
                        window.paint_path(path, sel_color.opacity(0.72));
                    }
                }
                if let Some(nodes) = nodes
                    && let Some(&node) = nodes.get(sel_idx)
                {
                    let mut drop_line = PathBuilder::stroke(px(1.)).dash_array(&[px(2.), px(3.)]);
                    drop_line.move_to(node);
                    drop_line.line_to(point(node.x, bounds.origin.y + bounds.size.height));
                    if let Ok(path) = drop_line.build() {
                        window.paint_path(path, sel_color.opacity(0.45));
                    }
                }
            }
            // Restrained translucent Signal Orange area fill under the editing curve down to 0 dB.
            if let Some(samples) = paint_plot.draft.as_ref()
                && let (Some(&(first_x, _)), Some(&(last_x, _))) =
                    (samples.line.first(), samples.line.last())
            {
                let mut fill_path = PathBuilder::fill();
                fill_path.move_to(plot_position(bounds, first_x, 0.5));
                for &(x, db) in &samples.line {
                    fill_path.line_to(plot_position(bounds, x, paint_plot.vertical_fraction(db)));
                }
                fill_path.line_to(plot_position(bounds, last_x, 0.5));
                fill_path.close();
                if let Ok(path) = fill_path.build() {
                    window.paint_path(path, area_fill);
                }
            }
            for (curve, color, stroke) in [
                (paint_plot.current.as_ref(), neutral, px(1.5)),
                (paint_plot.draft.as_ref(), accent, px(2.)),
            ] {
                if let Some(samples) = curve {
                    let mut path = PathBuilder::stroke(stroke);
                    for (i, &(x, db)) in samples.line.iter().enumerate() {
                        let position = plot_position(bounds, x, paint_plot.vertical_fraction(db));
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
            if let Some(anchor_x) = anchor_x {
                window.paint_quad(
                    fill(
                        centered_marker(plot_position(bounds, anchor_x, 0.5), px(5.)),
                        marker_bg,
                    )
                    .border_color(guide)
                    .border_widths(Edges::all(px(1.))),
                );
            }
            if let Some(nodes) = nodes {
                if let Some(h_idx) = active_overlay_band
                    && let Some(&node) = nodes.get(h_idx)
                {
                    let ring_color = if unstable[h_idx] { danger_ink } else { accent };
                    window.paint_quad(
                        fill(centered_marker(node, px(12.)), transparent_black())
                            .corner_radii(Corners::all(px(6.)))
                            .border_color(ring_color)
                            .border_widths(Edges::all(px(1.))),
                    );
                }
                for (index, node) in nodes.into_iter().enumerate() {
                    let dot_color = if unstable[index] { danger } else { accent };
                    window.paint_quad(
                        fill(centered_marker(node, px(5.)), dot_color)
                            .corner_radii(Corners::all(px(2.5))),
                    );
                }
                if let Some((index, _)) = selected {
                    let ring_color = if unstable[index] { danger_ink } else { accent };
                    for (diameter, stroke) in [(14., 1.), (8., 1.5)] {
                        window.paint_quad(
                            fill(centered_marker(nodes[index], px(diameter)), marker_bg)
                                .corner_radii(Corners::all(px(diameter / 2.)))
                                .border_color(ring_color)
                                .border_widths(Edges::all(px(stroke))),
                        );
                    }
                }
            }
            if let Some((cx_n, cy_n)) = active_crosshair {
                let pt = plot_position(bounds, cx_n, cy_n);
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x, pt.y.round()), size(width, px(1.))),
                    crosshair_color,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(pt.x.round(), bounds.origin.y), size(px(1.), height)),
                    crosshair_color,
                ));
            }
        },
    );
    let max_hz = preview_max_frequency(rate);
    let span_db = plot.span;
    let can_interact = interactive && draft.is_some();
    let down_nodes = Rc::clone(&click_nodes);
    let move_nodes = Rc::clone(&click_nodes);
    let move_bounds = Rc::clone(&plot_rect);
    let wheel_nodes = Rc::clone(&click_nodes);
    let overlay_node = active_overlay_band
        .zip(draft_nodes)
        .and_then(|(i, nodes)| nodes.get(i).copied());
    let plot_area = div()
        .id("eq-response-plot")
        .relative()
        .role(accesskit::Role::Image)
        .aria_label("均衡器频响曲线")
        .when(can_interact, |d| {
            d.cursor(if dragging_band.is_some() {
                CursorStyle::ClosedHand
            } else if hovered_band.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Crosshair
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    let Some(band) = down_nodes
                        .get()
                        .and_then(|nodes| hit_band(&nodes, event.position))
                    else {
                        return;
                    };
                    if let Some(curve) =
                        view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok())
                    {
                        let target = &curve.bands[band];
                        view.equalizer.state.dragging_plot = true;
                        let mut interaction = view.equalizer.plot_interaction.borrow_mut();
                        interaction.hover_coords = None;
                        interaction.dragging = Some(DragState {
                            band,
                            last_pos: event.position,
                            log_x: f64::from(log_position(f64::from(target.frequency_hz))),
                            gain_cdb_f: f64::from(target.gain_cdb),
                            locked_axis: None,
                            undo_snapshot: curve,
                            changed: false,
                        });
                        drop(interaction);
                        view.equalizer.select_band(band, window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                    let is_dragging = view.equalizer.plot_interaction.borrow().dragging.is_some();
                    if is_dragging && !event.dragging() {
                        finish_plot_drag(view, window, cx);
                        return;
                    }
                    if is_dragging && event.dragging() {
                        let rect = move_bounds.get();
                        let w = f32::from(rect.size.width).max(1.);
                        let h = f32::from(rect.size.height).max(1.);
                        let scale = if event.modifiers.shift { 0.15 } else { 1.0 };
                        let (first_move, update) = {
                            let mut state = view.equalizer.plot_interaction.borrow_mut();
                            let Some(drag) = state.dragging.as_mut() else {
                                return;
                            };
                            let dx = f32::from(event.position.x - drag.last_pos.x);
                            let dy = f32::from(event.position.y - drag.last_pos.y);
                            if dx == 0. && dy == 0. {
                                return;
                            }
                            drag.last_pos = event.position;
                            if event.modifiers.alt {
                                if drag.locked_axis.is_none() && (dx.abs() > 2. || dy.abs() > 2.) {
                                    drag.locked_axis = Some(if dx.abs() >= dy.abs() {
                                        DragAxis::Horizontal
                                    } else {
                                        DragAxis::Vertical
                                    });
                                }
                            } else {
                                drag.locked_axis = None;
                            }
                            let (eff_dx, eff_dy) = match drag.locked_axis {
                                Some(DragAxis::Horizontal) => (dx, 0.),
                                Some(DragAxis::Vertical) => (0., dy),
                                None => (dx, dy),
                            };
                            drag.log_x = (drag.log_x + f64::from(eff_dx * scale) / f64::from(w))
                                .clamp(0., 1.);
                            drag.gain_cdb_f =
                                gain_cdb_from_delta(drag.gain_cdb_f, eff_dy * scale, h, span_db);
                            let first_move = !drag.changed;
                            drag.changed = true;
                            (
                                first_move,
                                (
                                    drag.band,
                                    freq_from_log_pos(drag.log_x, max_hz),
                                    drag.gain_cdb_f.round().clamp(-1200., 1200.) as i16,
                                ),
                            )
                        };
                        if first_move && view.equalizer.follows_device() {
                            view.cancel_staged_change(
                                rigpanel_platform::CapabilityId::AudioPeq,
                                window,
                                cx,
                            );
                        }
                        view.set_band_inputs(
                            update.0,
                            Some(update.1),
                            Some(update.2),
                            None,
                            window,
                            cx,
                        );
                        cx.notify();
                    } else {
                        let next_band = move_nodes
                            .get()
                            .and_then(|nodes| hit_band(&nodes, event.position));
                        let rect = move_bounds.get();
                        let next_coords = (rect.size.width > px(1.)
                            && rect.size.height > px(1.)
                            && event.position.x >= rect.origin.x
                            && event.position.x <= rect.origin.x + rect.size.width
                            && event.position.y >= rect.origin.y
                            && event.position.y <= rect.origin.y + rect.size.height)
                            .then(|| {
                                let nx = ((event.position.x - rect.origin.x) / rect.size.width)
                                    .clamp(0., 1.);
                                let ny = ((event.position.y - rect.origin.y) / rect.size.height)
                                    .clamp(0., 1.);
                                // Quantize to ~1px steps to avoid redundant repaints on sub-pixel jitter.
                                let w = f32::from(rect.size.width).max(1.);
                                let h = f32::from(rect.size.height).max(1.);
                                ((nx * w).round() / w, (ny * h).round() / h)
                            });
                        let mut state = view.equalizer.plot_interaction.borrow_mut();
                        let band_changed = state.hovered_band != next_band;
                        let coords_changed = state.hover_coords != next_coords;
                        if band_changed || coords_changed {
                            state.hovered_band = next_band;
                            state.hover_coords = next_coords;
                            drop(state);
                            cx.notify();
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    finish_plot_drag(view, window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    finish_plot_drag(view, window, cx);
                }),
            )
            .on_hover(cx.listener(|view, inside: &bool, _, cx| {
                if !*inside {
                    let mut state = view.equalizer.plot_interaction.borrow_mut();
                    if state.hovered_band.is_some() || state.hover_coords.is_some() {
                        state.hovered_band = None;
                        state.hover_coords = None;
                        drop(state);
                        cx.notify();
                    }
                }
            }))
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, window, cx| {
                if view.equalizer.is_dragging_plot() {
                    return;
                }
                let Some(band) = wheel_nodes
                    .get()
                    .and_then(|nodes| hit_band(&nodes, event.position))
                else {
                    return;
                };
                let delta_y = f32::from(event.delta.pixel_delta(px(16.)).y);
                if delta_y == 0. {
                    return;
                }
                if let Some(curve) = view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok()) {
                    let next_q =
                        step_q_centi(curve.bands[band].q_centi, delta_y, event.modifiers.shift);
                    if next_q != curve.bands[band].q_centi {
                        view.equalizer.push_undo(curve);
                        view.set_band_inputs(band, None, None, Some(next_q), window, cx);
                        view.equalizer.state.last_valid_curve =
                            view.equalizer.draft.as_ref().and_then(|d| d.curve(cx).ok());
                        view.equalizer.select_band(band, window, cx);
                        if view.equalizer.follows_device() {
                            view.stage_eq_change(window, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
        })
        .when(!can_interact && draft.is_some(), |d| d.cursor_not_allowed())
        .child(plot_canvas.h(PLOT_HEIGHT + PLOT_INSET * 2.).w_full())
        .when_some(
            active_crosshair.zip(last_plot_bounds.get().filter(|b| b.size.width > px(0.))),
            |container, ((cx_n, cy_n), bounds)| {
                let w = bounds.size.width;
                let h = bounds.size.height;
                let hz_text = format_crosshair_hz(freq_from_log_pos(f64::from(cx_n), max_hz));
                let db_text =
                    format_crosshair_db(plot.center + plot.span * (1.0 - 2.0 * f64::from(cy_n)));
                let chip_h = px(20.);
                let hz_w = px((hz_text.len() as f32 * 8.2 + 12.).ceil()).min(w.max(px(64.)));
                let db_w = px((db_text.len() as f32 * 8.2 + 12.).ceil()).min(w.max(px(64.)));
                let hz_x = (w * cx_n - hz_w * 0.5)
                    .max(px(0.))
                    .min((w - hz_w).max(px(0.)));
                let hz_y = h - chip_h - px(2.);
                let mut db_y = (h * cy_n - chip_h * 0.5)
                    .max(px(0.))
                    .min((h - chip_h).max(px(0.)));
                // Avoid collision with the bottom Hz chip near the lower-left corner.
                if hz_x < db_w + px(6.) && db_y + chip_h + px(2.) > hz_y {
                    db_y = (hz_y - chip_h - px(4.)).max(px(0.));
                }
                let chip = |id: &'static str, text: String, x: Pixels, y: Pixels, cw: Pixels| {
                    div()
                        .id(id)
                        .absolute()
                        .left(x + PLOT_INSET)
                        .top(y + PLOT_INSET)
                        .w(cw)
                        .h(chip_h)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(RADIUS_SHARP)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.surface)
                        .font(mono_font(cx))
                        .text_size(CAPTION)
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(LH_TELEMETRY_READOUT)
                        .text_color(palette.ink)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(text)
                };
                container
                    .child(chip("eq-crosshair-hz", hz_text, hz_x, hz_y, hz_w))
                    .child(chip("eq-crosshair-db", db_text, px(2.), db_y, db_w))
            },
        )
        .when_some(
            overlay_label
                .zip(overlay_node)
                .zip(last_plot_bounds.get().filter(|b| b.size.width > px(0.))),
            |container, ((text, (nx, ny)), bounds)| {
                // Approximate exact label width (+16px padding) so floating readout never clips past the right edge.
                let estimated_chars = text.chars().fold(0.0_f32, |acc, ch| {
                    acc + if ch.is_ascii() { 9.2 } else { 13.5 }
                });
                let pill_w = px((estimated_chars + 16.).ceil()).min(bounds.size.width.max(px(80.)));
                let pill_h = px(24.);
                let node_pt = plot_position(bounds, nx, ny);
                let curve_pts: Vec<Point<Pixels>> = plot
                    .draft
                    .as_ref()
                    .or(plot.current.as_ref())
                    .map(|samples| {
                        samples
                            .line
                            .iter()
                            .map(|&(x, db)| plot_position(bounds, x, plot.vertical_fraction(db)))
                            .collect()
                    })
                    .unwrap_or_default();
                let origin = floating_readout_origin_avoiding_curve(
                    node_pt, bounds, pill_w, pill_h, &curve_pts,
                );
                container.child(
                    div()
                        .id("eq-plot-floating-readout")
                        .absolute()
                        .left(origin.x - bounds.origin.x + PLOT_INSET)
                        .top(origin.y - bounds.origin.y + PLOT_INSET)
                        .w(pill_w)
                        .px_2()
                        .h(pill_h)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(RADIUS_SHARP)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.surface)
                        .text_size(CAPTION)
                        .line_height(LH_TELEMETRY_READOUT)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(mixed_telemetry_text(text, palette.ink, cx)),
                )
            },
        );
    let mut description = String::from(if can_interact {
        "横轴为 20 至 20 000 Hz 的对数刻度，纵轴为 dB。拖拽圆点调节频率与增益（Shift 精调，Alt 锁轴），滚轮调节 Q 值，或切到滑块精调。"
    } else {
        "横轴为 20 至 20 000 Hz 的对数刻度，纵轴为 dB。当前为只读或预览态，已禁用曲线画布操作。"
    });
    if let Some(note) = unstable_note {
        description.push_str(note);
    }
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
        .relative()
        .role(accesskit::Role::Group)
        .aria_label("频响图")
        .aria_description(description)
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(12.))
        .child(chamfer_recessed_backdrop(
            palette.eq_canvas_background(),
            palette.border,
            RADIUS_CHAMFER,
            palette,
        ))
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
                        "编辑曲线"
                    } else {
                        "编辑曲线（暂无）"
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
                )),
        )
        .child(
            div()
                .flex()
                .child(div().relative().w(AXIS_WIDTH).flex_shrink_0().children(
                    axis_y.into_iter().enumerate().map(|(index, db)| {
                        let text = if db.abs() < 0.05 {
                            "0.0 dB".to_owned()
                        } else {
                            format!("{db:+.1} dB")
                        };
                        div()
                            .id(("eq-response-tick", index))
                            .absolute()
                            .right_2()
                            .top(PLOT_INSET + PLOT_HEIGHT * (index as f32 * 0.25) - px(8.))
                            .child(
                                Label::new(text)
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .line_height(LH_TELEMETRY_READOUT)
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
                        .child(plot_area)
                        .child(
                            div().px(PLOT_INSET).child(
                                div().relative().h(px(16.)).children(
                                    TICKS.into_iter().enumerate().map(
                                        |(index, (frequency, label))| {
                                            let tick = div()
                                                .id(("eq-frequency-tick", index))
                                                .absolute()
                                                .top_0()
                                                .child(
                                                    Label::new(label)
                                                        .font(mono_font(cx))
                                                        .text_size(CAPTION)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .line_height(LH_TELEMETRY_READOUT)
                                                        .text_color(neutral),
                                                );
                                            if frequency == 20_000. {
                                                tick.right_0()
                                            } else if frequency == 20. {
                                                tick.left_0()
                                            } else {
                                                tick.left(relative(log_position(frequency)))
                                                    .ml(px(-20.))
                                                    .w(px(40.))
                                                    .text_center()
                                            }
                                        },
                                    ),
                                ),
                            ),
                        ),
                ),
        )
        .when(!interactive && draft.is_some(), |d| {
            let reason = readonly_reason.unwrap_or("当前为只读或预览态");
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Info)
                            .size_4()
                            .flex_shrink_0()
                            .text_color(neutral),
                    )
                    .child(
                        Label::new(format!("{reason}，已禁用曲线画布操作。"))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(neutral)
                            .whitespace_normal(),
                    ),
            )
        })
        .when_some(selected, |d, (index, frequency)| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Label::new(format!("选中频段 {}", index + 1))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    )
                    .child(
                        Label::new(format!("{frequency} Hz"))
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(LH_TELEMETRY_READOUT)
                            .text_color(neutral),
                    ),
            )
        })
}

fn log_position(frequency: f64) -> f32 {
    ((frequency / 20.).log10() / 3.) as f32
}

#[cfg(test)]
mod tests {
    use super::{Plot, centered_marker, hit_band, log_position, plot_position};

    #[test]
    fn a_low_sample_rate_preview_ends_at_its_nyquist_frequency() {
        let curve = super::super::flat_curve();
        let mut curve = curve;
        curve.bands[9].frequency_hz = 10_000;
        let plot = Plot::sample(Some(&curve), None, 22_050, None);
        let draft = plot.draft.unwrap();
        assert_eq!(draft.line.last().unwrap().0, log_position(11_025.));
    }
    use gpui_kit::{Bounds, point, px, size};
    use rigpanel_platform::{EqBand, EqCurve};

    #[test]
    fn response_chart_hits_the_nearest_band_in_screen_space() {
        let nodes = [
            point(px(140.), px(140.)),
            point(px(145.), px(142.)),
            point(px(170.), px(180.)),
            point(px(170.), px(180.)),
        ];
        assert_eq!(hit_band(&nodes, point(px(143.), px(142.))), Some(1));
        assert_eq!(hit_band(&nodes, point(px(130.), px(140.))), Some(0));
        assert_eq!(hit_band(&nodes, point(px(170.), px(180.))), Some(2));
        assert_eq!(hit_band(&nodes, point(px(131.), px(131.))), None);
        assert_eq!(hit_band(&nodes, point(px(160.), px(147.))), None);
        assert_eq!(hit_band(&[], point(px(140.), px(140.))), None);
    }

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
            centered_marker(plot_position(bounds, log_position(200.), 0.5), px(5.)),
            Bounds::new(point(px(112.5), px(117.5)), size(px(5.), px(5.)))
        );
    }

    #[test]
    fn direct_plot_math_clamps_frequency_gain_q_and_floating_readout() {
        use super::{
            floating_readout_origin, freq_from_log_pos, gain_cdb_from_delta, step_q_centi,
        };
        assert_eq!(freq_from_log_pos(0., 20_000.), 20);
        assert_eq!(freq_from_log_pos(1., 20_000.), 20_000);
        assert_eq!(freq_from_log_pos(1., 11_025.), 11_025);
        assert!(
            (freq_from_log_pos(super::log_position(1_000.) as f64, 20_000.) as i32 - 1_000).abs()
                <= 2
        );

        // Moving mouse up (negative dy) increases gain, down decreases gain, clamped to ±12 dB.
        assert_eq!(gain_cdb_from_delta(0., -50., 200., 12.), 600.);
        assert_eq!(gain_cdb_from_delta(0., 500., 200., 12.), -1200.);
        assert_eq!(gain_cdb_from_delta(1100., -50., 200., 12.), 1200.);

        assert_eq!(step_q_centi(100, 12., false), 125);
        assert_eq!(step_q_centi(100, -12., true), 95);
        assert_eq!(step_q_centi(20, -12., false), 20);
        assert_eq!(step_q_centi(1200, 12., false), 1200);

        let bounds = Bounds::new(point(px(10.), px(10.)), size(px(400.), px(200.)));
        let top_origin =
            floating_readout_origin(point(px(200.), px(12.)), bounds, px(200.), px(22.));
        assert!(top_origin.y >= point(px(10.), px(10.)).y);
        assert!(top_origin.x >= bounds.origin.x);
        let right_origin =
            floating_readout_origin(point(px(405.), px(120.)), bounds, px(200.), px(22.));
        assert!(right_origin.x + px(200.) <= bounds.origin.x + bounds.size.width);
    }

    #[test]
    fn plot_cache_skips_recompute_on_hit_and_invalidates_on_key_changes() {
        use super::CachedPlot;
        use std::cell::RefCell;
        use std::rc::Rc;

        let slot = RefCell::new(None);
        let mut draft = super::super::flat_curve();
        let current = super::super::flat_curve();
        let first = CachedPlot::get_or_compute(&slot, Some(&draft), Some(&current), 48_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 1);

        let hit = CachedPlot::get_or_compute(&slot, Some(&draft), Some(&current), 48_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 1);
        assert!(Rc::ptr_eq(&first, &hit));

        draft.bands[0].gain_cdb = 300;
        let band_changed =
            CachedPlot::get_or_compute(&slot, Some(&draft), Some(&current), 48_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 2);
        assert!(!Rc::ptr_eq(&first, &band_changed));

        draft.preamp_db = -3;
        let _ = CachedPlot::get_or_compute(&slot, Some(&draft), Some(&current), 48_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 3);

        let mut next_current = current.clone();
        next_current.bands[1].frequency_hz = 250;
        let _ = CachedPlot::get_or_compute(&slot, Some(&draft), Some(&next_current), 48_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 4);

        let _ = CachedPlot::get_or_compute(&slot, Some(&draft), Some(&next_current), 96_000, None);
        assert_eq!(CachedPlot::recompute_count(&slot), 5);

        let _ = CachedPlot::get_or_compute(
            &slot,
            Some(&draft),
            Some(&next_current),
            96_000,
            Some((1_000., 60.)),
        );
        assert_eq!(CachedPlot::recompute_count(&slot), 6);

        let anchor_hit = CachedPlot::get_or_compute(
            &slot,
            Some(&draft),
            Some(&next_current),
            96_000,
            Some((1_000., 60.)),
        );
        assert_eq!(CachedPlot::recompute_count(&slot), 6);
        assert!(Rc::ptr_eq(
            &anchor_hit,
            &slot.borrow().as_ref().unwrap().plot
        ));

        let _ = CachedPlot::get_or_compute(
            &slot,
            Some(&draft),
            Some(&next_current),
            96_000,
            Some((600., 60.)),
        );
        assert_eq!(CachedPlot::recompute_count(&slot), 7);
    }

    #[test]
    fn isolated_band_sampling_and_crosshair_formatting_match_contract() {
        use super::{format_crosshair_db, format_crosshair_hz, sample_isolated_band};
        use rigpanel_platform::EqBand;

        let flat = EqBand {
            frequency_hz: 1_000,
            gain_cdb: 0,
            q_centi: 100,
        };
        assert!(sample_isolated_band(&flat, 48_000, 0.).is_empty());

        let boost = EqBand {
            frequency_hz: 1_000,
            gain_cdb: 600,
            q_centi: 141,
        };
        let samples = sample_isolated_band(&boost, 48_000, 0.);
        assert!(samples.len() >= 120);
        let peak = samples
            .iter()
            .fold(f64::NEG_INFINITY, |acc, &(_, db)| acc.max(db));
        assert!(
            (peak - 6.0).abs() < 0.25,
            "expected ~+6 dB peak, got {peak}"
        );

        assert_eq!(format_crosshair_hz(20), "20 Hz");
        assert_eq!(format_crosshair_hz(999), "999 Hz");
        assert_eq!(format_crosshair_hz(1_000), "1.0k Hz");
        assert_eq!(format_crosshair_hz(12_340), "12.3k Hz");
        assert_eq!(format_crosshair_db(0.01), "0.0 dB");
        assert_eq!(format_crosshair_db(-0.04), "0.0 dB");
        assert_eq!(format_crosshair_db(3.25), "+3.2 dB");
        assert_eq!(format_crosshair_db(-6.5), "-6.5 dB");
    }

    #[test]
    fn floating_readout_flips_away_from_curve_peak_above_right_edge_node() {
        use super::{Pixels, Point, floating_readout_origin_avoiding_curve};

        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(500.), px(268.)));
        let pill_w = px(230.);
        let pill_h = px(24.);
        // Band 10 near right edge at 0 dB (y = 134), with a +2.35 dB peak passing above it.
        let node = point(px(475.), px(134.));
        let curve: Vec<Point<Pixels>> = (250..=490)
            .step_by(8)
            .map(|x| {
                let dx = (x as f32 - 360.) / 55.;
                let y = 134. - 36. * (-dx * dx).exp();
                point(px(x as f32), px(y))
            })
            .collect();
        let origin = floating_readout_origin_avoiding_curve(node, bounds, pill_w, pill_h, &curve);
        assert!(
            origin.y > node.y,
            "expected pill to flip below node away from peak above, got y={:?}",
            origin.y
        );
        let pad = px(4.);
        assert!(curve.iter().all(|pt| {
            !(pt.x >= origin.x - pad
                && pt.x <= origin.x + pill_w + pad
                && pt.y >= origin.y - pad
                && pt.y <= origin.y + pill_h + pad)
        }));
    }
}
