//! Persistent `64px` left navigation rail (`设备` / `配置` / `宏` / `插件` / `设置`).
//! Collapses to a compact horizontal top switcher bar below `640px` client width so
//! `520×400` windows retain full content width.

use gpui_kit::{
    assets::IconName as AssetIcon,
    base::A11yDisabledExt as _,
    component::{Icon, IconName, tooltip::Tooltip},
    prelude::*,
    *,
};

use crate::theme::{
    CAPTION, CHANNEL_ID, LH_CAPTION, LH_CHANNEL_ID, Palette, RADIUS_SHARP, focus_outline, ui_font,
};

pub(super) const RAIL_WIDTH: Pixels = px(64.);
pub(super) const COMPACT_HEIGHT: Pixels = px(48.);
const COMPACT_BREAKPOINT: Pixels = px(640.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActiveRoute {
    Devices,
    Profiles,
    Macros,
    Plugins,
    AppSettings,
    DeviceSettings,
}

impl ActiveRoute {
    pub(super) fn rail_selection(self) -> RailDestination {
        match self {
            Self::Devices | Self::DeviceSettings => RailDestination::Devices,
            Self::Profiles => RailDestination::Profiles,
            Self::Macros => RailDestination::Macros,
            Self::Plugins => RailDestination::Plugins,
            Self::AppSettings => RailDestination::AppSettings,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RailDestination {
    Devices,
    Profiles,
    Macros,
    Plugins,
    AppSettings,
}

impl RailDestination {
    const ALL: [Self; 5] = [
        Self::Devices,
        Self::Profiles,
        Self::Macros,
        Self::Plugins,
        Self::AppSettings,
    ];

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Devices => "nav-devices",
            Self::Profiles => "nav-profiles",
            Self::Macros => "nav-macros",
            Self::Plugins => "nav-plugins",
            Self::AppSettings => "nav-app-settings",
        }
    }

    pub(super) fn short_label(self) -> &'static str {
        match self {
            Self::Devices => "设备",
            Self::Profiles => "配置",
            Self::Macros => "宏",
            Self::Plugins => "插件",
            Self::AppSettings => "设置",
        }
    }

    pub(super) fn tooltip_label(self) -> &'static str {
        match self {
            Self::Devices => "我的设备",
            Self::Profiles => "配置与前景联动",
            Self::Macros => "宏与脚本",
            Self::Plugins => "插件管理",
            Self::AppSettings => "应用设置",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Devices => Icon::new(AssetIcon::LayoutGrid),
            Self::Profiles => Icon::new(AssetIcon::Layers),
            Self::Macros => Icon::new(AssetIcon::Workflow),
            Self::Plugins => Icon::new(AssetIcon::Plug),
            Self::AppSettings => Icon::new(IconName::Settings),
        }
    }
}

pub(super) fn is_compact(viewport_width: Pixels) -> bool {
    viewport_width < COMPACT_BREAKPOINT
}

pub(super) fn rail_width(viewport_width: Pixels) -> Pixels {
    if is_compact(viewport_width) {
        px(0.)
    } else {
        RAIL_WIDTH
    }
}

pub(super) fn render(
    active: ActiveRoute,
    viewport_width: Pixels,
    disabled: bool,
    p: Palette,
    window: &mut Window,
    cx: &mut App,
    on_select: impl Fn(RailDestination, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let selected = active.rail_selection();
    let compact = is_compact(viewport_width);
    let on_select = std::rc::Rc::new(on_select);

    let handles: std::rc::Rc<Vec<FocusHandle>> = std::rc::Rc::new(
        RailDestination::ALL
            .into_iter()
            .map(|dest| {
                window
                    .use_keyed_state(format!("rail-focus:{}", dest.id()), cx, |_, cx| {
                        cx.focus_handle()
                    })
                    .read(cx)
                    .clone()
            })
            .collect(),
    );
    let selected_index = RailDestination::ALL
        .iter()
        .position(|&dest| dest == selected)
        .unwrap_or(0);
    let entry_index = handles
        .iter()
        .position(|handle| handle.is_focused(window))
        .unwrap_or(selected_index);

    let items = RailDestination::ALL
        .into_iter()
        .enumerate()
        .map(|(index, dest)| {
            let is_active = dest == selected;
            let id = dest.id();
            let short_label = dest.short_label();
            let tooltip_label = dest.tooltip_label();
            let on_select = std::rc::Rc::clone(&on_select);
            let focus = handles[index].clone();
            let nav_handles = std::rc::Rc::clone(&handles);
            let fg = if disabled {
                p.muted
            } else if is_active {
                p.state_ink(p.accent)
            } else {
                p.muted
            };
            let border = if disabled {
                p.control_border
            } else if is_active {
                p.accent
            } else {
                transparent_black()
            };
            let bg = if disabled {
                p.canvas
            } else if is_active {
                p.accent_subtle
            } else {
                p.rail
            };
            let button = div()
                .id(id)
                .accessibility_id(id)
                .role(Role::Tab)
                .aria_label(short_label)
                .aria_selected(is_active)
                .track_focus(&focus.tab_stop(!disabled && index == entry_index))
                .rounded(RADIUS_SHARP)
                .border_1()
                .border_color(border)
                .bg(bg)
                .text_color(fg)
                .flex()
                .items_center()
                .justify_center()
                .when(disabled, |s| s.border_dashed().cursor_not_allowed())
                .when(!disabled && !is_active, |s| {
                    s.cursor_pointer()
                        .hover(move |s| s.bg(p.hover).text_color(p.ink))
                })
                .when(!disabled && is_active, |s| s.cursor_pointer())
                .focus_visible(move |s| focus_outline(s, p))
                .tooltip(move |window, cx| Tooltip::new(tooltip_label).build(window, cx))
                // `div().on_click` natively handles pointer clicks, Enter/Space keyboard
                // activation, and UIA Invoke without double-firing.
                .on_click(move |_, window, cx| {
                    if !disabled {
                        on_select(dest, window, cx);
                    }
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if disabled || event.keystroke.modifiers.modified() {
                        return;
                    }
                    let count = nav_handles.len();
                    let next = match (compact, event.keystroke.key.as_str()) {
                        (false, "down") | (true, "right") => Some((index + 1) % count),
                        (false, "up") | (true, "left") => Some((index + count - 1) % count),
                        (_, "home") => Some(0),
                        (_, "end") => Some(count - 1),
                        _ => None,
                    };
                    if let Some(target) = next {
                        window.focus(&nav_handles[target], cx);
                        cx.stop_propagation();
                    }
                });

            if compact {
                button
                    .h(px(32.))
                    .px_2()
                    .gap_1()
                    .flex_shrink_0()
                    .child(dest.icon().size(px(16.)).flex_shrink_0())
                    .child(
                        div()
                            .font(ui_font(cx))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .child(short_label),
                    )
                    .a11y_disabled(disabled)
                    .into_any_element()
            } else {
                button
                    .size(px(48.))
                    .flex_col()
                    .gap_1()
                    .flex_shrink_0()
                    .child(dest.icon().size(px(16.)).flex_shrink_0())
                    .child(
                        div()
                            .font(ui_font(cx))
                            .text_size(CHANNEL_ID)
                            .line_height(LH_CHANNEL_ID)
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .child(short_label),
                    )
                    .a11y_disabled(disabled)
                    .into_any_element()
            }
        });

    if compact {
        div()
            .id("channel-rail-compact")
            .role(Role::TabList)
            .aria_label("主导航")
            .aria_orientation(Orientation::Horizontal)
            .w_full()
            .h(COMPACT_HEIGHT)
            .px_4()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .bg(p.rail)
            .border_b_1()
            .border_color(p.border)
            .children(items)
            .into_any_element()
    } else {
        div()
            .id("channel-rail")
            .role(Role::TabList)
            .aria_label("主导航")
            .aria_orientation(Orientation::Vertical)
            .w(RAIL_WIDTH)
            .h_full()
            .py_2()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .bg(p.rail)
            .border_r_1()
            .border_color(p.border)
            .children(items)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ActiveRoute, RAIL_WIDTH, RailDestination, is_compact, rail_width};
    use gpui_kit::px;

    #[test]
    fn route_maps_to_expected_rail_destination() {
        assert_eq!(
            ActiveRoute::Devices.rail_selection(),
            RailDestination::Devices
        );
        assert_eq!(
            ActiveRoute::DeviceSettings.rail_selection(),
            RailDestination::Devices
        );
        assert_eq!(
            ActiveRoute::Profiles.rail_selection(),
            RailDestination::Profiles
        );
        assert_eq!(
            ActiveRoute::Macros.rail_selection(),
            RailDestination::Macros
        );
        assert_eq!(
            ActiveRoute::Plugins.rail_selection(),
            RailDestination::Plugins
        );
        assert_eq!(
            ActiveRoute::AppSettings.rail_selection(),
            RailDestination::AppSettings
        );
    }

    #[test]
    fn rail_collapses_below_640px_breakpoint() {
        assert!(is_compact(px(520.)));
        assert!(is_compact(px(639.)));
        assert!(!is_compact(px(640.)));
        assert!(!is_compact(px(960.)));
        assert_eq!(rail_width(px(639.)), px(0.));
        assert_eq!(rail_width(px(640.)), RAIL_WIDTH);
    }

    #[test]
    fn rail_labels_use_plain_chinese_and_avoid_page_heading_collisions() {
        let pairs = [
            (RailDestination::Devices, "设备", "我的设备"),
            (RailDestination::Profiles, "配置", "配置与前景联动"),
            (RailDestination::Macros, "宏", "宏与脚本"),
            (RailDestination::Plugins, "插件", "插件管理"),
            (RailDestination::AppSettings, "设置", "应用设置"),
        ];
        for (dest, short, tooltip) in pairs {
            assert_eq!(dest.short_label(), short);
            assert_eq!(dest.tooltip_label(), tooltip);
            assert_ne!(dest.short_label(), dest.tooltip_label());
        }
    }
}
