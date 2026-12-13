use gpui_kit::component::{
    Disableable, Icon, IconName,
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{prelude::*, *};
use rigpanel_platform::ModelRow;
use rigpanel_presentation as text;
use std::sync::Arc;

use super::{Command, Panel, illustrations, readbacks::can_inspect_now};
use crate::theme::{
    BODY, CAPTION, CARD_TITLE, Palette, RADIUS_CARD, RADIUS_PILL, RADIUS_XS, controls::Button,
    focus_outline, mono_font, ui_font,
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
    let card_body = div()
        .id("card-body")
        .size_full()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(RADIUS_CARD)
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .text_color(p.ink)
        .font(ui_font(cx))
        .when_some(action.filter(|_| !busy), |body, action| {
            let body_id = row.plugin_id.clone();
            let key_id = row.plugin_id.clone();
            let body_hash = row.content_sha256.clone();
            let key_hash = row.content_sha256.clone();
            body.role(Role::Button)
                .aria_label(action.label(&row.name))
                .aria_keyshortcuts("Enter Space")
                .accessibility_id(format!("device-card-{}", row.plugin_id))
                .tab_index(0)
                .cursor_pointer()
                .hover(move |style| style.bg(p.hover).border_color(p.border_strong))
                .focus_visible(move |style| focus_outline(style, p))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    action.run(&body_id, body_hash.clone(), panel, window, cx);
                }))
                .on_key_down(cx.listener(move |panel, event: &KeyDownEvent, window, cx| {
                    if !event.is_held
                        && !event.keystroke.modifiers.modified()
                        && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        action.run(&key_id, key_hash.clone(), panel, window, cx);
                    }
                }))
        })
        .child(header(row, p, cx))
        .child(illustrations::stage(row, image, p.muted))
        .child(footer(row, summary(row, telemetry, battery), busy, p, cx));

    div()
        .id(format!("device-{}", row.plugin_id))
        .relative()
        .w_full()
        .h(px(256.))
        .flex_shrink_0()
        .child(super::reveal_on_focus(card_body))
        .when(row.installed || row.direct_permissions.inspect, |tile| {
            // The overlay is a sibling of the click target, not its descendant.
            tile.child(
                div()
                    .absolute()
                    .top_4()
                    .right_4()
                    .block_mouse_except_scroll()
                    .child(actions(row, busy, cx)),
            )
        })
}

fn header(row: &ModelRow, p: Palette, cx: &App) -> impl IntoElement + use<> {
    div()
        .h(px(43.))
        .flex_shrink_0()
        .flex()
        .items_start()
        .gap_2()
        .when(row.installed || row.direct_permissions.inspect, |header| {
            header.pr(px(34.))
        })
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
                        .text_size(CARD_TITLE)
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(19.)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(RADIUS_XS)
                        .bg(p.raised)
                        .child(caption(connection_label(row), p.muted))
                        .when(row.content_sha256.is_some(), |pill| {
                            pill.child(caption("外部插件", p.muted))
                        })
                        .when(row.connected_count > 1, |pill| {
                            pill.child(
                                caption(format!("×{}", row.connected_count), p.muted)
                                    .font(mono_font(cx)),
                            )
                        }),
                ),
        )
        .child(
            div()
                .h(px(21.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .size(px(6.))
                        .rounded(RADIUS_PILL)
                        .bg(if row.connected { p.online } else { p.offline }),
                )
                .child(caption(
                    if row.connected { "已连接" } else { "离线" },
                    p.muted,
                )),
        )
}

fn actions(row: &ModelRow, busy: bool, cx: &Context<Panel>) -> impl IntoElement + use<> {
    let id = row.plugin_id.clone();
    let panel = cx.entity().downgrade();
    let can_inspect = can_inspect_now(row);
    let can_disable = row.installed;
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
            let disable = panel.clone();
            let disable_id = id.clone();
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
            .item(
                PopupMenuItem::new("停用设备")
                    .icon(IconName::Minus)
                    .disabled(!can_disable)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = disable.update(cx, |panel, cx| {
                            panel.begin(
                                Command::SetInstalled {
                                    id: disable_id.clone(),
                                    installed: false,
                                },
                                cx,
                            );
                        });
                    }),
            )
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
    if row.content_sha256.is_some() && !row_has_controls && row.direct_available.inspect {
        let hint = if row.connected {
            "已连接，可授权直通检查"
        } else {
            "连接后可授权直通检查"
        };
        return (hint, "授权社区直通", busy || !row.connected);
    }
    let hint = if offline_settings && !row.connected {
        if row.package_presets_declared {
            "可离线预览预设"
        } else {
            "可离线管理曲线"
        }
    } else if row.connected {
        "已连接，可启用"
    } else {
        "连接设备后即可启用"
    };
    let action = if row_has_controls {
        "打开设置"
    } else {
        "启用设备"
    };
    let disabled = busy || (!row.connected && !offline_settings);
    (hint, action, disabled)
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
        .pt_2();
    if row.content_sha256.is_some()
        && !row.inspect_available
        && !row.direct_available.inspect
        && !row.direct_available.settings.read
        && !row.controls_available
        && !row.installed
    {
        return bottom.child(caption(passive_external_footer_hint(row), p.muted));
    }
    if !row.installed && data.is_none() && !row.direct_permissions.inspect {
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
                        .primary()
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
                            } else {
                                panel.enable_device(&id, cx);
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
                row.inspect_available || row.direct_available.inspect,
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

fn readouts(data: CardSummary, p: Palette, cx: &App) -> impl IntoElement + use<> {
    let has_metrics = !data.metrics.is_empty();
    let mut metrics = div()
        .id("card-metrics")
        .flex()
        .min_w_0()
        .items_center()
        .gap_1();
    for (index, item) in data.metrics.into_iter().enumerate() {
        if index != 0 {
            metrics = metrics.child(
                div()
                    .px(px(1.))
                    .text_size(CAPTION)
                    .text_color(p.muted)
                    .child("·"),
            );
        }
        metrics = metrics.child(metric(item, p, cx));
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .when(has_metrics, |content| content.child(metrics))
        .when(data.detail.is_some() || data.battery.is_some(), |content| {
            content.child(
                div()
                    .id("card-secondary-metrics")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(match data.detail {
                        Some(CardDetail::Metric(value)) => metric(value, p, cx).into_any_element(),
                        Some(CardDetail::Status(value)) => {
                            caption(value, p.muted).into_any_element()
                        }
                        None => div().into_any_element(),
                    })
                    .when_some(data.battery, |secondary, battery| {
                        secondary.child(battery_readout(battery, p, cx))
                    }),
            )
        })
}

fn metric(metric: Metric, p: Palette, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(metric.label)
        .flex()
        .min_w_0()
        .items_center()
        .gap_1()
        .child(caption(metric.label, p.muted).flex_shrink_0())
        .child(
            caption(metric.value, p.ink)
                .truncate()
                .when(metric.numeric, |value| value.font(mono_font(cx))),
        )
}

fn battery_readout(battery: BatteryReadout, p: Palette, cx: &App) -> impl IntoElement + use<> {
    use gpui_kit::assets::IconName as AssetIcon;
    let (state, tone, icon) = match battery.tone {
        BatteryTone::Critical => ("电量过低", p.danger, AssetIcon::BatteryWarning),
        BatteryTone::Low => ("低电量", p.warning, AssetIcon::BatteryLow),
        BatteryTone::Charging => ("充电中", p.online, AssetIcon::BatteryCharging),
        BatteryTone::Normal => ("电量正常", p.muted, AssetIcon::Battery),
    };
    let color = p.state_ink(tone);
    div()
        .id("card-battery")
        .role(Role::Group)
        .aria_label(
            if battery.charging && !matches!(battery.tone, BatteryTone::Charging) {
                format!("电池 · {state} · 充电中")
            } else {
                format!("电池 · {state}")
            },
        )
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .child(
            Icon::new(if battery.charging {
                AssetIcon::BatteryCharging
            } else {
                icon
            })
            .size(px(15.))
            .text_color(color),
        )
        .child(caption(format!("{}%", battery.percent), color).font(mono_font(cx)))
        .when(battery.charging, |line| {
            line.child(caption("充电中", p.muted))
        })
}

#[track_caller]
fn caption(value: impl Into<SharedString>, color: Hsla) -> Label {
    Label::new(value)
        .text_size(CAPTION)
        .text_color(color)
        .line_height(px(16.))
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
            row.controls_available = false;
            row.inspect_available = false;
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
            ("连接设备后即可启用", "打开设置", true)
        );
    }
}
