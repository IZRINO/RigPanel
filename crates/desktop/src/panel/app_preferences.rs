use std::sync::{Arc, LazyLock};

use gpui_kit::{
    IntoElement,
    component::{
        Disableable, IconName, Sizable,
        input::{Textarea, TextareaState},
        label::Label,
    },
    prelude::*,
    *,
};

use crate::{
    app_settings::{
        AppSettings, AppSettingsStore, Change, CloseAction, LoadedSettings, StartupStatus,
        ThemePreference,
    },
    theme::{
        self, BODY, CAPTION, PAGE_TITLE, Palette, RADIUS_MD, SECTION_TITLE,
        controls::{Button, Switch, native_link},
    },
};

use super::selection::{Arrows, Choice, ChoiceGroup};
use super::{
    Notice, Panel, battery,
    shell::{PageShell, back_button},
};
use crate::theme::{RADIUS_SM, focus_outline};

const REPOSITORY: &str = "https://github.com/IZRINO/RigPanel";
const SUMMARY: &str = include_str!("../../../../THIRD_PARTY_SUMMARY.tsv");
const NOTICES: &str = include_str!("../../../../THIRD_PARTY_NOTICES.md");
const THEME_CHOICES: [(ThemePreference, &str, &str); 3] = [
    (ThemePreference::System, "app-theme-system", "跟随系统"),
    (ThemePreference::Light, "app-theme-light", "浅色"),
    (ThemePreference::Dark, "app-theme-dark", "深色"),
];

static MARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Ico,
        include_bytes!("../../assets/rigpanel.ico").to_vec(),
    ))
});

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
        self.loaded.settings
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
        if !should_persist_change(&preferences.loaded, change) {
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
                let confirmed = result.loaded.settings;
                let preferences = view.preferences.as_mut().expect("preferences installed");
                preferences.saving = false;
                preferences.loaded = result.loaded;
                preferences.notice = Some(match result.error {
                    Some(error) => Notice::error("未能保存应用设置", error.into()),
                    None => Notice::info("应用设置已保存", String::new()),
                });
                view.set_lifecycle_settings(confirmed);
                if before.show_battery_in_taskbar != confirmed.show_battery_in_taskbar {
                    view.sync_tray_battery(cx);
                }
                if before.theme != confirmed.theme {
                    view.apply_preferred_theme(window, cx);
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
            .bg(p.canvas)
            .text_color(p.ink)
            .font(theme::ui_font(cx))
            .text_size(BODY)
            .child(
                shell
                    .band()
                    .pt_5()
                    .pb_3()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_3()
                    .child(
                        back_button("back-from-app-settings", "返回我的设备").on_click(
                            cx.listener(|view, _, window, cx| {
                                view.back_from_app_preferences(window, cx);
                            }),
                        ),
                    )
                    .child(heading("应用设置", PAGE_TITLE))
                    .when(preferences.saving, |row| {
                        row.child(
                            Label::new("正在保存…")
                                .text_color(p.muted)
                                .text_size(CAPTION),
                        )
                    }),
            )
            .when_some(preferences.notice.as_ref(), |root, notice| {
                root.child(
                    shell.band().pb_2().flex_shrink_0().child(
                        notice.render(
                            "app-settings-notice",
                            Button::new("dismiss-app-settings-notice")
                                .accessibility_label("关闭应用设置提示")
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
            })
            .child(
                shell.scroll(
                    "app-settings-scroll",
                    div()
                        .w_full()
                        .max_w(px(780.))
                        .pt_2()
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
            .child(heading("外观", SECTION_TITLE))
            .child(
                section_surface(p)
                    .id("app-appearance")
                    .px_4()
                    .py_3()
                    .gap_3()
                    .child(Label::new("主题").font_weight(FontWeight::SEMIBOLD))
                    .children(
                        ChoiceGroup::new(
                            "app-theme",
                            "主题",
                            THEME_CHOICES.map(|(value, id, label)| Choice::new(id, label, value)),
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
            )
    }

    fn system_settings(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let preferences = self.preferences.as_ref().expect("preferences installed");
        let settings = self.app_settings();
        let system_switches =
            system_switch_presentation(settings, preferences.loaded.startup, preferences.saving);
        let battery_status = self.battery_status();
        let battery_help = battery_help_text(settings.show_battery_in_taskbar, battery_status);
        let battery_mono = settings.show_battery_in_taskbar
            && matches!(battery_status, battery::Status::Available(_));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("系统", SECTION_TITLE))
            .when(preferences.loaded.file_error, |section| {
                section.child(
                    Label::new("未能读取应用设置文件，已使用默认偏好。可在此重新保存。")
                        .text_color(p.state_ink(p.warning))
                        .text_size(CAPTION),
                )
            })
            .when(self.tray_unavailable(), |section| {
                section.child(
                    Label::new("系统托盘暂不可用。RigPanel 会保留主窗口，此时关闭窗口将退出。")
                        .text_color(p.state_ink(p.warning))
                        .text_size(CAPTION),
                )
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
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(Label::new("关闭窗口后").font_weight(FontWeight::SEMIBOLD))
                            .children(
                                ChoiceGroup::new(
                                    "close-action",
                                    "关闭窗口后",
                                    [
                                        Choice::new(
                                            "close-to-tray",
                                            "隐藏到任务栏托盘",
                                            CloseAction::MinimizeToTray,
                                        ),
                                        Choice::new("close-exit", "退出程序", CloseAction::Exit),
                                    ],
                                    settings.close_action,
                                )
                                .vertical()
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
            )
    }

    fn about(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let expanded = self.license_details.is_some();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("关于 RigPanel", SECTION_TITLE))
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
                                img(MARK.clone())
                                    .size(px(44.))
                                    .flex_shrink_0()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(heading("RigPanel", SECTION_TITLE))
                                    .child(
                                        Label::new(concat!(
                                            "版本 ",
                                            env!("CARGO_PKG_VERSION"),
                                            " · Windows 11 x64"
                                        ))
                                        .text_color(p.muted)
                                        .text_size(CAPTION),
                                    ),
                            ),
                    )
                    .child(div().line_height(px(20.)).whitespace_normal().child(
                        "RigPanel 由社区独立开发，未获设备厂商背书，未内置厂商专有软件或驱动。",
                    ))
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
                        .text_size(CAPTION),
                    )
                    .child(
                        div().border_t_1().border_color(p.border).pt_3().child(
                            Button::new("third-party-licenses")
                                .accessibility_id("third-party-licenses")
                                .label("第三方许可")
                                .icon(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .small()
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.license_details = if view.license_details.is_some() {
                                        None
                                    } else {
                                        Some(cx.new(|cx| {
                                            TextareaState::new(window, cx).default_value(NOTICES)
                                        }))
                                    };
                                    cx.notify();
                                })),
                        ),
                    )
                    .when_some(self.license_details.as_ref(), |section, text| {
                        section
                            .child(dependency_summary(p))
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
                .rounded(RADIUS_SM)
                .bg(p.raised)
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

fn heading(title: &'static str, size: Pixels) -> impl IntoElement {
    div()
        .id(title)
        .role(Role::Heading)
        .aria_label(title)
        .text_size(size)
        .line_height(size + px(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn section_surface(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
}

fn should_persist_change(loaded: &LoadedSettings, change: Change) -> bool {
    loaded.file_error || !matches!(change, Change::Theme(theme) if theme == loaded.settings.theme)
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
    settings: AppSettings,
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
            "Windows 自启动项请求隐藏窗口。请重新保存应用偏好后启用。"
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

pub(super) fn battery_help_text(enabled: bool, status: &battery::Status) -> SharedString {
    if !enabled {
        return "启用后可在托盘查看支持设备的电量和充电状态。".into();
    }
    match status {
        battery::Status::NoSupportedDevice => {
            "当前未连接支持电量读取的无线设备，接入后自动显示。".into()
        }
        battery::Status::DiscoveryUnavailable => "暂时无法检测设备连接，稍后自动重试。".into(),
        battery::Status::NeedsAuthorization => {
            "缺少授权：支持电量读取的设备已连接，请先在对应插件的直通权限中允许读取及后台电量。"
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
        let ui = theme::ui_font(cx);
        let mono = theme::mono_font(cx);
        let mut runs = Vec::<TextRun>::new();
        for character in explanation.chars() {
            let font = if character.is_ascii_digit() || character == '%' {
                &mono
            } else {
                &ui
            };
            if let Some(last) = runs.last_mut()
                && last.font == *font
            {
                last.len += character.len_utf8();
            } else {
                runs.push(TextRun {
                    len: character.len_utf8(),
                    font: font.clone(),
                    color: p.muted,
                    ..Default::default()
                });
            }
        }
        StyledText::new(explanation.clone())
            .with_runs(runs)
            .into_any_element()
    } else {
        explanation.clone().into_any_element()
    };
    div()
        .min_h(px(62.))
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(p.border)
        .flex()
        .items_center()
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
                        .text_color(p.muted)
                        .text_size(CAPTION)
                        .whitespace_normal()
                        .line_height(px(16.))
                        .child(help_content),
                ),
        )
        .child(control.flex_shrink_0())
}

fn dependency_summary(p: Palette) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(CAPTION)
        .line_height(px(18.))
        .child(heading("主要依赖", BODY))
        .child(dependency_row("依赖", "版本", "SPDX 许可", p.muted))
        .children(SUMMARY.lines().filter_map(|line| {
            let mut fields = line.split('\t');
            Some(dependency_row(
                fields.next()?,
                fields.next()?,
                fields.next()?,
                p.ink,
            ))
        }))
        .child(heading("声明全文", BODY))
}

fn dependency_row(
    name: &'static str,
    version: &'static str,
    license: &'static str,
    ink: Hsla,
) -> Div {
    div()
        .flex()
        .gap_3()
        .text_color(ink)
        .child(div().min_w_0().flex_1().child(name))
        .child(div().w(px(112.)).flex_shrink_0().child(version))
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
            Change::Theme(ThemePreference::Dark)
        ));
        assert!(should_persist_change(
            &loaded,
            Change::Theme(ThemePreference::Light)
        ));
        assert!(should_persist_change(
            &loaded,
            Change::Theme(ThemePreference::System)
        ));
        assert!(should_persist_change(
            &loaded,
            Change::ShowBatteryInTaskbar(true)
        ));

        loaded.file_error = true;
        assert!(should_persist_change(
            &loaded,
            Change::Theme(ThemePreference::Dark)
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
            system_switch_presentation(settings, StartupStatus::DifferentCommand, false);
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
            let normal = system_switch_presentation(settings, status, false);
            assert!(!normal.start_minimized_disabled);
            assert_eq!(
                normal.minimized_help,
                "开机自启动后自动隐藏到系统托盘，不弹出主窗口。"
            );
            assert!(!normal.launch_on_startup_disabled);
            assert!(!normal.show_battery_disabled);
        }

        let saving = system_switch_presentation(settings, StartupStatus::Normal, true);
        assert!(saving.launch_on_startup_disabled);
        assert!(saving.start_minimized_disabled);
        assert!(saving.show_battery_disabled);
    }

    #[test]
    fn battery_help_matches_tray_presentation_and_distinguishes_missing_auth_and_awaiting() {
        assert_eq!(
            battery_help_text(false, &battery::Status::NoSupportedDevice),
            "启用后可在托盘查看支持设备的电量和充电状态。"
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
        row.battery_available = false;
        row.control_permissions.read = false;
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
