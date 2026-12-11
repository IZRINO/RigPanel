use std::sync::{Arc, LazyLock};

use gpui_kit::{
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
        let status = preferences.loaded.startup;
        let minimized = match status {
            StartupStatus::Minimized => {
                settings.launch_on_startup && settings.start_minimized_to_tray
            }
            StartupStatus::Normal => false,
            _ => settings.start_minimized_to_tray,
        };
        let startup_help = match status {
            StartupStatus::DifferentCommand => {
                "当前自启动项指向其他命令。关闭后可为此版本重新开启。"
            }
            StartupStatus::Unavailable => "无法确认 Windows 自启动状态。请检查账户权限后重试。",
            StartupStatus::Minimized if !minimized => {
                "Windows 自启动项请求隐藏窗口。请重新保存应用偏好后启用。"
            }
            _ => "登录当前 Windows 账户后启动 RigPanel。",
        };
        let battery_help: SharedString = if !settings.show_battery_in_taskbar {
            "启用后可在托盘查看支持设备的电量和充电状态。".into()
        } else {
            match self.battery_status() {
                battery::Status::NoSupportedDevice => {
                    "当前未连接支持电量读取的无线设备，接入后自动显示。".into()
                }
                battery::Status::DiscoveryUnavailable => {
                    "暂时无法检测设备连接，稍后自动重试。".into()
                }
                battery::Status::NeedsAuthorization => {
                    "支持电量读取的设备已连接，请先在对应插件的直通权限中允许读取及后台电量。"
                        .into()
                }
                battery::Status::AwaitingReading => {
                    "支持电量读取的设备已连接，暂未读取到电量。".into()
                }
                battery::Status::Available(sample) => {
                    let reading = &sample.readout;
                    format!(
                        "托盘显示 {} · {}% · {}",
                        reading.device,
                        reading.percent,
                        if reading.charging {
                            "充电中"
                        } else {
                            "未充电"
                        },
                    )
                    .into()
                }
            }
        };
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
                        "开机自启动",
                        startup_help,
                        Switch::new("launch-on-startup")
                            .accessibility_label("开机自启动")
                            .checked(status.on().unwrap_or(settings.launch_on_startup))
                            .disabled(preferences.saving)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(Change::LaunchOnStartup(on), window, cx);
                            })),
                        p,
                    ))
                    .child(setting_row(
                        "自启动时最小化到托盘",
                        "开机自启动后自动隐藏到系统托盘，不弹出主窗口。",
                        Switch::new("start-minimized-to-tray")
                            .accessibility_label("自启动时最小化到托盘")
                            .checked(minimized)
                            .disabled(
                                preferences.saving || status == StartupStatus::DifferentCommand,
                            )
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(
                                    Change::StartMinimizedToTray(on),
                                    window,
                                    cx,
                                );
                            })),
                        p,
                    ))
                    .child(setting_row(
                        "任务栏显示设备电量",
                        battery_help,
                        Switch::new("show-battery-in-taskbar")
                            .accessibility_label("任务栏显示设备电量")
                            .checked(settings.show_battery_in_taskbar)
                            .disabled(preferences.saving)
                            .on_change(cx.listener(|view, &on, window, cx| {
                                view.change_app_setting(
                                    Change::ShowBatteryInTaskbar(on),
                                    window,
                                    cx,
                                );
                            })),
                        p,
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

fn setting_row(
    label: &'static str,
    explanation: impl Into<SharedString>,
    control: Switch,
    p: Palette,
) -> impl IntoElement {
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
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .text_color(p.muted)
                        .text_size(CAPTION)
                        .whitespace_normal()
                        .line_height(px(16.))
                        .child(explanation.into()),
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
