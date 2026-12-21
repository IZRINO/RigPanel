use gpui_kit::{
    App, ClickEvent, ClipboardItem, Div, FontWeight, Role, SharedString, Stateful, Window,
    component::{Disableable, Icon, IconName, Selectable, Sizable, WindowExt},
    div,
    prelude::*,
    px,
};

use crate::theme::{
    self, CAPTION, LH_CAPTION, LH_SECTION_TITLE, Palette, RADIUS_CHAMFER, RADIUS_CONTROL,
    RADIUS_SHARP, SECTION_TITLE,
    controls::{
        Button, NoticeBar, NoticeTone, busy_spinner, chamfer_backdrop, mixed_telemetry_text,
        section_heading,
    },
};

use super::*;

const LEVELS: [LogLevel; 5] = [
    LogLevel::Trace,
    LogLevel::Debug,
    LogLevel::Info,
    LogLevel::Warn,
    LogLevel::Error,
];

impl Render for DebugOutput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
        div()
            .id("plugin-debug-output")
            .accessibility_id("plugin-debug-output")
            .relative()
            .flex()
            .flex_col()
            .child(chamfer_backdrop(
                p.panel_background(),
                p.border,
                RADIUS_CHAMFER,
            ))
            .child(
                div().flex().px_2().py_1().child(
                    button("plugin-debug-toggle", "调试输出")
                        .ghost()
                        .font(theme::display_font(cx))
                        .text_size(SECTION_TITLE)
                        .line_height(LH_SECTION_TITLE)
                        .font_weight(FontWeight::SEMIBOLD)
                        .icon(if self.expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .aria_expanded(self.expanded)
                        .accessibility_label(if self.expanded {
                            "收起调试输出"
                        } else {
                            "展开调试输出"
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.expanded = !view.expanded;
                            cx.notify();
                        })),
                ),
            )
            .when(self.expanded, |root| {
                root.child(self.expanded_content(p, cx))
            })
    }
}

impl DebugOutput {
    fn expanded_content(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = self.summary();
        let capture = self.capture_level();
        let hint = self.capture_hint();
        let raw_available = self.raw_copy_ticket().is_some();
        let live_failed = matches!(
            self.record,
            Some(Record::Live {
                outcome: Some(LiveOutcome::Failed(_)),
                ..
            })
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(p.border)
            .px_3()
            .py_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(self.filters(p, cx))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                button("plugin-debug-copy-summary", "复制摘要")
                                    .small()
                                    .icon(IconName::Copy)
                                    .disabled(summary.is_none())
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        if let Some(text) = view.summary() {
                                            copy_text(text, cx);
                                            view.copied = Some("摘要已复制");
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("plugin-debug-copy-raw", "复制离线原文")
                                    .small()
                                    .disabled(!raw_available)
                                    .on_click(cx.listener(Self::prompt_raw_copy)),
                            )
                            .child(
                                button("plugin-debug-clear", "清空")
                                    .small()
                                    .ghost()
                                    .disabled(self.record.is_none())
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.clear();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when_some(self.copied, |root, copied| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::CircleCheck)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(p.online_ink),
                        )
                        .child(label("plugin-debug-copied", copied).text_color(p.online_ink)),
                )
            })
            .when_some(capture.filter(|_| hint.is_none()), |root, capture| {
                root.child(
                    label(
                        "plugin-debug-capture",
                        format!("本轮采集级别为 {}", capture.as_str()),
                    )
                    .text_color(p.muted),
                )
            })
            .when_some(hint, |root, hint| {
                let paint = NoticeTone::Warning.paint(p);
                root.child(
                    div()
                        .id("plugin-debug-rerun-alert")
                        .role(Role::Alert)
                        .flex()
                        .items_start()
                        .gap_2()
                        .rounded(RADIUS_SHARP)
                        .border_1()
                        .border_color(paint.border)
                        .bg(paint.fill)
                        .px_3()
                        .py_1p5()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .mt(px(2.))
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(paint.icon),
                        )
                        .child(
                            label("plugin-debug-rerun-hint", hint)
                                .max_w(px(680.))
                                .text_color(paint.detail),
                        ),
                )
            })
            .when_some(summary, |root, summary| {
                let visual = summary
                    .split("\n\n")
                    .map(|group| group.replace('\n', " · "))
                    .collect::<Vec<_>>()
                    .join("\n");
                let text_color = if live_failed { p.danger_ink } else { p.ink };
                root.child(
                    div()
                        .id("plugin-debug-summary-row")
                        .when(live_failed, |d| d.role(Role::Alert))
                        .flex()
                        .items_start()
                        .gap_2()
                        .when(live_failed, |d| {
                            d.child(
                                Icon::new(IconName::CircleAlert)
                                    .mt(px(2.))
                                    .size(px(14.))
                                    .flex_shrink_0()
                                    .text_color(p.danger_ink),
                            )
                        })
                        .child(
                            div()
                                .id("plugin-debug-summary")
                                .accessibility_id("plugin-debug-summary")
                                .role(Role::Label)
                                .aria_value(summary)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .line_height(LH_CAPTION)
                                .text_size(CAPTION)
                                .child(
                                    div()
                                        .max_w(px(760.))
                                        .child(mixed_telemetry_text(visual, text_color, cx)),
                                ),
                        ),
                )
            })
            .when(self.record.is_none(), |root| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Info)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(p.muted),
                        )
                        .child(label("plugin-debug-empty", "还没有调试记录").text_color(p.muted)),
                )
            })
            .when(
                matches!(
                    self.record,
                    Some(
                        Record::Offline {
                            completed: None,
                            ..
                        } | Record::Live { outcome: None, .. }
                    )
                ),
                |root| {
                    root.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(busy_spinner("plugin-debug-pending-spin", px(14.), p.muted))
                            .child(
                                label("plugin-debug-pending", "正在执行插件操作…")
                                    .text_color(p.muted),
                            ),
                    )
                },
            )
            .when_some(capture, |root, capture| {
                root.children(
                    self.offline_details(self.filter)
                        .into_iter()
                        .map(|(step, text)| Self::step_details(step, capture, text, p, cx)),
                )
            })
    }

    fn filters(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut filters = div().flex().flex_wrap().gap_1().items_center().child(
            label("plugin-debug-filter-label", "显示级别")
                .mr_1()
                .text_color(p.muted),
        );
        for level in LEVELS {
            let selected = self.filter == level;
            filters = filters.child(
                button(
                    format!("plugin-debug-filter-{}", level.as_str()),
                    level.as_str(),
                )
                .small()
                .ghost()
                .accessibility_label(format!("日志筛选 {}", level.as_str()))
                .selected(selected)
                .toggled(selected)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.filter = level;
                    cx.notify();
                })),
            );
        }
        filters
    }

    fn step_details(
        step: OfflineStep,
        capture: LogLevel,
        text: Option<String>,
        p: Palette,
        cx: &App,
    ) -> impl IntoElement {
        let (title_id, raw_id) = match step {
            OfflineStep::Check => ("plugin-debug-step-check", "plugin-debug-raw-check"),
            OfflineStep::Test => ("plugin-debug-step-test", "plugin-debug-raw-test"),
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .child(
                label(title_id, format!("{} · {}", step.title(), capture.as_str()))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(match text {
                None => label(raw_id, "诊断详情不可用。").text_color(p.muted),
                Some(text) if text.is_empty() => {
                    label(raw_id, "当前级别没有可显示的诊断详情。").text_color(p.muted)
                }
                Some(text) => label(raw_id, text)
                    .max_h(px(144.))
                    .overflow_y_scroll()
                    .bg(p.well)
                    .border_1()
                    .border_color(p.border)
                    .rounded(RADIUS_CONTROL)
                    .font(theme::mono_font(cx))
                    .p_2(),
            })
    }

    fn prompt_raw_copy(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.raw_copy_ticket() else {
            return;
        };
        let view = cx.weak_entity();
        let cancel_focus = cx.focus_handle();
        let did_focus = std::rc::Rc::new(std::cell::Cell::new(false));
        window.open_dialog(cx, move |dialog, window, cx| {
            let viewport = window.viewport_size();
            let dialog_width = (viewport.width - px(32.)).max(px(280.)).min(px(624.));
            let max_body_height = (viewport.height - px(160.)).max(px(120.)).min(px(460.));
            if !did_focus.replace(true) {
                window.focus(&cancel_focus, cx);
            }
            let view = view.clone();
            dialog
                .width(dialog_width)
                .centered()
                .overlay_closable(false)
                .close_button(false)
                .title(section_heading("plugin-debug-copy-dialog", "复制离线原文", cx))
                .child(
                    div()
                        .id("plugin-debug-copy-body")
                        .max_h(max_body_height)
                        .overflow_y_scroll()
                        .pr_1()
                        .child(
                            NoticeBar::new(
                                "plugin-debug-copy-risk",
                                NoticeTone::Warning,
                                "离线日志、报文和源码详情可能包含本地敏感数据。分享前请先检查复制的内容。",
                            )
                            .alert(true),
                        ),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("plugin-debug-copy-cancel", "取消")
                                .track_focus(&cancel_focus)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("plugin-debug-copy-confirm", "确认复制")
                                .primary()
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |view, cx| {
                                        if let Some(text) = view.confirmed_raw(ticket) {
                                            copy_text(text, cx);
                                            view.copied = Some("离线原文已复制");
                                            cx.notify();
                                        }
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }
}

fn copy_text(text: String, cx: &App) {
    #[cfg(test)]
    if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Some(path) = std::env::var_os("RIGPANEL_SMOKE_DEBUG_CLIPBOARD_FILE")
    {
        cx.background_executor()
            .spawn(async move {
                use std::{io::Write, path::Path};

                let path = Path::new(&path);
                let mut probe = tempfile::NamedTempFile::new_in(
                    path.parent().expect("smoke clipboard probe directory"),
                )
                .expect("create smoke clipboard probe");
                probe
                    .write_all(text.as_bytes())
                    .expect("write smoke clipboard probe");
                probe.persist(path).expect("replace smoke clipboard probe");
            })
            .detach();
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

fn button(id: impl Into<SharedString>, text: &'static str) -> Button {
    let id = id.into();
    Button::new(id.clone()).accessibility_id(id).label(text)
}

fn label(id: &'static str, value: impl Into<SharedString>) -> Stateful<Div> {
    let value = value.into();
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        // AccessKit supplies static text names from the value (including on UIA).
        .aria_value(value.clone())
        .whitespace_normal()
        .line_height(LH_CAPTION)
        .text_size(CAPTION)
        .child(value)
}
