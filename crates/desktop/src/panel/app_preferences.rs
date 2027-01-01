use gpui_kit::{
    IntoElement,
    component::{
        Disableable, Sizable,
        input::{Textarea, TextareaState},
        label::Label,
    },
    prelude::*,
    *,
};

use crate::{
    app_settings::{
        AppSettings, AppSettingsStore, Change, CloseAction, LoadedSettings, StartupStatus,
        TaskbarBatteryMode, ThemePreference,
    },
    theme::{
        self, BODY, CAPTION, LH_BODY, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_CONTROL,
        controls::{
            Button, NoticeBar, NoticeTone, Switch, brand_mark, busy_spinner, chamfer_backdrop,
            disclosure_toggle, mixed_telemetry_text, native_link, page_heading, section_heading,
            topbar_success_badge,
        },
        focus_outline,
    },
};

use super::selection::{Arrows, Choice, ChoiceGroup};
use super::{Notice, Panel, battery, shell::PageShell};

const REPOSITORY: &str = "https://github.com/IZRINO/RigPanel";
const SUMMARY: &str = include_str!("../../../../THIRD_PARTY_SUMMARY.tsv");
const NOTICES: &str = include_str!("../../../../THIRD_PARTY_NOTICES.md");
const THEME_CHOICES: [(ThemePreference, &str, &str); 3] = [
    (ThemePreference::System, "app-theme-system", "跟随系统"),
    (ThemePreference::Light, "app-theme-light", "浅色"),
    (ThemePreference::Dark, "app-theme-dark", "深色"),
];
const TASKBAR_MODE_CHOICES: [(TaskbarBatteryMode, &str, &str); 3] = [
    (
        TaskbarBatteryMode::Adaptive,
        "taskbar-mode-adaptive",
        "自适应",
    ),
    (TaskbarBatteryMode::Inline, "taskbar-mode-inline", "并排"),
    (
        TaskbarBatteryMode::Compact,
        "taskbar-mode-compact",
        "紧凑摘要",
    ),
];
const LOW_BATTERY_THRESHOLD_CHOICES: [(u8, &str, &str); 4] = [
    (15, "taskbar-threshold-15", "15%"),
    (20, "taskbar-threshold-20", "20%"),
    (25, "taskbar-threshold-25", "25%"),
    (30, "taskbar-threshold-30", "30%"),
];

actions!(rigpanel, [BackFromAppSettings]);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        BackFromAppSettings,
        Some("RigPanelAppSettings"),
    )]);
}

pub(super) type LicenseText = TextareaState;

pub(crate) struct Preferences {
    store: AppSettingsStore,
    loaded: LoadedSettings,
    saving: bool,
    notice: Option<Notice>,
}

impl Preferences {
    pub(crate) fn new(store: AppSettingsStore, loaded: LoadedSettings) -> Self {
        Self {
            store,
            loaded,
            saving: false,
            notice: None,
        }
    }

    pub(super) fn settings(&self) -> AppSettings {
        self.loaded.settings.clone()
    }
}

impl Panel {
    pub(super) fn app_settings_saving(&self) -> bool {
        self.preferences.as_ref().is_some_and(|prefs| prefs.saving)
    }

    pub(super) fn open_app_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preferences.is_none() {
            return;
        }
        self.app_settings_open = true;
        self.app_settings_focus.focus(window, cx);
        cx.notify();
    }

    fn back_from_app_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app_settings_open = false;
        self.license_details = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn change_app_setting(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_settings_saving() {
            return;
        }
        let Some(preferences) = &mut self.preferences else {
            return;
        };
        if !should_persist_change(&preferences.loaded, &change) {
            return;
        }
        let store = preferences.store.clone();
        let startup = preferences.loaded.startup;
        preferences.saving = true;
        preferences.notice = None;
        self.set_lifecycle_settings_saving(true);
        let work = cx
            .background_executor()
            .spawn(async move { store.apply(change, startup) });
        cx.spawn_in(window, async move |view, cx| {
            let mut result = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                let before = view.app_settings();
                if result.error.is_some() {
                    result.loaded.settings.theme = before.theme;
                }
                let confirmed = result.loaded.settings.clone();
                let preferences = view.preferences.as_mut().expect("preferences installed");
                preferences.saving = false;
                preferences.loaded = result.loaded;
                preferences.notice = Some(match result.error {
                    Some(error) => Notice::error("未能保存应用设置", error.into()),
                    None => Notice::info("应用设置已保存", String::new()),
                });
                theme::set_low_battery_threshold(confirmed.taskbar_low_battery_threshold);
                view.set_lifecycle_settings(confirmed.clone());
                if before.show_battery_in_taskbar != confirmed.show_battery_in_taskbar
                    || before.taskbar_low_battery_threshold
                        != confirmed.taskbar_low_battery_threshold
                    || before.taskbar_battery_hidden_devices
                        != confirmed.taskbar_battery_hidden_devices
                {
                    view.sync_tray_battery(cx);
                }
                if before.theme != confirmed.theme {
                    view.apply_preferred_theme(window, cx);
                }
                if before.developer_mode != confirmed.developer_mode {
                    view.sync_developer_mode(confirmed.developer_mode, cx);
                }
                view.set_lifecycle_settings_saving(false);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_app_preferences(
        &self,
        shell: PageShell,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = Palette::new(cx);
        let preferences = self.preferences.as_ref().expect("preferences installed");
        div()
            .id("app-settings")
            .key_context("RigPanelAppSettings")
            .track_focus(&self.app_settings_focus)
            .tab_group()
            .on_action(cx.listener(|view, _: &BackFromAppSettings, window, cx| {
                view.back_from_app_preferences(window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas_background())
            .text_color(p.ink)
            .font(theme::ui_font(cx))
            .text_size(BODY)
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(p.topbar_background())
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        shell
                            .band()
                            .min_h(px(48.))
                            .py_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(page_heading("app-settings-title", "应用设置", cx))
                            // Fixed save-status slot prevents vertical form jump on every toggle.
                            .child(
                                div()
                                    .min_w(px(124.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .when(preferences.saving, |slot| {
                                        slot.child(busy_spinner(
                                            "app-settings-saving-spin",
                                            px(16.),
                                            p.muted,
                                        ))
                                        .child(
                                            Label::new("正在保存…")
                                                .text_color(p.muted)
                                                .text_size(CAPTION),
                                        )
                                    })
                                    .when(
                                        !preferences.saving
                                            && preferences.notice.as_ref().is_some_and(|notice| {
                                                !notice.error && notice.detail.is_empty()
                                            }),
                                        |slot| {
                                            let title = preferences
                                                .notice
                                                .as_ref()
                                                .map_or("", |notice| notice.title);
                                            slot.child(topbar_success_badge(
                                                "app-settings-saved",
                                                title,
                                                p,
                                            ))
                                        },
                                    ),
                            ),
                    ),
            )
            .when_some(
                preferences
                    .notice
                    .as_ref()
                    .filter(|notice| notice.error || !notice.detail.is_empty()),
                |root, notice| {
                    root.child(
                        shell.band().pt_2().pb_1().flex_shrink_0().child(
                            notice.render(
                                "app-settings-notice",
                                Button::new("dismiss-app-settings-notice")
                                    .accessibility_label("关闭应用设置提示")
                                    .tooltip("关闭提示")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        if let Some(preferences) = &mut view.preferences {
                                            preferences.notice = None;
                                            cx.notify();
                                        }
                                    })),
                                cx,
                            ),
                        ),
                    )
                },
            )
            .child(
                shell.scroll(
                    "app-settings-scroll",
                    div()
                        .w_full()
                        .pt_3()
                        .pb_6()
                        .flex()
                        .flex_col()
                        .gap_6()
                        .child(self.appearance(p, cx))
                        .child(self.system_settings(p, cx))
                        .child(self.about(p, cx)),
                ),
            )
    }

    fn appearance(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let preference = self.app_settings().theme;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("app-appearance-heading", "外观", cx))
            .child(
                section_surface(p).id("app-appearance").child(
                    div()
                        .px_4()
                        .py_3()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(200.))
                                .gap_1()
                                .child(Label::new("主题").font_weight(FontWeight::SEMIBOLD))
                                .child(
                                    div()
                                        .max_w(px(580.))
                                        .text_color(p.secondary)
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .whitespace_normal()
                                        .child("选择深色、浅色或跟随 Windows 外观"),
                                ),
                        )
                        .child(
                            div().flex_shrink_0().children(
                                ChoiceGroup::new(
                                    "app-theme",
                                    "主题",
                                    THEME_CHOICES
                                        .map(|(value, id, label)| Choice::new(id, label, value)),
                                    preference,
                                )
                                .disabled(self.app_settings_saving())
                                .radio(
                                    Arrows::Select,
                                    cx.listener(|view, &value, window, cx| {
                                        view.change_app_setting(Change::Theme(value), window, cx);
                                    }),
                                ),
                            ),
                        ),
                ),
            )
    }

    fn system_settings(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let preferences = self.preferences.as_ref().expect("preferences installed");
        let settings = self.app_settings();
        let system_switches =
            system_switch_presentation(&settings, preferences.loaded.startup, preferences.saving);
        let battery_status = self.battery_status();
        let battery_snapshots = self.battery_snapshots();
        let battery_help = battery_help_text_for_snapshots(
            settings.show_battery_in_taskbar,
            battery_status,
            &battery_snapshots,
        );
        let battery_mono = settings.show_battery_in_taskbar
            && (!battery_snapshots.is_empty()
                || matches!(battery_status, battery::Status::Available(_)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("app-system-heading", "系统", cx))
            .when(preferences.loaded.file_error, |section| {
                section.child(NoticeBar::new(
                    "app-settings-file-warning",
                    NoticeTone::Warning,
                    "未能读取应用设置文件，已使用默认设置。可在此重新保存。",
                ))
            })
            .when(self.tray_unavailable(), |section| {
                section.child(NoticeBar::new(
                    "app-settings-tray-warning",
                    NoticeTone::Warning,
                    "系统托盘暂不可用。RigPanel 会保留主窗口，此时关闭窗口将退出；请检查通知区域设置后重试。",
                ))
            })
            .child(
                section_surface(p)
                    .child(setting_row(
                        SettingRowCopy {
                            label: "开机自启动",
                            help_id: "launch-on-startup-help",
                            explanation: system_switches.startup_help.into(),
                            disabled: system_switches.launch_on_startup_disabled,
                            mono_numbers: false,
                        },
                        Switch::new("launch-on-startup")
                            .accessibility_id("launch-on-startup")
                            .accessibility_label("开机自启动")
                            .aria_description(system_switches.startup_help)
                            .checked(system_switches.launch_on_startup_checked)
                            .disabled(system_switches.launch_on_startup_disabled)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(Change::LaunchOnStartup(on), window, cx);
                            })),
                        p,
                        cx,
                    ))
                    .child(setting_row(
                        SettingRowCopy {
                            label: "自启动时最小化到托盘",
                            help_id: "start-minimized-to-tray-help",
                            explanation: system_switches.minimized_help.into(),
                            disabled: system_switches.start_minimized_disabled,
                            mono_numbers: false,
                        },
                        Switch::new("start-minimized-to-tray")
                            .accessibility_id("start-minimized-to-tray")
                            .accessibility_label("自启动时最小化到托盘")
                            .aria_description(system_switches.minimized_help)
                            .checked(system_switches.start_minimized_checked)
                            .disabled(system_switches.start_minimized_disabled)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(
                                    Change::StartMinimizedToTray(on),
                                    window,
                                    cx,
                                );
                            })),
                        p,
                        cx,
                    ))
                    .child(setting_row(
                        SettingRowCopy {
                            label: "任务栏显示设备电量",
                            help_id: "show-battery-in-taskbar-help",
                            explanation: battery_help.clone(),
                            disabled: system_switches.show_battery_disabled,
                            mono_numbers: battery_mono,
                        },
                        Switch::new("show-battery-in-taskbar")
                            .accessibility_id("show-battery-in-taskbar")
                            .accessibility_label("任务栏显示设备电量")
                            .aria_description(battery_help)
                            .checked(settings.show_battery_in_taskbar)
                            .disabled(system_switches.show_battery_disabled)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(
                                    Change::ShowBatteryInTaskbar(on),
                                    window,
                                    cx,
                                );
                            })),
                        p,
                        cx,
                    ))
                    .when(settings.show_battery_in_taskbar, |section| {
                        let mode_value = settings.taskbar_battery_mode;
                        let threshold_value = settings.taskbar_low_battery_threshold;
                        let hidden_devices = settings.taskbar_battery_hidden_devices.clone();
                        section
                            .child(
                                div()
                                    .id("taskbar-battery-mode-row")
                                    .px_4()
                                    .py_3()
                                    .border_b_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(200.))
                                            .gap_1()
                                            .child(
                                                Label::new("任务栏电量显示模式")
                                                    .id("taskbar-battery-mode-label")
                                                    .font_weight(FontWeight::SEMIBOLD),
                                            )
                                            .child(
                                                div()
                                                    .id("taskbar-battery-mode-help")
                                                    .max_w(px(580.))
                                                    .text_color(p.secondary)
                                                    .text_size(CAPTION)
                                                    .line_height(LH_CAPTION)
                                                    .whitespace_normal()
                                                    .child("自适应在 1–3 台时并排、4 台及以上或空间受限时折叠；也可固定显示形态。"),
                                            ),
                                    )
                                    .child(div().flex_shrink_0().children(
                                        ChoiceGroup::new(
                                            "taskbar-battery-mode",
                                            "任务栏电量显示模式",
                                            TASKBAR_MODE_CHOICES.map(|(value, id, label)| {
                                                Choice::new(id, label, value)
                                            }),
                                            mode_value,
                                        )
                                        .disabled(preferences.saving)
                                        .radio(
                                            Arrows::Select,
                                            cx.listener(|view, &mode, window, cx| {
                                                view.change_app_setting(
                                                    Change::TaskbarBatteryMode(mode),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )),
                            )
                            .child(
                                div()
                                    .id("taskbar-low-battery-threshold-row")
                                    .px_4()
                                    .py_3()
                                    .border_b_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(200.))
                                            .gap_1()
                                            .child(
                                                Label::new("低电告警阈值")
                                                    .id("taskbar-low-battery-threshold-label")
                                                    .font_weight(FontWeight::SEMIBOLD),
                                            )
                                            .child(
                                                div()
                                                    .id("taskbar-low-battery-threshold-help")
                                                    .max_w(px(580.))
                                                    .text_color(p.secondary)
                                                    .text_size(CAPTION)
                                                    .line_height(LH_CAPTION)
                                                    .whitespace_normal()
                                                    .child("同步应用于首页设备卡片、系统托盘与任务栏电量组件；充电时低于阈值仍保持告警色。"),
                                            ),
                                    )
                                    .child(div().flex_shrink_0().children(
                                        ChoiceGroup::new(
                                            "taskbar-low-battery-threshold",
                                            "低电告警阈值",
                                            LOW_BATTERY_THRESHOLD_CHOICES.map(
                                                |(value, id, label)| Choice::new(id, label, value),
                                            ),
                                            threshold_value,
                                        )
                                        .disabled(preferences.saving)
                                        .radio(
                                            Arrows::Select,
                                            cx.listener(|view, &threshold, window, cx| {
                                                view.change_app_setting(
                                                    Change::TaskbarLowBatteryThreshold(threshold),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )),
                            )
                            .children(battery_snapshots.into_iter().map(|snapshot| {
                                let key = snapshot.logical_key();
                                let visible = !hidden_devices.iter().any(|item| item == &key);
                                let row_id = format!("taskbar-device-row:{key}");
                                let label_id = format!("taskbar-device-label:{key}");
                                let help_id = format!("taskbar-device-help:{key}");
                                let switch_id = format!("taskbar-device-toggle:{key}");
                                let key_for_change = key.clone();
                                let help_text = format!(
                                    "{} · {}% · {}",
                                    snapshot.short_name,
                                    snapshot.percent,
                                    snapshot.charging_label()
                                );
                                let aria_label = format!("在任务栏显示 {}", snapshot.name);
                                div()
                                    .id(row_id)
                                    .min_h(px(56.))
                                    .px_4()
                                    .py_2()
                                    .border_b_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1()
                                            .child(
                                                Label::new(format!("显示 {}", snapshot.name))
                                                    .id(label_id)
                                                    .text_color(if preferences.saving {
                                                        p.muted
                                                    } else {
                                                        p.ink
                                                    })
                                                    .font_weight(FontWeight::MEDIUM),
                                            )
                                            .child(
                                                div()
                                                    .id(help_id.clone())
                                                    .accessibility_id(help_id)
                                                    .role(Role::Label)
                                                    .aria_label(help_text.clone())
                                                    .text_size(CAPTION)
                                                    .line_height(LH_CAPTION)
                                                    .text_color(p.muted)
                                                    .child(mixed_telemetry_text(
                                                        help_text.clone(),
                                                        p.muted,
                                                        cx,
                                                    )),
                                            ),
                                    )
                                    .child(
                                        Switch::new(switch_id.clone())
                                            .accessibility_id(switch_id)
                                            .accessibility_label(aria_label)
                                            .aria_description(help_text)
                                            .checked(visible)
                                            .disabled(preferences.saving)
                                            .on_change(cx.listener(
                                                move |view, &show: &bool, window, cx| {
                                                    view.change_app_setting(
                                                        Change::SetTaskbarDeviceHidden {
                                                            key: key_for_change.clone(),
                                                            hidden: !show,
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .flex_shrink_0(),
                                    )
                            }))
                    })
                    .child(setting_row(
                        SettingRowCopy {
                            label: "开发者模式",
                            help_id: "developer-mode-help",
                            explanation: "在插件管理中显示新建模板、离线校验测试与调试输出。".into(),
                            disabled: preferences.saving,
                            mono_numbers: false,
                        },
                        Switch::new("developer-mode")
                            .accessibility_id("developer-mode")
                            .accessibility_label("开发者模式")
                            .aria_description("在插件管理中显示新建模板、离线校验测试与调试输出。")
                            .checked(settings.developer_mode)
                            .disabled(preferences.saving)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(Change::DeveloperMode(on), window, cx);
                            })),
                        p,
                        cx,
                    ))
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(200.))
                                    .gap_1()
                                    .child(Label::new("关闭窗口后").font_weight(FontWeight::SEMIBOLD))
                                    .child(
                                        div()
                                            .max_w(px(580.))
                                            .text_color(p.secondary)
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .whitespace_normal()
                                            .child("选择点击窗口关闭按钮时的默认行为"),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().children(
                                    ChoiceGroup::new(
                                        "close-action",
                                        "关闭窗口后",
                                        [
                                            Choice::new(
                                                "close-to-tray",
                                                "隐藏到托盘",
                                                CloseAction::MinimizeToTray,
                                            ),
                                            Choice::new("close-exit", "退出程序", CloseAction::Exit),
                                        ],
                                        settings.close_action,
                                    )
                                    .disabled(preferences.saving)
                                    .radio(
                                        Arrows::Select,
                                        cx.listener(|view, &action, window, cx| {
                                            view.change_app_setting(
                                                Change::CloseAction(action),
                                                window,
                                                cx,
                                            );
                                        }),
                                    ),
                                ),
                            ),
                    ),
            )
    }

    fn about(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let expanded = self.license_details.is_some();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("app-about-heading", "关于 RigPanel", cx))
            .child(
                section_surface(p)
                    .px_4()
                    .pt_4()
                    .pb_3()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .id("app-brand-mark")
                                    .role(Role::Image)
                                    .aria_label("RigPanel 标志")
                                    .size(px(44.))
                                    .flex_shrink_0()
                                    .child(brand_mark(px(44.), p)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(section_heading("app-brand-name", "RigPanel", cx))
                                    .child({
                                        const PREFIX: &str = "版本 ";
                                        const VERSION: &str = env!("CARGO_PKG_VERSION");
                                        const SUFFIX: &str = " · Windows 10 / 11 x64";
                                        const VERSION_TEXT: &str = concat!(
                                            "版本 ",
                                            env!("CARGO_PKG_VERSION"),
                                            " · Windows 10 / 11 x64"
                                        );
                                        let ui = self::theme::ui_font(cx);
                                        let mono = self::theme::mono_font(cx);
                                        let version_styled = StyledText::new(VERSION_TEXT)
                                            .with_runs(vec![
                                                TextRun {
                                                    len: PREFIX.len(),
                                                    font: ui.clone(),
                                                    color: p.muted,
                                                    ..Default::default()
                                                },
                                                TextRun {
                                                    len: VERSION.len(),
                                                    font: mono,
                                                    color: p.muted,
                                                    ..Default::default()
                                                },
                                                TextRun {
                                                    len: SUFFIX.len(),
                                                    font: ui,
                                                    color: p.muted,
                                                    ..Default::default()
                                                },
                                            ]);
                                        div()
                                            .id("app-version")
                                            .accessibility_id("app-version")
                                            .role(Role::Label)
                                            .aria_value(VERSION_TEXT)
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .child(version_styled)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .max_w(px(560.))
                            .line_height(LH_BODY)
                            .whitespace_normal()
                            .child(
                                "RigPanel 由社区独立开发，未获设备厂商背书，未内置厂商专有软件或驱动。",
                            ),
                    )
                    .child(
                        div().flex().items_center().gap_2().flex_wrap().child(
                            super::reveal_on_focus(
                                native_link(
                                    "project-repository",
                                    "项目仓库 · IZRINO/RigPanel",
                                    REPOSITORY,
                                    p,
                                )
                                .accessibility_label("项目仓库")
                                .aria_description(REPOSITORY),
                            ),
                        ),
                    )
                    .child(
                        Label::new(concat!(
                            "© RigPanel 项目贡献者 · 开源许可 ",
                            env!("CARGO_PKG_LICENSE")
                        ))
                        .text_color(p.muted)
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(p.border)
                            .pt_3()
                            .flex()
                            .child(
                            disclosure_toggle(
                                "third-party-licenses",
                                "第三方许可",
                                expanded,
                                cx.listener(|view, _, window, cx| {
                                    view.license_details = if view.license_details.is_some() {
                                        None
                                    } else {
                                        Some(cx.new(|cx| {
                                            TextareaState::new(window, cx).default_value(NOTICES)
                                        }))
                                    };
                                    cx.notify();
                                }),
                            )
                            .accessibility_id("third-party-licenses")
                            .small(),
                        ),
                    )
                    .when_some(self.license_details.as_ref(), |section, text| {
                        section
                            .child(dependency_summary(p, cx))
                            .child(LicenseDocument(text.clone()))
                    }),
            )
    }
}

#[derive(IntoElement)]
struct LicenseDocument(Entity<TextareaState>);

impl RenderOnce for LicenseDocument {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let focused =
            self.0.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
        super::reveal_on_focus(
            div()
                .id("full-third-party-notices-frame")
                .accessibility_id("full-third-party-notices-frame")
                .role(Role::Group)
                .aria_label("许可声明")
                .w_full()
                .h(px(216.))
                .border_1()
                .border_color(p.control_border)
                .rounded(RADIUS_CONTROL)
                .bg(p.well)
                .when(focused, |s| focus_outline(s, p))
                .child(
                    Textarea::new(&self.0)
                        .appearance(false)
                        .bordered(false)
                        .accessibility_id("full-third-party-notices")
                        .aria_label("完整第三方许可声明")
                        .role(Role::Document)
                        .readonly(true)
                        .h_full()
                        .w_full()
                        .text_size(CAPTION),
                ),
        )
    }
}

fn section_surface(p: Palette) -> Div {
    div().relative().flex().flex_col().child(chamfer_backdrop(
        p.panel_background(),
        p.border,
        RADIUS_CHAMFER,
        p,
    ))
}

fn should_persist_change(loaded: &LoadedSettings, change: &Change) -> bool {
    loaded.file_error
        || !match change {
            Change::Theme(theme) => *theme == loaded.settings.theme,
            Change::TaskbarBatteryMode(mode) => *mode == loaded.settings.taskbar_battery_mode,
            Change::TaskbarLowBatteryThreshold(threshold) => {
                crate::theme::clamp_low_battery_threshold(*threshold)
                    == loaded.settings.taskbar_low_battery_threshold
            }
            _ => false,
        }
}

struct SystemSwitchPresentation {
    launch_on_startup_checked: bool,
    launch_on_startup_disabled: bool,
    startup_help: &'static str,
    start_minimized_checked: bool,
    start_minimized_disabled: bool,
    minimized_help: &'static str,
    show_battery_disabled: bool,
}

fn system_switch_presentation(
    settings: &AppSettings,
    status: StartupStatus,
    saving: bool,
) -> SystemSwitchPresentation {
    let minimized = match status {
        StartupStatus::Minimized => settings.launch_on_startup && settings.start_minimized_to_tray,
        StartupStatus::Normal => false,
        _ => settings.start_minimized_to_tray,
    };
    let startup_help = match status {
        StartupStatus::DifferentCommand => "当前自启动项指向其他命令。关闭后可为此版本重新开启。",
        StartupStatus::Unavailable => "无法确认 Windows 自启动状态。请检查账户权限后重试。",
        StartupStatus::Minimized if !minimized => {
            "Windows 自启动项请求隐藏窗口。请重新保存应用设置后启用。"
        }
        _ => "登录当前 Windows 账户后启动 RigPanel。",
    };
    let minimized_help = if status == StartupStatus::DifferentCommand {
        "已禁用：当前自启动项指向其他命令，请先关闭「开机自启动」后再为此版本开启。"
    } else {
        "开机自启动后自动隐藏到系统托盘，不弹出主窗口。"
    };
    SystemSwitchPresentation {
        launch_on_startup_checked: status.on().unwrap_or(settings.launch_on_startup),
        launch_on_startup_disabled: saving,
        startup_help,
        start_minimized_checked: minimized,
        start_minimized_disabled: saving || status == StartupStatus::DifferentCommand,
        minimized_help,
        show_battery_disabled: saving,
    }
}

#[cfg(test)]
pub(super) fn battery_help_text(enabled: bool, status: &battery::Status) -> SharedString {
    battery_help_text_for_snapshots(enabled, status, &[])
}

pub(super) fn battery_help_text_for_snapshots(
    enabled: bool,
    status: &battery::Status,
    snapshots: &[battery::BatteryDeviceSnapshot],
) -> SharedString {
    if !enabled {
        return "启用后可在任务栏和托盘查看已授权无线设备的电量和充电状态。".into();
    }
    if snapshots.len() > 1 {
        let first = &snapshots[0];
        return format!(
            "托盘与任务栏显示 {} 台已授权无线设备（含 {}）",
            snapshots.len(),
            first.summary()
        )
        .into();
    }
    if let Some(snapshot) = snapshots.first() {
        return format!("托盘显示 {}", snapshot.summary()).into();
    }
    match status {
        battery::Status::NoSupportedDevice => {
            "当前未连接支持电量读取的无线设备，接入后自动显示。".into()
        }
        battery::Status::DiscoveryUnavailable => "暂时无法检测设备连接，稍后自动重试。".into(),
        battery::Status::NeedsAuthorization => {
            "缺少授权：支持电量读取的设备已连接，请先在对应插件的设备控制权限中允许读取及后台电量。"
                .into()
        }
        battery::Status::AwaitingReading => {
            "等待读数：支持电量读取的设备已连接，暂未读取到已确认电量。".into()
        }
        battery::Status::Available(sample) => {
            format!("托盘显示 {}", sample.readout.summary()).into()
        }
    }
}

struct SettingRowCopy {
    label: &'static str,
    help_id: &'static str,
    explanation: SharedString,
    disabled: bool,
    mono_numbers: bool,
}

fn setting_row(copy: SettingRowCopy, control: Switch, p: Palette, cx: &App) -> impl IntoElement {
    let SettingRowCopy {
        label,
        help_id,
        explanation,
        disabled,
        mono_numbers,
    } = copy;
    let help_content = if mono_numbers {
        mixed_telemetry_text(explanation.clone(), p.muted, cx).into_any_element()
    } else {
        explanation.clone().into_any_element()
    };
    div()
        .min_h(px(64.))
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    Label::new(label)
                        .id(label)
                        .text_color(if disabled { p.muted } else { p.ink })
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .id(help_id)
                        .accessibility_id(help_id)
                        .role(Role::Label)
                        .aria_label(explanation.clone())
                        .aria_value(explanation)
                        .max_w(px(580.))
                        .text_color(if disabled { p.muted } else { p.secondary })
                        .text_size(CAPTION)
                        .whitespace_normal()
                        .line_height(LH_CAPTION)
                        .child(help_content),
                ),
        )
        .child(control.flex_shrink_0())
}

fn dependency_summary(p: Palette, cx: &App) -> impl IntoElement {
    let subheading = |id: &'static str, title: &'static str| {
        div()
            .id(id)
            .role(Role::Heading)
            .aria_label(title)
            .text_size(BODY)
            .line_height(LH_BODY)
            .font_weight(FontWeight::SEMIBOLD)
            .child(title)
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(CAPTION)
        .line_height(LH_CAPTION)
        .child(subheading("licenses-deps-heading", "主要依赖"))
        .child(
            dependency_row("依赖", "版本", "SPDX 许可", p.muted, false, cx)
                .pb_1()
                .border_b_1()
                .border_color(p.border),
        )
        .children(SUMMARY.lines().filter_map(|line| {
            let mut fields = line.split('\t');
            Some(dependency_row(
                fields.next()?,
                fields.next()?,
                fields.next()?,
                p.ink,
                true,
                cx,
            ))
        }))
        .child(
            div()
                .pt_2()
                .child(subheading("licenses-full-heading", "声明全文")),
        )
}

fn dependency_row(
    name: &'static str,
    version: &'static str,
    license: &'static str,
    ink: Hsla,
    mono_version: bool,
    cx: &App,
) -> Div {
    div()
        .flex()
        .gap_3()
        .text_color(ink)
        .child(div().min_w_0().flex_1().child(name))
        .child(
            div()
                .w(px(112.))
                .flex_shrink_0()
                .when(mono_version, |cell| cell.font(theme::mono_font(cx)))
                .child(version),
        )
        .child(div().min_w_0().flex_1().child(license))
}

#[cfg(test)]
mod tests {
    use super::{
        AppSettings, Change, LoadedSettings, StartupStatus, ThemePreference, battery,
        battery_help_text, should_persist_change, system_switch_presentation,
    };
    use crate::lifecycle::TrayPresentation;
    use rigpanel_platform::{
        ConnectionEpoch, Dashboard, DeviceCategory, DirectAuthorizationEpoch, HidTopologyEpoch,
        PowerSource,
    };

    #[test]
    fn reselecting_active_theme_does_not_request_persistence() {
        let mut loaded = LoadedSettings {
            settings: AppSettings {
                theme: ThemePreference::Dark,
                ..AppSettings::default()
            },
            startup: StartupStatus::Off,
            file_error: false,
        };
        assert!(!should_persist_change(
            &loaded,
            &Change::Theme(ThemePreference::Dark)
        ));
        assert!(should_persist_change(
            &loaded,
            &Change::Theme(ThemePreference::Light)
        ));
        assert!(should_persist_change(
            &loaded,
            &Change::Theme(ThemePreference::System)
        ));
        assert!(should_persist_change(
            &loaded,
            &Change::ShowBatteryInTaskbar(true)
        ));

        loaded.file_error = true;
        assert!(should_persist_change(
            &loaded,
            &Change::Theme(ThemePreference::Dark)
        ));
    }

    #[test]
    fn different_command_disables_minimized_switch_with_explicit_reason() {
        let settings = AppSettings {
            launch_on_startup: true,
            start_minimized_to_tray: false,
            ..AppSettings::default()
        };
        let different =
            system_switch_presentation(&settings, StartupStatus::DifferentCommand, false);
        assert!(different.launch_on_startup_checked);
        assert!(!different.launch_on_startup_disabled);
        assert!(different.start_minimized_disabled);
        assert!(different.minimized_help.contains("已禁用"));
        assert!(different.minimized_help.contains("指向其他命令"));
        assert!(different.minimized_help.contains("关闭「开机自启动」"));
        assert!(!different.show_battery_disabled);

        for status in [
            StartupStatus::Off,
            StartupStatus::Normal,
            StartupStatus::Minimized,
        ] {
            let normal = system_switch_presentation(&settings, status, false);
            assert!(!normal.start_minimized_disabled);
            assert_eq!(
                normal.minimized_help,
                "开机自启动后自动隐藏到系统托盘，不弹出主窗口。"
            );
            assert!(!normal.launch_on_startup_disabled);
            assert!(!normal.show_battery_disabled);
        }

        let saving = system_switch_presentation(&settings, StartupStatus::Normal, true);
        assert!(saving.launch_on_startup_disabled);
        assert!(saving.start_minimized_disabled);
        assert!(saving.show_battery_disabled);
    }

    #[test]
    fn battery_help_matches_tray_presentation_and_distinguishes_missing_auth_and_awaiting() {
        assert_eq!(
            battery_help_text(false, &battery::Status::NoSupportedDevice),
            "启用后可在任务栏和托盘查看已授权无线设备的电量和充电状态。"
        );
        assert_eq!(
            battery_help_text(true, &battery::Status::NoSupportedDevice),
            "当前未连接支持电量读取的无线设备，接入后自动显示。"
        );
        assert_eq!(
            battery_help_text(true, &battery::Status::DiscoveryUnavailable),
            "暂时无法检测设备连接，稍后自动重试。"
        );
        assert!(
            battery_help_text(true, &battery::Status::NeedsAuthorization).starts_with("缺少授权：")
        );
        assert!(
            battery_help_text(true, &battery::Status::AwaitingReading).starts_with("等待读数：")
        );

        let mut row = super::super::smoke::model(
            "example.wireless",
            "测试无线鼠标",
            DeviceCategory::Mouse,
            PowerSource::Battery,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.connection_epoch = Some(ConnectionEpoch::fixture(1));
        row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        row.direct_available.settings.read = true;
        row.direct_available.background_battery = true;
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row],
        };

        for (percent, charging, expected_tail) in [
            (82, true, "测试无线鼠标 · 82% · 充电中"),
            (18, false, "测试无线鼠标 · 18% · 未充电"),
        ] {
            let status = battery::Status::observe(&dashboard, |_| {
                rigpanel_platform::BatteryReading::new(percent, charging).ok()
            });
            let readout = match &status {
                battery::Status::Available(sample) => &sample.readout,
                _ => panic!("expected available battery sample"),
            };
            let tray = TrayPresentation::resolve(true, Some(readout));
            assert!(tray.shows_battery_icon);
            assert_eq!(tray.tooltip, expected_tail);
            assert_eq!(
                battery_help_text(true, &status),
                format!("托盘显示 {}", tray.tooltip)
            );
        }
    }
}
