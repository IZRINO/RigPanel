use gpui_kit::{
    component::{
        Disableable, Icon, IconName, Sizable,
        button::*,
        input::{Input, InputState},
        label::Label,
        radio::{Radio, RadioGroup},
    },
    prelude::*,
};
use rigpanel_platform::plugin_management::{PluginInfo, RejectedPlugin};

use crate::{
    panel::content_width,
    theme::{
        self, BODY, CAPTION, CARD_TITLE, PAGE_TITLE, Palette, RADIUS_MD, RADIUS_XS, SECTION_TITLE,
    },
};

use super::*;

mod source_view;

impl Render for PluginManagement {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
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
            .bg(p.canvas)
            .text_color(p.ink)
            .font(theme::ui_font(cx))
            .text_size(BODY)
            .child(
                page_width()
                    .pt_5()
                    .pb_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                button("back-from-plugin-management", "返回")
                                    .icon(IconName::ArrowLeft)
                                    .tooltip(if listing {
                                        "返回我的设备 (Esc)"
                                    } else {
                                        "返回插件列表 (Esc)"
                                    })
                                    .disabled(disabled)
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.back(window, cx)),
                                    ),
                            )
                            .child(heading("plugin-management-title", "插件管理", PAGE_TITLE)),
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
                                .child(
                                    button("plugin-template", "新建模板")
                                        .disabled(disabled)
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            let form = TemplateForm::new(window, cx);
                                            view.show(Screen::Template(form), window, cx);
                                        })),
                                )
                                .child(
                                    button("plugin-import", "导入插件")
                                        .primary()
                                        .track_focus(&self.import_focus)
                                        .disabled(disabled)
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.choose_import(window, cx)
                                        })),
                                ),
                        )
                    }),
            )
            .when(listing, |root| root.child(self.plugin_tabs(p, cx)))
            .when_some(self.busy, |root, pending| {
                root.child(
                    page_width().pb_2().flex_shrink_0().child(
                        label("plugin-status", pending)
                            .text_color(p.muted)
                            .text_size(CAPTION),
                    ),
                )
            })
            .when_some(self.feedback.as_ref(), |root, feedback| {
                root.child(
                    page_width()
                        .pb_2()
                        .flex_shrink_0()
                        .child(feedback.render(p, cx)),
                )
            })
            .when(
                listing && self.tab == PluginTab::Sources && self.sources.read(cx).is_downloading(),
                |root| root.child(self.source_download_status(p, cx)),
            )
            .child(
                div()
                    .id(if listing {
                        if self.tab == PluginTab::Local {
                            "plugin-list-scroll"
                        } else if self.source_page.section == sources::Section::Candidates {
                            "plugin-candidates-scroll"
                        } else {
                            "plugin-sources-scroll"
                        }
                    } else {
                        "plugin-decision-scroll"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        page_width().pt_2().pb_6().child(match &self.screen {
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

impl PluginManagement {
    fn list(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.busy.is_some();
        let list = self.results.as_ref();
        let mut external = surface(p);
        if let Some(list) = list {
            if let Some(error) = list.scan_error {
                external = external.child(
                    label(
                        "plugin-scan-error",
                        format!("未能扫描插件目录。{}", plugins::load_error_message(error)),
                    )
                    .px_4()
                    .py_3()
                    .text_color(p.state_ink(p.danger)),
                );
            } else if list.external.is_empty() && list.rejected.is_empty() {
                external = external.child(
                    div()
                        .px_4()
                        .py_4()
                        .child(Label::new("还没有外部插件").font_weight(FontWeight::SEMIBOLD))
                        .child(help(
                            "可导入 .rgp.luau 或 .rgp 文件。操控设备需要另行授权。",
                            p,
                        )),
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
            external = external.child(div().h(px(76.)).bg(p.raised));
        } else {
            external = external.child(
                label(
                    "plugin-list-unavailable",
                    "插件列表不可用，请刷新列表重试。",
                )
                .px_4()
                .py_4(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.debug_output.clone())
            .child(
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
                            .child(heading("plugin-external", "外部插件", SECTION_TITLE))
                            .child(
                                button("plugin-list-refresh", "刷新列表")
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .disabled(disabled)
                                    .tooltip("重新读取插件目录 (F5)")
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.reload(window, cx)),
                                    ),
                            ),
                    )
                    .child(external),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading("plugin-bundled", "随附插件", SECTION_TITLE))
                    .child(surface(p).children(list.into_iter().flat_map(|list| {
                        list.bundled.iter().enumerate().map(|(index, plugin)| {
                            row(index + 1 < list.bundled.len(), p)
                                .child(heading(
                                    format!("plugin-bundled:{}", plugin.plugin_id),
                                    plugin.name.clone(),
                                    CARD_TITLE,
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_x_4()
                                        .gap_y_1()
                                        .child(help(
                                            format!("发行版本 {}", plugin.distribution_version),
                                            p,
                                        ))
                                        .child(help(
                                            format!(
                                                "目标设备 {:04X}:{:04X}",
                                                plugin.vendor_id, plugin.product_id
                                            ),
                                            p,
                                        ))
                                        .child(help(format!("插件 ID  {}", plugin.plugin_id), p)),
                                )
                        })
                    }))),
            )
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
        let authorized = text::plugin_permissions(plugin.permissions);
        let available = text::plugin_permissions(plugin.available);
        let direct_authorized = text::plugin_permissions(plugin.direct_permissions);
        let direct_available = text::plugin_permissions(plugin.direct_available);
        let has_direct = !direct_authorized.is_empty();
        let status = if plugin.authorization_error.is_some() {
            "授权状态不可用"
        } else if available.is_empty() && direct_available.is_empty() {
            "仅供离线验证"
        } else if authorized.is_empty() && direct_authorized.is_empty() {
            "待授权"
        } else if available == authorized && direct_available == direct_authorized {
            "已授权"
        } else {
            "部分已授权"
        };
        let with_permissions = |change| {
            let plugin = plugin.clone();
            cx.listener(move |view, _, window, cx| {
                view.show(Screen::Permissions(plugin.clone(), change), window, cx)
            })
        };
        let check_plugin = plugin.clone();
        let test_plugin = plugin.clone();
        let rerun_plugin = plugin.clone();
        let direct_plugin = plugin.clone();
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
                    .child(heading(
                        format!("plugin-name:{id}"),
                        info.name.clone(),
                        CARD_TITLE,
                    ))
                    .child(
                        label(
                            format!("plugin-permissions:{id}"),
                            format!("已加载 · {status}"),
                        )
                        .text_size(CAPTION)
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(RADIUS_XS)
                        .bg(p.raised)
                        .text_color(p.muted),
                    ),
            )
            .child(metadata(info, p))
            .child(
                label(
                    format!("plugin-installed-source:{id}"),
                    format!("分发来源：{distribution}"),
                )
                .text_size(CAPTION)
                .text_color(p.muted),
            )
            .child(help(hid_description(info), p))
            .child(fingerprint(
                &format!("plugin-sha256:{id}"),
                &format!("plugin-copy-sha256:{id}"),
                "SHA-256",
                &info.content_sha256,
                p,
                cx,
            ))
            .when(!authorized.is_empty(), |row| {
                row.child(help(
                    format!("已核验协议 · 已允许：{}", authorized.join("、")),
                    p,
                ))
            })
            .when(has_direct, |row| {
                row.child(
                    label(
                        format!("plugin-direct-granted:{id}"),
                        format!("社区直通 · 已允许：{}", direct_authorized.join("、")),
                    )
                    .text_size(CAPTION)
                    .text_color(p.muted),
                )
            })
            .when(plugin.authorization_error.is_some(), |row| {
                row.child(help("无法读取权限记录，请刷新列表后重试。", p))
            })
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
                                .ghost()
                                .disabled(disabled)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.source_page.only_matches = false;
                                    view.source_page.section = sources::Section::Candidates;
                                    view.source_page.page = 0;
                                    view.switch_tab(PluginTab::Sources, window, cx);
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
                    .when(!available.is_empty() && available != authorized, |row| {
                        row.child(
                            button(format!("plugin-authorize:{id}"), "授权")
                                .small()
                                .disabled(disabled)
                                .on_click(with_permissions(PermissionChange::Allow)),
                        )
                    })
                    .when(plugin.permissions.settings != Default::default(), |row| {
                        row.child(
                            button(format!("plugin-revoke-settings:{id}"), "撤销已核验设置权限")
                                .small()
                                .disabled(disabled)
                                .on_click(with_permissions(PermissionChange::RevokeSettings)),
                        )
                    })
                    .when(!direct_available.is_empty(), |row| {
                        row.child(
                            button(
                                format!("plugin-direct:{id}"),
                                if has_direct {
                                    "管理社区直通权限"
                                } else {
                                    "授权社区直通"
                                },
                            )
                            .small()
                            .disabled(disabled)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.choose_direct(&direct_plugin, window, cx);
                                },
                            )),
                        )
                    })
                    .when(!authorized.is_empty() || has_direct, |row| {
                        row.child(
                            button(format!("plugin-revoke-all:{id}"), "完整撤销")
                                .small()
                                .disabled(disabled)
                                .on_click(with_permissions(PermissionChange::RevokeAll)),
                        )
                    })
                    .child(
                        button(format!("plugin-delete:{id}"), "删除")
                            .small()
                            .ghost()
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.show(
                                    Screen::Delete(file.clone(), Some(delete_id.clone())),
                                    window,
                                    cx,
                                )
                            })),
                    ),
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
            ))
            .child(
                label(
                    format!("plugin-rejection:{name}"),
                    format!("无法加载。{}", plugins::load_error_message(plugin.error)),
                )
                .role(Role::Group)
                .text_color(p.state_ink(p.danger)),
            )
            .when_some(plugin.info.as_ref(), |row, info| {
                row.child(metadata(info, p))
                    .child(help(hid_description(info), p))
                    .child(fingerprint(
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
                    row.child(fingerprint(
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
                row.child(
                    div().flex().child(
                        button(format!("plugin-delete-rejected:{name}"), "删除")
                            .small()
                            .ghost()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.show(
                                    Screen::Delete(file.clone(), delete_id.clone()),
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
            .child(heading("plugin-import-preview", "导入预览", SECTION_TITLE))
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
                        "导入后可离线校验。操控设备需要另行授权。"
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
            PermissionChange::Allow => (
                "确认插件权限",
                "允许所列操作",
                format!(
                    "本次允许：{}。",
                    text::plugin_permissions(plugin.available).join("、")
                ),
            ),
            PermissionChange::RevokeSettings => (
                "撤销设置权限？",
                "撤销设置权限",
                if plugin.permissions.inspect {
                    "撤销后仍可检查设备状态。".into()
                } else {
                    "撤销后此插件将无法读取或修改设置。".into()
                },
            ),
            PermissionChange::RevokeAll => (
                "撤销全部权限？",
                "完整撤销",
                "撤销后，此插件将无法检查设备状态或操控设备。".into(),
            ),
        };
        decision(p)
            .child(heading("plugin-permission-preview", title, SECTION_TITLE))
            .child(self.package_details(&plugin.info, "plugin-permission", p, cx))
            .child(warning("plugin-permission-scope", detail, p))
            .child(
                decision_actions()
                    .child(self.cancel("plugin-permission-cancel", "取消", cx))
                    .child(
                        button("plugin-permission-confirm", action)
                            .primary()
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
        let field = |id, label, state: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Label::new(label))
                .child(
                    Input::new(state)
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
                    .child(div().flex_1().child(field(
                        "plugin-template-vid",
                        "USB 厂商 ID (VID)",
                        &form.vid,
                    )))
                    .child(div().flex_1().child(field(
                        "plugin-template-pid",
                        "USB 产品 ID (PID)",
                        &form.pid,
                    ))),
            )
            .child(help("VID 和 PID 各填四位十六进制字符。", p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new("设备品类"))
                    .child(
                        RadioGroup::horizontal("plugin-template-category")
                            .selected_index(Some(form.category))
                            .disabled(disabled)
                            .children(
                                CATEGORIES
                                    .iter()
                                    .map(|(_, name)| Radio::new(*name).label(*name)),
                            )
                            .on_change(cx.listener(|view, &value, _, cx| {
                                if let Some(Screen::Template(form)) = &mut view.screen {
                                    form.category = value;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new("供电方式"))
                    .child(
                        RadioGroup::horizontal("plugin-template-power")
                            .selected_index(Some(form.power))
                            .disabled(disabled)
                            .children(
                                POWER_SOURCES
                                    .iter()
                                    .map(|(_, name)| Radio::new(*name).label(*name)),
                            )
                            .on_change(cx.listener(|view, &value, _, cx| {
                                if let Some(Screen::Template(form)) = &mut view.screen {
                                    form.power = value;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                decision_actions()
                    .child(self.cancel("plugin-template-cancel", "取消", cx))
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
            .child(metadata(info, p))
            .child(label(format!("{prefix}-target"), hid_description(info)).text_color(p.muted))
            .when(!features.is_empty(), |details| {
                details.child(label(
                    format!("{prefix}-features"),
                    format!("插件声明的功能：{}", features.join("、")),
                ))
            })
            .child(fingerprint(
                &format!("{prefix}-sha256"),
                &format!("{prefix}-copy-sha256"),
                "SHA-256",
                &info.content_sha256,
                p,
                cx,
            ))
    }
}

fn metadata(info: &PluginInfo, p: Palette) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_1()
        .child(help(format!("发行版本 {}", info.distribution_version), p))
        .child(help(
            format!(
                "目标设备 {:04X}:{:04X} · {}",
                info.vendor_id,
                info.product_id,
                text::connection_label(info.connection),
            ),
            p,
        ))
        .child(help(format!("插件 ID  {}", info.plugin_id), p))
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

fn fingerprint(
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
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(help(label_text, p))
        .child(
            div()
                .id(id.to_owned())
                .accessibility_id(id.to_owned())
                .role(Role::Label)
                .aria_label(hash.to_owned())
                .aria_description("完整 SHA-256 指纹")
                .aria_value(hash.to_owned())
                .flex()
                .flex_wrap()
                .gap_x_1()
                .font(theme::mono_font(cx))
                .text_size(CAPTION)
                .children(hash.as_bytes().chunks(32).map(|chunk| {
                    div().child(
                        std::str::from_utf8(chunk)
                            .expect("ASCII fingerprint")
                            .to_owned(),
                    )
                })),
        )
        .child(
            button(copy_id.to_owned(), "复制")
                .small()
                .ghost()
                .icon(IconName::Copy)
                .accessibility_label("复制完整 SHA-256 指纹")
                .on_click(cx.listener(move |view, _, _, cx| view.copy_fingerprint(&copied, cx))),
        )
}

impl Feedback {
    fn render(&self, p: Palette, cx: &mut Context<PluginManagement>) -> impl IntoElement {
        div()
            .flex()
            .items_start()
            .gap_3()
            .bg(p.raised)
            .rounded(RADIUS_MD)
            .border_1()
            .border_color(p.border)
            .px_3()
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
                .text_color(if self.error { p.danger } else { p.online }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(heading("plugin-result-title", self.title, BODY))
                    .when(!self.detail.is_empty(), |column| {
                        column.child(
                            label("plugin-result-detail", self.detail.clone())
                                .max_h(px(110.))
                                .overflow_y_scroll()
                                .text_color(p.muted)
                                .text_size(CAPTION),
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

fn page_width() -> Div {
    content_width().max_w(px(1056.))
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
        .line_height(px(19.))
        .child(value)
}

fn heading(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    size: Pixels,
) -> impl IntoElement {
    let id = id.into();
    let title = title.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(title.clone())
        .whitespace_normal()
        .text_size(size)
        .line_height(size + px(5.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn help(value: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .text_color(p.muted)
        .text_size(CAPTION)
        .line_height(px(18.))
        .whitespace_normal()
        .child(value.into())
}

fn warning(id: &'static str, detail: impl Into<SharedString>, p: Palette) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap_2()
        .border_t_1()
        .border_color(p.border)
        .pt_3()
        .child(
            Icon::new(IconName::CircleAlert)
                .mt_1()
                .size_4()
                .flex_shrink_0()
                .text_color(p.warning),
        )
        .child(
            label(id, detail)
                .role(Role::Group)
                .text_color(p.state_ink(p.warning))
                .min_w_0(),
        )
}

fn surface(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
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
    surface(p).max_w(px(720.)).px_4().py_4().gap_3()
}

fn decision_actions() -> Div {
    div().flex().flex_wrap().justify_end().gap_2().pt_1()
}
