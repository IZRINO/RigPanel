//! Mouse domain GPUI view:
//! - Frozen `DESIGN.md` multi-stage DPI matrix card (2-col grid, `<760px` 1-col,
//!   `items-start`, active LED swatch, X/Y independent vertical stack, calibrated
//!   two-piece linear slider `10..3200 | 3200..42000`, step nudge, apply/rollback).
//! - Generic sensor descriptor card (`polling_rate`, `lod`, `debounce`, etc.).
//! - Per-trigger `mouse.remap` editor synced with `SurfaceState`.
//! - Optional onboard macro slot editor (`macro.onboard`, shown only when declared).

use gpui_kit::{
    component::{Disableable, Selectable, Sizable, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    CanonicalInputId, CapabilityId, MACRO_IR_VERSION, MacroHidAction, MacroOpKind,
    MacroTriggerMode, OnboardMacroIr, PatchSelector, ReadbackRule, Setting, TriggerBindingValue,
    Value,
};
use rigpanel_presentation as text;

use super::super::SettingsPanel;
use super::WorkbenchDomain;
use super::mouse::{
    DPI_LED_SWATCHES, DpiAxis, DpiStageDraft, dpi_to_slider_fraction, macro_expanded_steps,
    slider_fraction_to_dpi,
};
use crate::theme::controls::{Button, Switch, chamfer_backdrop, section_heading, status_pill};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_HERO, LH_TELEMETRY_READOUT, Palette,
    RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP, TELEMETRY_HERO, focus_outline, mono_font,
    ui_font,
};

const DPI_TICKS: &[(i64, &str)] = &[
    (10, "10"),
    (800, "800"),
    (1600, "1600"),
    (3200, "3200"),
    (10_000, "10K"),
    (42_000, "42K"),
];

impl SettingsPanel {
    pub(in crate::panel::controls) fn render_mouse_domain(
        &self,
        full_width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::new(cx);
        let has_dpi = self.has_capability(CapabilityId::MouseDpiStage)
            || self.has_capability(CapabilityId::MouseDpiActive);
        let has_remap = self.has_capability(CapabilityId::MouseRemap);

        div()
            .id("wb-mouse-domain")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .when(has_dpi, |col| {
                col.child(self.render_dpi_matrix_card(full_width, palette, cx))
            })
            .child(self.render_domain_descriptors(
                WorkbenchDomain::Mouse,
                "传感器与性能",
                palette,
                cx,
            ))
            .when(has_remap, |col| {
                col.child(self.render_remap_card(CapabilityId::MouseRemap, palette, cx))
            })
            .into_any_element()
    }

    fn render_dpi_matrix_card(
        &self,
        full_width: Pixels,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mouse = &self.workbench.mouse;
        let max_stages = mouse.max_stages;
        let can_add = mouse.stages.len() < max_stages;
        let active_stage = mouse.active_stage_draft;
        let two_col = full_width >= px(760.);
        let compact_ticks = (two_col && full_width < px(1000.)) || full_width < px(500.);
        let can_read_stages = self.can_read() && !self.finishing_settings();
        let can_write_active = self.can_apply(CapabilityId::MouseDpiActive);

        let stage_cards: Vec<AnyElement> = mouse
            .stages
            .iter()
            .map(|stage| {
                self.render_dpi_stage_card(
                    stage,
                    active_stage == Some(stage.index),
                    mouse.stages.len() > 1,
                    mouse.dpi_step,
                    compact_ticks,
                    palette,
                    cx,
                )
            })
            .collect();

        let grid = if stage_cards.is_empty() {
            div()
                .border_t_1()
                .border_color(palette.border)
                .px_4()
                .py_3()
                .child(
                    Label::new("尚未读取 DPI 档位，请先授权读取或点击「读取全部档位」。")
                        .text_size(BODY)
                        .line_height(LH_BODY)
                        .text_color(palette.muted)
                        .whitespace_normal(),
                )
                .into_any_element()
        } else if two_col {
            div()
                .px_4()
                .pb_4()
                .grid()
                .grid_cols(2)
                .gap_3()
                .items_start()
                .children(stage_cards)
                .into_any_element()
        } else {
            div()
                .px_4()
                .pb_4()
                .flex()
                .flex_col()
                .gap_3()
                .children(stage_cards)
                .into_any_element()
        };

        let active_changed = mouse
            .active_stage_confirmed
            .zip(mouse.active_stage_draft)
            .is_some_and(|(c, d)| c != d);

        div()
            .id("wb-dpi-matrix-card")
            .accessibility_id("wb-dpi-matrix-card")
            .role(Role::Group)
            .aria_label("DPI 档位矩阵")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
                palette,
            ))
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(section_heading("wb-dpi-heading", "DPI 档位矩阵", cx))
                            .when_some(active_stage, |row, idx| {
                                row.child(status_pill(
                                    "wb-dpi-active-badge",
                                    format!("当前 DPI {}", usize::from(idx) + 1),
                                    palette.accent_ink,
                                    palette,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .when(active_changed && can_write_active, |row| {
                                let target = mouse.active_stage_draft.unwrap_or(0) + 1;
                                row.child(
                                    Button::new("wb-dpi-commit-active")
                                        .accessibility_id("wb-dpi-commit-active")
                                        .small()
                                        .primary()
                                        .label(format!("切换至档位 {target}"))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.apply(
                                                Setting::Canonical {
                                                    capability: CapabilityId::MouseDpiActive,
                                                    value: Value::Integer(i64::from(target)),
                                                },
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new("wb-dpi-load-all")
                                    .accessibility_id("wb-dpi-load-all")
                                    .small()
                                    .outline()
                                    .label("读取全部档位")
                                    .disabled(!can_read_stages)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        let keys = (0..max_stages as u16)
                                            .map(|index| {
                                                (
                                                    CapabilityId::MouseDpiStage,
                                                    PatchSelector::Stage { index },
                                                )
                                            })
                                            .collect();
                                        view.read_indexed_keys(keys, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("wb-dpi-add-stage")
                                    .accessibility_id("wb-dpi-add-stage")
                                    .small()
                                    .outline()
                                    .label("+ 新增 DPI 档位")
                                    .disabled(!can_add)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.workbench.mouse.add_stage();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(grid)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dpi_stage_card(
        &self,
        stage: &DpiStageDraft,
        is_active: bool,
        can_delete: bool,
        step: i64,
        compact_ticks: bool,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let idx = stage.index;
        let (swatch_name, swatch_hex) =
            DPI_LED_SWATCHES[stage.color_index % DPI_LED_SWATCHES.len()];
        let swatch_color: Hsla = rgb(swatch_hex).into();
        let can_edit = stage.writable && stage.confirmed.is_some() && !self.finishing_settings();
        let dirty = stage.is_dirty();

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(format!("wb-dpi-led:{idx}"))
                            .role(Role::Button)
                            .aria_label(format!(
                                "DPI {} 指示灯色：{swatch_name}（点击切换）",
                                usize::from(idx) + 1
                            ))
                            .size(px(10.))
                            .rounded_full()
                            .border_1()
                            .border_color(palette.control_border)
                            .bg(swatch_color)
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.workbench.mouse.cycle_stage_color(idx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Label::new(format!("DPI {}", usize::from(idx) + 1))
                            .font(mono_font(cx))
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.ink),
                    )
                    .when(is_active, |row| {
                        row.child(status_pill(
                            format!("wb-dpi-stage-active:{idx}"),
                            "激活",
                            palette.accent_ink,
                            palette,
                        ))
                    }),
            )
            .when(is_active, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Label::new("X/Y 轴独立")
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .text_color(palette.muted),
                                )
                                .child(
                                    Switch::new(format!("wb-dpi-split:{idx}"))
                                        .accessibility_label(format!(
                                            "DPI {} X/Y 轴独立设置",
                                            usize::from(idx) + 1
                                        ))
                                        .checked(stage.split_axes)
                                        .disabled(!can_edit)
                                        .on_change(cx.listener(move |view, _, _, cx| {
                                            view.workbench.mouse.toggle_split_axes(idx);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            Button::new(format!("wb-dpi-del:{idx}"))
                                .accessibility_id(format!("wb-dpi-del:{idx}"))
                                .small()
                                .danger_outline()
                                .label("删除")
                                .disabled(!can_delete)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.workbench.mouse.remove_stage(idx);
                                    cx.notify();
                                })),
                        ),
                )
            });

        let axes = if stage.split_axes {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(self.render_dpi_axis_row(
                    idx,
                    DpiAxis::X,
                    "X 轴",
                    stage.draft_x,
                    stage.confirmed.map(|(x, _)| x),
                    step,
                    can_edit,
                    compact_ticks,
                    palette,
                    cx,
                ))
                .child(self.render_dpi_axis_row(
                    idx,
                    DpiAxis::Y,
                    "Y 轴",
                    stage.draft_y,
                    stage.confirmed.map(|(_, y)| y),
                    step,
                    can_edit,
                    compact_ticks,
                    palette,
                    cx,
                ))
                .into_any_element()
        } else {
            self.render_dpi_axis_row(
                idx,
                DpiAxis::X,
                "DPI",
                stage.draft_x,
                stage.confirmed.map(|(x, _)| x),
                step,
                can_edit,
                compact_ticks,
                palette,
                cx,
            )
        };

        let footer = (dirty || stage.error.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .when_some(stage.error, |row, err| {
                    row.child(
                        Label::new(text::error(err))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(palette.danger_ink),
                    )
                })
                .when(dirty, |row| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(format!("wb-dpi-rollback:{idx}"))
                                    .accessibility_id(format!("wb-dpi-rollback:{idx}"))
                                    .small()
                                    .outline()
                                    .label("撤销")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(s) = view.workbench.mouse.stage_mut(idx) {
                                            s.rollback();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(format!("wb-dpi-apply:{idx}"))
                                    .accessibility_id(format!("wb-dpi-apply:{idx}"))
                                    .small()
                                    .primary()
                                    .label("应用档位")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        if let Some((selector, expected, desired)) = view
                                            .workbench
                                            .mouse
                                            .stage(idx)
                                            .and_then(DpiStageDraft::patch)
                                        {
                                            view.apply_indexed_setting(
                                                selector, expected, desired, window, cx,
                                            );
                                        }
                                    })),
                            ),
                    )
                })
        });

        div()
            .id(format!("wb-dpi-stage-card:{idx}"))
            .accessibility_id(format!("wb-dpi-stage-card:{idx}"))
            .role(Role::Group)
            .aria_label(format!("DPI {}", usize::from(idx) + 1))
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(RADIUS_CHAMFER)
            .border_color(if is_active {
                palette.accent
            } else {
                palette.border
            })
            .when(is_active, |d| d.border_2().bg(palette.surface))
            .when(!is_active, |d| d.border_1().bg(palette.well))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.workbench.mouse.select_active_stage(idx) {
                    cx.notify();
                }
            }))
            .child(header)
            .child(axes)
            .children(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dpi_axis_row(
        &self,
        index: u16,
        axis: DpiAxis,
        axis_label: &'static str,
        value: i64,
        confirmed: Option<i64>,
        step: i64,
        can_edit: bool,
        compact_ticks: bool,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let axis_key = match axis {
            DpiAxis::X => "x",
            DpiAxis::Y => "y",
        };
        let draft_frac = dpi_to_slider_fraction(value);
        let confirmed_frac = confirmed.map(dpi_to_slider_fraction);
        let has_diff = confirmed.is_some_and(|c| c != value);
        let bounds_cell = std::rc::Rc::new(std::cell::Cell::new((0.0_f32, 1.0_f32)));
        let click_bounds = std::rc::Rc::clone(&bounds_cell);
        let accent = palette.accent;
        let online = palette.online;
        let well = palette.well;
        let control_border = palette.control_border;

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
                        Label::new(axis_label)
                            .id(format!("wb-dpi-axis-label:{index}:{axis_key}"))
                            .font(ui_font(cx))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.secondary),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(has_diff, |row| {
                                row.child(
                                    Label::new(format!("设备值 {}", confirmed.unwrap_or(value)))
                                        .id(format!("wb-dpi-axis-confirmed:{index}:{axis_key}"))
                                        .font(mono_font(cx))
                                        .text_size(CAPTION)
                                        .line_height(LH_TELEMETRY_READOUT)
                                        .text_color(palette.muted),
                                )
                            })
                            .child(
                                Label::new(format!("{value}"))
                                    .id(format!("wb-dpi-val:{index}:{axis_key}"))
                                    .font(mono_font(cx))
                                    .text_size(if has_diff { BODY } else { TELEMETRY_HERO })
                                    .line_height(LH_TELEMETRY_HERO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if has_diff {
                                        palette.accent_ink
                                    } else {
                                        palette.ink
                                    }),
                            )
                            .child(
                                Button::new(format!("wb-dpi-dec:{index}:{axis_key}"))
                                    .accessibility_id(format!("wb-dpi-dec:{index}:{axis_key}"))
                                    .accessibility_label(format!(
                                        "DPI {} {axis_label} 减少 {step}",
                                        usize::from(index) + 1
                                    ))
                                    .xsmall()
                                    .outline()
                                    .label("▼")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.workbench.mouse.nudge_axis_dpi(index, axis, -1);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(format!("wb-dpi-inc:{index}:{axis_key}"))
                                    .accessibility_id(format!("wb-dpi-inc:{index}:{axis_key}"))
                                    .accessibility_label(format!(
                                        "DPI {} {axis_label} 增加 {step}",
                                        usize::from(index) + 1
                                    ))
                                    .xsmall()
                                    .outline()
                                    .label("▲")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.workbench.mouse.nudge_axis_dpi(index, axis, 1);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id(format!("wb-dpi-slider:{index}:{axis_key}"))
                    .role(Role::Slider)
                    .aria_label(format!(
                        "DPI {} {axis_label} 校准滑块",
                        usize::from(index) + 1
                    ))
                    .aria_value(format!("{value} DPI"))
                    .tab_index(0)
                    .relative()
                    .w_full()
                    .h(px(28.))
                    .cursor_pointer()
                    .focus_visible(move |s| focus_outline(s, palette))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_cell.set((
                                    f32::from(bounds.origin.x),
                                    f32::from(bounds.size.width).max(1.0),
                                ));
                            },
                            move |bounds, _, window, _| {
                                let x0 = bounds.origin.x;
                                let w = bounds.size.width;
                                let cy_pt = bounds.origin.y + px(11.);
                                // Base track
                                window.paint_quad(
                                    fill(Bounds::new(point(x0, cy_pt), size(w, px(6.))), well)
                                        .corner_radii(Corners::all(RADIUS_SHARP))
                                        .border_color(control_border)
                                        .border_widths(Edges::all(px(1.))),
                                );
                                // Active fill
                                let fill_w = (w * draft_frac).max(px(0.));
                                window.paint_quad(
                                    fill(
                                        Bounds::new(point(x0, cy_pt), size(fill_w, px(6.))),
                                        accent,
                                    )
                                    .corner_radii(Corners::all(RADIUS_SHARP)),
                                );
                                // Hardware confirmed datum tick (2x12px vertical line)
                                if let Some(cf) = confirmed_frac {
                                    let cx_pos = x0 + w * cf - px(1.);
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(cx_pos, cy_pt - px(3.)),
                                            size(px(2.), px(12.)),
                                        ),
                                        online,
                                    ));
                                }
                                // Thumb
                                let tx = x0 + w * draft_frac - px(7.);
                                window.paint_quad(
                                    fill(
                                        Bounds::new(
                                            point(tx, cy_pt - px(4.)),
                                            size(px(14.), px(14.)),
                                        ),
                                        if can_edit { accent } else { control_border },
                                    )
                                    .corner_radii(Corners::all(px(7.))),
                                );
                                // Calibrated ticks along bottom
                                for &(tick_dpi, _) in DPI_TICKS {
                                    let tf = dpi_to_slider_fraction(tick_dpi);
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point((x0 + w * tf).round(), cy_pt + px(9.)),
                                            size(px(1.), px(4.)),
                                        ),
                                        control_border.opacity(0.65),
                                    ));
                                }
                            },
                        )
                        .w_full()
                        .h_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if !can_edit {
                                return;
                            }
                            let (ox, w) = click_bounds.get();
                            let frac = ((f32::from(event.position.x) - ox) / w).clamp(0.0, 1.0);
                            let dpi = slider_fraction_to_dpi(frac, step);
                            view.workbench.mouse.set_axis_dpi(index, axis, dpi);
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                        if !can_edit {
                            return;
                        }
                        let delta = match event.keystroke.key.as_str() {
                            "right" | "up" => 10,
                            "left" | "down" => -10,
                            _ => return,
                        };
                        view.workbench.mouse.nudge_axis_dpi(index, axis, delta);
                        cx.notify();
                        cx.stop_propagation();
                    })),
            )
            .child(
                div().relative().w_full().h(px(14.)).children(
                    DPI_TICKS
                        .iter()
                        .enumerate()
                        .filter(|(_, (tick_dpi, _))| {
                            !compact_ticks || matches!(*tick_dpi, 10 | 1600 | 3200 | 42_000)
                        })
                        .map(|(tick_i, &(tick_dpi, label))| {
                            let tf = dpi_to_slider_fraction(tick_dpi);
                            let text = Label::new(label)
                                .id(format!("wb-dpi-tick:{index}:{axis_key}:{tick_i}"))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(palette.muted);
                            if tick_dpi == 10 {
                                div().absolute().top_0().left_0().child(text)
                            } else if tick_dpi == 42_000 {
                                div().absolute().top_0().right_0().child(text)
                            } else {
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(relative(tf))
                                    .w(px(40.))
                                    .ml(px(-20.))
                                    .flex()
                                    .justify_center()
                                    .child(text)
                            }
                        }),
                ),
            )
            .into_any_element()
    }

    pub(in crate::panel::controls) fn render_remap_card(
        &self,
        capability: CapabilityId,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_input = self
            .workbench
            .surface
            .selected_trigger()
            .cloned()
            .or_else(|| {
                self.workbench
                    .surface
                    .all_triggers()
                    .first()
                    .map(|t| t.input.clone())
            });
        let Some(trigger_id) = selected_input else {
            return div().into_any_element();
        };
        let remap = if capability == CapabilityId::MouseRemap {
            self.workbench.mouse.remap(&trigger_id)
        } else {
            self.workbench.keyboard.remap(&trigger_id)
        };
        let Some(remap) = remap else {
            return div().into_any_element();
        };
        let trigger_label = self
            .workbench
            .surface
            .spec()
            .and_then(|s| s.trigger(&trigger_id))
            .map_or_else(|| trigger_id.as_str().to_owned(), |t| t.label.clone());
        let can_read = self.can_read() && !self.finishing_settings();
        let can_edit = remap.writable && remap.confirmed.is_some() && !self.finishing_settings();
        let dirty = remap.is_dirty();

        let candidate_targets = [
            ("默认", TriggerBindingValue::Passthrough),
            ("禁用", TriggerBindingValue::Disabled),
            (
                "左键",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("mouse_left").expect("valid"),
                },
            ),
            (
                "右键",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("mouse_right").expect("valid"),
                },
            ),
            (
                "中键",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("mouse_middle").expect("valid"),
                },
            ),
            (
                "后退",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("mouse_back").expect("valid"),
                },
            ),
            (
                "前进",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("mouse_forward").expect("valid"),
                },
            ),
            (
                "空格",
                TriggerBindingValue::Input {
                    input: CanonicalInputId::parse("Space").expect("valid"),
                },
            ),
        ];

        let trigger_for_read = trigger_id.clone();
        let trigger_for_apply = trigger_id.clone();
        let trigger_for_rollback = trigger_id.clone();

        div()
            .id("wb-remap-card")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
                palette,
            ))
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
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(section_heading("wb-remap-heading", "按键映射", cx))
                            .child(status_pill(
                                "wb-remap-trigger",
                                format!("{trigger_label} · {}", trigger_id.as_str()),
                                palette.accent_ink,
                                palette,
                            )),
                    )
                    .child(
                        Button::new("wb-remap-load")
                            .accessibility_id("wb-remap-load")
                            .small()
                            .outline()
                            .label("读取映射")
                            .disabled(!can_read)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.read_indexed_keys(
                                    vec![(
                                        capability,
                                        PatchSelector::Trigger {
                                            input: trigger_for_read.clone(),
                                            profile: None,
                                            layer: None,
                                        },
                                    )],
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(candidate_targets.into_iter().filter_map(|(label, target)| {
                        if matches!(&target, TriggerBindingValue::Input { input } if input == &trigger_id)
                        {
                            return None;
                        }
                        let selected = remap.draft == target;
                        let target_for_click = target.clone();
                        let t_id = trigger_id.clone();
                        Some(
                            Button::new(format!("wb-remap-target:{label}"))
                                .accessibility_id(format!("wb-remap-target:{label}"))
                                .small()
                                .selected(selected)
                                .label(label)
                                .disabled(!can_edit)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let entry = if capability == CapabilityId::MouseRemap {
                                        view.workbench.mouse.remap_mut(&t_id)
                                    } else {
                                        view.workbench.keyboard.remap_mut(&t_id)
                                    };
                                    if let Some(entry) = entry {
                                        let _ = entry.set_draft(target_for_click.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                    })),
            )
            .when_some(
                self.workbench
                    .onboard_macro
                    .as_ref()
                    .filter(|_| capability == CapabilityId::MouseRemap),
                |col, spec| {
                    col.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("绑定板载宏槽位：")
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.muted),
                            )
                            .children((0..spec.max_slots.min(4)).map(|slot| {
                                let target = TriggerBindingValue::MacroSlot { slot };
                                let selected = remap.draft == target;
                                let t_id = trigger_id.clone();
                                Button::new(format!("wb-remap-macro:{slot}"))
                                    .accessibility_id(format!("wb-remap-macro:{slot}"))
                                    .small()
                                    .selected(selected)
                                    .label(format!("宏 {}", usize::from(slot) + 1))
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) = view.workbench.mouse.remap_mut(&t_id) {
                                            let _ = entry.set_draft(target.clone());
                                        }
                                        cx.notify();
                                    }))
                            })),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(if remap.confirmed.is_some() {
                            if dirty {
                                "存在未提交的按键映射修改"
                            } else {
                                "已与设备读回同步"
                            }
                        } else {
                            "尚未读取该按键的当前映射"
                        })
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(if dirty {
                            palette.accent_ink
                        } else {
                            palette.muted
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("wb-remap-rollback")
                                    .accessibility_id("wb-remap-rollback")
                                    .small()
                                    .outline()
                                    .label("撤销")
                                    .disabled(!dirty)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let entry = if capability == CapabilityId::MouseRemap {
                                            view.workbench.mouse.remap_mut(&trigger_for_rollback)
                                        } else {
                                            view.workbench.keyboard.remap_mut(&trigger_for_rollback)
                                        };
                                        if let Some(entry) = entry {
                                            entry.rollback();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("wb-remap-apply")
                                    .accessibility_id("wb-remap-apply")
                                    .small()
                                    .primary()
                                    .label("应用映射")
                                    .disabled(!dirty || !can_edit)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        let patch = if capability == CapabilityId::MouseRemap {
                                            view.workbench
                                                .mouse
                                                .remap(&trigger_for_apply)
                                                .and_then(|r| r.patch())
                                        } else {
                                            view.workbench
                                                .keyboard
                                                .remap(&trigger_for_apply)
                                                .and_then(|r| r.patch())
                                        };
                                        if let Some((selector, expected, desired)) = patch {
                                            view.apply_indexed_setting(
                                                selector, expected, desired, window, cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(in crate::panel::controls) fn render_macro_domain(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::new(cx);
        let Some(spec) = self.workbench.onboard_macro.clone() else {
            return div().into_any_element();
        };
        let slot_idx = self.workbench.mouse.selected_macro_slot;
        let slot = self.workbench.mouse.macro_slot(slot_idx);
        let can_read = self.can_read() && !self.finishing_settings();
        let can_edit =
            slot.is_some_and(|s| s.writable && s.confirmed.is_some()) && !self.finishing_settings();
        let dirty = slot.is_some_and(|s| s.is_dirty());
        let events = slot
            .and_then(|s| s.draft.as_ref())
            .map(|ir| ir.events.clone())
            .unwrap_or_default();
        let expanded_count = slot
            .and_then(|s| s.draft.as_ref())
            .map_or(0, macro_expanded_steps);
        let readback_label = if spec.readback == ReadbackRule::Normalized {
            "规范化读回核验"
        } else {
            "精确读回核验"
        };

        let quick_ops: Vec<(&'static str, MacroHidAction)> = [
            (
                "+ 轻按 A",
                MacroOpKind::KeyTap,
                MacroHidAction::KeyTap {
                    input: CanonicalInputId::parse("KeyA").expect("valid"),
                    hold_ms: Some(10),
                },
            ),
            (
                "+ 轻按空格",
                MacroOpKind::KeyTap,
                MacroHidAction::KeyTap {
                    input: CanonicalInputId::parse("Space").expect("valid"),
                    hold_ms: Some(10),
                },
            ),
            (
                "+ 左键点击",
                MacroOpKind::MouseClick,
                MacroHidAction::MouseClick {
                    input: CanonicalInputId::parse("mouse_left").expect("valid"),
                    hold_ms: Some(10),
                },
            ),
            (
                "+ 延时 20ms",
                MacroOpKind::Delay,
                MacroHidAction::Delay { ms: 20 },
            ),
        ]
        .into_iter()
        .filter(|(_, kind, _)| spec.supported_ops.contains(kind))
        .map(|(label, _, action)| (label, action))
        .collect();

        let spec_for_apply = spec.clone();
        let spec_for_add = spec.clone();

        div()
            .id("wb-macro-domain")
            .accessibility_id("wb-macro-domain")
            .role(Role::Group)
            .aria_label("板载宏槽位")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
                palette,
            ))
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
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(section_heading("wb-macro-heading", "板载宏槽位", cx))
                            .child(
                                div()
                                    .id("wb-macro-readback")
                                    .accessibility_id("wb-macro-readback")
                                    .role(Role::Label)
                                    .aria_label(readback_label)
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(RADIUS_SHARP)
                                    .bg(palette.well)
                                    .child(
                                        Label::new(readback_label)
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .text_color(palette.secondary),
                                    ),
                            )
                            .child(status_pill(
                                "wb-macro-budget",
                                format!("{expanded_count} / {} 硬件步", spec.max_events_per_slot),
                                palette.accent_ink,
                                palette,
                            )),
                    )
                    .child(
                        Button::new("wb-macro-load")
                            .accessibility_id("wb-macro-load")
                            .small()
                            .outline()
                            .label("读取当前槽位")
                            .disabled(!can_read)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.read_indexed_keys(
                                    vec![(
                                        CapabilityId::MacroOnboard,
                                        PatchSelector::MacroSlot {
                                            slot: slot_idx,
                                            profile: None,
                                        },
                                    )],
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(div().flex().flex_wrap().items_center().gap_1().children(
                (0..spec.max_slots).map(|idx| {
                    Button::new(format!("wb-macro-slot:{idx}"))
                        .accessibility_id(format!("wb-macro-slot:{idx}"))
                        .small()
                        .selected(idx == slot_idx)
                        .label(format!("槽 {}", usize::from(idx) + 1))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.workbench.mouse.selected_macro_slot = idx;
                            cx.notify();
                        }))
                }),
            ))
            .child(
                div().flex().flex_wrap().items_center().gap_2().children(
                    quick_ops
                        .into_iter()
                        .enumerate()
                        .map(|(i, (label, action))| {
                            let spec_ref = spec_for_add.clone();
                            Button::new(format!("wb-macro-add:{i}"))
                                .accessibility_id(format!("wb-macro-add:{i}"))
                                .small()
                                .outline()
                                .label(label)
                                .disabled(!can_edit)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(entry) =
                                        view.workbench.mouse.macro_slot_mut(slot_idx)
                                    {
                                        if entry.draft.is_none() {
                                            entry.draft = Some(OnboardMacroIr {
                                                ir_version: MACRO_IR_VERSION,
                                                trigger_mode: spec_ref
                                                    .supported_triggers
                                                    .first()
                                                    .copied()
                                                    .unwrap_or(MacroTriggerMode::OnceOnPress),
                                                repeat_interval_ms: None,
                                                repeat_count: None,
                                                events: Vec::new(),
                                            });
                                        }
                                        let _ = entry.append_action(action.clone(), &spec_ref);
                                    }
                                    cx.notify();
                                }))
                        }),
                ),
            )
            .child(if events.is_empty() {
                div()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_CONTROL)
                    .bg(palette.well)
                    .child(
                        Label::new("当前槽位尚无已加载动作，请先点击「读取当前槽位」。")
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(palette.muted),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(events.into_iter().enumerate().map(|(idx, event)| {
                        let summary = match &event {
                            MacroHidAction::KeyDown { input } => {
                                format!("按下 {}", text::input_label(input))
                            }
                            MacroHidAction::KeyUp { input } => {
                                format!("抬起 {}", text::input_label(input))
                            }
                            MacroHidAction::KeyTap { input, hold_ms } => format!(
                                "轻按 {} ({} ms)",
                                text::input_label(input),
                                hold_ms.unwrap_or(0)
                            ),
                            MacroHidAction::MouseDown { input } => {
                                format!("鼠标按下 {}", text::input_label(input))
                            }
                            MacroHidAction::MouseUp { input } => {
                                format!("鼠标抬起 {}", text::input_label(input))
                            }
                            MacroHidAction::MouseClick { input, hold_ms } => format!(
                                "鼠标点击 {} ({} ms)",
                                text::input_label(input),
                                hold_ms.unwrap_or(0)
                            ),
                            MacroHidAction::MouseMoveRel { dx, dy } => {
                                format!("相对移动 ({dx}, {dy})")
                            }
                            MacroHidAction::MouseWheel { delta_x, delta_y } => {
                                format!("滚轮 ({delta_x}, {delta_y})")
                            }
                            MacroHidAction::Delay { ms } => format!("延时 {ms} ms"),
                        };
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .rounded(RADIUS_SHARP)
                            .bg(palette.well)
                            .child(
                                Label::new(format!("{}. {summary}", idx + 1))
                                    .id(format!("wb-macro-event-label:{idx}"))
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .line_height(LH_TELEMETRY_READOUT)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Button::new(format!("wb-macro-rm:{idx}"))
                                    .accessibility_id(format!("wb-macro-rm:{idx}"))
                                    .xsmall()
                                    .ghost()
                                    .label("移除")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.mouse.macro_slot_mut(slot_idx)
                                        {
                                            entry.remove_action(idx);
                                        }
                                        cx.notify();
                                    })),
                            )
                    }))
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("wb-macro-rollback")
                            .accessibility_id("wb-macro-rollback")
                            .small()
                            .outline()
                            .label("撤销")
                            .disabled(!dirty)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(entry) = view.workbench.mouse.macro_slot_mut(slot_idx) {
                                    entry.rollback();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("wb-macro-apply")
                            .accessibility_id("wb-macro-apply")
                            .small()
                            .primary()
                            .label("写入板载宏")
                            .disabled(!dirty || !can_edit)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let patch = view
                                    .workbench
                                    .mouse
                                    .macro_slot(slot_idx)
                                    .and_then(|s| s.patch(&spec_for_apply).ok().flatten());
                                if let Some((selector, expected, desired)) = patch {
                                    view.apply_indexed_setting(
                                        selector, expected, desired, window, cx,
                                    );
                                }
                            })),
                    ),
            )
            .into_any_element()
    }
}
