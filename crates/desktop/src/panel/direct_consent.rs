use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{Disableable, Icon, Sizable, WindowExt},
    prelude::*,
    *,
};
use rigpanel_platform::{
    CapabilityId, DirectCustomSetting, DirectSetting, GrantClass,
    plugin_management::{DirectGrantPreview, PluginPermissions},
};
use rigpanel_presentation as text;

use crate::theme::controls::{
    Button, NoticeTone, disclosure_toggle, mixed_telemetry_text, section_heading,
};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, Palette, RADIUS_CONTROL, RADIUS_SHARP, mono_font, ui_font,
};

fn dialog_metrics(viewport: Size<Pixels>) -> (Pixels, Pixels) {
    let dialog_width = (viewport.width - px(32.)).max(px(280.)).min(px(624.));
    let max_body_height = (viewport.height - px(180.)).max(px(120.)).min(px(660.));
    (dialog_width, max_body_height)
}

pub(super) fn open(
    preview: DirectGrantPreview,
    on_finish: impl Fn(Option<PluginPermissions>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let initial = preview.selected;
    let selected = Rc::new(Cell::new(initial));
    let tech_expanded = Rc::new(Cell::new(false));
    let cancel_focus = cx.focus_handle();
    let did_focus = Rc::new(Cell::new(false));
    let on_finish = Rc::new(on_finish);
    window.open_dialog(cx, move |dialog, window, cx| {
        let p = Palette::new(cx);
        let warn = NoticeTone::Warning.paint(p);
        let state = selected.get();
        let (dialog_width, max_body_height) = dialog_metrics(window.viewport_size());
        if !did_focus.replace(true) {
            window.focus(&cancel_focus, cx);
        }
        let cancel = Rc::clone(&on_finish);
        let escape = Rc::clone(&on_finish);
        let confirm = Rc::clone(&on_finish);
        let plugin = &preview.plugin;
        let hid = plugin.hid;
        let hash = &plugin.content_sha256;
        let revoking_all = state == PluginPermissions::default() && state != initial;
        let action = if revoking_all {
            "撤销全部权限"
        } else {
            "保存所选权限"
        };
        let dependency_note = match (
            preview.available.background_battery,
            preview.available.settings.adjust || preview.available.settings.onboard,
        ) {
            (true, true) => "调节、板载保存与后台电量读取都需要读取权限。",
            (true, false) => "后台读取设备电量需要读取权限，并须在应用设置中开启任务栏电量显示。",
            (false, _) => "调节与板载保存都需要读取权限。",
        };
        let option = |id,
                      title,
                      checked,
                      disabled,
                      description: Option<&'static str>,
                      update: fn(&mut PluginPermissions, bool)| {
            let selected = Rc::clone(&selected);
            super::checkbox::checkbox_described(
                id,
                title,
                checked,
                disabled,
                description,
                p,
                move |checked, window, _| {
                    let mut state = selected.get();
                    update(&mut state, *checked);
                    selected.set(state);
                    window.refresh();
                },
            )
        };
        let toggle_tech = Rc::clone(&tech_expanded);
        let expanded = tech_expanded.get();
        let plugin_prefix = "插件 ID  ";
        let plugin_id_text = format!("{plugin_prefix}{}", wrap_ascii(&plugin.plugin_id));
        let dialog_title = if initial == PluginPermissions::default() {
            "允许操控设备"
        } else {
            "管理设备控制权限"
        };
        dialog
            .width(dialog_width)
            .centered()
            .overlay_closable(false)
            .close_button(false)
            .font(ui_font(cx))
            .text_color(p.ink)
            .title(section_heading("direct-consent-title", dialog_title, cx))
            .on_cancel(move |_, window, cx| {
                escape(None, window, cx);
                true
            })
            .on_ok(|_, _, _| false)
            .child(
                div()
                    .id("direct-consent-body")
                    .max_h(max_body_height)
                    .overflow_y_scroll()
                    .pr_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(BODY)
                    .child(
                        div()
                            .id("direct-consent-warning")
                            .role(Role::Alert)
                            .flex()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded(RADIUS_SHARP)
                            .border_1()
                            .border_color(warn.border)
                            .bg(warn.fill)
                            .text_color(warn.detail)
                            .child(
                                Icon::new(AssetIcon::TriangleAlert)
                                    .mt(px(2.))
                                    .size_4()
                                    .flex_shrink_0()
                                    .text_color(warn.icon),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(value(
                                        "direct-consent-risk",
                                        "即使只允许读取，查询指令仍可能改变设备当前状态；允许读取后进入设备设置页会自动读取。",
                                    ))
                                    .when(preview.available.background_battery, |notes| {
                                        notes.child(value(
                                            "direct-consent-background-battery-risk",
                                            "开启后台电量读取与任务栏显示后，应用会定时查询该设备电量。",
                                        ))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(value(
                                "direct-consent-model",
                                format!("型号  {}", plugin.name),
                            ))
                            .child(
                                value_with_prefix_split(
                                    "direct-consent-plugin",
                                    plugin_id_text,
                                    plugin_prefix.len(),
                                    p.ink,
                                    cx,
                                )
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION),
                            )
                            .child(
                                div().pt_1().flex().child(
                                    disclosure_toggle(
                                        "direct-consent-tech-details",
                                        "技术端点与完整指纹",
                                        expanded,
                                        move |_, window, _| {
                                            toggle_tech.set(!toggle_tech.get());
                                            window.refresh();
                                        },
                                    )
                                    .small(),
                                ),
                            )
                            .when(expanded, |section| {
                                section.child(
                                    div()
                                        .mt_1()
                                        .p_3()
                                        .rounded(RADIUS_CONTROL)
                                        .border_1()
                                        .border_color(p.border)
                                        .bg(p.well)
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .text_size(CAPTION)
                                        .child(
                                            value_telemetry(
                                                "direct-consent-target",
                                                direct_target_text(plugin),
                                                p.ink,
                                                cx,
                                            )
                                            .line_height(LH_CAPTION),
                                        )
                                        .child(
                                            value_telemetry(
                                                "direct-consent-usage",
                                                format!(
                                                    "Usage Page / Usage  0x{:04X} / 0x{:04X}",
                                                    hid.usage_page, hid.usage,
                                                ),
                                                p.ink,
                                                cx,
                                            )
                                            .line_height(LH_CAPTION),
                                        )
                                        .child(
                                            value_telemetry(
                                                "direct-consent-tech-capabilities",
                                                format!(
                                                    "技术标识  {}",
                                                    tech_capability_ids(
                                                        preview.available,
                                                        &preview.settings,
                                                        &preview.custom_settings
                                                    )
                                                    .join("、")
                                                ),
                                                p.secondary,
                                                cx,
                                            )
                                            .line_height(LH_CAPTION),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap_x_4()
                                                .gap_y_1()
                                                .child(
                                                    value_telemetry(
                                                        "direct-consent-input",
                                                        format!(
                                                            "输入 Report ID  0x{:02X} · {} 字节",
                                                            hid.input_report_id, hid.input_bytes,
                                                        ),
                                                        p.ink,
                                                        cx,
                                                    )
                                                    .line_height(LH_CAPTION),
                                                )
                                                .child(
                                                    value_telemetry(
                                                        "direct-consent-output",
                                                        format!(
                                                            "输出 Report ID  0x{:02X} · {} 字节",
                                                            hid.output_report_id, hid.output_bytes,
                                                        ),
                                                        p.ink,
                                                        cx,
                                                    )
                                                    .line_height(LH_CAPTION),
                                                ),
                                        )
                                        .child(
                                            value("direct-consent-sha-heading", "SHA-256")
                                                .line_height(LH_CAPTION)
                                                .text_color(p.muted),
                                        )
                                        .child(
                                            value("direct-consent-sha256", wrap_ascii(hash))
                                                .font(mono_font(cx))
                                                .text_size(CAPTION)
                                                .line_height(LH_CAPTION),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                value("direct-consent-settings-heading", "适用的控制范围")
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(settings(&preview)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                value("direct-consent-operations", "选择允许的操作")
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .when(preview.available.inspect, |options| {
                                options.child(option(
                                    "direct-consent-inspect",
                                    "检查设备状态",
                                    state.inspect,
                                    false,
                                    None,
                                    |selected, checked| selected.inspect = checked,
                                ))
                            })
                            .when(preview.available.settings.read, |options| {
                                options.child(option(
                                    "direct-consent-read",
                                    "读取设备设置",
                                    state.settings.read,
                                    false,
                                    None,
                                    |selected, checked| {
                                        selected.settings.read = checked;
                                        if !checked {
                                            selected.settings.adjust = false;
                                            selected.settings.onboard = false;
                                            selected.background_battery = false;
                                        }
                                    },
                                ))
                            })
                            .when(preview.available.background_battery, |options| {
                                options.child(option(
                                    "direct-consent-background-battery",
                                    "允许在后台读取设备电量",
                                    state.background_battery,
                                    !state.settings.read,
                                    (!state.settings.read).then_some(dependency_note),
                                    |selected, checked| selected.background_battery = checked,
                                ))
                            })
                            .when(preview.available.settings.adjust, |options| {
                                options.child(option(
                                    "direct-consent-adjust",
                                    "调节设备设置",
                                    state.settings.adjust,
                                    !state.settings.read,
                                    (!state.settings.read).then_some(dependency_note),
                                    |selected, checked| selected.settings.adjust = checked,
                                ))
                            })
                            .when(preview.available.settings.onboard, |options| {
                                options.child(option(
                                    "direct-consent-onboard",
                                    "将设置保存到设备",
                                    state.settings.onboard,
                                    !state.settings.read,
                                    (!state.settings.read).then_some(dependency_note),
                                    |selected, checked| selected.settings.onboard = checked,
                                ))
                            })
                            .when(
                                preview.available.settings.adjust
                                    || preview.available.settings.onboard
                                    || preview.available.background_battery,
                                |options| {
                                    options.child(
                                        value("direct-consent-dependency", dependency_note)
                                            .text_size(CAPTION)
                                            .text_color(p.muted),
                                    )
                                },
                            ),
                    ),
            )
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("direct-consent-cancel")
                            .accessibility_id("direct-consent-cancel")
                            .track_focus(&cancel_focus)
                            .label("取消")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                cancel(None, window, cx);
                            }),
                    )
                    .child(
                        Button::new("direct-consent-confirm")
                            .accessibility_id("direct-consent-confirm")
                            .label(action)
                            .when(revoking_all, Button::danger)
                            .when(!revoking_all, Button::primary)
                            .disabled(state == initial)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                confirm(Some(state), window, cx);
                            }),
                    ),
            )
    });
}

pub(super) fn scope_items(
    available: PluginPermissions,
    settings: &[DirectSetting],
    custom_settings: &[DirectCustomSetting],
    battery_suffix: &'static str,
) -> Vec<String> {
    let access = |write| match write {
        Some(GrantClass::Adjust) => "读取、调节",
        Some(GrantClass::Onboard) => "读取、板载保存",
        _ => "只读",
    };
    available
        .inspect
        .then(|| {
            format!(
                "{} · 状态检查",
                text::capability(CapabilityId::DeviceFirmwareVersion),
            )
        })
        .into_iter()
        .chain(settings.iter().map(|setting| {
            format!(
                "{} · {}",
                text::capability(setting.capability),
                access(setting.write),
            )
        }))
        .chain(
            custom_settings
                .iter()
                .map(|setting| format!("{} · {}", setting.label, access(setting.write))),
        )
        .chain(available.background_battery.then(|| {
            format!(
                "{} · {battery_suffix}",
                text::capability(CapabilityId::PowerBattery),
            )
        }))
        .collect()
}

fn tech_capability_ids(
    available: PluginPermissions,
    settings: &[DirectSetting],
    custom_settings: &[DirectCustomSetting],
) -> Vec<String> {
    let mut ids = Vec::new();
    if available.inspect {
        ids.push(CapabilityId::DeviceFirmwareVersion.as_str().to_owned());
    }
    for setting in settings {
        ids.push(setting.capability.as_str().to_owned());
    }
    for setting in custom_settings {
        ids.push(format!("setting.{}", setting.key.id));
    }
    if available.background_battery {
        ids.push(CapabilityId::PowerBattery.as_str().to_owned());
    }
    ids
}

fn direct_target_text(plugin: &rigpanel_platform::plugin_management::PluginInfo) -> String {
    let hid = plugin.hid;
    if plugin.all_matches.len() > 1 {
        let targets = plugin
            .all_matches
            .iter()
            .map(|item| {
                format!(
                    "{:04X}:{:04X} · {}",
                    item.vid,
                    item.pid,
                    text::connection_label(item.connection)
                )
            })
            .collect::<Vec<_>>()
            .join(" / ");
        format!("VID:PID  {targets} · 接口 MI_{:02X}", hid.interface)
    } else {
        format!(
            "VID:PID  {:04X}:{:04X} · 接口 MI_{:02X} · {}",
            plugin.vendor_id,
            plugin.product_id,
            hid.interface,
            text::connection_label(plugin.connection)
        )
    }
}

fn direct_scope_text(preview: &DirectGrantPreview) -> String {
    let items = scope_items(
        preview.available,
        &preview.settings,
        &preview.custom_settings,
        "后台只读（需单独勾选）",
    );
    if items.is_empty() {
        "此插件没有可授权的实机控制操作。".to_owned()
    } else {
        items.join("\n")
    }
}

fn settings(preview: &DirectGrantPreview) -> impl IntoElement {
    value("direct-consent-settings", direct_scope_text(preview))
}

fn wrap_ascii(value: &str) -> String {
    value
        .as_bytes()
        .chunks(32)
        .map(|line| std::str::from_utf8(line).expect("validated ASCII identifier"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn value(id: &'static str, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .aria_value(text.clone())
        .whitespace_normal()
        .line_height(LH_BODY)
        .child(div().min_w_0().w_full().whitespace_normal().child(text))
}

fn value_telemetry(
    id: &'static str,
    text: impl Into<SharedString>,
    color: Hsla,
    cx: &App,
) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .aria_value(text.clone())
        .whitespace_normal()
        .line_height(LH_BODY)
        .child(
            div()
                .min_w_0()
                .w_full()
                .whitespace_normal()
                .child(mixed_telemetry_text(text, color, cx)),
        )
}

fn value_with_prefix_split(
    id: &'static str,
    text: impl Into<SharedString>,
    prefix_bytes: usize,
    color: Hsla,
    cx: &App,
) -> Stateful<Div> {
    let text = text.into();
    let len = text.len();
    let runs = vec![
        TextRun {
            len: prefix_bytes.min(len),
            font: ui_font(cx),
            color,
            ..Default::default()
        },
        TextRun {
            len: len.saturating_sub(prefix_bytes),
            font: mono_font(cx),
            color,
            ..Default::default()
        },
    ];
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .aria_value(text.clone())
        .whitespace_normal()
        .line_height(LH_BODY)
        .child(
            div()
                .min_w_0()
                .w_full()
                .whitespace_normal()
                .child(StyledText::new(text).with_runs(runs)),
        )
}

#[cfg(test)]
mod tests {
    use super::{dialog_metrics, direct_scope_text, wrap_ascii};
    use gpui_kit::{px, size};
    use rigpanel_platform::{
        CapabilityId, Connection, ControlPermissions, CustomSettingKey, DirectCustomSetting,
        DirectSetting, GrantClass, HidCollectionSpec,
        plugin_management::{DirectGrantPreview, PluginInfo, PluginPermissions},
    };

    fn info() -> PluginInfo {
        PluginInfo {
            name: "Synthetic".into(),
            plugin_id: "fixture.direct".into(),
            distribution_version: "0.1.0".into(),
            vendor_id: 0xf102,
            product_id: 0xaa77,
            connection: Connection::UsbTypeC,
            all_matches: vec![rigpanel_platform::ExternalMatch::new(
                0xf102,
                0xaa77,
                Connection::UsbTypeC,
            )],
            hid: HidCollectionSpec {
                interface: 0,
                usage_page: 0xff01,
                usage: 1,
                input_bytes: 64,
                output_bytes: 64,
                input_report_id: 1,
                output_report_id: 1,
            },
            capabilities: vec![CapabilityId::DeviceFirmwareVersion],
            custom_setting_labels: Vec::new(),
            content_sha256: "a".repeat(64),
        }
    }

    #[test]
    fn direct_scope_text_formats_inspect_settings_custom_and_battery() {
        let inspect_only = DirectGrantPreview::fixture(
            info(),
            PluginPermissions {
                inspect: true,
                settings: ControlPermissions::default(),
                background_battery: false,
            },
            PluginPermissions::default(),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(direct_scope_text(&inspect_only), "固件版本 · 状态检查");

        let peq_onboard = DirectGrantPreview::fixture(
            info(),
            PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    read: true,
                    adjust: false,
                    onboard: true,
                },
                background_battery: false,
            },
            PluginPermissions::default(),
            vec![DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            }],
            Vec::new(),
        );
        assert_eq!(direct_scope_text(&peq_onboard), "均衡器 · 读取、板载保存");

        let mixed = DirectGrantPreview::fixture(
            info(),
            PluginPermissions {
                inspect: true,
                settings: ControlPermissions {
                    read: true,
                    adjust: true,
                    onboard: true,
                },
                background_battery: true,
            },
            PluginPermissions::default(),
            vec![DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            }],
            vec![DirectCustomSetting {
                key: CustomSettingKey {
                    plugin_id: "fixture.direct".into(),
                    id: "led_mode".into(),
                },
                label: "灯光模式".into(),
                write: Some(GrantClass::Adjust),
            }],
        );
        assert_eq!(
            direct_scope_text(&mixed),
            "固件版本 · 状态检查\n均衡器 · 读取、板载保存\n灯光模式 · 读取、调节\n设备电量 · 后台只读（需单独勾选）"
        );
        assert_eq!(
            super::tech_capability_ids(mixed.available, &mixed.settings, &mixed.custom_settings),
            vec![
                "device.firmware_version",
                "audio.eq.peq",
                "setting.led_mode",
                "power.battery",
            ]
        );
    }

    #[test]
    fn wrap_ascii_displays_complete_64_char_sha256_in_two_readable_lines() {
        let digest = "9c98c70f1d1ce9221f42e0c24950531eff1716a3d174637fcf93a270efe069a7";
        let wrapped = wrap_ascii(digest);
        let lines: Vec<_> = wrapped.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), 32);
        assert_eq!(lines[1].len(), 32);
        assert_eq!(lines.concat(), digest);
    }

    #[test]
    fn dialog_metrics_clamps_width_and_body_height_across_viewports() {
        assert_eq!(
            dialog_metrics(size(px(520.), px(400.))),
            (px(488.), px(220.))
        );
        let (width_1250, body_800) = dialog_metrics(size(px(1250.), px(800.)));
        assert_eq!(width_1250, px(624.));
        assert_eq!(body_800, px(620.));
        assert!(body_800 >= px(600.));
        assert_eq!(
            dialog_metrics(size(px(1920.), px(1080.))),
            (px(624.), px(660.))
        );
    }

    #[test]
    fn direct_target_text_lists_all_dual_mode_matches() {
        let mut plugin = info();
        plugin.vendor_id = 0x373B;
        plugin.product_id = 0x11E3;
        plugin.connection = Connection::Usb;
        plugin.hid.interface = 1;
        plugin.all_matches = vec![
            rigpanel_platform::ExternalMatch::new(0x373B, 0x11D8, Connection::Wireless24g),
            rigpanel_platform::ExternalMatch::new(0x373B, 0x11E3, Connection::Usb),
        ];
        assert_eq!(
            super::direct_target_text(&plugin),
            "VID:PID  373B:11D8 · 2.4G 无线 / 373B:11E3 · USB · 接口 MI_01"
        );
    }
}
