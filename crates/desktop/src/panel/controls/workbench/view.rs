//! Top-level GPUI dispatcher for the modular peripheral workbench and generic
//! schema-driven descriptor rows (`Mouse`, `Keyboard`, `Lighting`, `Power`).

use gpui_kit::{
    component::{Disableable, Icon, IconName, Sizable, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    CanonicalInputId, CapabilityId, OwnedCapabilityDescriptor, Setting, Unit, Value, ValueSpecView,
};
use rigpanel_presentation as text;

use super::super::SettingsPanel;
use super::{WorkbenchDomain, domain_for_capability};
use crate::panel::selection::{Arrows, Choice, ChoiceGroup};
use crate::theme::controls::{Button, Switch, chamfer_backdrop, section_heading};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, LH_TELEMETRY_READOUT, Palette, RADIUS_CHAMFER,
    RADIUS_SHARP, mono_font,
};

impl SettingsPanel {
    pub(in crate::panel::controls) fn has_capability(&self, capability: CapabilityId) -> bool {
        self.state.row.declared_capabilities.contains(&capability)
            || self
                .state
                .controls
                .as_ref()
                .is_some_and(|c| c.descriptors.iter().any(|d| d.id == capability))
    }

    pub(in crate::panel::controls) fn select_workbench_trigger(
        &mut self,
        input: &CanonicalInputId,
        cx: &mut Context<Self>,
    ) {
        self.workbench.surface.select_trigger(input);
        cx.notify();
    }

    pub(in crate::panel::controls) fn render_workbench_body(
        &self,
        active: WorkbenchDomain,
        full_width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::new(cx);
        let status_bar = self.workbench.selector_status.as_ref().map(|status| {
            let color = if status.ok {
                palette.online_ink
            } else {
                palette.danger_ink
            };
            let bg = if status.ok {
                palette.well
            } else {
                palette.danger_bg
            };
            let icon = if status.ok {
                IconName::CircleCheck
            } else {
                IconName::CircleAlert
            };
            div()
                .id("wb-selector-status")
                .accessibility_id("wb-selector-status")
                .role(Role::Alert)
                .aria_label(format!(
                    "{}（{}）：{}",
                    text::capability(status.capability),
                    text::selector_label(&status.selector),
                    status.message
                ))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(RADIUS_SHARP)
                .border_1()
                .border_color(if status.ok {
                    palette.border
                } else {
                    palette.danger
                })
                .bg(bg)
                .child(Icon::new(icon).size_4().text_color(color))
                .child(
                    Label::new(format!(
                        "{}（{}）：{}",
                        text::capability(status.capability),
                        text::selector_label(&status.selector),
                        status.message
                    ))
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(color),
                )
        });

        let section = match active {
            WorkbenchDomain::Overview => self.render_workbench_overview(full_width, cx),
            WorkbenchDomain::Audio => div()
                .flex()
                .flex_col()
                .gap_4()
                .w_full()
                .when(self.has_standard_scalars(), |col| {
                    col.child(self.render_scalars(cx))
                })
                .when(self.shows_quick_eq(), |col| {
                    col.child(self.render_quick_eq(full_width, cx))
                })
                .when(!self.shows_quick_eq() && self.has_equalizer(), |col| {
                    col.child(self.render_equalizer(full_width, cx))
                })
                .into_any_element(),
            WorkbenchDomain::Mouse => self.render_mouse_domain(full_width, cx),
            WorkbenchDomain::Keyboard => self.render_keyboard_domain(cx),
            WorkbenchDomain::Lighting => {
                self.render_domain_descriptors(WorkbenchDomain::Lighting, "灯光控制", palette, cx)
            }
            WorkbenchDomain::Power => {
                self.render_domain_descriptors(WorkbenchDomain::Power, "电源与配置档", palette, cx)
            }
            WorkbenchDomain::Macro => self.render_macro_domain(cx),
            WorkbenchDomain::Custom => self.render_custom_settings(cx).into_any_element(),
        };

        div()
            .id("wb-body")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .children(status_bar)
            .child(section)
            .into_any_element()
    }

    pub(in crate::panel::controls) fn render_domain_descriptors(
        &self,
        domain: WorkbenchDomain,
        title: &'static str,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let descriptors: Vec<&OwnedCapabilityDescriptor> = self
            .state
            .controls
            .iter()
            .flat_map(|c| &c.descriptors)
            .filter(|desc| {
                domain_for_capability(desc.id) == Some(domain)
                    && !matches!(
                        desc.id,
                        CapabilityId::KeyboardActuation
                            | CapabilityId::KeyboardDeadZone
                            | CapabilityId::MouseDpiStage
                            | CapabilityId::MouseRemap
                            | CapabilityId::KeyboardRapidTrigger
                            | CapabilityId::KeyboardRemap
                            | CapabilityId::MacroOnboard
                    )
            })
            .collect();

        if descriptors.is_empty() {
            return div()
                .id(format!("wb-empty:{}", domain.id()))
                .relative()
                .flex()
                .flex_col()
                .child(chamfer_backdrop(
                    palette.panel_background(),
                    palette.border,
                    RADIUS_CHAMFER,
                    palette,
                ))
                .child(div().px_4().pt_4().pb_3().child(section_heading(
                    format!("wb-heading:{}", domain.id()),
                    title,
                    cx,
                )))
                .child(
                    div()
                        .border_t_1()
                        .border_color(palette.border)
                        .px_4()
                        .py_3()
                        .child(
                            Label::new(if !self.can_read() {
                                "尚未读取设备设置，请先授予读取权限或点击「重新读取」。"
                            } else {
                                "当前设备暂未返回此分组的可读参数。"
                            })
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .text_color(palette.muted)
                            .whitespace_normal(),
                        ),
                )
                .into_any_element();
        }

        div()
            .id(format!("wb-domain-card:{}", domain.id()))
            .relative()
            .flex()
            .flex_col()
            .child(chamfer_backdrop(
                palette.panel_background(),
                palette.border,
                RADIUS_CHAMFER,
                palette,
            ))
            .child(div().px_4().pt_4().pb_3().child(section_heading(
                format!("wb-heading:{}", domain.id()),
                title,
                cx,
            )))
            .children(
                descriptors
                    .into_iter()
                    .enumerate()
                    .map(|(idx, desc)| self.render_generic_descriptor_row(idx, desc, palette, cx)),
            )
            .into_any_element()
    }

    fn render_generic_descriptor_row(
        &self,
        index: usize,
        descriptor: &OwnedCapabilityDescriptor,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = descriptor.id;
        let label = text::capability(id);
        let reading = self.state.reading(id);
        let can_edit = self.can_apply(id);
        let current = reading.and_then(|r| r.as_ref().ok());

        let editor: Option<AnyElement> = current.and_then(|setting| {
            let Setting::Canonical { value, .. } = setting else {
                return None;
            };
            match (descriptor.value.view(), value) {
                (ValueSpecView::Bool, Value::Bool(checked)) => Some(
                    Switch::new(format!("wb-bool:{}", id.as_str()))
                        .accessibility_label(label)
                        .checked(*checked)
                        .disabled(!can_edit)
                        .on_change(cx.listener(move |view, &next, window, cx| {
                            view.apply(
                                Setting::Canonical {
                                    capability: id,
                                    value: Value::Bool(next),
                                },
                                window,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
                (ValueSpecView::Choice(values), Value::Choice(selected)) => {
                    let group = format!("wb-choice:{}", id.as_str());
                    ChoiceGroup::new(
                        group.clone(),
                        label,
                        values.items().enumerate().map(|(i, raw)| {
                            let display = text::choice_display_label(id, raw);
                            Choice::new(format!("{group}:{i}"), display.clone(), raw.to_owned())
                                .named(format!("{label}：{display}"))
                        }),
                        selected.clone(),
                    )
                    .disabled(!can_edit)
                    .radio(
                        Arrows::Focus,
                        cx.listener(move |view, raw: &String, window, cx| {
                            view.apply(
                                Setting::Canonical {
                                    capability: id,
                                    value: Value::Choice(raw.clone()),
                                },
                                window,
                                cx,
                            );
                        }),
                    )
                    .map(IntoElement::into_any_element)
                }
                (
                    ValueSpecView::Integer {
                        unit,
                        min,
                        max,
                        step,
                    },
                    Value::Integer(current_val),
                ) => {
                    let dec_val = (*current_val - step).max(min);
                    let inc_val = (*current_val + step).min(max);
                    let suffix = match unit {
                        Unit::Hertz => " Hz",
                        Unit::Millisecond => " ms",
                        Unit::Second => " s",
                        Unit::Degree => "°",
                        Unit::Dpi => " DPI",
                        Unit::Micrometer => " µm",
                        Unit::Percent => "%",
                        _ => "",
                    };
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(format!("wb-int-dec:{}", id.as_str()))
                                    .accessibility_id(format!("wb-int-dec:{}", id.as_str()))
                                    .xsmall()
                                    .outline()
                                    .label("-")
                                    .disabled(!can_edit || *current_val <= min)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.apply(
                                            Setting::Canonical {
                                                capability: id,
                                                value: Value::Integer(dec_val),
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Label::new(format!("{current_val}{suffix}"))
                                    .id(format!("wb-desc-val:{}", id.as_str()))
                                    .font(mono_font(cx))
                                    .text_size(BODY)
                                    .line_height(LH_TELEMETRY_READOUT)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Button::new(format!("wb-int-inc:{}", id.as_str()))
                                    .accessibility_id(format!("wb-int-inc:{}", id.as_str()))
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .disabled(!can_edit || *current_val >= max)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.apply(
                                            Setting::Canonical {
                                                capability: id,
                                                value: Value::Integer(inc_val),
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .into_any_element(),
                    )
                }
                _ => None,
            }
        });

        let readout_text = match reading {
            Some(Ok(setting)) => text::setting(setting),
            Some(Err(err)) => text::error(*err).to_owned(),
            None => "未确认".to_owned(),
        };

        div()
            .id(("wb-desc-row", index))
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(palette.border)
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(label)
                            .id(format!("wb-desc-label:{}", id.as_str()))
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.ink),
                    )
                    .child(
                        Label::new(readout_text)
                            .id(format!("wb-desc-readout:{}", id.as_str()))
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .line_height(LH_TELEMETRY_READOUT)
                            .text_color(if matches!(reading, Some(Err(_))) {
                                palette.danger_ink
                            } else {
                                palette.muted
                            }),
                    ),
            )
            .children(editor)
            .into_any_element()
    }
}
