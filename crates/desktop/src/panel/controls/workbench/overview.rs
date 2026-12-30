//! Overview 2D multi-view surface panel with normalized `[0.0, 1.0]` polygon
//! hotspot overlays, automatic category line-art fallback, unified status header,
//! and an accessible keyboard-navigable `CanonicalInputId` trigger list.

use std::rc::Rc;

use super::super::StageBoundsCell;

struct OverlayPolygon {
    points: Vec<[f32; 2]>,
    selected: bool,
    focused: bool,
}

use gpui_kit::{
    component::{Disableable, Sizable, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    CapabilityId, InputTriggerSpec, PowerSource, Setting, TriggerBindingValue, Value,
};
use rigpanel_presentation as text;

use super::super::SettingsPanel;
use super::WorkbenchDomain;
use super::surface::{contained_rect, polygon_centroid};
use crate::panel::illustrations;
use crate::panel::selection::{Choice, ChoiceGroup};
use crate::theme::controls::{Button, chamfer_backdrop, section_heading, status_pill};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
    RADIUS_CONTROL, RADIUS_SHARP, battery_tone, focus_outline, mono_font, ui_font,
};

const STAGE_HEIGHT: Pixels = px(280.);
const SAFE_PADDING_FRAC: f32 = 0.08;

impl SettingsPanel {
    pub(in crate::panel::controls) fn render_workbench_overview(
        &self,
        full_width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::new(cx);
        let wide = full_width >= px(1120.);

        let header_card = self.render_workbench_status_header(palette, cx);
        let surface_card = self.render_surface_stage_card(palette, cx);
        let trigger_card = self.render_trigger_list_card(palette, cx);

        let body = if wide {
            div()
                .flex()
                .items_start()
                .gap_4()
                .w_full()
                .child(div().w(relative(0.56)).min_w_0().child(surface_card))
                .child(div().flex_1().min_w_0().child(trigger_card))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_4()
                .w_full()
                .child(surface_card)
                .child(trigger_card)
                .into_any_element()
        };

        div()
            .id("workbench-overview")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .child(header_card)
            .child(body)
            .into_any_element()
    }

    fn render_workbench_status_header(&self, palette: Palette, cx: &App) -> AnyElement {
        let connection_text = self.connection;
        let profile_text = self
            .state
            .reading(CapabilityId::DeviceActiveProfile)
            .and_then(|r| match r {
                Ok(Setting::Canonical {
                    value: Value::Integer(n),
                    ..
                }) => Some(format!("配置 {n}")),
                Ok(Setting::Canonical {
                    value: Value::Choice(choice),
                    ..
                }) => Some(text::choice_display_label(
                    CapabilityId::DeviceActiveProfile,
                    choice,
                )),
                _ => None,
            });
        let battery_info = (self.state.row.power_source == PowerSource::Battery)
            .then(|| {
                self.state
                    .reading(CapabilityId::PowerBattery)
                    .and_then(|r| {
                        let Ok(Setting::Canonical {
                            value: Value::Record(fields),
                            ..
                        }) = r
                        else {
                            return None;
                        };
                        let percent = match fields.get("percent")? {
                            Value::Integer(p) => u8::try_from(*p).ok()?,
                            _ => return None,
                        };
                        let charging = matches!(fields.get("charging"), Some(Value::Bool(true)));
                        let tone = battery_tone(percent, charging)?;
                        Some((percent, charging, tone))
                    })
            })
            .flatten();
        let perms = self.state.row.direct_permissions.settings;
        let (access_label, access_color) = if !perms.read {
            ("未授权读取", palette.muted)
        } else if perms.adjust || perms.onboard {
            ("已授权调节", palette.online_ink)
        } else {
            ("仅查看", palette.muted)
        };

        div()
            .id("workbench-status-header")
            .relative()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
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
                    .gap_2()
                    .child(status_pill(
                        "wb-status-connection",
                        connection_text,
                        palette.ink,
                        palette,
                    ))
                    .when_some(battery_info, |row, (percent, charging, tone)| {
                        let text = if charging {
                            format!("{percent}% 充电中")
                        } else {
                            format!("{percent}%")
                        };
                        row.child(status_pill(
                            "wb-status-battery",
                            text,
                            palette.state_ink(palette.battery_color(tone)),
                            palette,
                        ))
                    })
                    .when_some(profile_text, |row, profile| {
                        row.child(status_pill(
                            "wb-status-profile",
                            profile,
                            palette.secondary,
                            palette,
                        ))
                    })
                    .child(status_pill(
                        "wb-status-access",
                        access_label,
                        access_color,
                        palette,
                    )),
            )
            .child(
                div().flex().flex_wrap().items_center().gap_2().child(
                    Label::new(format!(
                        "{:04X}:{:04X}",
                        self.state.row.vendor_id, self.state.row.product_id
                    ))
                    .font(mono_font(cx))
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(palette.muted),
                ),
            )
            .into_any_element()
    }

    fn render_surface_stage_card(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let views: Vec<(String, String)> = self
            .workbench
            .surface
            .spec()
            .map(|surface| {
                surface
                    .views
                    .iter()
                    .map(|view| (view.id.clone(), text::surface_view_label(&view.id)))
                    .collect()
            })
            .unwrap_or_default();
        let active_view_id = self.workbench.surface.active_view_id().map(str::to_owned);
        let active_image = active_view_id.as_deref().and_then(|view_id| {
            let sha = self.state.row.content_sha256.as_deref()?;
            self.surface_images
                .get(&self.state.row.plugin_id, view_id, sha)
        });
        let using_line_art = active_image.is_none();
        let (img_w, img_h) = active_image
            .as_ref()
            .map(|raster| {
                let s = raster.size(0);
                (
                    f32::from(s.width.0.max(1) as u16),
                    f32::from(s.height.0.max(1) as u16),
                )
            })
            .unwrap_or((192.0, 96.0));

        let view_switcher = (!views.is_empty()).then(|| {
            let current = active_view_id.clone().unwrap_or_default();
            ChoiceGroup::new(
                "wb-surface-views",
                "设备视角",
                views.iter().map(|(id, label)| {
                    Choice::new(format!("wb-surface-view:{id}"), label.clone(), id.clone())
                        .named(format!("切换至{label}"))
                }),
                current,
            )
            .inset_tabs(
                palette,
                cx.listener(|view, view_id: &String, _, cx| {
                    view.workbench.surface.set_view(view_id);
                    cx.notify();
                }),
            )
        });

        let polygons: Vec<OverlayPolygon> = self
            .workbench
            .surface
            .triggers_for_active_view()
            .into_iter()
            .filter(|trigger| trigger.hotspot_polygon.len() >= 3)
            .map(|trigger| OverlayPolygon {
                points: trigger.hotspot_polygon.clone(),
                selected: self.workbench.surface.selected_trigger() == Some(&trigger.input),
                focused: self.workbench.surface.focused_trigger() == Some(&trigger.input),
            })
            .collect();

        let last_bounds: StageBoundsCell = Rc::clone(&self.surface_stage_bounds);
        let stage_content: AnyElement = match active_image {
            Some(raster) => img(raster)
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .w_full()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(if self.state.connected { 1.0 } else { 0.58 })
                .child(illustrations::line_art(
                    self.state.row.category,
                    palette.muted,
                ))
                .into_any_element(),
        };

        let accent = palette.accent;
        let accent_subtle = palette.accent_subtle;
        let border_idle = palette.control_border.opacity(0.72);
        let well_idle = palette.well.opacity(0.16);
        let overlay_polys = polygons;
        let hotspot_canvas = canvas(
            move |bounds, _, _| {
                last_bounds.set(Some((
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                )));
            },
            move |bounds, _, window, _| {
                let bw = f32::from(bounds.size.width);
                let bh = f32::from(bounds.size.height);
                if bw <= 8.0 || bh <= 8.0 {
                    return;
                }
                let (rx, ry, rw, rh) = contained_rect(bw, bh, img_w, img_h, SAFE_PADDING_FRAC);
                let ox = f32::from(bounds.origin.x) + rx;
                let oy = f32::from(bounds.origin.y) + ry;

                for poly in &overlay_polys {
                    if poly.points.len() < 3 {
                        continue;
                    }
                    let mut fill_builder = PathBuilder::fill();
                    let mut stroke_builder =
                        PathBuilder::stroke(px(if poly.selected || poly.focused {
                            2.0
                        } else {
                            1.25
                        }));
                    let first = point(
                        px(ox + poly.points[0][0] * rw),
                        px(oy + poly.points[0][1] * rh),
                    );
                    fill_builder.move_to(first);
                    stroke_builder.move_to(first);
                    for pt in &poly.points[1..] {
                        let p = point(px(ox + pt[0] * rw), px(oy + pt[1] * rh));
                        fill_builder.line_to(p);
                        stroke_builder.line_to(p);
                    }
                    fill_builder.close();
                    stroke_builder.close();
                    if let Ok(path) = fill_builder.build() {
                        let fill_color = if poly.selected {
                            accent.opacity(0.24)
                        } else if poly.focused {
                            accent_subtle.opacity(0.45)
                        } else {
                            well_idle
                        };
                        window.paint_path(path, fill_color);
                    }
                    if let Ok(path) = stroke_builder.build() {
                        let stroke_color = if poly.selected || poly.focused {
                            accent
                        } else {
                            border_idle
                        };
                        window.paint_path(path, stroke_color);
                    }

                    if poly.selected || poly.focused {
                        let centroid = polygon_centroid(&poly.points);
                        let cx_pt = px(ox + centroid[0] * rw);
                        let cy_pt = px(oy + centroid[1] * rh);
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(cx_pt - px(4.), cy_pt - px(4.)),
                                    size(px(8.), px(8.)),
                                ),
                                accent,
                            )
                            .corner_radii(Corners::all(px(4.))),
                        );
                    }
                }
            },
        )
        .absolute()
        .inset_0();

        let selected_label = self
            .workbench
            .surface
            .selected_spec()
            .map(|t| format!("{} ({})", t.label, t.input.as_str()))
            .unwrap_or_else(|| "未选择触发器".into());

        div()
            .id("wb-surface-card")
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
                    .child(section_heading("wb-surface-heading", "设备交互面", cx))
                    .children(view_switcher),
            )
            .child(
                div()
                    .id("wb-surface-stage")
                    .accessibility_id("wb-surface-stage")
                    .role(Role::Group)
                    .aria_label(format!(
                        "{} 交互热区（使用方向键切换热区，回车确认选择，或使用右侧触发器列表）",
                        self.state.row.name
                    ))
                    .track_focus(&self.surface_focus)
                    .tab_index(0)
                    .relative()
                    .overflow_hidden()
                    .w_full()
                    .h(STAGE_HEIGHT)
                    .rounded(RADIUS_SHARP)
                    .border_1()
                    .border_color(palette.border.opacity(0.65))
                    .bg(illustrations::stage_backdrop(palette))
                    .cursor_pointer()
                    .focus_visible(move |s| focus_outline(s, palette))
                    .child(illustrations::optical_reticle(
                        false,
                        self.state.connected,
                        palette,
                    ))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .p(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(stage_content),
                    )
                    .child(hotspot_canvas)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.surface_focus.focus(window, cx);
                            if let Some((bx, by, bw, bh)) = view.surface_stage_bounds.get() {
                                let (rx, ry, rw, rh) =
                                    contained_rect(bw, bh, img_w, img_h, SAFE_PADDING_FRAC);
                                let u = (f32::from(event.position.x) - (bx + rx)) / rw.max(1.0);
                                let v = (f32::from(event.position.y) - (by + ry)) / rh.max(1.0);
                                if let Some(hit) = view.workbench.surface.hit_test(u, v) {
                                    let input = hit.input.clone();
                                    view.select_workbench_trigger(&input, cx);
                                }
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                        match event.keystroke.key.as_str() {
                            "right" | "down" => {
                                view.workbench.surface.move_focus(1, false);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            "left" | "up" => {
                                view.workbench.surface.move_focus(-1, false);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            "enter" | "space" => {
                                if let Some(input) = view.workbench.surface.select_focused() {
                                    view.select_workbench_trigger(&input, cx);
                                }
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("wb-surface-selected-summary")
                            .accessibility_id("wb-surface-selected-summary")
                            .role(Role::Label)
                            .aria_label(format!("当前选中：{selected_label}"))
                            .child(
                                Label::new(format!("当前选中：{selected_label}"))
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.secondary),
                            ),
                    )
                    .when(using_line_art, |row| {
                        row.child(
                            div()
                                .id("wb-surface-line-art-fallback")
                                .accessibility_id("wb-surface-line-art-fallback")
                                .role(Role::Label)
                                .aria_label("无预览图，已回退为设备线稿")
                                .child(
                                    Label::new("无预览图，已回退为设备线稿")
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .text_color(palette.muted),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_trigger_list_card(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let triggers: Vec<InputTriggerSpec> = self.workbench.surface.all_triggers().to_vec();
        let selected = self.workbench.surface.selected_trigger().cloned();
        let has_mouse_domain = self.workbench.domains.contains(&WorkbenchDomain::Mouse);
        let has_kb_domain = self.workbench.domains.contains(&WorkbenchDomain::Keyboard);

        let rows = triggers.into_iter().map(|trigger| {
            let is_selected = selected.as_ref() == Some(&trigger.input);
            let input_id = trigger.input.clone();
            let input_for_click = input_id.clone();
            let binding_summary = self
                .workbench
                .mouse
                .remap(&trigger.input)
                .or_else(|| self.workbench.keyboard.remap(&trigger.input))
                .and_then(|r| r.confirmed.as_ref())
                .map(|b| match b {
                    TriggerBindingValue::Disabled => "已禁用".into(),
                    TriggerBindingValue::Passthrough => "默认".into(),
                    TriggerBindingValue::Input { input } => text::input_label(input),
                    TriggerBindingValue::MacroSlot { slot } => {
                        format!("宏槽位 {}", usize::from(*slot) + 1)
                    }
                    TriggerBindingValue::LayerMomentary { layer } => {
                        format!("瞬时层 {}", usize::from(*layer) + 1)
                    }
                    TriggerBindingValue::LayerToggle { layer } => {
                        format!("切换层 {}", usize::from(*layer) + 1)
                    }
                });
            let view_badge = trigger.view.as_deref().map(text::surface_view_label);
            let id = format!("wb-trigger-item:{}", trigger.input.as_str());
            div()
                .id(id.clone())
                .accessibility_id(id)
                .role(Role::Button)
                .aria_label(format!(
                    "{}（{}，{}）",
                    trigger.label,
                    trigger.input.as_str(),
                    text::trigger_source_label(trigger.source)
                ))
                .tab_index(0)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(RADIUS_CONTROL)
                .border_1()
                .border_color(if is_selected {
                    palette.accent
                } else {
                    palette.border
                })
                .bg(if is_selected {
                    palette.accent_subtle
                } else {
                    palette.well
                })
                .cursor_pointer()
                .when(!is_selected, |d| {
                    d.hover(move |s| s.bg(palette.hover).border_color(palette.border_strong))
                })
                .focus_visible(move |s| focus_outline(s, palette))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            Label::new(trigger.label.clone())
                                .text_size(BODY)
                                .line_height(LH_BODY)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.ink),
                        )
                        .child(
                            Label::new(trigger.input.as_str().to_owned())
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_TELEMETRY_READOUT)
                                .text_color(palette.muted),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .when_some(view_badge, |row, view| {
                            row.child(status_pill(
                                format!("wb-trigger-view:{}", trigger.input.as_str()),
                                view,
                                palette.muted,
                                palette,
                            ))
                        })
                        .child(status_pill(
                            format!("wb-trigger-src:{}", trigger.input.as_str()),
                            text::trigger_source_label(trigger.source),
                            palette.secondary,
                            palette,
                        ))
                        .when_some(binding_summary, |row, summary| {
                            row.child(status_pill(
                                format!("wb-trigger-bind:{}", trigger.input.as_str()),
                                summary,
                                palette.accent_ink,
                                palette,
                            ))
                        }),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.select_workbench_trigger(&input_for_click, cx);
                }))
                .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" | "space" => {
                            view.select_workbench_trigger(&input_id, cx);
                            cx.stop_propagation();
                        }
                        "down" => {
                            view.workbench.surface.move_focus(1, true);
                            cx.notify();
                            cx.stop_propagation();
                        }
                        "up" => {
                            view.workbench.surface.move_focus(-1, true);
                            cx.notify();
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
        });

        div()
            .id("wb-trigger-list-card")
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
                    .child(section_heading(
                        "wb-trigger-list-heading",
                        "物理触发器列表",
                        cx,
                    ))
                    .when(has_mouse_domain || has_kb_domain, |row| {
                        let target = if has_mouse_domain {
                            WorkbenchDomain::Mouse
                        } else {
                            WorkbenchDomain::Keyboard
                        };
                        let label = if has_mouse_domain {
                            "前往改键与 DPI"
                        } else {
                            "前往磁轴与改键"
                        };
                        row.child(
                            Button::new("wb-trigger-open-domain")
                                .accessibility_id("wb-trigger-open-domain")
                                .small()
                                .outline()
                                .label(label)
                                .disabled(false)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.workbench.set_domain(target);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                Label::new("键盘等价入口：与左侧热区完全同步，无需鼠标即可选择并配置任意触发器。")
                    .font(ui_font(cx))
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(palette.muted)
                    .whitespace_normal(),
            )
            .child(div().flex().flex_col().gap_2().children(rows))
            .into_any_element()
    }
}
