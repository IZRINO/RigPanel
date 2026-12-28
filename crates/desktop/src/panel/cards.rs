use gpui_kit::component::{
    Disableable, Icon, IconName,
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{assets::IconName as AssetIcon, prelude::*, *};
use rigpanel_platform::{ModelRow, plugin_management::PluginPermissions};
use rigpanel_presentation as text;
use std::sync::Arc;

use super::{Panel, illustrations, readbacks::can_inspect_now};
use crate::theme::{
    BODY, CAPTION, CARD_TITLE, LH_CAPTION, LH_CARD_TITLE, Palette, RADIUS_CHAMFER, RADIUS_PILL,
    RADIUS_SHARP,
    controls::{Button, chamfer_backdrop, chamfer_dashed_backdrop, chamfer_focus_ring},
    display_font, mono_font, ui_font,
};

mod telemetry;
pub(super) use telemetry::CardTelemetry;
use telemetry::{BatteryReadout, BatteryTone, CardSummary};
#[cfg(test)]
pub(super) use telemetry::{BatteryTelemetry, CardDetail, Metric, MouseTelemetry, summary};
#[cfg(not(test))]
use telemetry::{CardDetail, Metric, summary};

pub(super) fn connection_label(row: &ModelRow) -> &'static str {
    text::connection_label(row.connection)
}

#[derive(Clone, Copy)]
enum BodyAction {
    Settings,
    Inspect,
}

impl BodyAction {
    fn run(
        self,
        id: &str,
        expected_sha256: Option<String>,
        panel: &mut Panel,
        window: &mut Window,
        cx: &mut Context<Panel>,
    ) {
        if panel.busy.is_some() {
            return;
        }
        match self {
            Self::Settings => panel.open_settings(id, expected_sha256, window, cx),
            Self::Inspect => panel.inspect_device(id, expected_sha256.as_deref(), cx),
        }
    }

    fn label(self, name: &str) -> String {
        match self {
            Self::Settings => format!("打开 {name} 的设置"),
            Self::Inspect => format!("检测 {name} 的状态"),
        }
    }
}

pub(super) fn card(
    row: &ModelRow,
    image: Option<Arc<RenderImage>>,
    telemetry: Option<&CardTelemetry>,
    battery: Option<&super::battery::Readout>,
    busy: bool,
    window: &mut Window,
    cx: &mut Context<Panel>,
) -> impl IntoElement + use<> {
    let p = Palette::new(cx);
    let action = if row.settings_available() {
        Some(BodyAction::Settings)
    } else if can_inspect_now(row) {
        Some(BodyAction::Inspect)
    } else {
        None
    };
    let card_focus = window
        .use_keyed_state(
            format!("device-card-focus:{}", row.plugin_id),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    let hover_state = window.use_keyed_state(
        format!("device-card-hover:{}", row.plugin_id),
        cx,
        |_, _| false,
    );
    if (busy || action.is_none()) && *hover_state.read(cx) {
        hover_state.update(cx, |hovered, _| *hovered = false);
    }
    let hovered = *hover_state.read(cx) && action.is_some() && !busy;
    let focused = action.is_some()
        && !busy
        && card_focus.is_focused(window)
        && window.last_input_was_keyboard();
    let (card_fill, card_border): (Background, Hsla) = if !row.connected {
        let fill = if hovered {
            p.hover.into()
        } else {
            p.canvas.into()
        };
        let border = if focused {
            p.accent
        } else if hovered {
            p.border_strong
        } else {
            p.border_strong.opacity(0.75)
        };
        (fill, border)
    } else if hovered {
        (p.hover.into(), p.border_strong)
    } else if focused {
        (p.panel_background(), p.accent)
    } else {
        (p.panel_background(), p.border)
    };
    let card_backdrop = if row.connected {
        chamfer_backdrop(card_fill, card_border, RADIUS_CHAMFER, p)
    } else {
        chamfer_dashed_backdrop(card_fill, card_border, RADIUS_CHAMFER)
    };
    let card_body = div()
        .id("card-body")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p_4()
        .text_color(p.ink)
        .font(ui_font(cx))
        .child(card_backdrop)
        .when(focused, |body| {
            body.child(chamfer_focus_ring(RADIUS_CHAMFER, p))
        })
        .when_some(action.filter(|_| !busy), |body, action| {
            let body_id = row.plugin_id.clone();
            let body_hash = row.content_sha256.clone();
            let hover_state_on_hover = hover_state.clone();
            let hover_state_on_click = hover_state.clone();
            body.role(Role::Button)
                .aria_label(action.label(&row.name))
                .aria_keyshortcuts("Enter Space")
                .accessibility_id(format!("device-card-{}", row.plugin_id))
                .track_focus(&card_focus.tab_stop(true))
                .cursor_pointer()
                .on_hover(move |&is_hovered, window, cx| {
                    if *hover_state_on_hover.read(cx) != is_hovered {
                        hover_state_on_hover.update(cx, |hovered, _| *hovered = is_hovered);
                        window.refresh();
                    }
                })
                // `div().on_click` natively handles pointer clicks, Enter/Space keyboard
                // activation, and UIA Invoke without double-firing.
                .on_click(cx.listener(move |panel, _, window, cx| {
                    if *hover_state_on_click.read(cx) {
                        hover_state_on_click.update(cx, |hovered, _| *hovered = false);
                    }
                    action.run(&body_id, body_hash.clone(), panel, window, cx);
                }))
        })
        .child(header(row, p, cx))
        .child(illustrations::stage(row, image, hovered || focused, p))
        .child(footer(row, summary(row, telemetry, battery), busy, p, cx));

    let has_card_menu = row.direct_permissions != PluginPermissions::default();
    div()
        .id(format!("device-{}", row.plugin_id))
        .relative()
        .w_full()
        .h(px(276.))
        .flex_shrink_0()
        .child(super::reveal_on_focus(card_body))
        .when(has_card_menu, |tile| {
            // The overlay is a sibling of the click target, not its descendant.
            // Align the 28px menu button cleanly on the 4px grid inside the 16px-padded card header.
            tile.child(
                div()
                    .absolute()
                    .top_3()
                    .right_4()
                    .block_mouse_except_scroll()
                    .child(actions(row, busy, cx)),
            )
        })
}

fn header(row: &ModelRow, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let has_card_menu = row.direct_permissions != PluginPermissions::default();
    div()
        .min_h(px(44.))
        .flex_shrink_0()
        .flex()
        .items_start()
        .gap_2()
        .when(has_card_menu, |header| header.pr(px(36.)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .items_start()
                .child(
                    Label::new(row.name.clone())
                        .w_full()
                        .truncate()
                        .font(display_font(cx))
                        .text_size(CARD_TITLE)
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(LH_CARD_TITLE),
                )
                .child(transport_pill(row, p, cx)),
        )
        .child(
            div()
                .h(px(20.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .size(px(6.))
                        .rounded(RADIUS_PILL)
                        .bg(if row.connected { p.online } else { p.offline }),
                )
                .child(caption(
                    if row.connected { "已连接" } else { "离线" },
                    if row.connected { p.online_ink } else { p.muted },
                )),
        )
}

fn transport_pill(row: &ModelRow, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let label = connection_label(row);
    let aria = if row.connected_count > 1 {
        format!("{label} ×{}", row.connected_count)
    } else {
        label.to_owned()
    };
    div()
        .id("card-transport")
        .role(Role::Label)
        .aria_value(aria)
        .flex()
        .items_center()
        .gap_1()
        .px(px(6.))
        .py(px(2.))
        .rounded(RADIUS_SHARP)
        .bg(p.well)
        .child(caption(label, p.muted))
        .when(row.connected_count > 1, |pill| {
            pill.child(caption(format!("×{}", row.connected_count), p.muted).font(mono_font(cx)))
        })
}

fn actions(row: &ModelRow, busy: bool, cx: &Context<Panel>) -> impl IntoElement + use<> {
    let id = row.plugin_id.clone();
    let panel = cx.entity().downgrade();
    let show_inspect = row.direct_available.inspect || row.direct_permissions.inspect;
    let can_inspect = can_inspect_now(row);
    let can_manage_permissions = row.connected
        && row.content_sha256.is_some()
        && row.direct_available != PluginPermissions::default();
    let hash = row.content_sha256.clone();
    Button::new("card-menu")
        .accessibility_id(format!("device-actions-{id}"))
        .accessibility_label(format!("{} 的更多操作", row.name))
        .tooltip("更多操作")
        .ghost()
        .size(px(28.))
        .px_0()
        .icon(IconName::Ellipsis)
        .disabled(busy)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let inspect = panel.clone();
            let inspect_id = id.clone();
            let expected_sha256 = hash.clone();
            let perms_panel = panel.clone();
            let perms_id = id.clone();
            let perms_hash = hash.clone();
            menu.when(show_inspect, |menu| {
                menu.item(
                    PopupMenuItem::new("检测状态")
                        .icon(IconName::Eye)
                        .disabled(!can_inspect)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = inspect.update(cx, |panel, cx| {
                                panel.inspect_device(&inspect_id, expected_sha256.as_deref(), cx);
                            });
                        }),
                )
            })
            .when(can_manage_permissions, |menu| {
                menu.item(
                    PopupMenuItem::new("管理权限")
                        .icon(AssetIcon::Shield)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some(hash) = perms_hash.as_deref() {
                                let _ = perms_panel.update(cx, |panel, cx| {
                                    panel.ask_direct(&perms_id, hash, window, cx);
                                });
                            }
                        }),
                )
            })
        })
}

fn offline_equalizer_available(row: &ModelRow) -> bool {
    row.package_presets_declared
        || row
            .declared_capabilities
            .contains(&rigpanel_platform::CapabilityId::AudioPeq)
}

fn passive_external_footer_hint(row: &ModelRow) -> &'static str {
    if row.package_presets_declared {
        "可预览插件附带的均衡器预设"
    } else if offline_equalizer_available(row) {
        "可离线管理均衡器曲线"
    } else {
        "仅支持离线验证"
    }
}

fn uninstalled_footer_state(row: &ModelRow, busy: bool) -> (&'static str, &'static str, bool) {
    let row_has_controls = row.settings_available();
    let offline_settings = offline_equalizer_available(row);
    if !row_has_controls && row.direct_available.inspect {
        let hint = if row.connected {
            "已连接，授权后可检测状态"
        } else {
            "连接后可授权检测状态"
        };
        return (hint, "允许操控设备", busy || !row.connected);
    }
    let hint = if offline_settings && !row.connected {
        if row.package_presets_declared {
            "可离线预览预设"
        } else {
            "可离线管理曲线"
        }
    } else if row.connected {
        "已连接，可打开设置"
    } else {
        "连接设备后即可打开设置"
    };
    let disabled = busy || (!row.connected && !offline_settings);
    (hint, "打开设置", disabled)
}

fn footer(
    row: &ModelRow,
    data: Option<CardSummary>,
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> impl IntoElement + use<> {
    let bottom = div()
        .id("card-footer")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .justify_center()
        .border_t_1()
        .border_color(p.border)
        .pt(px(6.));
    if !row.direct_available.inspect && !row.direct_available.settings.read {
        return bottom.child(caption(passive_external_footer_hint(row), p.muted));
    }
    if data.is_none() && !row.direct_permissions.inspect {
        let id = row.plugin_id.clone();
        let expected_sha256 = row.content_sha256.clone();
        let row_has_controls = row.settings_available();
        let (hint, action, disabled) = uninstalled_footer_state(row, busy);
        return bottom.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(caption(hint, p.muted).min_w_0().truncate())
                .child(
                    Button::new("enable")
                        .accessibility_id(format!("enable-device-{id}"))
                        .outline()
                        .label(action)
                        .disabled(disabled)
                        .h(px(32.))
                        .text_size(BODY)
                        .flex_shrink_0()
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            cx.stop_propagation();
                            if row_has_controls {
                                panel.open_settings(&id, expected_sha256.clone(), window, cx);
                            } else if let Some(hash) = expected_sha256.as_deref() {
                                panel.ask_direct(&id, hash, window, cx);
                            }
                        })),
                ),
        );
    }
    match data {
        Some(data) => bottom.child(readouts(data, p, cx)),
        None => {
            let hint = match (
                row.connected,
                row.settings_available(),
                row.direct_available.inspect,
            ) {
                (true, true, _) => "打开设置",
                (false, true, _) => "打开本地设置",
                (true, false, true) => "检测设备状态",
                (false, false, true) => "连接后可检测状态",
                (_, false, false) => "仅支持离线验证",
            };
            bottom.child(caption(hint, p.muted))
        }
    }
}

fn split_primary_metrics(metrics: Vec<Metric>) -> (Vec<Metric>, Vec<Metric>) {
    const MAX_PRIMARY_METRICS: usize = 3;
    let mut visible = metrics.into_iter();
    let primary: Vec<Metric> = visible.by_ref().take(MAX_PRIMARY_METRICS).collect();
    let overflow: Vec<Metric> = visible.collect();
    (primary, overflow)
}

fn readouts(data: CardSummary, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let has_metrics = !data.metrics.is_empty();
    let total_metrics = data.metrics.len();
    let (primary, overflow) = split_primary_metrics(data.metrics);
    let mut metrics = div()
        .id("card-metrics")
        .flex()
        .flex_nowrap()
        .min_w_0()
        .overflow_hidden()
        .items_center()
        .gap_x_2();
    for (index, item) in primary.into_iter().enumerate() {
        if index != 0 {
            metrics = metrics.child(div().w(px(1.)).h(px(12.)).flex_shrink_0().bg(p.border));
        }
        metrics = metrics.child(metric(item, p, cx));
    }
    if !overflow.is_empty() {
        let overflow_count = overflow.len();
        let summary_text = overflow
            .iter()
            .map(|m| format!("{} {}", m.label, m.value))
            .collect::<Vec<_>>()
            .join(" · ");
        metrics = metrics.child(
            div()
                .id("card-metrics-overflow")
                .accessibility_id(format!("card-metrics-overflow-{total_metrics}"))
                .role(Role::Label)
                .aria_label(format!("其余指标：{summary_text}"))
                .flex_shrink_0()
                .px(px(4.))
                .rounded(RADIUS_SHARP)
                .bg(p.well)
                .font(mono_font(cx))
                .text_size(CAPTION)
                .line_height(LH_CAPTION)
                .text_color(p.muted)
                .child(format!("+{overflow_count}")),
        );
    }
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .when(has_metrics, |content| content.child(metrics))
        .when(data.detail.is_some() || data.battery.is_some(), |content| {
            content.child(
                div()
                    .id("card-secondary-metrics")
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(match data.detail {
                        Some(CardDetail::Metric(value)) => div()
                            .min_w_0()
                            .flex_1()
                            .child(metric(value, p, cx))
                            .into_any_element(),
                        Some(CardDetail::Status(value)) => caption(value, p.muted)
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .into_any_element(),
                        None => div().into_any_element(),
                    })
                    .when_some(data.battery, |secondary, battery| {
                        secondary.child(battery_readout(battery, p, cx))
                    }),
            )
        })
}

fn parse_percent_metric(metric: &Metric) -> Option<u8> {
    if !metric.numeric {
        return None;
    }
    let percent = metric.value.strip_suffix('%')?.parse::<u8>().ok()?;
    (percent <= 100).then_some(percent)
}

fn micro_gauge_filled_segments(percent: u8) -> usize {
    match percent {
        0 => 0,
        p => ((u16::from(p.min(100)) + 5) / 10).clamp(1, 10) as usize,
    }
}

fn micro_gauge(percent: u8, active_color: Hsla, p: Palette) -> impl IntoElement + use<> {
    let filled = micro_gauge_filled_segments(percent);
    let empty_color = p
        .border_strong
        .opacity(if p.mode.is_dark() { 0.45 } else { 0.55 });
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for idx in 0..10 {
                let x = bounds.origin.x + px((idx * 6) as f32);
                let color = if idx < filled {
                    active_color
                } else {
                    empty_color
                };
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.origin.y), size(px(4.), px(3.))),
                    color,
                ));
            }
        },
    )
    .w(px(58.))
    .h(px(3.))
    .flex_shrink_0()
}

fn inline_micro_gauge(percent: u8, active_color: Hsla, p: Palette) -> impl IntoElement + use<> {
    let filled = micro_gauge_filled_segments(percent);
    let empty_color = p
        .border_strong
        .opacity(if p.mode.is_dark() { 0.45 } else { 0.55 });
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for idx in 0..10 {
                let x = bounds.origin.x + px((idx * 3) as f32);
                let color = if idx < filled {
                    active_color
                } else {
                    empty_color
                };
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.origin.y), size(px(2.), px(4.))),
                    color,
                ));
            }
        },
    )
    .w(px(29.))
    .h(px(4.))
    .flex_shrink_0()
}

fn metric(metric: Metric, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let percent = parse_percent_metric(&metric);
    let line = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap_1()
        .child(caption(metric.label, p.muted).flex_shrink_0())
        .child(
            caption(metric.value, p.ink)
                .min_w_0()
                .truncate()
                .when(metric.numeric, |value| value.font(mono_font(cx))),
        );
    match percent {
        Some(pct) => div()
            .id(metric.label)
            .flex()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(line)
            .child(inline_micro_gauge(pct, p.accent, p)),
        None => div()
            .id(metric.label)
            .flex()
            .min_w_0()
            .items_center()
            .child(line),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BatteryVisual {
    state: &'static str,
    visible_label: Option<&'static str>,
    icon: AssetIcon,
}

fn battery_visual(battery: BatteryReadout) -> BatteryVisual {
    match battery.tone {
        BatteryTone::Critical => BatteryVisual {
            state: "电量过低",
            visible_label: Some(if battery.charging {
                "电量过低 · 充电中"
            } else {
                "电量过低"
            }),
            icon: AssetIcon::BatteryWarning,
        },
        BatteryTone::Low => BatteryVisual {
            state: "低电量",
            visible_label: Some(if battery.charging {
                "低电量 · 充电中"
            } else {
                "低电量"
            }),
            icon: AssetIcon::BatteryLow,
        },
        BatteryTone::Charging => BatteryVisual {
            state: "充电中",
            visible_label: Some("充电中"),
            icon: AssetIcon::BatteryCharging,
        },
        BatteryTone::Normal => BatteryVisual {
            state: "电量正常",
            visible_label: None,
            icon: AssetIcon::Battery,
        },
    }
}

fn battery_readout(battery: BatteryReadout, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let visual = battery_visual(battery);
    let icon_color = p.battery_color(battery.tone);
    let text_color = p.state_ink(icon_color);
    let aria = if battery.charging && !matches!(battery.tone, BatteryTone::Charging) {
        format!("电池 · {} · 充电中", visual.state)
    } else {
        format!("电池 · {}", visual.state)
    };
    div()
        .id("card-battery")
        .role(Role::Group)
        .aria_label(aria)
        .flex()
        .flex_col()
        .items_end()
        .flex_shrink_0()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Icon::new(visual.icon).size_4().text_color(icon_color))
                .child(caption(format!("{}%", battery.percent), text_color).font(mono_font(cx)))
                .when_some(visual.visible_label, |line, label| {
                    line.child(caption(
                        label,
                        if matches!(battery.tone, BatteryTone::Critical | BatteryTone::Low) {
                            text_color
                        } else {
                            p.muted
                        },
                    ))
                }),
        )
        .child(micro_gauge(battery.percent, icon_color, p))
}

#[track_caller]
fn caption(value: impl Into<SharedString>, color: Hsla) -> Label {
    Label::new(value)
        .text_size(CAPTION)
        .text_color(color)
        .line_height(LH_CAPTION)
}

#[cfg(test)]
mod tests {
    use super::{
        offline_equalizer_available, passive_external_footer_hint, uninstalled_footer_state,
    };
    use crate::panel::smoke::model;
    use rigpanel_platform::{CapabilityId, DeviceCategory, PowerSource};

    #[test]
    fn peq_only_external_card_without_bundled_presets_allows_offline_settings() {
        let make_external = |id: &str| {
            let mut row = model(
                id,
                "Synthetic",
                DeviceCategory::DacAmp,
                PowerSource::WiredOnly,
                0,
                false,
            );
            row.content_sha256 = Some("b".repeat(64));
            row.declared_capabilities.clear();
            row.direct_settings.clear();
            row.package_presets_declared = false;
            row
        };

        // PEQ-only package without bundled eq_presets: offline settings button stays enabled.
        let mut peq_only = make_external("fixture.peq-only-no-bundled");
        peq_only.declared_capabilities = vec![CapabilityId::AudioPeq];
        assert!(offline_equalizer_available(&peq_only));
        assert!(peq_only.settings_available());
        assert_eq!(
            passive_external_footer_hint(&peq_only),
            "可离线管理均衡器曲线"
        );
        assert_eq!(
            uninstalled_footer_state(&peq_only, false),
            ("可离线管理曲线", "打开设置", false)
        );
        assert_eq!(
            uninstalled_footer_state(&peq_only, true),
            ("可离线管理曲线", "打开设置", true)
        );

        // Package with bundled eq_presets keeps its existing offline preview wording and enabled state.
        let mut with_bundled = make_external("fixture.peq-with-bundled");
        with_bundled.package_presets_declared = true;
        with_bundled.declared_capabilities = vec![CapabilityId::AudioPeq];
        assert_eq!(
            passive_external_footer_hint(&with_bundled),
            "可预览插件附带的均衡器预设"
        );
        assert_eq!(
            uninstalled_footer_state(&with_bundled, false),
            ("可离线预览预设", "打开设置", false)
        );

        // Non-PEQ external package stays disabled while disconnected.
        let mut volume_only = make_external("fixture.volume-only");
        volume_only.declared_capabilities = vec![CapabilityId::AudioDeviceVolume];
        volume_only.direct_available.settings.read = true;
        assert!(!offline_equalizer_available(&volume_only));
        assert_eq!(passive_external_footer_hint(&volume_only), "仅支持离线验证");
        assert_eq!(
            uninstalled_footer_state(&volume_only, false),
            ("连接设备后即可打开设置", "打开设置", true)
        );
    }

    #[test]
    fn primary_metrics_cap_at_three_and_report_overflow() {
        use super::{Metric, split_primary_metrics};
        let make = |n: usize| {
            (0..n)
                .map(|i| Metric {
                    label: "项",
                    value: i.to_string(),
                    numeric: true,
                })
                .collect::<Vec<_>>()
        };

        let (p3, o3) = split_primary_metrics(make(3));
        assert_eq!(p3.len(), 3);
        assert!(o3.is_empty());

        let (p5, o5) = split_primary_metrics(make(5));
        assert_eq!(p5.len(), 3);
        assert_eq!(o5.len(), 2);
        assert_eq!(o5[0].value, "3");
        assert_eq!(o5[1].value, "4");
    }

    #[test]
    fn percent_metric_parser_and_micro_gauge_segments_match_bounds() {
        use super::{Metric, micro_gauge_filled_segments, parse_percent_metric};

        assert_eq!(
            parse_percent_metric(&Metric {
                label: "音量",
                value: "68%".into(),
                numeric: true,
            }),
            Some(68)
        );
        assert_eq!(
            parse_percent_metric(&Metric {
                label: "音量",
                value: "0%".into(),
                numeric: true,
            }),
            Some(0)
        );
        assert_eq!(
            parse_percent_metric(&Metric {
                label: "音量",
                value: "100%".into(),
                numeric: true,
            }),
            Some(100)
        );
        assert_eq!(
            parse_percent_metric(&Metric {
                label: "音量",
                value: "101%".into(),
                numeric: true,
            }),
            None
        );
        assert_eq!(
            parse_percent_metric(&Metric {
                label: "DPI",
                value: "1600".into(),
                numeric: true,
            }),
            None
        );
        assert_eq!(
            parse_percent_metric(&Metric {
                label: "模式",
                value: "50%".into(),
                numeric: false,
            }),
            None
        );

        assert_eq!(micro_gauge_filled_segments(0), 0);
        assert_eq!(micro_gauge_filled_segments(1), 1);
        assert_eq!(micro_gauge_filled_segments(4), 1);
        assert_eq!(micro_gauge_filled_segments(5), 1);
        assert_eq!(micro_gauge_filled_segments(50), 5);
        assert_eq!(micro_gauge_filled_segments(95), 10);
        assert_eq!(micro_gauge_filled_segments(100), 10);
        assert_eq!(micro_gauge_filled_segments(120), 10);
    }
}
