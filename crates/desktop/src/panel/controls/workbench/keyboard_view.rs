//! Magnetic/analog keyboard domain GPUI view:
//! actuation & deadzone travel ruler, SOCD / polling rate descriptors,
//! per-trigger Rapid Trigger ruler editor, and `keyboard.remap`.

use gpui_kit::{
    component::{Disableable, Sizable, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{CapabilityId, PatchSelector, Setting, Value};
use rigpanel_presentation as text;

use super::super::SettingsPanel;
use super::WorkbenchDomain;
use super::keyboard::{DEFAULT_RT_MAX_UM, DEFAULT_RT_MIN_UM, fraction_to_um, um_to_fraction};
use crate::theme::controls::{Button, Switch, chamfer_backdrop, section_heading, status_pill};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
    RADIUS_SHARP, focus_outline, mono_font,
};

impl SettingsPanel {
    pub(in crate::panel::controls) fn render_keyboard_domain(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::new(cx);
        let has_rt = self.has_capability(CapabilityId::KeyboardRapidTrigger);
        let has_remap = self.has_capability(CapabilityId::KeyboardRemap);
        let has_travel = self.has_capability(CapabilityId::KeyboardActuation)
            || self.has_capability(CapabilityId::KeyboardDeadZone);

        div()
            .id("wb-keyboard-domain")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .when(has_travel, |col| {
                col.child(self.render_keyboard_travel_card(palette, cx))
            })
            .when(has_rt, |col| {
                col.child(self.render_rapid_trigger_card(palette, cx))
            })
            .child(self.render_domain_descriptors(
                WorkbenchDomain::Keyboard,
                "磁轴全局参数",
                palette,
                cx,
            ))
            .when(has_remap, |col| {
                col.child(self.render_remap_card(CapabilityId::KeyboardRemap, palette, cx))
            })
            .into_any_element()
    }

    fn render_keyboard_travel_card(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let kb = &self.workbench.keyboard;
        let show_act = self.has_capability(CapabilityId::KeyboardActuation);
        let show_dz = self.has_capability(CapabilityId::KeyboardDeadZone);

        div()
            .id("wb-kb-travel-card")
            .accessibility_id("wb-kb-travel-card")
            .role(Role::Group)
            .aria_label("行程标尺")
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
            .child(section_heading("wb-kb-travel-heading", "行程标尺", cx))
            .when(show_act, |col| {
                let (min, max, step) = kb.actuation_bounds;
                let value = kb.actuation_draft.unwrap_or(1_200);
                let confirmed = kb.actuation_confirmed;
                let dirty = kb.actuation_dirty();
                let can_edit = self.can_apply(CapabilityId::KeyboardActuation)
                    && confirmed.is_some()
                    && !self.finishing_settings();
                col.child(self.render_travel_ruler_row(
                    "wb-actuation",
                    "触发行程",
                    value,
                    confirmed,
                    min,
                    max,
                    step,
                    can_edit,
                    dirty,
                    palette,
                    |view, um| view.workbench.keyboard.set_actuation(um),
                    |view| view.workbench.keyboard.rollback_actuation(),
                    |view, window, cx| {
                        if let Some(target) = view.workbench.keyboard.actuation_draft {
                            view.apply(
                                Setting::Canonical {
                                    capability: CapabilityId::KeyboardActuation,
                                    value: Value::Integer(target),
                                },
                                window,
                                cx,
                            );
                        }
                    },
                    cx,
                ))
            })
            .when(show_dz, |col| {
                let (min, max, step) = kb.dead_zone_bounds;
                let value = kb.dead_zone_draft.unwrap_or(100);
                let confirmed = kb.dead_zone_confirmed;
                let dirty = kb.dead_zone_dirty();
                let can_edit = self.can_apply(CapabilityId::KeyboardDeadZone)
                    && confirmed.is_some()
                    && !self.finishing_settings();
                col.child(self.render_travel_ruler_row(
                    "wb-deadzone",
                    "上下死区",
                    value,
                    confirmed,
                    min,
                    max,
                    step,
                    can_edit,
                    dirty,
                    palette,
                    |view, um| view.workbench.keyboard.set_dead_zone(um),
                    |view| view.workbench.keyboard.rollback_dead_zone(),
                    |view, window, cx| {
                        if let Some(target) = view.workbench.keyboard.dead_zone_draft {
                            view.apply(
                                Setting::Canonical {
                                    capability: CapabilityId::KeyboardDeadZone,
                                    value: Value::Integer(target),
                                },
                                window,
                                cx,
                            );
                        }
                    },
                    cx,
                ))
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_travel_ruler_row(
        &self,
        id_prefix: &'static str,
        label: &'static str,
        value: i64,
        confirmed: Option<i64>,
        min: i64,
        max: i64,
        step: i64,
        can_edit: bool,
        dirty: bool,
        palette: Palette,
        on_change: fn(&mut Self, i64),
        on_rollback: fn(&mut Self),
        on_apply: fn(&mut Self, &Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let draft_frac = um_to_fraction(value, min, max);
        let confirmed_frac = confirmed.map(|c| um_to_fraction(c, min, max));
        let bounds_cell = std::rc::Rc::new(std::cell::Cell::new((0.0_f32, 1.0_f32)));
        let click_bounds = std::rc::Rc::clone(&bounds_cell);
        let accent = palette.accent;
        let online = palette.online;
        let well = palette.well;
        let control_border = palette.control_border;

        div()
            .id(id_prefix)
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
                        Label::new(label)
                            .id(format!("{id_prefix}:label"))
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.ink),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(confirmed.filter(|c| *c != value), |row, c| {
                                row.child(
                                    Label::new(format!("设备值 {}", text::format_micrometer_mm(c)))
                                        .id(format!("{id_prefix}:confirmed"))
                                        .font(mono_font(cx))
                                        .text_size(CAPTION)
                                        .line_height(LH_TELEMETRY_READOUT)
                                        .text_color(palette.muted),
                                )
                            })
                            .child(
                                Label::new(text::format_micrometer_mm(value))
                                    .id(format!("{id_prefix}:value"))
                                    .font(mono_font(cx))
                                    .text_size(BODY)
                                    .line_height(LH_TELEMETRY_READOUT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if dirty {
                                        palette.accent_ink
                                    } else {
                                        palette.ink
                                    }),
                            )
                            .child(
                                Button::new(format!("{id_prefix}:dec"))
                                    .accessibility_id(format!("{id_prefix}:dec"))
                                    .xsmall()
                                    .outline()
                                    .label("-")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        on_change(view, (value - step.max(10)).max(min));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(format!("{id_prefix}:inc"))
                                    .accessibility_id(format!("{id_prefix}:inc"))
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        on_change(view, (value + step.max(10)).min(max));
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id(format!("{id_prefix}:ruler"))
                    .role(Role::Slider)
                    .aria_label(format!("{label}标尺"))
                    .aria_value(text::format_micrometer_mm(value))
                    .tab_index(0)
                    .w_full()
                    .h(px(24.))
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
                                let y0 = bounds.origin.y + px(9.);
                                window.paint_quad(
                                    fill(Bounds::new(point(x0, y0), size(w, px(6.))), well)
                                        .corner_radii(Corners::all(RADIUS_SHARP))
                                        .border_color(control_border)
                                        .border_widths(Edges::all(px(1.))),
                                );
                                window.paint_quad(
                                    fill(
                                        Bounds::new(
                                            point(x0, y0),
                                            size((w * draft_frac).max(px(0.)), px(6.)),
                                        ),
                                        accent,
                                    )
                                    .corner_radii(Corners::all(RADIUS_SHARP)),
                                );
                                if let Some(cf) = confirmed_frac {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(x0 + w * cf - px(1.), y0 - px(3.)),
                                            size(px(2.), px(12.)),
                                        ),
                                        online,
                                    ));
                                }
                                let tx = x0 + w * draft_frac - px(6.);
                                window.paint_quad(
                                    fill(
                                        Bounds::new(point(tx, y0 - px(3.)), size(px(12.), px(12.))),
                                        if can_edit { accent } else { control_border },
                                    )
                                    .corner_radii(Corners::all(px(6.))),
                                );
                            },
                        )
                        .w_full()
                        .h_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            if !can_edit {
                                return;
                            }
                            let (ox, w) = click_bounds.get();
                            let frac = ((f32::from(event.position.x) - ox) / w).clamp(0.0, 1.0);
                            on_change(view, fraction_to_um(frac, min, max, step));
                            cx.notify();
                        }),
                    ),
            )
            .when(dirty, |col| {
                col.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new(format!("{id_prefix}:rollback"))
                                .accessibility_id(format!("{id_prefix}:rollback"))
                                .small()
                                .outline()
                                .label("撤销")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    on_rollback(view);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(format!("{id_prefix}:apply"))
                                .accessibility_id(format!("{id_prefix}:apply"))
                                .small()
                                .primary()
                                .label("应用")
                                .disabled(!can_edit)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    on_apply(view, window, cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_rapid_trigger_card(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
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
        let Some(rt) = self.workbench.keyboard.rapid_trigger(&trigger_id) else {
            return div().into_any_element();
        };
        let trigger_label = self
            .workbench
            .surface
            .spec()
            .and_then(|s| s.trigger(&trigger_id))
            .map_or_else(|| trigger_id.as_str().to_owned(), |t| t.label.clone());
        let can_read = self.can_read() && !self.finishing_settings();
        let can_edit = rt.writable && rt.confirmed.is_some() && !self.finishing_settings();
        let dirty = rt.is_dirty();

        let t_read = trigger_id.clone();
        let t_en = trigger_id.clone();
        let t_cont = trigger_id.clone();
        let t_p_dec = trigger_id.clone();
        let t_p_inc = trigger_id.clone();
        let t_r_dec = trigger_id.clone();
        let t_r_inc = trigger_id.clone();
        let t_rb = trigger_id.clone();
        let t_ap = trigger_id.clone();

        div()
            .id("wb-rt-card")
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
                            .child(section_heading(
                                "wb-rt-heading",
                                "快速触发（Rapid Trigger）",
                                cx,
                            ))
                            .child(status_pill(
                                "wb-rt-trigger",
                                format!("{trigger_label} · {}", trigger_id.as_str()),
                                palette.accent_ink,
                                palette,
                            )),
                    )
                    .child(
                        Button::new("wb-rt-load")
                            .accessibility_id("wb-rt-load")
                            .small()
                            .outline()
                            .label("读取按键参数")
                            .disabled(!can_read)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.read_indexed_keys(
                                    vec![(
                                        CapabilityId::KeyboardRapidTrigger,
                                        PatchSelector::Trigger {
                                            input: t_read.clone(),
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
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("启用快速触发")
                                    .text_size(BODY)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Switch::new("wb-rt-enabled")
                                    .accessibility_label("启用快速触发")
                                    .checked(rt.draft.enabled)
                                    .disabled(!can_edit)
                                    .on_change(cx.listener(move |view, &enabled, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_en)
                                        {
                                            entry.draft.enabled = enabled;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("连续快速触发")
                                    .text_size(BODY)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Switch::new("wb-rt-continuous")
                                    .accessibility_label("连续快速触发")
                                    .checked(rt.draft.continuous)
                                    .disabled(!can_edit)
                                    .on_change(cx.listener(move |view, &continuous, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_cont)
                                        {
                                            entry.draft.continuous = continuous;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("按下灵敏度")
                                    .text_size(CAPTION)
                                    .text_color(palette.secondary),
                            )
                            .child(
                                Label::new(text::format_micrometer_mm(rt.draft.press_um))
                                    .font(mono_font(cx))
                                    .text_size(BODY)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Button::new("wb-rt-press-dec")
                                    .xsmall()
                                    .outline()
                                    .label("-")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_p_dec)
                                        {
                                            entry.draft.press_um =
                                                (entry.draft.press_um - 50).max(DEFAULT_RT_MIN_UM);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("wb-rt-press-inc")
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_p_inc)
                                        {
                                            entry.draft.press_um =
                                                (entry.draft.press_um + 50).min(DEFAULT_RT_MAX_UM);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("抬起灵敏度")
                                    .text_size(CAPTION)
                                    .text_color(palette.secondary),
                            )
                            .child(
                                Label::new(text::format_micrometer_mm(rt.draft.release_um))
                                    .font(mono_font(cx))
                                    .text_size(BODY)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Button::new("wb-rt-release-dec")
                                    .xsmall()
                                    .outline()
                                    .label("-")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_r_dec)
                                        {
                                            entry.draft.release_um = (entry.draft.release_um - 50)
                                                .max(DEFAULT_RT_MIN_UM);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("wb-rt-release-inc")
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .disabled(!can_edit)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_r_inc)
                                        {
                                            entry.draft.release_um = (entry.draft.release_um + 50)
                                                .min(DEFAULT_RT_MAX_UM);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(if rt.confirmed.is_some() {
                            if dirty {
                                "存在未提交的快速触发修改"
                            } else {
                                "已与设备读回同步"
                            }
                        } else {
                            "尚未读取当前按键的快速触发参数"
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
                                Button::new("wb-rt-rollback")
                                    .accessibility_id("wb-rt-rollback")
                                    .small()
                                    .outline()
                                    .label("撤销")
                                    .disabled(!dirty)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(entry) =
                                            view.workbench.keyboard.rapid_trigger_mut(&t_rb)
                                        {
                                            entry.rollback();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("wb-rt-apply")
                                    .accessibility_id("wb-rt-apply")
                                    .small()
                                    .primary()
                                    .label("应用快速触发")
                                    .disabled(!dirty || !can_edit)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        let patch = view
                                            .workbench
                                            .keyboard
                                            .rapid_trigger(&t_ap)
                                            .and_then(|r| r.patch());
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
}
