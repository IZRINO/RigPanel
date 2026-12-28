use std::time::{SystemTime, UNIX_EPOCH};

use crate::panel::checkbox::checkbox;
use crate::panel::selection::{Choice, ChoiceGroup};
use crate::theme::{
    RADIUS_SHARP,
    controls::{busy_spinner, native_link, topbar_success_badge},
};
use rigpanel_platform::plugin_sources::{
    Candidate, CandidateProblem, Catalog, SourceAction, SourceError, SourceId, SourceKind,
    SourceStatus,
    protocol::{Incompatibility, ProtocolError, Url, VerificationStatus},
};

use super::{super::sources::Section, *};

const PAGE_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BadgeTone {
    Neutral,
    Accent,
    Positive,
    Warning,
    Danger,
}

impl BadgeTone {
    fn ink(self, p: Palette) -> Hsla {
        match self {
            Self::Neutral => p.muted,
            Self::Accent => p.state_ink(p.accent),
            Self::Positive => p.state_ink(p.online),
            Self::Warning => p.state_ink(p.warning),
            Self::Danger => p.state_ink(p.danger),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StatusBadge {
    pub(super) text: String,
    pub(super) tone: BadgeTone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CandidateBadges {
    pub(super) compatibility: StatusBadge,
    pub(super) signature: StatusBadge,
    pub(super) hardware: StatusBadge,
    pub(super) permission: StatusBadge,
}

pub(crate) struct CatalogBannerPaint {
    pub(crate) fill: Hsla,
    pub(crate) border: Hsla,
    pub(crate) icon: Hsla,
    pub(crate) title: Hsla,
    pub(crate) detail: Hsla,
}

impl CatalogBannerPaint {
    pub(crate) fn info(p: Palette) -> Self {
        Self {
            fill: p.accent_subtle,
            border: p.accent,
            icon: p.accent_ink,
            title: p.ink,
            detail: p.ink,
        }
    }

    pub(crate) fn warning(p: Palette) -> Self {
        Self {
            fill: p.warning_bg,
            border: p.warning_mark,
            icon: p.warning_mark,
            title: p.warning_ink,
            detail: p.warning_ink,
        }
    }

    pub(crate) fn danger(p: Palette) -> Self {
        Self {
            fill: p.well,
            border: p.danger_ink,
            icon: p.danger_ink,
            title: p.ink,
            detail: p.muted,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogBannerKind {
    Refreshing,
    SignatureFailed,
    OfflineWithCache,
    OfflineNoCache,
    Stale,
    NeverRefreshed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogBanner {
    pub(super) kind: CatalogBannerKind,
    pub(super) title: &'static str,
    pub(super) detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogEmptyState {
    NoMatches,
    AllDisabled,
    Refreshing,
    SignatureFailed,
    OfflineNoCache,
    NeverRefreshed,
    EmptyCatalog,
}

impl CatalogEmptyState {
    fn message(self) -> &'static str {
        match self {
            Self::NoMatches => "当前目录没有匹配已连接设备的插件",
            Self::AllDisabled => "所有插件源均已停用",
            Self::Refreshing => "正在加载插件目录…",
            Self::SignatureFailed => "插件源签名校验未通过，暂无可用候选",
            Self::OfflineNoCache => "当前无可用缓存或离线快照",
            Self::NeverRefreshed => "尚未获取任何插件目录",
            Self::EmptyCatalog => "当前没有可浏览的插件目录",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CatalogAction {
    RetryRefresh(Vec<SourceId>),
    OpenSettings,
    ShowAll,
    RefreshDevices,
    ImportLocal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogState {
    pub(super) banner: Option<CatalogBanner>,
    pub(super) empty: Option<CatalogEmptyState>,
    pub(super) actions: Vec<CatalogAction>,
}

pub(super) fn is_signature_error(error: SourceError) -> bool {
    matches!(
        error,
        SourceError::Rollback
            | SourceError::Equivocation
            | SourceError::VersionChanged
            | SourceError::Protocol(
                ProtocolError::MissingSignature
                    | ProtocolError::UnknownSigningKey
                    | ProtocolError::InvalidSignature
                    | ProtocolError::InvalidOfficialKeyset
                    | ProtocolError::InvalidOfficialPayload
            )
    )
}

impl CatalogState {
    pub(super) fn analyze(
        catalog: &Catalog,
        service_loading: bool,
        refreshing_ids: &[SourceId],
        only_matches: bool,
        visible_count: usize,
    ) -> Self {
        let mut enabled_network_ids = Vec::new();
        let mut refreshing_sources = Vec::new();
        let mut signature_failed = Vec::new();
        let mut other_failed = Vec::new();
        let mut stale_sources = Vec::new();
        let mut never_refreshed = Vec::new();
        let mut has_enabled = false;
        let mut has_usable_snapshot = false;

        for source in &catalog.sources {
            if !source.enabled {
                continue;
            }
            has_enabled = true;
            if source.kind == SourceKind::Snapshot {
                if source.status == SourceStatus::Current {
                    has_usable_snapshot = true;
                } else if let SourceStatus::Failed(error) = source.status {
                    if is_signature_error(error) {
                        signature_failed.push((source, error));
                    } else {
                        other_failed.push((source, error));
                    }
                }
                continue;
            }
            enabled_network_ids.push(source.id);
            let active_refresh =
                source.status == SourceStatus::Refreshing || refreshing_ids.contains(&source.id);
            if active_refresh {
                refreshing_sources.push(source);
                continue;
            }
            match source.status {
                SourceStatus::Failed(error) if is_signature_error(error) => {
                    signature_failed.push((source, error));
                }
                SourceStatus::Failed(error) => {
                    other_failed.push((source, error));
                }
                SourceStatus::Stale => {
                    stale_sources.push(source);
                }
                SourceStatus::NeverRefreshed => {
                    never_refreshed.push(source);
                }
                SourceStatus::Current | SourceStatus::Disabled | SourceStatus::Refreshing => {}
            }
        }

        let retry_ids = signature_failed
            .iter()
            .filter(|(source, _)| source.kind != SourceKind::Snapshot)
            .map(|(source, _)| source.id)
            .chain(
                other_failed
                    .iter()
                    .filter(|(source, _)| source.kind != SourceKind::Snapshot)
                    .map(|(source, _)| source.id),
            )
            .chain(stale_sources.iter().map(|source| source.id))
            .chain(never_refreshed.iter().map(|source| source.id))
            .collect::<Vec<_>>();
        let any_refreshing = service_loading || !refreshing_sources.is_empty();
        let has_candidates = !catalog.candidates.is_empty();

        let banner = if !signature_failed.is_empty() {
            let summary = signature_failed
                .iter()
                .map(|(source, error)| format!("{}：{error}", candidate_source_name(source)))
                .collect::<Vec<_>>()
                .join("；");
            let suffix = if has_candidates {
                "以下仍显示其余已验证缓存或离线快照。"
            } else {
                "为避免加载未通过校验的目录，已阻止使用该索引。"
            };
            Some(CatalogBanner {
                kind: CatalogBannerKind::SignatureFailed,
                title: "插件源签名校验失败",
                detail: format!("{summary}。{suffix}"),
            })
        } else if !other_failed.is_empty() && !has_candidates {
            let summary = other_failed
                .iter()
                .map(|(source, error)| format!("{}：{error}", candidate_source_name(source)))
                .collect::<Vec<_>>()
                .join("；");
            Some(CatalogBanner {
                kind: CatalogBannerKind::OfflineNoCache,
                title: "无法获取插件目录，且没有可用缓存",
                detail: format!(
                    "{summary}。请检查网络连接，或在管理来源中核对来源并导入本地插件。"
                ),
            })
        } else if !other_failed.is_empty() && has_candidates {
            let summary = other_failed
                .iter()
                .map(|(source, error)| format!("{}：{error}", candidate_source_name(source)))
                .collect::<Vec<_>>()
                .join("；");
            let source_hint = if has_usable_snapshot {
                "以下显示上次可用缓存或安装包离线快照。"
            } else {
                "以下显示上次验证通过的缓存目录。"
            };
            Some(CatalogBanner {
                kind: CatalogBannerKind::OfflineWithCache,
                title: "部分插件源刷新失败，正在显示可用目录",
                detail: format!("{summary}。{source_hint}"),
            })
        } else if !stale_sources.is_empty() {
            let names = stale_sources
                .iter()
                .map(|source| candidate_source_name(source))
                .collect::<Vec<_>>()
                .join("、");
            Some(CatalogBanner {
                kind: CatalogBannerKind::Stale,
                title: "插件目录缓存已过期",
                detail: format!(
                    "{names} 已超过 24 小时刷新期，以下仍显示上次验证过的缓存或离线快照。"
                ),
            })
        } else if any_refreshing {
            Some(CatalogBanner {
                kind: CatalogBannerKind::Refreshing,
                title: "正在刷新插件源目录…",
                detail: if has_candidates {
                    "正在核验最新索引，以下先展示可用缓存或离线快照。".to_owned()
                } else {
                    "正在向已启用的插件源获取并核验目录。".to_owned()
                },
            })
        } else if !never_refreshed.is_empty() {
            Some(CatalogBanner {
                kind: CatalogBannerKind::NeverRefreshed,
                title: "部分插件源尚未刷新",
                detail: "可立即刷新在线目录，或在管理来源中查看、停用对应来源。".to_owned(),
            })
        } else {
            None
        };

        let empty = (visible_count == 0).then_some(if only_matches && has_candidates {
            CatalogEmptyState::NoMatches
        } else if !has_enabled {
            CatalogEmptyState::AllDisabled
        } else if any_refreshing {
            CatalogEmptyState::Refreshing
        } else if !signature_failed.is_empty() {
            CatalogEmptyState::SignatureFailed
        } else if !other_failed.is_empty() {
            CatalogEmptyState::OfflineNoCache
        } else if !never_refreshed.is_empty() {
            CatalogEmptyState::NeverRefreshed
        } else {
            CatalogEmptyState::EmptyCatalog
        });

        let mut actions = Vec::new();
        let mut push_action = |action: CatalogAction| {
            if !actions.contains(&action) {
                actions.push(action);
            }
        };
        if let Some(empty_state) = empty {
            match empty_state {
                CatalogEmptyState::NoMatches => {
                    push_action(CatalogAction::ShowAll);
                    push_action(CatalogAction::RefreshDevices);
                }
                CatalogEmptyState::AllDisabled => {
                    push_action(CatalogAction::OpenSettings);
                    push_action(CatalogAction::ImportLocal);
                }
                CatalogEmptyState::Refreshing => {
                    push_action(CatalogAction::OpenSettings);
                }
                CatalogEmptyState::SignatureFailed | CatalogEmptyState::OfflineNoCache => {
                    if !retry_ids.is_empty() {
                        push_action(CatalogAction::RetryRefresh(retry_ids.clone()));
                    }
                    push_action(CatalogAction::OpenSettings);
                    push_action(CatalogAction::ImportLocal);
                }
                CatalogEmptyState::NeverRefreshed | CatalogEmptyState::EmptyCatalog => {
                    let refresh_ids = if retry_ids.is_empty() {
                        enabled_network_ids.clone()
                    } else {
                        retry_ids.clone()
                    };
                    if !refresh_ids.is_empty() {
                        push_action(CatalogAction::RetryRefresh(refresh_ids));
                    }
                    push_action(CatalogAction::OpenSettings);
                    push_action(CatalogAction::ImportLocal);
                }
            }
        }
        if let Some(banner) = &banner {
            match banner.kind {
                CatalogBannerKind::SignatureFailed
                | CatalogBannerKind::OfflineWithCache
                | CatalogBannerKind::OfflineNoCache
                | CatalogBannerKind::Stale
                | CatalogBannerKind::NeverRefreshed => {
                    if !retry_ids.is_empty() {
                        push_action(CatalogAction::RetryRefresh(retry_ids));
                    }
                    push_action(CatalogAction::OpenSettings);
                    if banner.kind == CatalogBannerKind::OfflineNoCache {
                        push_action(CatalogAction::ImportLocal);
                    }
                }
                CatalogBannerKind::Refreshing => {
                    push_action(CatalogAction::OpenSettings);
                }
            }
        }

        Self {
            banner,
            empty,
            actions,
        }
    }
}

pub(super) fn candidate_badges(
    candidate: &Candidate,
    installed: Option<&ManagedPlugin>,
) -> CandidateBadges {
    let entry = candidate.entry();
    let compatibility = match candidate.problem {
        None => StatusBadge {
            text: "兼容当前版本".into(),
            tone: BadgeTone::Positive,
        },
        Some(CandidateProblem::Compatibility(Incompatibility::RequiresNewerHost)) => StatusBadge {
            text: format!("需 RigPanel {}+", entry.min_rigpanel_version),
            tone: BadgeTone::Warning,
        },
        Some(CandidateProblem::Compatibility(Incompatibility::UnsupportedManifest)) => {
            StatusBadge {
                text: format!("不支持清单 v{}", entry.schema_version),
                tone: BadgeTone::Warning,
            }
        }
        Some(CandidateProblem::Compatibility(Incompatibility::MissingManifestVersion)) => {
            StatusBadge {
                text: "缺少分发版本".into(),
                tone: BadgeTone::Warning,
            }
        }
        Some(CandidateProblem::ReusedVersion) => StatusBadge {
            text: "同源版本冲突".into(),
            tone: BadgeTone::Danger,
        },
    };
    let signature = if candidate.source.kind == SourceKind::ThirdParty {
        StatusBadge {
            text: "第三方未验签".into(),
            tone: BadgeTone::Neutral,
        }
    } else {
        StatusBadge {
            text: "官方已验签".into(),
            tone: BadgeTone::Positive,
        }
    };
    let hardware = match entry.verification_status {
        VerificationStatus::HardwareValidated => StatusBadge {
            text: "实物已验（来源声明）".into(),
            tone: BadgeTone::Positive,
        },
        VerificationStatus::OfflineChecked => StatusBadge {
            text: "离线检查通过".into(),
            tone: BadgeTone::Neutral,
        },
        VerificationStatus::SourceDeclared => StatusBadge {
            text: "无实物记录（来源声明）".into(),
            tone: BadgeTone::Neutral,
        },
    };
    let permission = match installed {
        Some(plugin) => {
            let summary = DirectCardSummary::from_plugin(plugin);
            let tone = match summary.status {
                "已授权" => BadgeTone::Positive,
                "部分已授权" => BadgeTone::Accent,
                "授权状态不可用" => BadgeTone::Warning,
                _ => BadgeTone::Neutral,
            };
            let text = if summary.status == "授权状态不可用" {
                "本机权限：状态不可用".to_owned()
            } else {
                format!("本机权限：已安装 · {}", summary.status)
            };
            StatusBadge { text, tone }
        }
        None => StatusBadge {
            text: "本机权限：导入后单独授权".into(),
            tone: BadgeTone::Neutral,
        },
    };
    CandidateBadges {
        compatibility,
        signature,
        hardware,
        permission,
    }
}

pub(super) fn candidate_source_name(source: &SourceRow) -> String {
    match source.kind {
        SourceKind::Official => "官方源".to_owned(),
        SourceKind::Snapshot => "安装包离线快照".to_owned(),
        SourceKind::OfficialMirror | SourceKind::ThirdParty => {
            let base = distribution_kind(source.kind);
            let Some(url) = source.url.as_deref() else {
                return base.to_owned();
            };
            let Ok(parsed) = Url::parse(url) else {
                return base.to_owned();
            };
            let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
                return base.to_owned();
            };
            let path = parsed.path().trim_matches('/');
            let path = path
                .strip_suffix("/index.json")
                .unwrap_or_else(|| path.strip_suffix("index.json").unwrap_or(path))
                .trim_matches('/');
            if let Some(owner) = host.strip_suffix(".github.io")
                && let Some(repo) = path.split('/').next().filter(|segment| !segment.is_empty())
            {
                return format!("{base} · {owner}/{repo}");
            }
            format!("{base} · {host}")
        }
    }
}

impl PluginManagement {
    pub(super) fn plugin_tabs(
        &self,
        shell: PageShell,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        shell
            .band()
            .min_h(px(44.))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .gap_2()
            .py_2()
            .mb_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                ChoiceGroup::new(
                    "plugin-tabs",
                    "插件管理页面",
                    [
                        ("plugin-local-tab", "本机插件", PluginTab::Local),
                        ("plugin-sources-tab", "插件源", PluginTab::Sources),
                    ]
                    .map(|(id, label, value)| Choice::new(id, label, value)),
                    self.tab,
                )
                .disabled(self.busy.is_some())
                .tabs(p, cx.listener(|view, &tab, _, cx| view.switch_tab(tab, cx))),
            )
            .child(
                div()
                    .min_w(px(168.))
                    .min_h(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when_some(self.busy, |slot, pending| {
                        slot.child(busy_spinner("plugin-tab-status-spin", px(16.), p.muted))
                            .child(
                                label("plugin-status", pending)
                                    .text_color(p.muted)
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION),
                            )
                    })
                    .when_some(
                        self.feedback
                            .as_ref()
                            .filter(|_| self.busy.is_none())
                            .filter(|feedback| !feedback.error && feedback.detail.is_empty()),
                        |slot, feedback| {
                            slot.child(topbar_success_badge(
                                "plugin-status-saved",
                                feedback.title,
                                p,
                            ))
                        },
                    ),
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
                ChoiceGroup::new(
                    "source-tabs",
                    "插件源页面",
                    [
                        ("plugin-source-catalog-tab", "候选插件", Section::Candidates),
                        ("plugin-source-settings-tab", "管理来源", Section::Settings),
                    ]
                    .map(|(id, label, value)| Choice::new(id, label, value)),
                    section,
                )
                .inset_tabs(
                    p,
                    cx.listener(|view, &target, _, cx| {
                        view.source_page.section = target;
                        cx.notify();
                    }),
                ),
            )
            .child(match (catalog.as_deref(), error) {
                (Some(catalog), _) if section == Section::Settings => {
                    self.source_settings(catalog, p, cx).into_any_element()
                }
                (Some(catalog), _) => self.candidate_catalog(catalog, p, cx).into_any_element(),
                (None, Some(error)) => surface(p)
                    .child(
                        row(false, p)
                            .gap_3()
                            .child(
                                div()
                                    .id("plugin-source-load-error-alert")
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
                                            "plugin-source-load-error",
                                            format!("无法读取插件源。{error}"),
                                        )
                                        .text_color(p.danger_ink),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        button("plugin-source-retry-open", "重试读取")
                                            .small()
                                            .primary()
                                            .disabled(self.busy.is_some())
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(PluginManagementEvent::RetrySources);
                                            })),
                                    )
                                    .child(
                                        button("plugin-catalog-import-local", "导入本地插件")
                                            .small()
                                            .disabled(self.busy.is_some())
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.switch_tab(PluginTab::Local, cx);
                                                view.choose_import(window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element(),
                (None, None) => surface(p)
                    .child(
                        row(false, p).child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(busy_spinner("plugin-source-loading-spin", px(16.), p.muted))
                                .child(help("正在读取插件源目录…", p)),
                        ),
                    )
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
                        cx,
                    ))
                    .child(
                        button("plugin-source-add", "添加插件源")
                            .primary()
                            .track_focus(&self.target_focus(FocusTarget::AddSourceButton, cx))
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
        let edit_focus = self.target_focus(FocusTarget::EditSource(id), cx);
        let remove_focus = self.target_focus(FocusTarget::RemoveSource(id), cx);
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
                    .child(
                        heading(
                            format!("plugin-source-name:{id}"),
                            source_kind(source),
                            CARD_TITLE,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .when(!snapshot, |row| {
                        row.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .flex_shrink_0()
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
                                                .track_focus(&edit_focus)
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
                                                .danger_outline()
                                                .track_focus(&remove_focus)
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
                                                            FocusTarget::RemoveSource(id),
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
                .text_color(match source.status {
                    SourceStatus::Failed(_) => p.danger_ink,
                    SourceStatus::Stale => p.warning_ink,
                    _ => p.muted,
                }),
            )
    }

    fn render_catalog_actions(
        &self,
        actions: &[CatalogAction],
        retry_label: &'static str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let disabled = self.busy.is_some();
        let mut bar = div().flex().flex_wrap().items_center().gap_2();
        for action in actions {
            match action {
                CatalogAction::RetryRefresh(ids) => {
                    let ids = ids.clone();
                    bar = bar.child(
                        button("plugin-catalog-retry-refresh", retry_label)
                            .small()
                            .icon(IconName::RefreshCw)
                            .disabled(disabled || ids.is_empty())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sources.update(cx, |service, cx| {
                                    service.refresh_sources(&ids, cx);
                                });
                            })),
                    );
                }
                CatalogAction::OpenSettings => {
                    bar = bar.child(
                        button("plugin-catalog-open-settings", "管理来源")
                            .small()
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.source_page.section = Section::Settings;
                                cx.notify();
                            })),
                    );
                }
                CatalogAction::ShowAll => {
                    bar = bar.child(
                        button("plugin-catalog-show-all", "显示全部候选")
                            .small()
                            .primary()
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.source_page.only_matches = false;
                                view.source_page.page = 0;
                                cx.notify();
                            })),
                    );
                }
                CatalogAction::RefreshDevices => {
                    bar = bar.child(
                        button("plugin-catalog-empty-refresh-devices", "刷新设备")
                            .small()
                            .icon(IconName::RefreshCw)
                            .disabled(disabled)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(PluginManagementEvent::RefreshDevices);
                            })),
                    );
                }
                CatalogAction::ImportLocal => {
                    bar = bar.child(
                        button("plugin-catalog-import-local", "导入本地插件")
                            .small()
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.switch_tab(PluginTab::Local, cx);
                                view.choose_import(window, cx);
                            })),
                    );
                }
            }
        }
        let _ = p;
        bar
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
        let sources_state = self.sources.read(cx);
        let service_loading = sources_state.is_loading();
        let refreshing_ids = sources_state.active_manual_refreshes();
        let network_ids = catalog
            .sources
            .iter()
            .filter(|source| source.enabled && source.kind != SourceKind::Snapshot)
            .map(|source| source.id)
            .collect::<Vec<_>>();
        let state = CatalogState::analyze(
            catalog,
            service_loading,
            &refreshing_ids,
            self.source_page.only_matches,
            count,
        );
        let retry_label = match state.banner.as_ref().map(|b| b.kind) {
            Some(CatalogBannerKind::Stale) => "立即刷新",
            Some(CatalogBannerKind::NeverRefreshed) | None => "刷新插件源",
            _ => "重试刷新",
        };
        let mut list = surface(p);
        if let Some(empty_state) = state.empty {
            let empty_icon = match empty_state {
                CatalogEmptyState::Refreshing => {
                    busy_spinner("plugin-candidates-refreshing-spin", px(16.), p.muted)
                }
                CatalogEmptyState::SignatureFailed => Icon::new(IconName::CircleAlert)
                    .size_4()
                    .flex_shrink_0()
                    .text_color(p.danger_ink)
                    .into_any_element(),
                CatalogEmptyState::OfflineNoCache => Icon::new(IconName::CircleAlert)
                    .size_4()
                    .flex_shrink_0()
                    .text_color(p.warning_mark)
                    .into_any_element(),
                _ => Icon::new(IconName::Info)
                    .size_4()
                    .flex_shrink_0()
                    .text_color(p.muted)
                    .into_any_element(),
            };
            let mut empty_row = row(false, p).gap_2().child(
                div().flex().items_center().gap_2().child(empty_icon).child(
                    label("plugin-candidates-empty", empty_state.message()).text_color(p.ink),
                ),
            );
            if state.banner.is_none() {
                if !state.actions.is_empty() {
                    empty_row = empty_row.child(self.render_catalog_actions(
                        &state.actions,
                        retry_label,
                        p,
                        cx,
                    ));
                }
            } else if empty_state == CatalogEmptyState::NoMatches {
                let empty_only_actions = state
                    .actions
                    .iter()
                    .filter(|a| matches!(a, CatalogAction::ShowAll | CatalogAction::RefreshDevices))
                    .cloned()
                    .collect::<Vec<_>>();
                if !empty_only_actions.is_empty() {
                    empty_row = empty_row.child(self.render_catalog_actions(
                        &empty_only_actions,
                        retry_label,
                        p,
                        cx,
                    ));
                }
            }
            list = list.child(empty_row);
        }
        let page_items: Vec<(bool, &Candidate)> = visible
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .collect();
        let primary_index = page_items
            .iter()
            .position(|(_, candidate)| candidate.problem.is_none());
        for (index, (recommended, candidate)) in page_items.iter().enumerate() {
            let divider = index + 1 < PAGE_SIZE && page * PAGE_SIZE + index + 1 < count;
            let is_primary = primary_index == Some(index);
            list = list.child(row(divider, p).child(self.candidate_row(
                candidate,
                *recommended,
                is_primary,
                p,
                cx,
            )));
        }
        let banner = state.banner.as_ref().map(|banner| {
            let paint = match banner.kind {
                CatalogBannerKind::Refreshing | CatalogBannerKind::NeverRefreshed => {
                    CatalogBannerPaint::info(p)
                }
                CatalogBannerKind::OfflineWithCache
                | CatalogBannerKind::OfflineNoCache
                | CatalogBannerKind::Stale => CatalogBannerPaint::warning(p),
                CatalogBannerKind::SignatureFailed => CatalogBannerPaint::danger(p),
            };
            let is_alert = matches!(
                banner.kind,
                CatalogBannerKind::SignatureFailed
                    | CatalogBannerKind::OfflineNoCache
                    | CatalogBannerKind::OfflineWithCache
                    | CatalogBannerKind::Stale
            );
            let banner_icon = match banner.kind {
                CatalogBannerKind::Refreshing => div()
                    .mt(px(2.))
                    .flex_shrink_0()
                    .child(busy_spinner(
                        "plugin-catalog-banner-spin",
                        px(16.),
                        paint.icon,
                    ))
                    .into_any_element(),
                CatalogBannerKind::SignatureFailed => Icon::new(IconName::CircleAlert)
                    .mt(px(2.))
                    .size_4()
                    .flex_shrink_0()
                    .text_color(paint.icon)
                    .into_any_element(),
                CatalogBannerKind::OfflineWithCache
                | CatalogBannerKind::OfflineNoCache
                | CatalogBannerKind::Stale => Icon::new(IconName::TriangleAlert)
                    .mt(px(2.))
                    .size_4()
                    .flex_shrink_0()
                    .text_color(paint.icon)
                    .into_any_element(),
                CatalogBannerKind::NeverRefreshed => Icon::new(IconName::Info)
                    .mt(px(2.))
                    .size_4()
                    .flex_shrink_0()
                    .text_color(paint.icon)
                    .into_any_element(),
            };
            let banner_actions = state
                .actions
                .iter()
                .filter(|action| {
                    !(state.empty == Some(CatalogEmptyState::NoMatches)
                        && matches!(
                            action,
                            CatalogAction::ShowAll | CatalogAction::RefreshDevices
                        ))
                })
                .cloned()
                .collect::<Vec<_>>();
            div()
                .id("plugin-catalog-status")
                .accessibility_id("plugin-catalog-status")
                .role(if is_alert { Role::Alert } else { Role::Group })
                .rounded(RADIUS_SHARP)
                .border_1()
                .border_color(paint.border)
                .bg(paint.fill)
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div().flex().items_start().gap_2().child(banner_icon).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                label("plugin-catalog-status-title", banner.title)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .max_w(px(680.))
                                    .text_color(paint.title),
                            )
                            .child(
                                label("plugin-catalog-status-detail", banner.detail.clone())
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .max_w(px(680.))
                                    .text_color(paint.detail),
                            ),
                    ),
                )
                .when(!banner_actions.is_empty(), |box_| {
                    box_.child(self.render_catalog_actions(&banner_actions, retry_label, p, cx))
                })
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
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
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(checkbox(
                                "plugin-local-device-filter",
                                "只看匹配的设备",
                                self.source_page.only_matches,
                                false,
                                p,
                                cx.listener(|view, checked: &bool, _, cx| {
                                    view.source_page.only_matches = *checked;
                                    view.source_page.page = 0;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                button("plugin-refresh-sources", "刷新目录")
                                    .small()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .disabled(
                                        self.busy.is_some()
                                            || network_ids.is_empty()
                                            || service_loading,
                                    )
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.sources.update(cx, |service, cx| {
                                            service.refresh_sources(&network_ids, cx);
                                        });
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
            .when_some(banner, |column, banner| column.child(banner))
            .child(list)
            .when(pages > 1, |column| {
                column.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(
                            label("plugin-source-page", format!("{} / {pages}", page + 1))
                                .font(theme::mono_font(cx))
                                .text_size(CAPTION),
                        )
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
        is_primary: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entry = candidate.entry();
        let source_id = candidate.source.id;
        let id = format!("{source_id}:{}:{}", entry.plugin_id, entry.version);
        let selection = candidate.selection.clone();
        let installed = self.results.as_ref().and_then(|list| {
            list.external.iter().find(|plugin| {
                plugin.info.plugin_id == entry.plugin_id
                    && plugin.info.content_sha256 == entry.content_sha256
            })
        });
        let badges = candidate_badges(candidate, installed);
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
                                cx,
                            )),
                    )
                    .child({
                        let candidate_key = id.clone();
                        button(format!("plugin-candidate-preview:{id}"), action)
                            .small()
                            .when(is_primary, Button::primary)
                            .track_focus(
                                &self.target_focus(FocusTarget::CandidatePreview(id.clone()), cx),
                            )
                            .accessibility_label(format!(
                                "{action} · {} · {} · {}",
                                entry.short_name,
                                candidate_source_name(&candidate.source),
                                entry.version,
                            ))
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.start_source_download(
                                    source_id,
                                    candidate_key.clone(),
                                    selection.clone(),
                                    window,
                                    cx,
                                );
                            }))
                    }),
            )
            .child(
                label(
                    format!("plugin-candidate-source:{id}"),
                    format!("来源：{}{cached}", candidate_source_name(&candidate.source)),
                )
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(CAPTION)
                .text_color(p.muted),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .gap_y_1()
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(p.muted)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().font(theme::ui_font(cx)).child("版本"))
                            .child(
                                div()
                                    .font(theme::mono_font(cx))
                                    .child(entry.version.to_string()),
                            ),
                    )
                    .child("·")
                    .child(
                        div()
                            .font(theme::mono_font(cx))
                            .child(entry.plugin_id.clone()),
                    )
                    .child("·")
                    .child(div().font(theme::mono_font(cx)).child(format!(
                        "{:04X}:{:04X}",
                        entry.device_match.vid, entry.device_match.pid
                    )))
                    .child("·")
                    .child(
                        div()
                            .font(theme::ui_font(cx))
                            .child(text::connection_label(entry.device_match.connection)),
                    ),
            )
            .child(fingerprint_abbreviated(
                &format!("plugin-candidate-sha256:{id}"),
                &format!("plugin-candidate-copy:{id}"),
                "SHA-256",
                &entry.content_sha256,
                p,
                cx,
            ))
            .when(
                recommended || candidate.update || candidate.conflict,
                |col| {
                    col.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .when(recommended, |row| {
                                row.child(
                                    div()
                                        .id(format!("plugin-candidate-match:{id}"))
                                        .accessibility_id(format!("plugin-candidate-match:{id}"))
                                        .role(Role::Label)
                                        .aria_value("匹配已连接设备")
                                        .rounded(RADIUS_SHARP)
                                        .border_1()
                                        .border_color(p.accent)
                                        .bg(p.accent_subtle)
                                        .px_2()
                                        .py_1()
                                        .text_color(p.accent_ink)
                                        .text_size(CAPTION)
                                        .child("匹配已连接设备"),
                                )
                            })
                            .when(candidate.update, |row| {
                                row.child(status_pill(
                                    format!("plugin-candidate-update:{id}"),
                                    "有更新",
                                    p.state_ink(p.accent),
                                    p,
                                ))
                            })
                            .when(candidate.conflict, |row| {
                                row.child(status_pill(
                                    format!("plugin-candidate-conflict:{id}"),
                                    "同版指纹冲突",
                                    p.state_ink(p.warning),
                                    p,
                                ))
                            }),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .gap_y_1()
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .child(
                        label(
                            format!("plugin-candidate-compat:{id}"),
                            badges.compatibility.text,
                        )
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(badges.compatibility.tone.ink(p)),
                    )
                    .child(div().text_color(p.muted).child("·"))
                    .child(
                        label(
                            format!("plugin-candidate-signature:{id}"),
                            badges.signature.text,
                        )
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(badges.signature.tone.ink(p)),
                    )
                    .child(div().text_color(p.muted).child("·"))
                    .child(
                        label(
                            format!("plugin-candidate-hardware:{id}"),
                            badges.hardware.text,
                        )
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(badges.hardware.tone.ink(p)),
                    )
                    .child(div().text_color(p.muted).child("·"))
                    .child(
                        label(
                            format!("plugin-candidate-permission:{id}"),
                            badges.permission.text,
                        )
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(badges.permission.tone.ink(p)),
                    ),
            )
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
                        .text_color(p.state_ink(p.warning)),
                )
            })
            .when_some(entry.evidence_url.as_ref(), |row, evidence| {
                row.child(
                    div().flex().child(crate::panel::reveal_on_focus(
                        native_link(
                            format!("plugin-candidate-evidence:{id}"),
                            "查看实物记录",
                            evidence.clone(),
                            p,
                        )
                        .px_1()
                        .py(px(2.)),
                    )),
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
                cx,
            ))
            .child(label(
                "plugin-source-url-label",
                "HTTPS 索引或 GitHub 仓库地址",
            ))
            .child(
                Field::text(&form.url)
                    .accessibility_id("plugin-source-url")
                    .aria_label("HTTPS 索引或 GitHub 仓库地址")
                    .disabled(disabled),
            )
            .child(help(
                "示例：https://example.com/index.json 或 GitHub 仓库地址",
                p,
            ))
            .child(checkbox(
                "plugin-source-official-mirror",
                "作为官方镜像（必须通过官方签名验证）",
                form.official_mirror,
                disabled,
                p,
                cx.listener(|view, checked: &bool, _, cx| {
                    if let Some(Screen::SourceForm(form)) = &mut view.screen {
                        form.official_mirror = *checked;
                        cx.notify();
                    }
                }),
            ))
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
                cx,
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
        shell: PageShell,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pending = self
            .source_page
            .download
            .as_ref()
            .is_some_and(|download| !download.cancelled);
        shell
            .band()
            .pb_2()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .rounded(RADIUS_SHARP)
                    .border_1()
                    .border_color(p.border)
                    .bg(p.well)
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(busy_spinner(
                                "plugin-source-download-spin",
                                px(16.),
                                p.muted,
                            ))
                            .child(
                                label(
                                    "plugin-source-download-status",
                                    if pending {
                                        "正在检查所选插件包…"
                                    } else {
                                        "已取消预览；正在结束上次下载…"
                                    },
                                )
                                .text_color(p.muted),
                            ),
                    )
                    .when(pending, |row| {
                        row.child(
                            button("plugin-source-download-cancel", "取消预览")
                                .small()
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.cancel_source_download(cx)),
                                ),
                        )
                    }),
            )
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

#[cfg(test)]
mod tests {
    use std::{fs, io::Cursor, path::Path, sync::Arc};

    use rigpanel_platform::{
        CapabilityId, Connection, ControlPermissions, HidCollectionSpec,
        plugin_management::{ManagedPlugin, PluginFile, PluginInfo, PluginPermissions},
        plugin_sources::{
            Catalog, PluginSources, SourceAction, SourceError, SourceId, SourceKind, SourceRow,
            SourceStatus, artifact_metadata, fixture_sign_index,
            protocol::{HttpResponse, HttpTransport, ProtocolError, Url},
        },
    };
    use serde_json::json;

    use super::{
        BadgeTone, CatalogAction, CatalogBannerKind, CatalogEmptyState, CatalogState,
        candidate_badges, candidate_source_name,
    };

    fn source_id(raw: u64) -> SourceId {
        serde_json::from_str(&raw.to_string()).expect("valid source id")
    }

    fn source_row(id: u64, kind: SourceKind, url: Option<&str>, status: SourceStatus) -> SourceRow {
        SourceRow {
            id: source_id(id),
            kind,
            url: url.map(ToOwned::to_owned),
            enabled: !matches!(status, SourceStatus::Disabled),
            status,
            last_verified: None,
        }
    }

    struct StubHttp {
        third_party: Vec<u8>,
        mirror: Vec<u8>,
    }

    impl HttpTransport for StubHttp {
        fn get(&self, url: &Url, _etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
            let body = match url.host_str() {
                Some("community.example") => self.third_party.clone(),
                Some("mirror.example") => self.mirror.clone(),
                _ => return Err(ProtocolError::Network),
            };
            Ok(HttpResponse {
                status: 200,
                etag: Some("\"v1\"".into()),
                location: None,
                content_encoding: None,
                body: Box::new(Cursor::new(body)),
            })
        }
    }

    fn build_candidate_entry(
        dir: &Path,
        id: &str,
        version: &str,
        verification_status: &str,
        evidence_url: Option<&str>,
        min_rigpanel_version: &str,
        schema_version: u16,
    ) -> serde_json::Value {
        let pkg = format!(
            r#"--[[rigpanel
schema_version = 3
grant_version = 1
version = "{version}"
plugin_id = "{id}"
device = "合成候选设备"
short_name = "合成候选"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xf102
pid = 0xaa77
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "preset_index"
label = "预设编号"
group = "信息"
type = "integer"
min = 0
max = 10
step = 1
access = "read"
readback = "exact"
]]
return {{ read = function() return 1 end }}
"#
        );
        let file = dir.join(format!("{id}-{version}.rgp.luau"));
        fs::write(&file, pkg.as_bytes()).unwrap();
        let meta = artifact_metadata(&file).unwrap();
        let mut entry = json!({
            "plugin_id": meta.plugin_id,
            "version": meta.version,
            "device": meta.device,
            "short_name": meta.short_name,
            "category": meta.category,
            "match": meta.device_match,
            "format": meta.format.suffix(),
            "download_url": format!("artifacts/{}/{}/pkg.rgp.luau", "0".repeat(40), meta.raw_sha256),
            "size_bytes": meta.size_bytes,
            "content_sha256": meta.content_sha256,
            "raw_sha256": meta.raw_sha256,
            "schema_version": schema_version,
            "min_rigpanel_version": min_rigpanel_version,
            "verification_status": verification_status,
        });
        if let Some(url) = evidence_url {
            entry["evidence_url"] = json!(url);
        }
        entry
    }

    fn sample_managed(
        id: &str,
        sha256: &str,
        read_granted: bool,
        adjust_granted: bool,
    ) -> ManagedPlugin {
        ManagedPlugin {
            file: PluginFile::fixture("sample.rgp.luau"),
            info: PluginInfo {
                name: "合成候选设备".into(),
                plugin_id: id.into(),
                distribution_version: "1.0.0".into(),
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
                content_sha256: sha256.into(),
            },
            distribution_source: Some(SourceKind::OfficialMirror),
            direct_permissions: PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    read: read_granted,
                    adjust: adjust_granted,
                    onboard: false,
                },
                background_battery: false,
            },
            direct_available: PluginPermissions {
                inspect: false,
                settings: ControlPermissions {
                    read: true,
                    adjust: true,
                    onboard: false,
                },
                background_battery: false,
            },
            direct_settings: Vec::new(),
            direct_custom_settings: Vec::new(),
            authorization_error: None,
        }
    }

    #[test]
    fn candidate_source_name_hides_raw_index_urls_and_formats_readable_labels() {
        let official = source_row(
            1,
            SourceKind::Official,
            Some("https://izrino.github.io/RigPanel-Plugins/index.json"),
            SourceStatus::Current,
        );
        assert_eq!(candidate_source_name(&official), "官方源");

        let snapshot = source_row(0, SourceKind::Snapshot, None, SourceStatus::Current);
        assert_eq!(candidate_source_name(&snapshot), "安装包离线快照");

        let mirror_gh = source_row(
            2,
            SourceKind::OfficialMirror,
            Some("https://alice.github.io/rigpanel-plugins/index.json?v=1"),
            SourceStatus::Current,
        );
        let mirror_label = candidate_source_name(&mirror_gh);
        assert_eq!(mirror_label, "官方镜像 · alice/rigpanel-plugins");
        assert!(!mirror_label.contains("https://"));
        assert!(!mirror_label.contains("index.json"));
        assert!(!mirror_label.contains("?v=1"));

        let community = source_row(
            3,
            SourceKind::ThirdParty,
            Some("https://community.example/custom/index.json?scope=public"),
            SourceStatus::Current,
        );
        let community_label = candidate_source_name(&community);
        assert_eq!(community_label, "第三方源 · community.example");
        assert!(!community_label.contains("https://"));
        assert!(!community_label.contains("index.json"));
    }

    #[test]
    fn candidate_badges_distinguish_compatibility_signature_hardware_and_local_permissions() {
        let iso = crate::panel::home::tests::IsolatedDataDir::new();
        let dir = tempfile::tempdir().unwrap();
        let e1 = build_candidate_entry(
            dir.path(),
            "test.hw",
            "1.0.0",
            "hardware_validated",
            Some("https://example.com/evidence"),
            "0.1.0",
            3,
        );
        let e2 = build_candidate_entry(
            dir.path(),
            "test.incompat",
            "2.0.0",
            "offline_checked",
            None,
            "99.0.0",
            3,
        );
        let e3 = build_candidate_entry(
            dir.path(),
            "test.third",
            "1.0.0",
            "source_declared",
            None,
            "0.1.0",
            3,
        );
        let mirror_bytes = fixture_sign_index(
            &serde_json::to_vec(&json!({
                "index_schema_version": 1,
                "source_id": "rigpanel",
                "sequence": 1,
                "plugins": [e1, e2],
            }))
            .unwrap(),
        );
        let third_bytes = serde_json::to_vec(&json!({
            "payload": { "index_schema_version": 1, "plugins": [e3] }
        }))
        .unwrap();
        let backend = PluginSources::fixture_with_data_dir(
            iso.data_dir(),
            &dir.path().join("missing-snapshot"),
            Arc::new(StubHttp {
                third_party: third_bytes,
                mirror: mirror_bytes,
            }),
            || 1_000,
        )
        .unwrap();
        backend
            .change(SourceAction::Add {
                url: "https://mirror.example/index.json".into(),
                official_mirror: true,
            })
            .unwrap();
        backend
            .change(SourceAction::Add {
                url: "https://community.example/index.json".into(),
                official_mirror: false,
            })
            .unwrap();
        backend.refresh(source_id(2)).unwrap();
        backend.refresh(source_id(3)).unwrap();
        let catalog = backend.catalog().unwrap();

        let hw = catalog
            .candidates
            .iter()
            .find(|c| c.entry().plugin_id == "test.hw")
            .unwrap();
        let compat_badges = candidate_badges(hw, None);
        assert_eq!(compat_badges.compatibility.text, "兼容当前版本");
        assert_eq!(compat_badges.compatibility.tone, BadgeTone::Positive);
        assert_eq!(compat_badges.signature.text, "官方已验签");
        assert_eq!(compat_badges.signature.tone, BadgeTone::Positive);
        assert_eq!(compat_badges.hardware.text, "实物已验（来源声明）");
        assert_eq!(compat_badges.hardware.tone, BadgeTone::Positive);
        assert_eq!(compat_badges.permission.text, "本机权限：导入后单独授权");
        assert_eq!(compat_badges.permission.tone, BadgeTone::Neutral);

        let partial_pkg = sample_managed("test.hw", &hw.entry().content_sha256, true, false);
        let partial_badges = candidate_badges(hw, Some(&partial_pkg));
        assert_eq!(
            partial_badges.permission.text,
            "本机权限：已安装 · 部分已授权"
        );
        assert_eq!(partial_badges.permission.tone, BadgeTone::Accent);

        let full_pkg = sample_managed("test.hw", &hw.entry().content_sha256, true, true);
        let full_badges = candidate_badges(hw, Some(&full_pkg));
        assert_eq!(full_badges.permission.text, "本机权限：已安装 · 已授权");
        assert_eq!(full_badges.permission.tone, BadgeTone::Positive);

        let incompat = catalog
            .candidates
            .iter()
            .find(|c| c.entry().plugin_id == "test.incompat")
            .unwrap();
        let incompat_badges = candidate_badges(incompat, None);
        assert_eq!(incompat_badges.compatibility.text, "需 RigPanel 99.0.0+");
        assert_eq!(incompat_badges.compatibility.tone, BadgeTone::Warning);
        assert_eq!(incompat_badges.hardware.text, "离线检查通过");

        let third = catalog
            .candidates
            .iter()
            .find(|c| c.entry().plugin_id == "test.third")
            .unwrap();
        let third_badges = candidate_badges(third, None);
        assert_eq!(third_badges.signature.text, "第三方未验签");
        assert_eq!(third_badges.signature.tone, BadgeTone::Neutral);
        assert_eq!(third_badges.hardware.text, "无实物记录（来源声明）");
    }

    #[test]
    fn catalog_state_covers_refreshing_empty_cached_uncached_stale_and_signature_failure_with_actions()
     {
        let iso = crate::panel::home::tests::IsolatedDataDir::new();
        let dir = tempfile::tempdir().unwrap();
        let e1 = build_candidate_entry(
            dir.path(),
            "test.cached",
            "1.0.0",
            "offline_checked",
            None,
            "0.1.0",
            3,
        );
        let mirror_bytes = fixture_sign_index(
            &serde_json::to_vec(&json!({
                "index_schema_version": 1,
                "source_id": "rigpanel",
                "sequence": 1,
                "plugins": [e1],
            }))
            .unwrap(),
        );
        let backend = PluginSources::fixture_with_data_dir(
            iso.data_dir(),
            &dir.path().join("missing-snapshot"),
            Arc::new(StubHttp {
                third_party: b"{}".to_vec(),
                mirror: mirror_bytes,
            }),
            || 1_000,
        )
        .unwrap();
        backend
            .change(SourceAction::Add {
                url: "https://mirror.example/index.json".into(),
                official_mirror: true,
            })
            .unwrap();
        backend.refresh(source_id(2)).unwrap();
        let real_candidates = backend.catalog().unwrap().candidates;

        // 1. Refreshing state
        let refreshing = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    1,
                    SourceKind::Official,
                    Some("https://izrino.github.io/RigPanel-Plugins/index.json"),
                    SourceStatus::Refreshing,
                )],
                candidates: Vec::new(),
            },
            true,
            &[source_id(1)],
            false,
            0,
        );
        assert_eq!(
            refreshing.banner.as_ref().map(|b| b.kind),
            Some(CatalogBannerKind::Refreshing)
        );
        assert_eq!(refreshing.empty, Some(CatalogEmptyState::Refreshing));
        assert!(refreshing.actions.contains(&CatalogAction::OpenSettings));

        // 2. Empty directory (current source, 0 entries)
        let empty = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    1,
                    SourceKind::Official,
                    Some("https://izrino.github.io/RigPanel-Plugins/index.json"),
                    SourceStatus::Current,
                )],
                candidates: Vec::new(),
            },
            false,
            &[],
            false,
            0,
        );
        assert!(empty.banner.is_none());
        assert_eq!(empty.empty, Some(CatalogEmptyState::EmptyCatalog));
        assert!(empty.actions.contains(&CatalogAction::ImportLocal));

        // 3. Offline with usable cache
        let cached = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    2,
                    SourceKind::OfficialMirror,
                    Some("https://mirror.example/index.json"),
                    SourceStatus::Failed(SourceError::Protocol(ProtocolError::Network)),
                )],
                candidates: real_candidates.clone(),
            },
            false,
            &[],
            false,
            real_candidates.len(),
        );
        assert_eq!(
            cached.banner.as_ref().map(|b| b.kind),
            Some(CatalogBannerKind::OfflineWithCache)
        );
        assert!(cached.empty.is_none());
        assert!(
            cached
                .actions
                .contains(&CatalogAction::RetryRefresh(vec![source_id(2)]))
        );
        assert!(cached.actions.contains(&CatalogAction::OpenSettings));

        // 4. Offline without usable cache
        let uncached = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    1,
                    SourceKind::Official,
                    Some("https://izrino.github.io/RigPanel-Plugins/index.json"),
                    SourceStatus::Failed(SourceError::Protocol(ProtocolError::Network)),
                )],
                candidates: Vec::new(),
            },
            false,
            &[],
            false,
            0,
        );
        assert_eq!(
            uncached.banner.as_ref().map(|b| b.kind),
            Some(CatalogBannerKind::OfflineNoCache)
        );
        assert_eq!(uncached.empty, Some(CatalogEmptyState::OfflineNoCache));
        assert!(uncached.actions.contains(&CatalogAction::ImportLocal));

        // 5. Stale cache
        let stale = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    2,
                    SourceKind::OfficialMirror,
                    Some("https://mirror.example/index.json"),
                    SourceStatus::Stale,
                )],
                candidates: real_candidates.clone(),
            },
            false,
            &[],
            false,
            real_candidates.len(),
        );
        assert_eq!(
            stale.banner.as_ref().map(|b| b.kind),
            Some(CatalogBannerKind::Stale)
        );
        assert!(
            stale
                .actions
                .contains(&CatalogAction::RetryRefresh(vec![source_id(2)]))
        );

        // 6. Signature verification failure
        let sig_fail = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    2,
                    SourceKind::OfficialMirror,
                    Some("https://mirror.example/index.json"),
                    SourceStatus::Failed(SourceError::Protocol(ProtocolError::InvalidSignature)),
                )],
                candidates: Vec::new(),
            },
            false,
            &[],
            false,
            0,
        );
        assert_eq!(
            sig_fail.banner.as_ref().map(|b| b.kind),
            Some(CatalogBannerKind::SignatureFailed)
        );
        assert_eq!(sig_fail.empty, Some(CatalogEmptyState::SignatureFailed));
        assert!(sig_fail.actions.contains(&CatalogAction::OpenSettings));
    }

    #[test]
    fn catalog_state_handles_filtered_zero_matches_and_all_disabled_sources() {
        let iso = crate::panel::home::tests::IsolatedDataDir::new();
        let dir = tempfile::tempdir().unwrap();
        let e1 = build_candidate_entry(
            dir.path(),
            "test.only",
            "1.0.0",
            "offline_checked",
            None,
            "0.1.0",
            3,
        );
        let mirror_bytes = fixture_sign_index(
            &serde_json::to_vec(&json!({
                "index_schema_version": 1,
                "source_id": "rigpanel",
                "sequence": 1,
                "plugins": [e1],
            }))
            .unwrap(),
        );
        let backend = PluginSources::fixture_with_data_dir(
            iso.data_dir(),
            &dir.path().join("missing-snapshot"),
            Arc::new(StubHttp {
                third_party: b"{}".to_vec(),
                mirror: mirror_bytes,
            }),
            || 1_000,
        )
        .unwrap();
        backend
            .change(SourceAction::Add {
                url: "https://mirror.example/index.json".into(),
                official_mirror: true,
            })
            .unwrap();
        backend.refresh(source_id(2)).unwrap();
        let real_candidates = backend.catalog().unwrap().candidates;

        let no_matches = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    2,
                    SourceKind::OfficialMirror,
                    Some("https://mirror.example/index.json"),
                    SourceStatus::Current,
                )],
                candidates: real_candidates,
            },
            false,
            &[],
            true,
            0,
        );
        assert!(no_matches.banner.is_none());
        assert_eq!(no_matches.empty, Some(CatalogEmptyState::NoMatches));
        assert!(no_matches.actions.contains(&CatalogAction::ShowAll));
        assert!(no_matches.actions.contains(&CatalogAction::RefreshDevices));

        let disabled = CatalogState::analyze(
            &Catalog {
                sources: vec![source_row(
                    1,
                    SourceKind::Official,
                    Some("https://izrino.github.io/RigPanel-Plugins/index.json"),
                    SourceStatus::Disabled,
                )],
                candidates: Vec::new(),
            },
            false,
            &[],
            false,
            0,
        );
        assert!(disabled.banner.is_none());
        assert_eq!(disabled.empty, Some(CatalogEmptyState::AllDisabled));
        assert!(disabled.actions.contains(&CatalogAction::OpenSettings));
        assert!(disabled.actions.contains(&CatalogAction::ImportLocal));
    }
}
