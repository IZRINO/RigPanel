use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    component::{Disableable, Icon, IconName, WindowExt},
    prelude::*,
    *,
};
use rigpanel_platform::{
    CapabilityId, DirectCustomSetting, DirectSetting, GrantClass,
    plugin_management::{DirectGrantPreview, PluginPermissions},
};
use rigpanel_presentation as text;

use crate::theme::controls::Button;
use crate::theme::{BODY, CAPTION, Palette, RADIUS_MD, SECTION_TITLE, mono_font, ui_font};

pub(super) fn open(
    preview: DirectGrantPreview,
    on_finish: impl Fn(Option<PluginPermissions>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let initial = preview.selected;
    let selected = Rc::new(Cell::new(initial));
    let on_finish = Rc::new(on_finish);
    window.open_dialog(cx, move |dialog, _, cx| {
        let p = Palette::new(cx);
        let state = selected.get();
        let cancel = Rc::clone(&on_finish);
        let escape = Rc::clone(&on_finish);
        let confirm = Rc::clone(&on_finish);
        let plugin = &preview.plugin;
        let hid = plugin.hid;
        let hash = &plugin.content_sha256;
        let action = if state == PluginPermissions::default() && state != initial {
            "撤销社区直通权限"
        } else {
            "保存所选权限"
        };
        let option = |id, title, checked, disabled, update: fn(&mut PluginPermissions, bool)| {
            let selected = Rc::clone(&selected);
            super::checkbox::checkbox(id, title, checked, disabled, p, move |checked, window, _| {
                    let mut state = selected.get();
                    update(&mut state, *checked);
                    selected.set(state);
                    window.refresh();
                })
        };
        dialog
            .width(px(624.))
            .centered()
            .overlay_closable(false)
            .close_button(false)
            .font(ui_font(cx))
            .text_color(p.ink)
            .title(
                value("direct-consent-title", "确认社区直通权限")
                    .text_size(SECTION_TITLE)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .on_cancel(move |_, window, cx| {
                escape(None, window, cx);
                true
            })
            .on_ok(|_, _, _| false)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_size(BODY)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .p_3()
                            .rounded(RADIUS_MD)
                            .border_1()
                            .border_color(p.border)
                            .bg(p.raised)
                            .child(
                                Icon::new(IconName::CircleAlert)
                                    .size_4()
                                    .flex_shrink_0()
                                    .text_color(p.state_ink(p.warning)),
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
                                        "hid.query 也会发送输出报告。即使只授权读取，插件也可能改变此设备的设置或板载状态。",
                                    ))
                                    .child(value(
                                        "direct-consent-auto-read",
                                        "插件负责解释设备命令和回应。允许读取后，进入设备设置页会自动读取直通设置。",
                                    ))
                                    .when(preview.available.background_battery, |notes| {
                                        notes.child(value(
                                            "direct-consent-background-battery-risk",
                                            "允许后台读取电量并开启任务栏电量显示后，应用会在后台定时向该设备发送电量查询报告。",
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
                                value(
                                    "direct-consent-plugin",
                                    format!("插件 ID  {}", wrap_ascii(&plugin.plugin_id)),
                                )
                                .font(mono_font(cx)),
                            )
                            .child(value(
                                "direct-consent-target",
                                format!(
                                    "VID:PID  {:04X}:{:04X} · 接口 MI_{:02X} · {}",
                                    plugin.vendor_id,
                                    plugin.product_id,
                                    hid.interface,
                                    text::connection_label(plugin.connection)
                                ),
                            ))
                            .child(value(
                                "direct-consent-usage",
                                format!(
                                    "UsagePage / Usage  0x{:04X} / 0x{:04X}",
                                    hid.usage_page, hid.usage,
                                ),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_x_4()
                                    .gap_y_1()
                                    .child(value(
                                        "direct-consent-input",
                                        format!(
                                            "输入 Report ID  0x{:02X} · {} 字节",
                                            hid.input_report_id, hid.input_bytes,
                                        ),
                                    ))
                                    .child(value(
                                        "direct-consent-output",
                                        format!(
                                            "输出 Report ID  0x{:02X} · {} 字节",
                                            hid.output_report_id, hid.output_bytes,
                                        ),
                                    )),
                            )
                            .child(value("direct-consent-sha-heading", "SHA-256").text_color(p.muted))
                            .child(
                                value("direct-consent-sha256", wrap_ascii(hash))
                                    .font(mono_font(cx))
                                    .text_size(CAPTION),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                value("direct-consent-settings-heading", "适用的直通范围")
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
                                    |selected, checked| selected.inspect = checked,
                                ))
                            })
                            .when(preview.available.settings.read, |options| {
                                options.child(option(
                                    "direct-consent-read",
                                    "读取设备设置",
                                    state.settings.read,
                                    false,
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
                                    |selected, checked| selected.background_battery = checked,
                                ))
                            })
                            .when(preview.available.settings.adjust, |options| {
                                options.child(option(
                                    "direct-consent-adjust",
                                    "调节设备设置",
                                    state.settings.adjust,
                                    !state.settings.read,
                                    |selected, checked| selected.settings.adjust = checked,
                                ))
                            })
                            .when(preview.available.settings.onboard, |options| {
                                options.child(option(
                                    "direct-consent-onboard",
                                    "将设置保存到设备",
                                    state.settings.onboard,
                                    !state.settings.read,
                                    |selected, checked| selected.settings.onboard = checked,
                                ))
                            })
                            .when(
                                preview.available.settings.adjust
                                    || preview.available.settings.onboard
                                    || preview.available.background_battery,
                                |options| {
                                    let note = match (
                                        preview.available.background_battery,
                                        preview.available.settings.adjust
                                            || preview.available.settings.onboard,
                                    ) {
                                        (true, true) => {
                                            "调节、板载保存与后台电量读取都需要读取权限。"
                                        }
                                        (true, false) => {
                                            "后台读取设备电量需要读取权限，并须在应用设置中开启任务栏电量显示。"
                                        }
                                        (false, _) => "调节与板载保存都需要读取权限。",
                                    };
                                    options.child(
                                        value("direct-consent-dependency", note)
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
                            .primary()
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
                "{} ({}) · 状态检查",
                text::capability(CapabilityId::DeviceFirmwareVersion),
                CapabilityId::DeviceFirmwareVersion.as_str(),
            )
        })
        .into_iter()
        .chain(settings.iter().map(|setting| {
            format!(
                "{} ({}) · {}",
                text::capability(setting.capability),
                setting.capability.as_str(),
                access(setting.write),
            )
        }))
        .chain(custom_settings.iter().map(|setting| {
            format!(
                "{} (setting.{}) · {}",
                setting.label,
                setting.key.id,
                access(setting.write),
            )
        }))
        .chain(available.background_battery.then(|| {
            format!(
                "{} ({}) · {battery_suffix}",
                text::capability(CapabilityId::PowerBattery),
                CapabilityId::PowerBattery.as_str(),
            )
        }))
        .collect()
}

fn direct_scope_text(preview: &DirectGrantPreview) -> String {
    let items = scope_items(
        preview.available,
        &preview.settings,
        &preview.custom_settings,
        "后台只读（需单独勾选）",
    );
    if items.is_empty() {
        "此插件没有可授权的实机直通操作。".to_owned()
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
        .line_height(px(19.))
        .child(div().min_w_0().w_full().whitespace_normal().child(text))
}

#[cfg(test)]
mod tests {
    use super::{direct_scope_text, wrap_ascii};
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
        assert_eq!(
            direct_scope_text(&inspect_only),
            "固件版本 (device.firmware_version) · 状态检查"
        );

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
        assert_eq!(
            direct_scope_text(&peq_onboard),
            "均衡器 (audio.eq.peq) · 读取、板载保存"
        );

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
            "固件版本 (device.firmware_version) · 状态检查\n均衡器 (audio.eq.peq) · 读取、板载保存\n灯光模式 (setting.led_mode) · 读取、调节\n设备电量 (power.battery) · 后台只读（需单独勾选）"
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
}
