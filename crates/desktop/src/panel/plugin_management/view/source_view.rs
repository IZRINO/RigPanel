use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::{Selectable, checkbox::Checkbox};
use rigpanel_platform::plugin_sources::{
    Candidate, CandidateProblem, Catalog, SourceAction, SourceKind, SourceStatus,
    protocol::{Incompatibility, VerificationStatus},
};

use super::{super::sources::Section, *};

const PAGE_SIZE: usize = 16;

impl PluginManagement {
    pub(super) fn plugin_tabs(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        page_width()
            .flex()
            .flex_shrink_0()
            .gap_2()
            .pb_2()
            .mb_2()
            .border_b_1()
            .border_color(p.border)
            .children(
                [
                    ("plugin-local-tab", "本机插件", PluginTab::Local),
                    ("plugin-sources-tab", "插件源", PluginTab::Sources),
                ]
                .map(|(id, title, tab)| {
                    button(id, title)
                        .ghost()
                        .toggled(tab == self.tab)
                        .selected(tab == self.tab)
                        .disabled(self.busy.is_some())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.switch_tab(tab, window, cx);
                        }))
                }),
            )
    }

    pub(super) fn source_contents(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let catalog = self.sources.read(cx).catalog();
        let error = self.sources.read(cx).error().map(ToString::to_string);
        let section = self.source_page.section;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div().flex().gap_2().children(
                    [
                        ("plugin-source-catalog-tab", "候选插件", Section::Candidates),
                        ("plugin-source-settings-tab", "管理来源", Section::Settings),
                    ]
                    .map(|(id, title, target)| {
                        button(id, title)
                            .small()
                            .selected(section == target)
                            .toggled(section == target)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.source_page.section = target;
                                cx.notify();
                            }))
                    }),
                ),
            )
            .child(match (catalog.as_deref(), error) {
                (Some(catalog), _) if section == Section::Settings => {
                    self.source_settings(catalog, p, cx).into_any_element()
                }
                (Some(catalog), _) => self.candidate_catalog(catalog, p, cx).into_any_element(),
                (None, Some(error)) => surface(p)
                    .child(row(false, p).child(label(
                        "plugin-source-load-error",
                        format!("无法读取插件源。{error}"),
                    )))
                    .into_any_element(),
                (None, None) => surface(p)
                    .child(row(false, p).child(help("正在读取插件源目录…", p)))
                    .into_any_element(),
            })
    }

    fn source_settings(
        &self,
        catalog: &Catalog,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                    .child(heading(
                        "plugin-source-list-title",
                        "已配置的来源",
                        SECTION_TITLE,
                    ))
                    .child(
                        button("plugin-source-add", "添加插件源")
                            .primary()
                            .icon(IconName::Plus)
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.show_source_form(None, window, cx);
                            })),
                    ),
            )
            .child(surface(p).children(catalog.sources.iter().enumerate().map(
                |(index, source)| {
                    row(index + 1 < catalog.sources.len(), p)
                        .child(self.source_settings_row(source, p, cx))
                },
            )))
    }

    fn source_settings_row(
        &self,
        source: &SourceRow,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = source.id;
        let enabled = source.enabled;
        let snapshot = source.kind == SourceKind::Snapshot;
        let editable = matches!(
            source.kind,
            SourceKind::ThirdParty | SourceKind::OfficialMirror
        );
        let refreshing = self.sources.read(cx).is_refreshing(id);
        let refresh_error = self.sources.read(cx).refresh_error(id);
        let disabled = self.busy.is_some();
        let edit = source.clone();
        let remove = source.clone();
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
                    .child(heading(
                        format!("plugin-source-name:{id}"),
                        source_kind(source),
                        CARD_TITLE,
                    ))
                    .when(!snapshot, |row| {
                        row.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .child(
                                    button(
                                        format!("plugin-source-toggle:{id}"),
                                        if enabled { "停用" } else { "启用" },
                                    )
                                    .small()
                                    .accessibility_label(format!(
                                        "{}{}",
                                        if enabled { "停用" } else { "启用" },
                                        source_kind(source),
                                    ))
                                    .disabled(disabled)
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.change_source(
                                                SourceAction::SetEnabled {
                                                    id,
                                                    enabled: !enabled,
                                                },
                                                if enabled {
                                                    "插件源已停用"
                                                } else {
                                                    "插件源已启用"
                                                },
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    button(format!("plugin-source-refresh:{id}"), "刷新")
                                        .small()
                                        .ghost()
                                        .accessibility_label(format!("刷新{}", source_kind(source)))
                                        .icon(IconName::RefreshCw)
                                        .disabled(disabled || !enabled || refreshing)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.sources.update(cx, |service, cx| {
                                                service.refresh(id, cx);
                                            });
                                        })),
                                )
                                .when(editable, |controls| {
                                    controls
                                        .child(
                                            button(format!("plugin-source-edit:{id}"), "编辑")
                                                .small()
                                                .ghost()
                                                .accessibility_label(format!(
                                                    "编辑{}",
                                                    source_kind(source)
                                                ))
                                                .disabled(disabled)
                                                .on_click(cx.listener(
                                                    move |view, _, window, cx| {
                                                        view.show_source_form(
                                                            Some(&edit),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            button(format!("plugin-source-remove:{id}"), "移除")
                                                .small()
                                                .ghost()
                                                .accessibility_label(format!(
                                                    "移除{}",
                                                    source_kind(source)
                                                ))
                                                .disabled(disabled)
                                                .on_click(cx.listener(
                                                    move |view, _, window, cx| {
                                                        view.cancel_source_download(cx);
                                                        view.show(
                                                            Screen::RemoveSource(remove.clone()),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                }),
                        )
                    }),
            )
            .when_some(source.url.as_deref(), |row, url| {
                row.child(
                    label(format!("plugin-source-address:{id}"), display_address(url))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(CAPTION)
                        .text_color(p.muted),
                )
            })
            .child(
                label(
                    format!("plugin-source-status:{id}"),
                    source_health(source, refreshing, refresh_error),
                )
                .text_size(CAPTION)
                .text_color(
                    if matches!(source.status, SourceStatus::Failed(_) | SourceStatus::Stale) {
                        p.state_ink(p.warning)
                    } else {
                        p.muted
                    },
                ),
            )
    }

    fn candidate_catalog(
        &self,
        catalog: &Catalog,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut visible = catalog
            .candidates
            .iter()
            .map(|candidate| (candidate.matches(&self.source_page.connected), candidate))
            .filter(|(matches, _)| *matches || !self.source_page.only_matches)
            .collect::<Vec<_>>();
        visible.sort_by_key(|(matches, candidate)| {
            (!*matches, !candidate.update, &candidate.entry().plugin_id)
        });
        let count = visible.len();
        let pages = count.div_ceil(PAGE_SIZE).max(1);
        let page = self.source_page.page.min(pages - 1);
        let mut list = surface(p);
        if count == 0 {
            list = list.child(row(false, p).child(label(
                "plugin-candidates-empty",
                if self.source_page.only_matches {
                    "当前目录没有匹配已连接设备的插件"
                } else {
                    "当前没有可浏览的插件目录"
                },
            )));
        }
        for (index, (recommended, candidate)) in visible
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .enumerate()
        {
            let divider = index + 1 < PAGE_SIZE && page * PAGE_SIZE + index + 1 < count;
            list = list.child(row(divider, p).child(self.candidate_row(
                candidate,
                recommended,
                p,
                cx,
            )));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading(
                        "plugin-candidate-list-title",
                        "可选装的插件",
                        SECTION_TITLE,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Checkbox::new("plugin-local-device-filter")
                                    .accessibility_id("plugin-local-device-filter")
                                    .label("只看匹配的设备")
                                    .checked(self.source_page.only_matches)
                                    .on_change(cx.listener(|view, checked: &bool, _, cx| {
                                        view.source_page.only_matches = *checked;
                                        view.source_page.page = 0;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("plugin-refresh-devices", "刷新设备")
                                    .small()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(PluginManagementEvent::RefreshDevices);
                                    })),
                            ),
                    ),
            )
            .child(list)
            .when(pages > 1, |column| {
                column.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(label(
                            "plugin-source-page",
                            format!("{} / {pages}", page + 1),
                        ))
                        .child(
                            button("plugin-source-page-prev", "上一页")
                                .small()
                                .disabled(page == 0)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.source_page.page = page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("plugin-source-page-next", "下一页")
                                .small()
                                .disabled(page + 1 == pages)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.source_page.page = page + 1;
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    fn candidate_row(
        &self,
        candidate: &Candidate,
        recommended: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entry = candidate.entry();
        let source_id = candidate.source.id;
        let id = format!("{source_id}:{}:{}", entry.plugin_id, entry.version);
        let selection = candidate.selection.clone();
        let tag = match entry.verification_status {
            VerificationStatus::SourceDeclared => "来源声明",
            VerificationStatus::OfflineChecked => "离线检查通过",
            VerificationStatus::HardwareValidated => "实物已验（来源声明）",
        };
        let disabled = self.busy.is_some()
            || self.sources.read(cx).is_downloading()
            || candidate.problem.is_some();
        let action = if candidate.source.kind == SourceKind::Snapshot {
            "离线预览"
        } else {
            "下载并预览"
        };
        let cached = match &candidate.source.status {
            SourceStatus::Stale => " · 缓存已过刷新期",
            SourceStatus::Failed(_) => " · 使用上次可用目录",
            _ => "",
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(if candidate.problem.is_some() {
                                p.muted
                            } else {
                                p.ink
                            })
                            .child(heading(
                                format!("plugin-candidate:{id}"),
                                entry.device.clone(),
                                CARD_TITLE,
                            )),
                    )
                    .child(
                        button(format!("plugin-candidate-preview:{id}"), action)
                            .small()
                            .accessibility_label(format!(
                                "{action} · {} · {} · {}",
                                entry.short_name,
                                source_kind(&candidate.source),
                                entry.version,
                            ))
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.start_source_download(
                                    source_id,
                                    selection.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                label(
                    format!("plugin-candidate-source:{id}"),
                    source_name(&candidate.source),
                )
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(CAPTION)
                .text_color(p.muted),
            )
            .child(help(format!("版本 {} · {tag}{cached}", entry.version), p))
            .child(help(
                format!(
                    "{} · {:04X}:{:04X} · {}",
                    entry.plugin_id,
                    entry.device_match.vid,
                    entry.device_match.pid,
                    text::connection_label(entry.device_match.connection),
                ),
                p,
            ))
            .child(fingerprint(
                &format!("plugin-candidate-sha256:{id}"),
                &format!("plugin-candidate-copy:{id}"),
                "SHA-256",
                &entry.content_sha256,
                p,
                cx,
            ))
            .when(recommended, |row| {
                row.child(
                    label(format!("plugin-candidate-match:{id}"), "匹配已连接设备")
                        .text_size(CAPTION)
                        .text_color(p.state_ink(p.accent)),
                )
            })
            .when(candidate.update, |row| {
                row.child(
                    label(format!("plugin-candidate-update:{id}"), "有更新")
                        .text_size(CAPTION)
                        .text_color(p.state_ink(p.accent)),
                )
            })
            .when(candidate.conflict, |row| {
                row.child(
                    label(format!("plugin-candidate-conflict:{id}"), "同版指纹冲突")
                        .text_size(CAPTION)
                        .text_color(p.state_ink(p.warning)),
                )
            })
            .when_some(candidate.problem, |row, problem| {
                let detail = match problem {
                    CandidateProblem::Compatibility(Incompatibility::RequiresNewerHost) => {
                        format!("需要 RigPanel {} 或更新版本", entry.min_rigpanel_version)
                    }
                    CandidateProblem::Compatibility(Incompatibility::UnsupportedManifest) => {
                        format!("不支持包清单版本 {}", entry.schema_version)
                    }
                    _ => problem.to_string(),
                };
                row.child(
                    label(format!("plugin-candidate-unavailable:{id}"), detail)
                        .text_size(CAPTION)
                        .text_color(p.muted),
                )
            })
            .when_some(entry.evidence_url.as_ref(), |row, evidence| {
                let url = evidence.to_string();
                row.child(
                    div().flex().child(
                        button(format!("plugin-candidate-evidence:{id}"), "查看实物记录")
                            .small()
                            .ghost()
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
                )
            })
    }

    pub(super) fn source_form(
        &self,
        form: &SourceForm,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.busy.is_some();
        decision(p)
            .child(heading(
                "plugin-source-form-title",
                if form.id.is_some() {
                    "编辑插件源"
                } else {
                    "添加插件源"
                },
                SECTION_TITLE,
            ))
            .child(label(
                "plugin-source-url-label",
                "HTTPS 索引或 GitHub 仓库地址",
            ))
            .child(
                Input::new(&form.url)
                    .accessibility_id("plugin-source-url")
                    .aria_label("HTTPS 索引或 GitHub 仓库地址")
                    .disabled(disabled),
            )
            .child(
                Checkbox::new("plugin-source-official-mirror")
                    .accessibility_id("plugin-source-official-mirror")
                    .label("作为官方镜像（必须通过官方签名验证）")
                    .checked(form.official_mirror)
                    .disabled(disabled)
                    .on_change(cx.listener(|view, checked: &bool, _, cx| {
                        if let Some(Screen::SourceForm(form)) = &mut view.screen {
                            form.official_mirror = *checked;
                            cx.notify();
                        }
                    })),
            )
            .child(
                decision_actions()
                    .child(self.cancel("plugin-source-form-cancel", "取消", cx))
                    .child(
                        button("plugin-source-form-save", "保存插件源")
                            .primary()
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.save_source_form(window, cx);
                            })),
                    ),
            )
    }

    pub(super) fn source_remove(
        &self,
        source: &SourceRow,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = source.id;
        decision(p)
            .child(heading(
                "plugin-source-remove-title",
                "移除插件源？",
                SECTION_TITLE,
            ))
            .child(label("plugin-source-remove-name", source_name(source)))
            .child(warning(
                "plugin-source-remove-warning",
                "此来源将不再出现在目录中。已导入的插件与权限保持不变。",
                p,
            ))
            .child(
                decision_actions()
                    .child(self.cancel("plugin-source-remove-cancel", "取消", cx))
                    .child(
                        button("plugin-source-remove-confirm", "移除插件源")
                            .danger()
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.change_source(
                                    SourceAction::Remove { id },
                                    "插件源已移除",
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
    }

    pub(super) fn source_download_status(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pending = self
            .source_page
            .download
            .as_ref()
            .is_some_and(|download| !download.cancelled);
        page_width()
            .pb_2()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                label(
                    "plugin-source-download-status",
                    if pending {
                        "正在检查所选制品…"
                    } else {
                        "已取消预览；正在结束上次下载…"
                    },
                )
                .text_color(p.muted),
            )
            .when(pending, |row| {
                row.child(
                    button("plugin-source-download-cancel", "取消预览")
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.cancel_source_download(cx))),
                )
            })
    }
}

pub(super) fn distribution_kind(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Official => "官方源",
        SourceKind::OfficialMirror => "官方镜像",
        SourceKind::ThirdParty => "第三方源",
        SourceKind::Snapshot => "安装包离线快照",
    }
}

fn source_kind(source: &SourceRow) -> String {
    let title = distribution_kind(source.kind);
    if matches!(
        source.kind,
        SourceKind::OfficialMirror | SourceKind::ThirdParty
    ) {
        format!("{title} {}", source.id)
    } else {
        title.into()
    }
}

fn display_address(url: &str) -> String {
    let url = url.split_once('?').map_or(url, |(address, _)| address);
    if url.chars().count() > 84 {
        format!("{}…", url.chars().take(83).collect::<String>())
    } else {
        url.to_owned()
    }
}

pub(super) fn source_name(source: &SourceRow) -> String {
    let kind = source_kind(source);
    match source.url.as_deref() {
        Some(url) => format!("{kind} · {}", display_address(url)),
        None => kind,
    }
}

fn source_health(
    source: &SourceRow,
    refreshing: bool,
    refresh_error: Option<rigpanel_platform::plugin_sources::SourceError>,
) -> String {
    let mut status = match &source.status {
        SourceStatus::Disabled => "已停用".to_owned(),
        _ if refreshing => "正在刷新…".to_owned(),
        _ if refresh_error.is_some() => {
            format!("未刷新：{}", refresh_error.expect("refresh error"))
        }
        SourceStatus::NeverRefreshed => "尚无可用目录".into(),
        SourceStatus::Refreshing => "正在刷新…".into(),
        SourceStatus::Current if source.kind == SourceKind::Snapshot => {
            "已验签 · 只读 · 可离线选装".into()
        }
        SourceStatus::Current if source.kind != SourceKind::ThirdParty => {
            "已验签 · 目录可用".into()
        }
        SourceStatus::Current => "目录可用".into(),
        SourceStatus::Stale => "缓存已过刷新期".into(),
        SourceStatus::Failed(error) => format!("刷新失败：{error}"),
    };
    if let Some(verified) = source.last_verified {
        let age = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs().saturating_sub(verified));
        let age = match age {
            0..=59 => "刚刚".into(),
            60..=3_599 => format!("{} 分钟前", age / 60),
            3_600..=86_399 => format!("{} 小时前", age / 3_600),
            _ => format!("{} 天前", age / 86_400),
        };
        status.push_str(&format!(" · 上次核验：{age}"));
    }
    status
}
