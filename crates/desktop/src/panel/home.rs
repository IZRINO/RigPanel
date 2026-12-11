//! Home page state model and guidance views for "我的设备".

use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{Disableable, Icon, IconName, Sizable},
    prelude::*,
    *,
};
use rigpanel_platform::{
    Dashboard,
    plugin_sources::{Candidate, Catalog, SourceKind, SourceStatus},
};

use super::{
    Command, Panel,
    plugin_management::{PluginLaunch, PluginTab},
};
use crate::theme::{
    BODY, CAPTION, Palette, RADIUS_CARD, RADIUS_MD, SECTION_TITLE, controls::Button,
};

pub(super) const EMPTY_TITLE: &str = "还没有设备插件";
pub(super) const EMPTY_DESCRIPTION: &str = "浏览插件源为设备选装插件，或导入你已有的插件包。";
pub(super) const BROWSE_SOURCES_LABEL: &str = "浏览插件源";
pub(super) const VIEW_MATCHING_LABEL: &str = "查看匹配插件";
pub(super) const IMPORT_PLUGIN_LABEL: &str = "导入插件";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CatalogSummary {
    pub(super) loading: bool,
    pub(super) load_error: bool,
    pub(super) available_candidates: usize,
    pub(super) matching_count: usize,
    pub(super) matching_from_snapshot: usize,
    pub(super) matching_from_network: usize,
    pub(super) network_source_failed: bool,
    pub(super) never_refreshed_source: bool,
    pub(super) refreshing_sources: bool,
}

impl CatalogSummary {
    pub(super) fn analyze(
        catalog: Option<&Catalog>,
        load_error: bool,
        in_flight: bool,
        connected: &[(u16, u16)],
        dashboard: Option<&Dashboard>,
    ) -> Self {
        let Some(catalog) = catalog else {
            return Self {
                loading: in_flight || !load_error,
                load_error: !in_flight && load_error,
                ..Self::default()
            };
        };
        let mut summary = Self {
            loading: in_flight,
            refreshing_sources: in_flight,
            ..Self::default()
        };
        for source in &catalog.sources {
            if source.kind == SourceKind::Snapshot || !source.enabled {
                continue;
            }
            match source.status {
                SourceStatus::Failed(_) => summary.network_source_failed = true,
                SourceStatus::NeverRefreshed => summary.never_refreshed_source = true,
                SourceStatus::Refreshing => summary.refreshing_sources = true,
                _ => {}
            }
        }
        for candidate in &catalog.candidates {
            if candidate.problem.is_some() {
                continue;
            }
            summary.available_candidates += 1;
            if is_actionable_match(candidate, connected, dashboard) {
                summary.matching_count += 1;
                if candidate.source.kind == SourceKind::Snapshot {
                    summary.matching_from_snapshot += 1;
                } else {
                    summary.matching_from_network += 1;
                }
            }
        }
        summary
    }

    pub(super) fn offline_snapshot_only_matches(self) -> bool {
        self.matching_from_snapshot > 0 && self.matching_from_network == 0
    }
}

pub(super) fn is_actionable_match(
    candidate: &Candidate,
    connected: &[(u16, u16)],
    dashboard: Option<&Dashboard>,
) -> bool {
    if candidate.problem.is_some() || !candidate.matches(connected) {
        return false;
    }
    let entry = candidate.entry();
    !dashboard.is_some_and(|dashboard| {
        dashboard.devices.iter().any(|row| {
            row.plugin_id == entry.plugin_id
                && row.content_sha256.as_deref() == Some(entry.content_sha256.as_str())
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeaderInventory {
    Busy(&'static str),
    Unconfirmed,
    Omitted,
    Connected(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EmptyPrimaryAction {
    BrowseSources,
    ViewMatchingPlugins,
}

impl EmptyPrimaryAction {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::BrowseSources => BROWSE_SOURCES_LABEL,
            Self::ViewMatchingPlugins => VIEW_MATCHING_LABEL,
        }
    }

    pub(super) const fn accessibility_id(self) -> &'static str {
        match self {
            Self::BrowseSources => "home-browse-plugin-sources",
            Self::ViewMatchingPlugins => "home-view-matching-plugins",
        }
    }

    pub(super) const fn launch(self) -> PluginLaunch {
        match self {
            Self::BrowseSources => PluginLaunch::sources(false),
            Self::ViewMatchingPlugins => PluginLaunch::sources(true),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogEmptyState {
    Ready,
    Loading,
    EmptyDirectory,
    Unavailable { retryable: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ZeroPluginGuide {
    pub(super) title: &'static str,
    pub(super) description: &'static str,
    pub(super) primary: EmptyPrimaryAction,
    pub(super) matching_count: usize,
    pub(super) offline_snapshot_match: bool,
    pub(super) rejected_plugins: usize,
    pub(super) catalog_state: CatalogEmptyState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MatchBanner {
    pub(super) matching_count: usize,
    pub(super) offline_snapshot_only: bool,
}

impl MatchBanner {
    pub(super) const fn launch(self) -> PluginLaunch {
        PluginLaunch::sources(true)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HomeBody {
    InitialScan,
    RefreshFailed {
        detail: String,
    },
    ZeroPlugins(ZeroPluginGuide),
    Devices {
        match_banner: Option<MatchBanner>,
        background_scan_failed: bool,
        all_offline: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HomeView {
    pub(super) header: HeaderInventory,
    pub(super) body: HomeBody,
}

pub(super) struct HomeInputs<'a> {
    pub(super) dashboard: Option<&'a Dashboard>,
    pub(super) busy: Option<&'static str>,
    pub(super) scan_error: Option<&'a str>,
    pub(super) home_scan_failed: bool,
    pub(super) rejected_plugins: usize,
    pub(super) catalog: CatalogSummary,
}

impl HomeView {
    pub(super) fn resolve(inputs: HomeInputs<'_>) -> Self {
        let header = if let Some(pending) = inputs.busy {
            HeaderInventory::Busy(pending)
        } else if inputs.scan_error.is_some() || inputs.home_scan_failed {
            HeaderInventory::Unconfirmed
        } else if let Some(dashboard) = inputs.dashboard {
            if dashboard.devices.is_empty() {
                HeaderInventory::Omitted
            } else {
                HeaderInventory::Connected(dashboard.connected_device_count())
            }
        } else {
            HeaderInventory::Omitted
        };

        let body = match inputs.dashboard {
            None => match inputs.scan_error {
                Some(detail) => HomeBody::RefreshFailed {
                    detail: detail.to_owned(),
                },
                None => HomeBody::InitialScan,
            },
            Some(dashboard) if dashboard.devices.is_empty() => {
                let primary = if inputs.catalog.matching_count > 0 {
                    EmptyPrimaryAction::ViewMatchingPlugins
                } else {
                    EmptyPrimaryAction::BrowseSources
                };
                let catalog_state = if inputs.catalog.matching_count > 0 {
                    CatalogEmptyState::Ready
                } else if inputs.catalog.available_candidates == 0
                    && (inputs.catalog.loading || inputs.catalog.refreshing_sources)
                {
                    CatalogEmptyState::Loading
                } else if inputs.catalog.load_error {
                    CatalogEmptyState::Unavailable { retryable: true }
                } else if inputs.catalog.available_candidates == 0 {
                    if inputs.catalog.network_source_failed || inputs.catalog.never_refreshed_source
                    {
                        CatalogEmptyState::Unavailable { retryable: true }
                    } else {
                        CatalogEmptyState::EmptyDirectory
                    }
                } else {
                    CatalogEmptyState::Ready
                };
                HomeBody::ZeroPlugins(ZeroPluginGuide {
                    title: EMPTY_TITLE,
                    description: EMPTY_DESCRIPTION,
                    primary,
                    matching_count: inputs.catalog.matching_count,
                    offline_snapshot_match: inputs.catalog.offline_snapshot_only_matches(),
                    rejected_plugins: inputs.rejected_plugins,
                    catalog_state,
                })
            }
            Some(dashboard) => HomeBody::Devices {
                match_banner: (inputs.catalog.matching_count > 0).then_some(MatchBanner {
                    matching_count: inputs.catalog.matching_count,
                    offline_snapshot_only: inputs.catalog.offline_snapshot_only_matches(),
                }),
                background_scan_failed: inputs.home_scan_failed,
                all_offline: dashboard.devices.iter().all(|row| !row.connected),
            },
        };

        Self { header, body }
    }
}

/// Painted surface roles for home state containers and banners, verified by
/// contrast tests in `theme::tests`.
pub(crate) struct HomeBannerPaint {
    pub(crate) fill: Hsla,
    pub(crate) border: Hsla,
    pub(crate) icon: Hsla,
    pub(crate) title: Hsla,
    pub(crate) detail: Hsla,
}

impl HomeBannerPaint {
    pub(crate) fn match_strip(p: Palette) -> Self {
        Self {
            fill: p.accent_subtle,
            border: p.accent,
            icon: p.link,
            title: p.ink,
            detail: p.muted,
        }
    }

    pub(crate) fn warning_strip(p: Palette) -> Self {
        Self {
            fill: p.raised,
            border: p.control_border,
            icon: p.state_ink(p.warning),
            title: p.ink,
            detail: p.muted,
        }
    }

    pub(crate) fn offline_strip(p: Palette) -> Self {
        Self {
            fill: p.raised,
            border: p.border,
            icon: p.muted,
            title: p.ink,
            detail: p.muted,
        }
    }

    pub(crate) fn guide_card(p: Palette) -> Self {
        Self {
            fill: p.surface,
            border: p.border,
            icon: p.muted,
            title: p.ink,
            detail: p.muted,
        }
    }
}

fn heading(id: &'static str, title: &'static str, color: Hsla) -> impl IntoElement {
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(title)
        .whitespace_normal()
        .text_size(SECTION_TITLE)
        .line_height(SECTION_TITLE + px(5.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(title)
}

fn text_node(
    id: &'static str,
    value: impl Into<SharedString>,
    size: Pixels,
    color: Hsla,
) -> Stateful<Div> {
    let value = value.into();
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(value.clone())
        .aria_value(value.clone())
        .whitespace_normal()
        .text_size(size)
        .line_height(size + px(6.))
        .text_color(color)
        .child(value)
}

pub(super) fn render_initial_scan(p: Palette) -> AnyElement {
    let paint = HomeBannerPaint::guide_card(p);
    div()
        .id("home-scanning")
        .accessibility_id("home-scanning")
        .w_full()
        .max_w(px(640.))
        .rounded(RADIUS_CARD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .p_6()
        .flex()
        .flex_col()
        .items_start()
        .gap_2()
        .child(
            Icon::new(IconName::RefreshCw)
                .size_5()
                .text_color(paint.icon),
        )
        .child(heading(
            "home-scanning-title",
            "正在查找设备与插件…",
            paint.title,
        ))
        .child(text_node(
            "home-scanning-detail",
            "正在本地检查已连接的 USB 设备和已导入的插件包，请稍候。",
            BODY,
            paint.detail,
        ))
        .into_any_element()
}

pub(super) fn render_refresh_failed(
    detail: &str,
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> AnyElement {
    let paint = HomeBannerPaint::guide_card(p);
    div()
        .id("home-scan-error")
        .accessibility_id("home-scan-error")
        .w_full()
        .max_w(px(640.))
        .rounded(RADIUS_CARD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .p_6()
        .flex()
        .flex_col()
        .items_start()
        .gap_3()
        .child(
            Icon::new(IconName::CircleAlert)
                .size_5()
                .text_color(p.danger_ink),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(heading(
                    "home-scan-error-title",
                    "未能刷新设备列表",
                    paint.title,
                ))
                .child(text_node(
                    "home-scan-error-detail",
                    detail.to_owned(),
                    BODY,
                    paint.detail,
                )),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .pt_1()
                .child(
                    Button::new("home-retry-refresh")
                        .accessibility_id("home-retry-refresh")
                        .primary()
                        .icon(IconName::RefreshCw)
                        .label("重试刷新")
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.begin(Command::Refresh, cx);
                        })),
                )
                .child(
                    Button::new("home-error-open-plugins")
                        .accessibility_id("home-error-open-plugins")
                        .label("打开插件管理")
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_plugin_management(PluginLaunch::local(), window, cx);
                        })),
                ),
        )
        .into_any_element()
}

pub(super) fn render_zero_plugin_guide(
    guide: &ZeroPluginGuide,
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> AnyElement {
    let paint = HomeBannerPaint::guide_card(p);
    let primary_launch = guide.primary.launch();
    let match_hint = (guide.matching_count > 0).then(|| {
        if guide.offline_snapshot_match {
            format!(
                "已从官方离线快照找到 {} 个匹配已连接设备的候选插件，可先离线预览再分别确认导入和授权。",
                guide.matching_count
            )
        } else {
            format!(
                "已找到 {} 个匹配已连接设备的候选插件，点击下方按钮将直接筛选显示。",
                guide.matching_count
            )
        }
    });
    let rejected_hint = (guide.rejected_plugins > 0).then(|| {
        format!(
            "本机插件目录中有 {} 个插件包未能加载，请前往本机插件列表查看拒载原因或重新导入。",
            guide.rejected_plugins
        )
    });
    let catalog_hint = match guide.catalog_state {
        CatalogEmptyState::Ready => None,
        CatalogEmptyState::Loading => Some(("正在读取插件源目录…", p.muted, false)),
        CatalogEmptyState::EmptyDirectory => Some((
            "当前插件源目录暂无可用候选插件，可前往插件源管理来源或直接导入本地插件包。",
            p.muted,
            false,
        )),
        CatalogEmptyState::Unavailable { retryable } => Some((
            "当前插件源目录暂时不可用，可检查网络后重试读取，或直接导入你已有的插件包。",
            p.state_ink(p.warning),
            retryable,
        )),
    };

    div()
        .id("home-empty-guide")
        .accessibility_id("home-empty-guide")
        .w_full()
        .max_w(px(640.))
        .rounded(RADIUS_CARD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .p_6()
        .flex()
        .flex_col()
        .items_start()
        .gap_3()
        .child(
            Icon::new(AssetIcon::Plug)
                .size_5()
                .text_color(if guide.matching_count > 0 {
                    p.link
                } else {
                    paint.icon
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(heading("home-empty-title", guide.title, paint.title))
                .child(text_node(
                    "home-empty-description",
                    guide.description,
                    BODY,
                    paint.detail,
                )),
        )
        .when_some(match_hint, |card, text| {
            card.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .mt(px(2.))
                            .size_4()
                            .flex_shrink_0()
                            .text_color(p.link),
                    )
                    .child(text_node("home-empty-match-hint", text, CAPTION, p.link)),
            )
        })
        .when_some(rejected_hint, |card, text| {
            let warn = p.state_ink(p.warning);
            card.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .mt(px(2.))
                            .size_4()
                            .flex_shrink_0()
                            .text_color(warn),
                    )
                    .child(text_node("home-rejected-plugins-hint", text, CAPTION, warn)),
            )
        })
        .when_some(catalog_hint, |card, (text, color, _)| {
            card.child(text_node("home-catalog-status", text, CAPTION, color))
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .pt_1()
                .child(
                    Button::new("home-empty-primary")
                        .accessibility_id(guide.primary.accessibility_id())
                        .primary()
                        .label(guide.primary.label())
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.open_plugin_management(primary_launch, window, cx);
                        })),
                )
                .child(
                    Button::new("home-empty-import")
                        .accessibility_id("home-import-plugin")
                        .label(IMPORT_PLUGIN_LABEL)
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_plugin_management(PluginLaunch::import_local(), window, cx);
                        })),
                )
                .when(guide.rejected_plugins > 0, |actions| {
                    actions.child(
                        Button::new("home-view-rejected-plugins")
                            .accessibility_id("home-view-rejected-plugins")
                            .ghost()
                            .label("查看拒载插件")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_plugin_management(
                                    PluginLaunch {
                                        tab: PluginTab::Local,
                                        only_matches: false,
                                        start_import: false,
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    )
                })
                .when(
                    matches!(
                        guide.catalog_state,
                        CatalogEmptyState::Unavailable { retryable: true }
                    ),
                    |actions| {
                        actions.child(
                            Button::new("home-retry-catalog")
                                .accessibility_id("home-retry-catalog")
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label("重试读取目录")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.retry_plugin_sources(cx);
                                })),
                        )
                    },
                ),
        )
        .into_any_element()
}

pub(super) fn render_match_banner(
    banner: MatchBanner,
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> AnyElement {
    let paint = HomeBannerPaint::match_strip(p);
    let title = format!("发现 {} 个匹配已连接设备的插件", banner.matching_count);
    let detail = if banner.offline_snapshot_only {
        "来自官方离线快照，可先离线预览再分别确认导入与授权"
    } else {
        "打开已按已连接设备筛选的候选列表"
    };
    let launch = banner.launch();
    div()
        .id("home-match-banner")
        .accessibility_id("home-match-banner")
        .w_full()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .px_4()
        .py_3()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    Icon::new(AssetIcon::Plug)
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
                        .gap(px(2.))
                        .child(
                            text_node("home-match-banner-title", title, BODY, paint.title)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(text_node(
                            "home-match-banner-detail",
                            detail,
                            CAPTION,
                            paint.detail,
                        )),
                ),
        )
        .child(
            Button::new("open-plugin-recommendations")
                .accessibility_id("open-plugin-recommendations")
                .small()
                .label(VIEW_MATCHING_LABEL)
                .disabled(busy)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.open_plugin_management(launch, window, cx);
                })),
        )
        .into_any_element()
}

pub(super) fn render_background_scan_error(
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> AnyElement {
    let paint = HomeBannerPaint::warning_strip(p);
    div()
        .id("home-background-scan-error")
        .accessibility_id("home-background-scan-error")
        .w_full()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .px_4()
        .py_2()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size_4()
                        .flex_shrink_0()
                        .text_color(paint.icon),
                )
                .child(text_node(
                    "home-background-scan-error-text",
                    "设备列表刷新失败，当前显示上次确认的状态。",
                    CAPTION,
                    paint.title,
                )),
        )
        .child(
            Button::new("home-retry-background-refresh")
                .accessibility_id("home-retry-refresh")
                .small()
                .icon(IconName::RefreshCw)
                .label("重试刷新")
                .disabled(busy)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.begin(Command::Refresh, cx);
                })),
        )
        .into_any_element()
}

pub(super) fn render_all_offline_strip(
    busy: bool,
    p: Palette,
    cx: &mut Context<Panel>,
) -> AnyElement {
    let paint = HomeBannerPaint::offline_strip(p);
    div()
        .id("home-all-offline")
        .accessibility_id("home-all-offline")
        .w_full()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(paint.border)
        .bg(paint.fill)
        .px_4()
        .py_2()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Inbox)
                        .size_4()
                        .flex_shrink_0()
                        .text_color(paint.icon),
                )
                .child(text_node(
                    "home-all-offline-text",
                    "已加载设备插件，当前没有已连接的设备。接入 USB 设备或接收器后可刷新状态。",
                    CAPTION,
                    paint.detail,
                )),
        )
        .child(
            Button::new("home-offline-refresh")
                .accessibility_id("home-offline-refresh")
                .small()
                .icon(IconName::RefreshCw)
                .label("刷新设备")
                .disabled(busy)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.begin(Command::Refresh, cx);
                })),
        )
        .into_any_element()
}

#[cfg(test)]
pub(super) mod tests;
