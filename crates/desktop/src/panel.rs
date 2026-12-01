use std::{cell::Cell, process::ExitCode, rc::Rc};

use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, button::*, label::Label,
};
use gpui_kit::{prelude::*, *};
use rigpanel_platform::{Dashboard, ModelRow};
use rigpanel_presentation as text;

mod controls;
use controls::{BackToDevices, SettingsPanel};

pub(crate) fn open() -> ExitCode {
    let failed = Rc::new(Cell::new(false));
    let failed_on_start = Rc::clone(&failed);
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::sync_system_appearance(None, cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("RigPanel".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(860.), px(680.)),
                    cx,
                ))),
                window_min_size: Some(size(px(480.), px(360.))),
                ..Default::default()
            };
            if let Err(err) = gpui_kit::open_window(options, cx, |_, cx| cx.new(Panel::new)) {
                eprintln!("未能打开 RigPanel 窗口：{err}");
                failed_on_start.set(true);
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        });
    if failed.get() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

enum Command {
    Refresh,
    SetInstalled { id: String, installed: bool },
    Inspect { id: String },
}

impl Command {
    fn pending(&self) -> &'static str {
        match self {
            Self::Refresh => "正在扫描设备…",
            Self::SetInstalled {
                installed: true, ..
            } => "正在安装本地插件…",
            Self::SetInstalled {
                installed: false, ..
            } => "正在移除插件…",
            Self::Inspect { .. } => "正在读取设备状态…",
        }
    }

    // This method is only called by the background executor.
    fn execute(self) -> Update {
        match self {
            Self::Refresh => Update::Snapshot(rigpanel_platform::refresh(), None),
            Self::SetInstalled { id, installed } => {
                match rigpanel_platform::set_installed(&id, installed) {
                    Ok(()) => Update::Snapshot(
                        rigpanel_platform::refresh(),
                        Some(if installed {
                            "插件已安装"
                        } else {
                            "插件已移除"
                        }),
                    ),
                    Err(err) => Update::Notice(Notice::error(
                        "未能更改插件",
                        text::platform_error(err).into(),
                    )),
                }
            }
            Self::Inspect { id } => Update::Notice(
                match rigpanel_platform::inspect(&id).and_then(|report| text::inspection(&report)) {
                    Ok(value) => Notice::info("读取结果", value),
                    Err(err) => Notice::error("未能读取设备状态", text::error(err).into()),
                },
            ),
        }
    }
}

enum Update {
    Snapshot(
        Result<Dashboard, rigpanel_platform::PlatformError>,
        Option<&'static str>,
    ),
    Notice(Notice),
}

struct Notice {
    title: &'static str,
    detail: String,
    error: bool,
}

impl Notice {
    fn info(title: &'static str, detail: String) -> Self {
        Self {
            title,
            detail,
            error: false,
        }
    }

    fn error(title: &'static str, detail: String) -> Self {
        Self {
            title,
            detail,
            error: true,
        }
    }

    fn render(&self, id: &'static str, dismiss: Button, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id(id)
            .flex()
            .items_start()
            .gap_3()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .px_6()
            .py_2()
            .child(
                Icon::new(if self.error {
                    IconName::CircleAlert
                } else {
                    IconName::CircleCheck
                })
                .mt_1()
                .size_4()
                .flex_shrink_0()
                .text_color(if self.error {
                    theme.danger
                } else {
                    theme.success
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        Label::new(self.title)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!self.detail.is_empty(), |column| {
                        column.child(
                            Label::new(self.detail.clone())
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .whitespace_normal(),
                        )
                    }),
            )
            .child(dismiss.ghost().small().icon(IconName::Close))
    }
}

struct Panel {
    dashboard: Option<Dashboard>,
    busy: Option<&'static str>,
    notice: Option<Notice>,
    settings: Option<Entity<SettingsPanel>>,
    _settings_events: Option<Subscription>,
}

impl Panel {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut panel = Self {
            dashboard: None,
            busy: None,
            notice: None,
            settings: None,
            _settings_events: None,
        };
        panel.begin(Command::Refresh, cx);
        panel
    }

    fn begin(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(command.pending());
        let work = cx
            .background_executor()
            .spawn(async move { command.execute() });
        cx.spawn(async move |view, cx| {
            let update = work.await;
            // Closing the panel while the OS or plugin is answering is normal.
            let _ = view.update(cx, |view, cx| {
                view.busy = None;
                match update {
                    Update::Snapshot(Ok(dashboard), done) => {
                        view.dashboard = Some(dashboard);
                        view.notice = done.map(|title| Notice::info(title, String::new()));
                    }
                    Update::Snapshot(Err(err), done) => {
                        view.dashboard = None;
                        let err = text::platform_error(err);
                        let detail = match done {
                            Some(done) => format!("{done}，但未能刷新设备清单：{err}"),
                            None => err.into(),
                        };
                        view.notice = Some(Notice::error("设备清单不可用", detail));
                    }
                    Update::Notice(notice) => view.notice = Some(notice),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn device(&self, index: usize, device: &ModelRow, cx: &mut Context<Self>) -> impl IntoElement {
        let installed = device.installed;
        let connected = device.connected;
        let busy = self.busy.is_some();
        let install_id = device.plugin_id.clone();
        let inspect_id = device.plugin_id.clone();
        let settings_id = device.plugin_id.clone();
        let muted = cx.theme().muted_foreground;
        let install = Button::new(("install", index))
            .disabled(busy || (!connected && !installed))
            .icon(if installed {
                IconName::Minus
            } else {
                IconName::Plus
            })
            .label(if installed {
                "移除插件"
            } else {
                "安装插件"
            })
            .when(installed, |b| b.ghost())
            .when(!installed, |b| b.primary())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.begin(
                    Command::SetInstalled {
                        id: install_id.clone(),
                        installed: !installed,
                    },
                    cx,
                );
            }));

        div()
            .id(("device", index))
            .flex()
            .flex_col()
            .gap_3()
            .py_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Icon::new(IconName::HardDrive).size_5().text_color(muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new(device.name.clone()).font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                Label::new(text::connection(device))
                                    .text_sm()
                                    .text_color(muted),
                            ),
                    )
                    .child(connection_status(connected, cx)),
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
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Label::new(text::plugin_name(device)).text_sm())
                            .child(
                                Label::new(if installed {
                                    "本地插件 · 已安装"
                                } else {
                                    "本地插件 · 未安装"
                                })
                                .text_xs()
                                .text_color(muted),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(installed, |actions| {
                                actions.child(
                                    Button::new(("inspect", index))
                                        .icon(IconName::Eye)
                                        .label("读取状态")
                                        .disabled(busy || !connected)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.begin(
                                                Command::Inspect {
                                                    id: inspect_id.clone(),
                                                },
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .when(installed && device.controls_available, |actions| {
                                actions.child(
                                    Button::new(("device-settings", index))
                                        .primary()
                                        .label("设备设置")
                                        .disabled(busy)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.open_settings(&settings_id, window, cx);
                                        })),
                                )
                            })
                            .child(install),
                    ),
            )
    }

    fn open_settings(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self
            .dashboard
            .as_ref()
            .and_then(|dashboard| dashboard.devices.iter().find(|row| row.plugin_id == id))
        else {
            return;
        };
        let settings = cx.new(|cx| SettingsPanel::new(device, window, cx));
        self._settings_events = Some(cx.subscribe(&settings, |view, _, _: &BackToDevices, cx| {
            view.settings = None;
            view.begin(Command::Refresh, cx);
        }));
        self.settings = Some(settings);
        cx.notify();
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(settings) = &self.settings {
            return settings.clone().into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut list = div()
            .id("device-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_2();
        if let Some(dashboard) = &self.dashboard {
            if dashboard.devices.is_empty() {
                list = list.child(
                    div()
                        .py_6()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(Icon::new(IconName::Inbox).size_6().text_color(muted))
                        .child(Label::new("未发现受支持的设备").font_weight(FontWeight::SEMIBOLD))
                        .child(
                            Label::new("连接设备后刷新。仅显示有匹配插件的外设。")
                                .text_sm()
                                .text_color(muted),
                        ),
                );
            } else {
                for (i, device) in dashboard.devices.iter().enumerate() {
                    list = list.child(self.device(i, device, cx));
                }
            }
        }
        let inventory = match (self.busy, &self.dashboard) {
            (Some(task), _) => task.to_owned(),
            (None, Some(d)) => format!(
                "已连接 {} 项",
                d.devices.iter().filter(|r| r.connected).count()
            ),
            _ => "未取得清单".to_owned(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_6()
                    .py_5()
                    .child(
                        Label::new("设备与插件")
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Button::new("refresh")
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .disabled(self.busy.is_some())
                            .on_click(
                                cx.listener(|view, _, _, cx| view.begin(Command::Refresh, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .px_6()
                    .py_2()
                    .border_y_1()
                    .border_color(border)
                    .bg(cx.theme().muted)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .child(Label::new("本机设备"))
                    .child(Label::new(inventory)),
            )
            .when_some(self.notice.as_ref(), |root, notice| {
                root.child(
                    notice.render(
                        "panel-notice",
                        Button::new("dismiss-panel-notice")
                            .accessibility_label("关闭设备清单提示")
                            .tooltip("关闭提示")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.notice = None;
                                cx.notify();
                            })),
                        cx,
                    ),
                )
            })
            .child(list)
            .child(
                div()
                    .border_t_1()
                    .border_color(border)
                    .px_6()
                    .py_3()
                    .text_sm()
                    .text_color(muted)
                    .child(Label::new("在设备设置中管理调节权限。")),
            )
            .into_any_element()
    }
}

fn connection_status(connected: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .child(div().size(px(7.)).rounded_full().bg(if connected {
            theme.success
        } else {
            theme.muted_foreground
        }))
        .child(
            Label::new(if connected { "已连接" } else { "未连接" })
                .text_sm()
                .text_color(if connected {
                    theme.foreground
                } else {
                    theme.muted_foreground
                }),
        )
}
