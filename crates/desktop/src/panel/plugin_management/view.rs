use gpui_kit::{
    component::{Disableable, Icon, IconName, Sizable, input::InputState, label::Label},
    prelude::*,
};
use rigpanel_platform::plugin_management::{PluginInfo, RejectedPlugin};

use crate::{
    panel::selection::{Arrows, Choice, ChoiceGroup},
    panel::shell::{PageShell, back_button},
    theme::{
        self, BODY, CAPTION, CARD_TITLE, LH_BODY, LH_CAPTION, LH_CARD_TITLE, LH_PAGE_TITLE,
        LH_SECTION_TITLE, PAGE_TITLE, Palette, RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP,
        SECTION_TITLE,
        controls::{
            Button, Field, NoticeTone, busy_spinner, chamfer_backdrop, mixed_telemetry_text,
            status_pill, topbar_success_badge,
        },
    },
};

use super::*;

pub(super) mod source_view;

impl Render for PluginManagement {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
        let full_width = window.viewport_size().width;
        let shell = PageShell::for_viewport(full_width, crate::panel::rail::rail_width(full_width));
        let disabled = self.busy.is_some();
        let listing = self.screen.is_none();
        div()
            .id("plugin-management")
            .key_context("RigPanelPlugins")
            .track_focus(&self.focus)
            .tab_group()
            .on_action(cx.listener(|view, _: &BackFromPlugins, window, cx| view.back(window, cx)))
            .on_action(cx.listener(|view, _: &RefreshPlugins, window, cx| view.reload(window, cx)))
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
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .when(!listing, |bar| {
                                        bar.child(
                                            back_button(
                                                "back-from-plugin-management",
                                                "返回插件列表",
                                            )
                                            .disabled(disabled)
                                            .on_click(
                                                cx.listener(|view, _, window, cx| {
                                                    view.back(window, cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        heading(
                                            "plugin-management-title",
                                            "插件管理",
                                            PAGE_TITLE,
                                            cx,
                                        )
                                        .font_weight(FontWeight::BOLD),
                                    ),
                            )
                            .when(listing && self.tab == PluginTab::Local, |header| {
                                header.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            button("plugin-directory", "打开目录")
                                                .icon(IconName::FolderOpen)
                                                .disabled(disabled)
                                                .on_click(cx.listener(|view, _, window, cx| {
                                                    view.open_directory(window, cx)
                                                })),
                                        )
                                        .when(self.developer_mode, |header| {
                                            header.child(
                                                button("plugin-template", "新建模板")
                                                    .track_focus(&self.target_focus(
                                                        FocusTarget::TemplateButton,
                                                        cx,
                                                    ))
                                                    .disabled(disabled)
                                                    .on_click(cx.listener(
                                                        |view, _, window, cx| {
                                                            let form =
                                                                TemplateForm::new(window, cx);
                                                            view.show(
                                                                Screen::Template(form),
                                                                FocusTarget::TemplateButton,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        })
                                        .child(
                                            button("plugin-import", "导入插件")
                                                .primary()
                                                .track_focus(
                                                    &self.target_focus(
                                                        FocusTarget::ImportButton,
                                                        cx,
                                                    ),
                                                )
                                                .disabled(disabled)
                                                .on_click(cx.listener(|view, _, window, cx| {
                                                    view.choose_import(window, cx)
                                                })),
                                        ),
                                )
                            })
                            .when(!listing, |header| {
                                let saved = self
                                    .feedback
                                    .as_ref()
                                    .filter(|f| !f.error && f.detail.is_empty());
                                header.child(
                                    div()
                                        .min_h(px(24.))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .when_some(self.busy, |slot, pending| {
                                            slot.child(busy_spinner(
                                                "plugin-status-spin",
                                                px(16.),
                                                p.muted,
                                            ))
                                            .child(
                                                label("plugin-status", pending)
                                                    .text_color(p.muted)
                                                    .text_size(CAPTION)
                                                    .line_height(LH_CAPTION),
                                            )
                                        })
                                        .when_some(
                                            saved.filter(|_| self.busy.is_none()),
                                            |slot, feedback| {
                                                slot.child(topbar_success_badge(
                                                    "plugin-status-saved",
                                                    feedback.title,
                                                    p,
                                                ))
                                            },
                                        ),
                                )
                            }),
                    ),
            )
            .when(listing, |root| root.child(self.plugin_tabs(shell, p, cx)))
            .when_some(
                self.feedback
                    .as_ref()
                    .filter(|feedback| feedback.error || !feedback.detail.is_empty()),
                |root, feedback| {
                    root.child(
                        shell
                            .band()
                            .pb_2()
                            .flex_shrink_0()
                            .child(feedback.render(p, cx)),
                    )
                },
            )
            .when(
                listing && self.tab == PluginTab::Sources && self.sources.read(cx).is_downloading(),
                |root| root.child(self.source_download_status(shell, p, cx)),
            )
            .child(
                shell.scroll(
                    if listing {
                        if self.tab == PluginTab::Local {
                            "plugin-list-scroll"
                        } else {
                            // The source tabs live in this scroll port. Keep their
                            // element path (and keyboard focus) when the pane changes.
                            "plugin-sources-scroll"
                        }
                    } else {
                        "plugin-decision-scroll"
                    },
                    div().w_full().pt_2().pb_6().child(match &self.screen {
                        Some(Screen::Import(preview)) => {
                            self.import_preview(preview, p, cx).into_any_element()
                        }
                        Some(Screen::Permissions(plugin, change)) => self
                            .permission_preview(plugin, *change, p, cx)
                            .into_any_element(),
                        Some(Screen::Delete(file, id)) => self
                            .delete_preview(file, id.clone(), p, cx)
                            .into_any_element(),
                        Some(Screen::Template(form)) => {
                            self.template_form(form, p, cx).into_any_element()
                        }
                        Some(Screen::SourceForm(form)) => {
                            self.source_form(form, p, cx).into_any_element()
                        }
                        Some(Screen::RemoveSource(source)) => {
                            self.source_remove(source, p, cx).into_any_element()
                        }
                        None if self.tab == PluginTab::Sources => {
                            self.source_contents(p, cx).into_any_element()
                        }
                        None => self.list(p, cx).into_any_element(),
                    }),
                ),
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LocalListSection {
    External,
    DebugOutput,
}

pub(super) const LOCAL_LIST_SECTIONS: [LocalListSection; 2] =
    [LocalListSection::External, LocalListSection::DebugOutput];

impl PluginManagement {
    fn list(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().gap_6().children(
            LOCAL_LIST_SECTIONS
                .into_iter()
                .filter(|section| self.developer_mode || *section != LocalListSection::DebugOutput)
                .map(|section| match section {
                    LocalListSection::External => self.external_section(p, cx).into_any_element(),
                    LocalListSection::DebugOutput => self.debug_output.clone().into_any_element(),
                }),
        )
    }

    fn external_section(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let disabled = self.busy.is_some();
        let list = self.results.as_ref();
        let mut external = surface(p);
        if let Some(list) = list {
            if let Some(error) = list.scan_error {
                external = external.child(
                    div()
                        .id("plugin-scan-error-alert")
                        .role(Role::Alert)
                        .flex()
                        .items_start()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .mt_1()
                                .size_4()
                                .flex_shrink_0()
                                .text_color(p.danger_ink),
                        )
                        .child(
                            label(
                                "plugin-scan-error",
                                format!("未能扫描插件目录。{}", plugins::load_error_message(error)),
                            )
                            .text_color(p.danger_ink),
                        ),
                );
            } else if list.external.is_empty() && list.rejected.is_empty() {
                external = external.child(
                    div()
                        .px_4()
                        .py_4()
                        .flex()
                        .items_start()
                        .gap_3()
                        .child(
                            Icon::new(IconName::FolderOpen)
                                .mt(px(2.))
                                .size_4()
                                .flex_shrink_0()
                                .text_color(p.muted),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .max_w(px(640.))
                                .child(
                                    Label::new("还没有已导入的插件")
                                        .font(theme::display_font(cx))
                                        .text_size(CARD_TITLE)
                                        .line_height(LH_CARD_TITLE)
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(help(
                                    "点击右上角「导入插件」加载 .rgp.luau 或 .rgp 文件，或切到「插件源」选装。操控设备需要另行授权。",
                                    p,
                                )),
                        ),
                );
            }
            let total = list.external.len() + list.rejected.len();
            for (index, plugin) in list.external.iter().enumerate() {
                external =
                    external.child(row(index + 1 < total, p).child(self.loaded_row(plugin, p, cx)));
            }
            for (index, plugin) in list.rejected.iter().enumerate() {
                external = external.child(
                    row(index + 1 < list.rejected.len(), p).child(self.rejected_row(plugin, p, cx)),
                );
            }
        } else if disabled {
            external = external.child(
                div()
                    .h(px(76.))
                    .mx(px(1.))
                    .my(px(1.))
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(p.well)
                    .child(busy_spinner("plugin-list-loading-spin", px(16.), p.muted))
                    .child(
                        Label::new("正在加载插件…")
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .text_color(p.muted),
                    ),
            );
        } else {
            external = external.child(
                div()
                    .px_4()
                    .py_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size_4()
                            .flex_shrink_0()
                            .text_color(p.warning_mark),
                    )
                    .child(label(
                        "plugin-list-unavailable",
                        "插件列表不可用，请刷新列表重试。",
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(heading("plugin-external", "已导入插件", SECTION_TITLE, cx))
                    .child(
                        button("plugin-list-refresh", "刷新列表")
                            .small()
                            .icon(IconName::RefreshCw)
                            .disabled(disabled)
                            .tooltip("重新读取插件目录 · F5")
                            .on_click(cx.listener(|view, _, window, cx| view.reload(window, cx))),
                    ),
            )
            .child(external)
    }

    fn loaded_row(
        &self,
        plugin: &ManagedPlugin,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let info = &plugin.info;
        let id = &info.plugin_id;
        let disabled = self.busy.is_some();
        let direct = DirectCardSummary::from_plugin(plugin);
        let direct_focus = self.target_focus(FocusTarget::DirectButton(id.clone()), cx);
        let revoke_focus = self.target_focus(FocusTarget::RevokeAll(id.clone()), cx);
        let check_plugin = plugin.clone();
        let test_plugin = plugin.clone();
        let rerun_plugin = plugin.clone();
        let direct_plugin = plugin.clone();
        let revoke_plugin = plugin.clone();
        let revoke_id = id.clone();
        let delete_id = id.clone();
        let remembered = self.fixture_paths.read(cx).get(id).is_some();
        let file = plugin.file.clone();
        let source_update = self.sources.read(cx).catalog().is_some_and(|catalog| {
            catalog
                .candidates
                .iter()
                .any(|candidate| candidate.update && candidate.entry().plugin_id == *id)
        });
        let distribution = plugin
            .distribution_source
            .map_or("未记录", source_view::distribution_kind);
        div()
            .id(format!("plugin-loaded:{id}"))
            .accessibility_id(format!("plugin-loaded:{id}"))
            .role(Role::Group)
            .aria_label(info.name.clone())
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        heading(
                            format!("plugin-name:{id}"),
                            info.name.clone(),
                            CARD_TITLE,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        status_pill(
                            format!("plugin-permissions:{id}"),
                            format!("已加载 · {}", direct.status),
                            direct.status_tone.ink(p),
                            p,
                        )
                        .flex_shrink_0(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_4()
                    .gap_y_1()
                    .child(metadata(info, p, cx))
                    .child(
                        label(
                            format!("plugin-installed-source:{id}"),
                            format!("分发来源：{distribution}"),
                        )
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(p.muted),
                    ),
            )
            .child(
                label(format!("plugin-direct-scope:{id}"), direct.scope_line)
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(p.secondary),
            )
            .when_some(direct.items_line, |row, items| {
                row.child(
                    label(format!("plugin-direct-items:{id}"), items)
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(p.muted),
                )
            })
            .when_some(direct.granted_line, |row, granted| {
                row.child(
                    label(format!("plugin-direct-granted:{id}"), granted)
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(p.ink),
                )
            })
            .when(plugin.authorization_error.is_some(), |row| {
                row.child(
                    div()
                        .id(format!("plugin-auth-error:{id}"))
                        .role(Role::Alert)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .size_4()
                                .flex_shrink_0()
                                .text_color(p.danger_ink),
                        )
                        .child(
                            Label::new("无法读取权限记录，请刷新列表后重试。")
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(p.danger_ink)
                                .whitespace_normal(),
                        ),
                )
            })
            .when(self.developer_mode, |row| row.child(hid_line(info, p, cx)))
            .child(fingerprint_abbreviated(
                &format!("plugin-sha256:{id}"),
                &format!("plugin-copy-sha256:{id}"),
                "SHA-256",
                &info.content_sha256,
                p,
                cx,
            ))
            .when(source_update, |row| {
                row.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            label(format!("plugin-local-update:{id}"), "有更新")
                                .text_size(CAPTION)
                                .text_color(p.state_ink(p.accent)),
                        )
                        .child(
                            button(format!("plugin-local-update-link:{id}"), "查看更新")
                                .small()
                                .disabled(disabled)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.source_page.only_matches = false;
                                    view.source_page.section = sources::Section::Candidates;
                                    view.source_page.page = 0;
                                    view.switch_tab(PluginTab::Sources, cx);
                                    view.focus.focus(window, cx);
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(self.developer_mode, |actions| {
                        actions
                            .child(
                                button(format!("plugin-check:{id}"), "校验")
                                    .small()
                                    .disabled(disabled)
                                    .tooltip("离线检查插件与回调")
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.check(check_plugin.clone(), window, cx)
                                    })),
                            )
                            .child(
                                button(format!("plugin-test:{id}"), "运行离线测试")
                                    .small()
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.test(test_plugin.clone(), window, cx)
                                    })),
                            )
                            .child(
                                button(format!("plugin-rerun:{id}"), "重载并重跑上次测试")
                                    .small()
                                    .disabled(disabled || !remembered)
                                    .tooltip(if remembered {
                                        "校验当前包并使用上次选择的夹具测试"
                                    } else {
                                        "请先选择夹具运行一次离线测试"
                                    })
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.rerun(rerun_plugin.clone(), window, cx)
                                    })),
                            )
                    })
                    .when(direct.can_authorize, |row| {
                        row.child(
                            button(format!("plugin-direct:{id}"), direct.direct_button_label)
                                .small()
                                .track_focus(&direct_focus)
                                .disabled(disabled)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.choose_direct(&direct_plugin, window, cx);
                                })),
                        )
                    })
                    .when(direct.can_revoke, |row| {
                        row.child(
                            button(format!("plugin-revoke-all:{id}"), "撤销全部权限")
                                .small()
                                .danger_outline()
                                .track_focus(&revoke_focus)
                                .disabled(disabled)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.show(
                                        Screen::Permissions(
                                            Box::new(revoke_plugin.clone()),
                                            PermissionChange::RevokeAll,
                                        ),
                                        FocusTarget::RevokeAll(revoke_id.clone()),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                    })
                    .child({
                        let delete_target = FocusTarget::DeleteLoaded(delete_id.clone());
                        button(format!("plugin-delete:{id}"), "删除")
                            .small()
                            .danger_outline()
                            .track_focus(&self.target_focus(delete_target.clone(), cx))
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.show(
                                    Screen::Delete(file.clone(), Some(delete_id.clone())),
                                    delete_target.clone(),
                                    window,
                                    cx,
                                )
                            }))
                    }),
            )
    }

    fn rejected_row(
        &self,
        plugin: &RejectedPlugin,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let name = plugin.file.name().to_string_lossy().into_owned();
        let file = plugin.file.clone();
        let delete_id = plugin.info.as_ref().map(|info| info.plugin_id.clone());
        div()
            .id(format!("plugin-rejected:{name}"))
            .accessibility_id(format!("plugin-rejected:{name}"))
            .role(Role::Group)
            .aria_label(name.clone())
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(
                format!("plugin-rejected-name:{name}"),
                name.clone(),
                CARD_TITLE,
                cx,
            ))
            .child(
                div()
                    .id(format!("plugin-rejection-alert:{name}"))
                    .role(Role::Alert)
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .mt(px(2.))
                            .size_4()
                            .flex_shrink_0()
                            .text_color(p.danger_ink),
                    )
                    .child(
                        label(
                            format!("plugin-rejection:{name}"),
                            format!("无法加载。{}", plugins::load_error_message(plugin.error)),
                        )
                        .role(Role::Group)
                        .text_color(p.danger_ink),
                    ),
            )
            .when_some(plugin.info.as_ref(), |row, info| {
                row.child(metadata(info, p, cx))
                    .when(self.developer_mode, |row| row.child(hid_line(info, p, cx)))
                    .child(fingerprint_abbreviated(
                        &format!("plugin-rejected-sha256:{name}"),
                        &format!("plugin-rejected-copy-sha256:{name}"),
                        "SHA-256",
                        &info.content_sha256,
                        p,
                        cx,
                    ))
            })
            .when(plugin.info.is_none(), |row| {
                row.when_some(plugin.raw_sha256.as_deref(), |row, hash| {
                    row.child(fingerprint_abbreviated(
                        &format!("plugin-rejected-file-sha256:{name}"),
                        &format!("plugin-rejected-file-copy-sha256:{name}"),
                        "文件 SHA-256",
                        hash,
                        p,
                        cx,
                    ))
                })
            })
            .when(plugin.file.can_delete(), |row| {
                let delete_target = FocusTarget::DeleteRejected(name.clone());
                row.child(
                    div().flex().child(
                        button(format!("plugin-delete-rejected:{name}"), "删除")
                            .small()
                            .danger_outline()
                            .track_focus(&self.target_focus(delete_target.clone(), cx))
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.show(
                                    Screen::Delete(file.clone(), delete_id.clone()),
                                    delete_target.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
                )
            })
            .when(!plugin.file.can_delete(), |row| {
                row.child(help("请通过「打开目录」检查此文件。", p))
            })
    }

    fn import_preview(
        &self,
        review: &ImportReview,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = review.import();
        let info = preview.summary();
        let already = matches!(preview.disposition(), ImportDisposition::AlreadyImported);
        let replace = matches!(preview.disposition(), ImportDisposition::Replace { .. });
        let approved = review.clone();
        let source = match review {
            ImportReview::Source(preview) => Some(preview.source()),
            ImportReview::Local(_) => None,
        };
        decision(p)
            .child(heading(
                "plugin-import-preview",
                "导入预览",
                SECTION_TITLE,
                cx,
            ))
            .when_some(source, |section, source| {
                section.child(label(
                    "plugin-preview-source",
                    format!("来源：{}", source_view::source_name(source)),
                ))
            })
            .child(self.package_details(info, "plugin-preview", p, cx))
            .when(replace, |section| {
                section.child(warning(
                    "plugin-replacement-warning",
                    "将替换现有版本，替换后旧授权将失效并需重新授权。",
                    p,
                ))
            })
            .when(already, |section| {
                section.child(label(
                    "plugin-already-imported",
                    "已导入相同插件。现有插件和授权均已保留。",
                ))
            })
            .when(!already, |section| {
                section.child(help(
                    if source.is_some() {
                        "可离线使用。发布身份与设备权限无关，操控设备需要另行授权。"
                    } else {
                        "导入后可离线查看。操控设备需要另行授权。"
                    },
                    p,
                ))
            })
            .child(
                decision_actions()
                    .child(self.cancel(
                        "plugin-import-cancel",
                        if already { "完成" } else { "取消" },
                        cx,
                    ))
                    .when(!already, |actions| {
                        actions.child(
                            button(
                                "plugin-import-confirm",
                                if replace {
                                    "替换插件"
                                } else {
                                    "确认导入"
                                },
                            )
                            .primary()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.apply_import(approved.clone(), window, cx)
                                },
                            )),
                        )
                    }),
            )
    }

    fn permission_preview(
        &self,
        plugin: &ManagedPlugin,
        change: PermissionChange,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let plugin_to_change = plugin.clone();
        let (title, action, detail) = match change {
            PermissionChange::RevokeAll => (
                "撤销全部权限？",
                "撤销全部权限",
                "撤销后，此插件将无法检查设备状态或操控设备。",
            ),
        };
        decision(p)
            .child(heading(
                "plugin-permission-preview",
                title,
                SECTION_TITLE,
                cx,
            ))
            .child(self.package_details(&plugin.info, "plugin-permission", p, cx))
            .child(warning("plugin-permission-scope", detail, p))
            .child(
                decision_actions()
                    .child(self.cancel("plugin-permission-cancel", "取消", cx))
                    .child(
                        button("plugin-permission-confirm", action)
                            .danger()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.permission_change(plugin_to_change.clone(), change, window, cx)
                            })),
                    ),
            )
    }

    fn delete_preview(
        &self,
        file: &PluginFile,
        id: Option<String>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let file = file.clone();
        let name = file.name().to_string_lossy().into_owned();
        decision(p)
            .child(heading(
                "plugin-delete-preview",
                "删除此插件？",
                SECTION_TITLE,
                cx,
            ))
            .child(label("plugin-delete-file", name))
            .child(warning(
                "plugin-delete-warning",
                "将删除本机的插件文件并撤销其权限。要再次使用此插件，需重新导入和授权。",
                p,
            ))
            .child(
                decision_actions()
                    .child(self.cancel("plugin-delete-cancel", "取消", cx))
                    .child(
                        button("plugin-delete-confirm", "删除插件")
                            .danger()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.delete(file.clone(), id.clone(), window, cx)
                            })),
                    ),
            )
    }

    fn template_form(
        &self,
        form: &TemplateForm,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.busy.is_some();
        let field = |id: &'static str, label, state: &Entity<InputState>| {
            div()
                .id(id)
                .flex()
                .flex_col()
                .gap_1()
                .child(Label::new(label))
                .child(
                    Field::text(state)
                        .accessibility_id(id)
                        .aria_label(label)
                        .disabled(disabled),
                )
        };
        decision(p)
            .child(heading(
                "plugin-template-form",
                "新建插件模板",
                SECTION_TITLE,
                cx,
            ))
            .child(help(
                "在插件目录创建 .rgp.luau 模板和类型声明。生成后按注释填写 HID 字段及功能。",
                p,
            ))
            .child(field("plugin-template-name", "设备名称", &form.name))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("USB 厂商 ID（VID）")
                                    .text_size(BODY)
                                    .line_height(LH_BODY),
                            )
                            .child(
                                Field::text(&form.vid)
                                    .accessibility_id("plugin-template-vid")
                                    .aria_label("USB 厂商 ID（VID）")
                                    .mono()
                                    .disabled(disabled),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("USB 产品 ID（PID）")
                                    .text_size(BODY)
                                    .line_height(LH_BODY),
                            )
                            .child(
                                Field::text(&form.pid)
                                    .accessibility_id("plugin-template-pid")
                                    .aria_label("USB 产品 ID（PID）")
                                    .mono()
                                    .disabled(disabled),
                            ),
                    ),
            )
            .child(help("VID 和 PID 各填四位十六进制字符。", p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new("设备品类"))
                    .children(
                        ChoiceGroup::new(
                            "plugin-template-category",
                            "设备品类",
                            CATEGORIES
                                .iter()
                                .enumerate()
                                .map(|(i, (_, name))| Choice::new(*name, *name, i)),
                            form.category,
                        )
                        .disabled(disabled)
                        .radio(
                            Arrows::Select,
                            cx.listener(|view, &value, _, cx| {
                                if let Some(Screen::Template(form)) = &mut view.screen {
                                    form.category = value;
                                    cx.notify();
                                }
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new("供电方式"))
                    .children(
                        ChoiceGroup::new(
                            "plugin-template-power",
                            "供电方式",
                            POWER_SOURCES
                                .iter()
                                .enumerate()
                                .map(|(i, (_, name))| Choice::new(*name, *name, i)),
                            form.power,
                        )
                        .disabled(disabled)
                        .radio(
                            Arrows::Select,
                            cx.listener(|view, &value, _, cx| {
                                if let Some(Screen::Template(form)) = &mut view.screen {
                                    form.power = value;
                                    cx.notify();
                                }
                            }),
                        ),
                    ),
            )
            .child(
                decision_actions()
                    .child(
                        button("plugin-template-cancel", "取消")
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, window, cx| view.back(window, cx))),
                    )
                    .child(
                        button("plugin-template-confirm", "生成模板")
                            .primary()
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.create_template(window, cx)),
                            ),
                    ),
            )
    }

    fn cancel(&self, id: &'static str, title: &'static str, cx: &mut Context<Self>) -> Button {
        button(id, title)
            .track_focus(&self.cancel_focus)
            .disabled(self.busy.is_some())
            .on_click(cx.listener(|view, _, window, cx| view.back(window, cx)))
    }

    fn package_details(
        &self,
        info: &PluginInfo,
        prefix: &str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let features = info
            .capabilities
            .iter()
            .map(|&id| text::capability(id).to_owned())
            .chain(info.custom_setting_labels.iter().cloned())
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                label(format!("{prefix}-name"), info.name.clone())
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(metadata(info, p, cx))
            .child(
                div()
                    .id(format!("{prefix}-target"))
                    .accessibility_id(format!("{prefix}-target"))
                    .role(Role::Label)
                    .aria_label(hid_description(info))
                    .aria_value(hid_description(info))
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .whitespace_normal()
                    .child(mixed_telemetry_text(hid_description(info), p.muted, cx)),
            )
            .when(!features.is_empty(), |details| {
                details.child(label(
                    format!("{prefix}-features"),
                    format!("支持的功能：{}", features.join("、")),
                ))
            })
            .child(fingerprint_full(
                &format!("{prefix}-sha256"),
                &format!("{prefix}-copy-sha256"),
                "SHA-256",
                &info.content_sha256,
                p,
                cx,
            ))
    }
}

fn metadata(info: &PluginInfo, p: Palette, cx: &App) -> impl IntoElement {
    let pair = |id: String, prefix: &'static str, value: String| {
        let spoken = format!("{prefix} {value}");
        div()
            .id(id)
            .role(Role::Label)
            .aria_value(spoken)
            .flex()
            .items_center()
            .gap_1()
            .text_size(CAPTION)
            .line_height(LH_CAPTION)
            .text_color(p.muted)
            .child(div().font(theme::ui_font(cx)).child(prefix))
            .child(div().font(theme::mono_font(cx)).child(value))
    };
    let target_code = format!("{:04X}:{:04X}", info.vendor_id, info.product_id);
    let target_conn = text::connection_label(info.connection);
    let target_spoken = format!("目标设备 {target_code} · {target_conn}");
    div()
        .flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_1()
        .child(pair(
            format!("plugin-meta-version:{}", info.plugin_id),
            "发行版本",
            info.distribution_version.clone(),
        ))
        .child(
            div()
                .id(format!("plugin-meta-target:{}", info.plugin_id))
                .role(Role::Label)
                .aria_value(target_spoken)
                .flex()
                .items_center()
                .gap_1()
                .text_size(CAPTION)
                .line_height(LH_CAPTION)
                .text_color(p.muted)
                .child(div().font(theme::ui_font(cx)).child("目标设备"))
                .child(div().font(theme::mono_font(cx)).child(target_code))
                .child(
                    div()
                        .font(theme::ui_font(cx))
                        .child(format!("· {target_conn}")),
                ),
        )
        .child(pair(
            format!("plugin-meta-id:{}", info.plugin_id),
            "插件 ID",
            info.plugin_id.clone(),
        ))
}

fn hid_line(info: &PluginInfo, p: Palette, cx: &App) -> impl IntoElement {
    let text = hid_description(info);
    div()
        .id(format!("plugin-meta-hid:{}", info.plugin_id))
        .role(Role::Label)
        .aria_value(text.clone())
        .text_size(CAPTION)
        .line_height(LH_CAPTION)
        .whitespace_normal()
        .child(mixed_telemetry_text(text, p.muted, cx))
}

fn hid_description(info: &PluginInfo) -> String {
    let hid = info.hid;
    format!(
        "HID 接口 {:02X} · UsagePage {:04X} / Usage {:04X} · 输入报告 ID {:02X} / {} 字节 · 输出报告 ID {:02X} / {} 字节",
        hid.interface,
        hid.usage_page,
        hid.usage,
        hid.input_report_id,
        hid.input_bytes,
        hid.output_report_id,
        hid.output_bytes,
    )
}

pub(super) fn abbreviate_sha256(hash: &str) -> String {
    if hash.is_ascii() && hash.len() > 20 {
        format!("{}…{}", &hash[..8], &hash[hash.len() - 8..])
    } else {
        hash.to_owned()
    }
}

fn fingerprint_abbreviated(
    id: &str,
    copy_id: &str,
    label_text: &'static str,
    hash: &str,
    p: Palette,
    cx: &Context<PluginManagement>,
) -> impl IntoElement {
    let short = abbreviate_sha256(hash);
    let copied = hash.to_owned();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(help(label_text, p))
        .child(
            div()
                .id(id.to_owned())
                .accessibility_id(id.to_owned())
                .role(Role::Label)
                .aria_label(short.clone())
                .aria_value(short.clone())
                .aria_description("缩略 SHA-256 指纹，可一键复制完整 64 字符")
                .font(theme::mono_font(cx))
                .text_size(CAPTION)
                .text_color(p.muted)
                .child(short),
        )
        .child(
            button(copy_id.to_owned(), "复制")
                .small()
                .icon(IconName::Copy)
                .accessibility_label("复制完整 SHA-256 指纹")
                .tooltip("复制完整 64 位 SHA-256")
                .on_click(cx.listener(move |view, _, _, cx| view.copy_fingerprint(&copied, cx))),
        )
}

fn fingerprint_full(
    id: &str,
    copy_id: &str,
    label_text: &'static str,
    hash: &str,
    p: Palette,
    cx: &Context<PluginManagement>,
) -> impl IntoElement {
    let copied = hash.to_owned();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(help(label_text, p))
                .child(
                    button(copy_id.to_owned(), "复制")
                        .small()
                        .icon(IconName::Copy)
                        .accessibility_label("复制完整 SHA-256 指纹")
                        .tooltip("复制完整 64 位 SHA-256")
                        .on_click(
                            cx.listener(move |view, _, _, cx| view.copy_fingerprint(&copied, cx)),
                        ),
                ),
        )
        .child(
            div()
                .id(id.to_owned())
                .accessibility_id(id.to_owned())
                .role(Role::Label)
                .aria_label(hash.to_owned())
                .aria_description("完整 64 位 SHA-256 校验值")
                .aria_value(hash.to_owned())
                .flex()
                .flex_wrap()
                .gap_x_1()
                .rounded(RADIUS_CONTROL)
                .border_1()
                .border_color(p.border)
                .bg(p.well)
                .px_2()
                .py_1()
                .font(theme::mono_font(cx))
                .text_size(CAPTION)
                .text_color(p.ink)
                .children(hash.as_bytes().chunks(32).map(|chunk| {
                    div().child(
                        std::str::from_utf8(chunk)
                            .expect("ASCII fingerprint")
                            .to_owned(),
                    )
                })),
        )
}

impl Feedback {
    fn render(&self, p: Palette, cx: &mut Context<PluginManagement>) -> impl IntoElement {
        let tone = if self.error {
            NoticeTone::Danger
        } else {
            NoticeTone::Online
        };
        let paint = tone.paint(p);
        div()
            .id("plugin-result-banner")
            .when(self.error, |d| d.role(Role::Alert))
            .w_full()
            .flex()
            .items_start()
            .gap_3()
            .bg(paint.fill)
            .rounded(RADIUS_SHARP)
            .border_1()
            .border_color(paint.border)
            .px_4()
            .py_3()
            .child(
                Icon::new(if self.error {
                    IconName::CircleAlert
                } else {
                    IconName::CircleCheck
                })
                .mt(px(2.))
                .size_4()
                .flex_shrink_0()
                .text_color(paint.icon),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        heading("plugin-result-title", self.title, BODY, cx)
                            .font(theme::ui_font(cx))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(paint.title)
                            .line_height(LH_BODY)
                            .max_w(px(680.)),
                    )
                    .when(!self.detail.is_empty(), |column| {
                        let detail: SharedString = self.detail.clone().into();
                        column.child(
                            div()
                                .id("plugin-result-detail")
                                .accessibility_id("plugin-result-detail")
                                .role(Role::Label)
                                .aria_label(detail.clone())
                                .aria_value(detail.clone())
                                .max_h(px(120.))
                                .max_w(px(680.))
                                .overflow_y_scroll()
                                .whitespace_normal()
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .child(mixed_telemetry_text(detail, paint.detail, cx)),
                        )
                    }),
            )
            .child(
                button("dismiss-plugin-result", "")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .accessibility_label("关闭插件操作提示")
                    .tooltip("关闭提示")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.feedback = None;
                        cx.notify();
                    })),
            )
    }
}

fn button(id: impl Into<SharedString>, title: &'static str) -> Button {
    let id = id.into();
    Button::new(id.clone()).accessibility_id(id).label(title)
}

fn label(id: impl Into<SharedString>, value: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    let value = value.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(value.clone())
        .aria_value(value.clone())
        .whitespace_normal()
        .line_height(LH_BODY)
        .child(value)
}

fn heading(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    size: Pixels,
    cx: &App,
) -> Stateful<Div> {
    let id = id.into();
    let title = title.into();
    let line_height = if size == PAGE_TITLE {
        LH_PAGE_TITLE
    } else if size == SECTION_TITLE {
        LH_SECTION_TITLE
    } else if size == CARD_TITLE {
        LH_CARD_TITLE
    } else {
        LH_BODY
    };
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(title.clone())
        .font(theme::display_font(cx))
        .whitespace_normal()
        .text_size(size)
        .line_height(line_height)
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn help(value: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .max_w(px(680.))
        .text_color(p.muted)
        .text_size(CAPTION)
        .line_height(LH_CAPTION)
        .whitespace_normal()
        .child(value.into())
}

fn warning(id: &'static str, detail: impl Into<SharedString>, p: Palette) -> impl IntoElement {
    let paint = NoticeTone::Warning.paint(p);
    div()
        .id(format!("{id}-alert"))
        .role(Role::Alert)
        .flex()
        .items_start()
        .gap_2()
        .rounded(RADIUS_SHARP)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .px_4()
        .py_3()
        .child(
            Icon::new(IconName::TriangleAlert)
                .mt(px(2.))
                .size_4()
                .flex_shrink_0()
                .text_color(paint.icon),
        )
        .child(
            label(id, detail)
                .role(Role::Group)
                .max_w(px(680.))
                .text_size(BODY)
                .line_height(LH_BODY)
                .text_color(paint.detail)
                .min_w_0(),
        )
}

fn surface(p: Palette) -> Div {
    div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .child(chamfer_backdrop(
            p.panel_background(),
            p.border,
            RADIUS_CHAMFER,
            p,
        ))
}

fn row(divider: bool, p: Palette) -> Div {
    div()
        .px_4()
        .py_3()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_1()
        .when(divider, |row| row.border_b_1().border_color(p.border))
}

fn decision(p: Palette) -> Div {
    surface(p).px_4().py_4().gap_3()
}

fn decision_actions() -> Div {
    div().flex().flex_wrap().justify_end().gap_2().pt_1()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DirectStatusTone {
    Neutral,
    Accent,
    Positive,
    Warning,
}

impl DirectStatusTone {
    pub(super) fn ink(self, p: Palette) -> Hsla {
        match self {
            Self::Neutral => p.muted,
            Self::Accent => p.state_ink(p.accent),
            Self::Positive => p.state_ink(p.online),
            Self::Warning => p.state_ink(p.warning),
        }
    }
}

struct DirectCardSummary {
    status: &'static str,
    status_tone: DirectStatusTone,
    scope_line: String,
    items_line: Option<String>,
    granted_line: Option<String>,
    can_authorize: bool,
    can_revoke: bool,
    direct_button_label: &'static str,
}

impl DirectCardSummary {
    fn from_plugin(plugin: &ManagedPlugin) -> Self {
        let direct_authorized = text::plugin_permissions(plugin.direct_permissions);
        let direct_available = text::plugin_permissions(plugin.direct_available);
        let has_direct = !direct_authorized.is_empty();
        let (status, status_tone) = if plugin.authorization_error.is_some() {
            ("授权状态不可用", DirectStatusTone::Warning)
        } else if direct_available.is_empty() {
            ("仅供离线验证", DirectStatusTone::Neutral)
        } else if direct_authorized.is_empty() {
            ("待授权", DirectStatusTone::Neutral)
        } else if direct_available == direct_authorized {
            ("已授权", DirectStatusTone::Positive)
        } else {
            ("部分已授权", DirectStatusTone::Accent)
        };
        let scope_line = if direct_available.is_empty() {
            "仅支持离线验证，无实机控制操作".to_owned()
        } else {
            format!("可授权操作：{}", direct_available.join("、"))
        };
        let items = direct_consent::scope_items(
            plugin.direct_available,
            &plugin.direct_settings,
            &plugin.direct_custom_settings,
            "后台只读",
        );
        let items_line = (!items.is_empty()).then(|| format!("适用范围：{}", items.join("；")));
        let granted_line = has_direct.then(|| format!("已允许：{}", direct_authorized.join("、")));
        Self {
            status,
            status_tone,
            scope_line,
            items_line,
            granted_line,
            can_authorize: !direct_available.is_empty(),
            can_revoke: has_direct,
            direct_button_label: if has_direct {
                "管理权限"
            } else {
                "允许操控设备"
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DirectCardSummary, DirectStatusTone, LOCAL_LIST_SECTIONS, LocalListSection,
        abbreviate_sha256,
    };
    use rigpanel_platform::{
        CapabilityError, CapabilityId, Connection, ControlPermissions, CustomSettingKey,
        DirectCustomSetting, DirectSetting, GrantClass, HidCollectionSpec,
        plugin_management::{ManagedPlugin, PluginFile, PluginInfo, PluginPermissions},
    };

    fn sample_plugin(available: PluginPermissions, granted: PluginPermissions) -> ManagedPlugin {
        ManagedPlugin {
            file: PluginFile::fixture("sample.rgp.luau"),
            info: PluginInfo {
                name: "Sample".into(),
                plugin_id: "example.sample".into(),
                distribution_version: "0.1.0".into(),
                vendor_id: 0x3302,
                product_id: 0x4322,
                connection: Connection::UsbTypeC,
                all_matches: vec![rigpanel_platform::ExternalMatch::new(
                    0x3302,
                    0x4322,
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
                capabilities: vec![CapabilityId::AudioPeq],
                custom_setting_labels: Vec::new(),
                content_sha256: "a".repeat(64),
            },
            distribution_source: None,
            direct_permissions: granted,
            direct_available: available,
            direct_settings: vec![DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            }],
            direct_custom_settings: Vec::new(),
            authorization_error: None,
        }
    }

    #[test]
    fn card_summary_reflects_direct_scope_and_grant_state() {
        let mut offline = sample_plugin(PluginPermissions::default(), PluginPermissions::default());
        offline.direct_settings.clear();
        let offline_summary = DirectCardSummary::from_plugin(&offline);
        assert_eq!(offline_summary.status, "仅供离线验证");
        assert_eq!(offline_summary.scope_line, "仅支持离线验证，无实机控制操作");
        assert_eq!(offline_summary.items_line, None);
        assert_eq!(offline_summary.granted_line, None);
        assert!(!offline_summary.can_authorize);
        assert!(!offline_summary.can_revoke);

        let available = PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: true,
        };
        let mut pending = sample_plugin(available, PluginPermissions::default());
        pending.direct_custom_settings.push(DirectCustomSetting {
            key: CustomSettingKey {
                plugin_id: "example.sample".into(),
                id: "led_mode".into(),
            },
            label: "灯光模式".into(),
            write: Some(GrantClass::Adjust),
        });
        let pending_summary = DirectCardSummary::from_plugin(&pending);
        assert_eq!(pending_summary.status, "待授权");
        assert_eq!(
            pending_summary.scope_line,
            "可授权操作：检查设备状态、读取设备设置、后台读取电量、保存设置到设备"
        );
        assert_eq!(
            pending_summary.items_line.as_deref(),
            Some(
                "适用范围：固件版本 · 状态检查；均衡器 · 读取、板载保存；灯光模式 · 读取、调节；设备电量 · 后台只读"
            )
        );
        assert_eq!(pending_summary.direct_button_label, "允许操控设备");
        assert!(pending_summary.can_authorize);
        assert!(!pending_summary.can_revoke);

        let partial = sample_plugin(
            available,
            PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    read: true,
                    adjust: false,
                    onboard: false,
                },
                background_battery: false,
            },
        );
        let partial_summary = DirectCardSummary::from_plugin(&partial);
        assert_eq!(partial_summary.status, "部分已授权");
        assert_eq!(
            partial_summary.granted_line.as_deref(),
            Some("已允许：读取设备设置")
        );
        assert_eq!(partial_summary.direct_button_label, "管理权限");
        assert!(partial_summary.can_revoke);

        let full = sample_plugin(available, available);
        assert_eq!(DirectCardSummary::from_plugin(&full).status, "已授权");

        let mut errored = partial;
        errored.authorization_error = Some(CapabilityError::PermissionDenied);
        assert_eq!(
            DirectCardSummary::from_plugin(&errored).status,
            "授权状态不可用"
        );
    }

    #[test]
    fn abbreviate_sha256_formats_64_char_digest_and_preserves_short_inputs() {
        let digest = "9c98c70f1d1ce9221f42e0c24950531eff1716a3d174637fcf93a270efe069a7";
        let short = abbreviate_sha256(digest);
        assert_eq!(short, "9c98c70f…efe069a7");
        assert_eq!(short.chars().count(), 17);
        assert_eq!(abbreviate_sha256("abcd1234"), "abcd1234");
        assert_eq!(abbreviate_sha256(&"a".repeat(20)), "a".repeat(20));
    }

    #[test]
    fn local_list_places_plugins_first_and_debug_output_last() {
        assert_eq!(
            LOCAL_LIST_SECTIONS,
            [LocalListSection::External, LocalListSection::DebugOutput]
        );
    }

    #[test]
    fn card_summary_status_tone_maps_each_single_track_direct_state() {
        let available = PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: true,
            },
            background_battery: false,
        };
        let offline = sample_plugin(PluginPermissions::default(), PluginPermissions::default());
        assert_eq!(
            DirectCardSummary::from_plugin(&offline).status_tone,
            DirectStatusTone::Neutral
        );

        let pending = sample_plugin(available, PluginPermissions::default());
        assert_eq!(
            DirectCardSummary::from_plugin(&pending).status_tone,
            DirectStatusTone::Neutral
        );

        let partial = sample_plugin(
            available,
            PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    read: true,
                    adjust: false,
                    onboard: false,
                },
                background_battery: false,
            },
        );
        assert_eq!(
            DirectCardSummary::from_plugin(&partial).status_tone,
            DirectStatusTone::Accent
        );

        let full = sample_plugin(available, available);
        assert_eq!(
            DirectCardSummary::from_plugin(&full).status_tone,
            DirectStatusTone::Positive
        );

        let mut errored = partial;
        errored.authorization_error = Some(CapabilityError::PermissionDenied);
        assert_eq!(
            DirectCardSummary::from_plugin(&errored).status_tone,
            DirectStatusTone::Warning
        );
    }
}
