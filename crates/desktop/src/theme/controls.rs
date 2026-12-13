//! RigPanel paint on Kit controls. Activation, keyboard routing, accessible
//! actions and popup behavior stay with the corresponding Kit primitives.

use super::{BODY, CAPTION, Palette, RADIUS_PILL, RADIUS_SM, RADIUS_XS, focus_outline};
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, Hsla, InteractiveElement,
    Interactivity, IntoElement, ParentElement, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window,
    base::{Link, Switch as BaseSwitch},
    component::{
        Disableable, FocusableExt, Icon, Selectable, Sizable, Size,
        button::{Button as KitButton, ButtonCustomVariant, ButtonVariants},
        menu::DropdownMenu,
    },
    div,
    prelude::FluentBuilder,
    px, transparent_black,
};

mod field;
pub(crate) use field::Field;

#[derive(Clone, Copy)]
pub(super) enum ButtonKind {
    Secondary,
    Primary,
    DangerOutline,
    Danger,
    Quiet,
}

/// Final layers consumed by Kit. A custom variant accepts hover and pressed
/// colors verbatim. Its normal fill and disabled styles accept instance paint.
pub(super) struct ButtonPaint {
    pub(super) fill: Hsla,
    pub(super) hover: Hsla,
    pub(super) pressed: Hsla,
    pub(super) border: Hsla,
    pub(super) ink: Hsla,
}

impl ButtonKind {
    pub(super) fn paint(self, p: Palette, selected: bool, disabled: bool) -> ButtonPaint {
        let (fill, hover, pressed, border, ink) = if disabled {
            (
                p.canvas,
                p.canvas,
                p.canvas,
                p.control_border.opacity(0.94),
                p.muted,
            )
        } else if selected {
            (
                p.accent_subtle,
                p.accent_subtle,
                p.accent_subtle,
                p.accent,
                p.ink,
            )
        } else {
            match self {
                Self::Primary => (
                    p.accent_fill,
                    p.accent_fill_hover,
                    p.accent_fill,
                    p.accent,
                    p.on_accent,
                ),
                Self::Danger => (
                    p.danger_fill,
                    p.danger_fill_hover,
                    p.danger_fill,
                    p.danger_ink,
                    p.on_accent,
                ),
                Self::DangerOutline => (p.raised, p.hover, p.raised, p.danger_ink, p.danger_ink),
                Self::Secondary => (p.raised, p.hover, p.accent_subtle, p.control_border, p.ink),
                Self::Quiet => (
                    transparent_black(),
                    p.hover,
                    p.accent_subtle,
                    transparent_black(),
                    p.ink,
                ),
            }
        };
        ButtonPaint {
            fill,
            hover,
            pressed,
            border,
            ink,
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Button {
    inner: KitButton,
    kind: ButtonKind,
    disabled: bool,
    label: Option<SharedString>,
    has_accessible_name: bool,
}

impl Button {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            inner: KitButton::new(id),
            kind: ButtonKind::Secondary,
            disabled: false,
            label: None,
            has_accessible_name: false,
        }
    }

    pub(crate) fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }

    pub(crate) fn ghost(mut self) -> Self {
        self.kind = ButtonKind::Quiet;
        self
    }

    pub(crate) fn danger_outline(mut self) -> Self {
        self.kind = ButtonKind::DangerOutline;
        self
    }

    pub(crate) fn danger(mut self) -> Self {
        self.kind = ButtonKind::Danger;
        self
    }

    pub(crate) fn outline(mut self) -> Self {
        self.kind = ButtonKind::Secondary;
        self
    }

    pub(crate) fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub(crate) fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_id(id);
        self
    }

    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self.has_accessible_name = true;
        self
    }

    pub(crate) fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.inner = self.inner.tooltip(text);
        self
    }

    pub(crate) fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.inner = self.inner.icon(icon.into());
        self
    }

    pub(crate) fn aria_expanded(mut self, expanded: bool) -> Self {
        self.inner = self.inner.aria_expanded(expanded);
        self
    }

    pub(crate) fn toggled(mut self, value: bool) -> Self {
        self.inner = self.inner.toggled(value);
        self
    }

    pub(crate) fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.inner = self.inner.track_focus(focus);
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self.inner.on_click(handler);
        self
    }
}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl Sizable for Button {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.inner = self.inner.with_size(size);
        self
    }
}

impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }
}

impl Selectable for Button {
    fn selected(mut self, selected: bool) -> Self {
        self.inner = self.inner.selected(selected);
        self
    }

    fn is_selected(&self) -> bool {
        self.inner.is_selected()
    }

    fn open(mut self, open: bool) -> Self {
        self.inner = self.inner.open(open);
        self
    }

    fn is_open(&self) -> bool {
        self.inner.is_open()
    }
}

impl DropdownMenu for Button {}

impl RenderOnce for Button {
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let mut paint = self
            .kind
            .paint(p, self.is_selected() || self.is_open(), self.disabled);
        // Active preset/PEQ tiles can carry an independent preview or validation
        // edge. Disabled controls always use the shared neutral treatment.
        if !self.disabled {
            let style = self.inner.style();
            if let Some(border) = style.border_color {
                paint.border = border;
            }
            if let Some(fill) = style
                .background
                .as_ref()
                .and_then(|fill| fill.color())
                .and_then(|bg| bg.as_solid())
            {
                paint.fill = fill;
            }
        }
        // Never pass `outline()` to Kit's custom variant: it tints the border
        // and background again. Use its unmodified custom edge and our 1px line.
        crate::panel::reveal_on_focus(
            self.inner
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(paint.border)
                        .foreground(paint.ink)
                        .hover(paint.hover)
                        .active(paint.pressed),
                )
                .border_1()
                .border_color(paint.border)
                .bg(paint.fill)
                .text_color(paint.ink)
                // Kit's built-in label hardcodes rem-based sizes. A text child
                // keeps the design's 13px control type and the full accessible name.
                .when_some(self.label, |button, label| {
                    button
                        .when(!self.has_accessible_name, |b| {
                            b.accessibility_label(label.clone())
                        })
                        .child(div().min_w_0().truncate().text_size(BODY).child(label))
                })
                .when(self.disabled, |button| {
                    button.border_dashed().cursor_not_allowed()
                })
                .focus_ring(false)
                .focus_visible(|style| focus_outline(style, p)),
        )
    }
}

pub(super) struct SwitchPaint {
    pub(super) track: Hsla,
    pub(super) border: Hsla,
    pub(super) thumb: Hsla,
}

impl SwitchPaint {
    pub(super) fn new(p: Palette, checked: bool, disabled: bool) -> Self {
        let (track, border, thumb) = if disabled {
            (p.canvas, p.control_border.opacity(0.94), p.muted)
        } else if checked {
            (p.accent_fill, p.accent, p.on_accent)
        } else {
            (p.control_border, p.control_border, p.on_accent)
        };
        Self {
            track,
            border,
            thumb,
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Switch {
    inner: BaseSwitch,
    checked: bool,
    disabled: bool,
}

impl Switch {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            inner: BaseSwitch::new(id),
            checked: false,
            disabled: false,
        }
    }

    pub(crate) fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_id(id);
        self
    }

    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self
    }

    pub(crate) fn aria_description(mut self, description: impl Into<SharedString>) -> Self {
        self.inner = self.inner.aria_description(description);
        self
    }

    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self.inner = self.inner.checked(checked);
        self
    }

    pub(crate) fn on_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self
            .inner
            .on_change(move |value, _, win, cx| handler(&value, win, cx));
        self
    }
}

impl Styled for Switch {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl Disableable for Switch {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let paint = SwitchPaint::new(p, self.checked, self.disabled);
        crate::panel::reveal_on_focus(
            self.inner
                .flex()
                .items_center()
                .w(px(36.))
                .h(px(20.))
                .px(px(2.))
                .rounded(RADIUS_PILL)
                .border_1()
                .border_color(paint.border)
                .bg(paint.track)
                .when(self.checked, |track| track.justify_end())
                .when(self.disabled, |track| {
                    track.border_dashed().cursor_not_allowed()
                })
                .focus_visible(|style| focus_outline(style, p))
                .child(div().size(px(14.)).rounded(RADIUS_PILL).bg(paint.thumb)),
        )
    }
}

pub(crate) fn native_link(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    href: impl Into<SharedString>,
    p: Palette,
) -> Link {
    let id = id.into();
    let label = label.into();
    let href = href.into();
    Link::new(id.clone())
        .accessibility_id(id)
        .accessibility_label(label.clone())
        .aria_description(href.clone())
        .href(href)
        .open_with(|url, _, _, cx| {
            #[cfg(test)]
            if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
                && let Some(path) = std::env::var_os("RIGPANEL_SMOKE_OPEN_URL_FILE")
            {
                let value = url.to_owned();
                cx.background_executor()
                    .spawn(async move {
                        use std::{io::Write, path::Path};

                        let path = Path::new(&path);
                        let mut probe = tempfile::NamedTempFile::new_in(
                            path.parent().expect("smoke open url probe directory"),
                        )
                        .expect("create smoke open url probe");
                        probe
                            .write_all(value.as_bytes())
                            .expect("write smoke open url probe");
                        probe.persist(path).expect("replace smoke open url probe");
                    })
                    .detach();
                return;
            }
            cx.open_url(url);
        })
        .cursor_pointer()
        .rounded(RADIUS_SM)
        .text_size(BODY)
        .text_color(p.link)
        .underline()
        .hover(|style| style.bg(p.accent_subtle))
        .focus_visible(|style| focus_outline(style, p))
        .child(label)
}

pub(crate) fn status_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    ink: Hsla,
    p: Palette,
) -> Stateful<Div> {
    let id = id.into();
    let label = label.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Label)
        .aria_value(label.clone())
        .rounded(RADIUS_XS)
        .px(px(6.))
        .py(px(2.))
        .bg(p.raised)
        .text_color(ink)
        .text_size(CAPTION)
        .child(label)
}
