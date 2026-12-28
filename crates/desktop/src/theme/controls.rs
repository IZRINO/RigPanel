//! RigPanel paint on Kit controls. Activation, keyboard routing, accessible
//! actions and popup behavior stay with the corresponding Kit primitives.

use super::{
    BODY, CAPTION, LH_BODY, LH_PAGE_TITLE, LH_SECTION_TITLE, PAGE_TITLE, Palette, RADIUS_CONTROL,
    RADIUS_PILL, RADIUS_SHARP, SECTION_TITLE, display_font, focus_outline, mono_font, ui_font,
};
use gpui_kit::{
    A11ySubtreeBuilder, Animation, AnimationExt as _, AnyElement, App, Background, Bounds,
    ClickEvent, Corners, Div, Element, ElementId, FocusHandle, FontWeight, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, Interactivity, IntoElement, LayoutId, ParentElement,
    PathBuilder, Pixels, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement, Styled, StyledText, TextRun, Transformation, Window, accesskit,
    assets::IconName as AssetIcon,
    base::{Link, Switch as BaseSwitch},
    canvas,
    component::{
        Disableable, FocusableExt, Icon, IconName, Selectable, Sizable, Size,
        button::{Button as KitButton, ButtonCustomVariant, ButtonVariants},
        menu::DropdownMenu,
    },
    div, fill, hsla, linear, percentage, point,
    prelude::FluentBuilder,
    px, rgb, size, transparent_black,
};
use std::time::{Duration, Instant};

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
            (p.canvas, p.canvas, p.canvas, p.control_border, p.muted)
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
                    p.accent_fill,
                    p.on_accent,
                ),
                // Solid danger buttons use `p.on_danger` (#FFFFFF) rather than `p.on_accent`
                // (#0C1012 in dark #05) and keep `p.danger` as the outer edge so the button
                // boundary stays >= 3:1 across every dark surface (hover/accent_subtle/topbar).
                Self::Danger => (
                    p.danger_fill,
                    p.danger_fill_hover,
                    p.danger_fill,
                    p.danger,
                    p.on_danger,
                ),
                Self::DangerOutline => (p.well, p.hover, p.well, p.danger_ink, p.danger_ink),
                Self::Secondary => (p.well, p.hover, p.accent_subtle, p.control_border, p.ink),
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
    size: Option<Size>,
    disabled: bool,
    label: Option<SharedString>,
    description: Option<SharedString>,
    has_accessible_name: bool,
}

impl Button {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            inner: KitButton::new(id),
            kind: ButtonKind::Secondary,
            size: None,
            disabled: false,
            label: None,
            description: None,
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

    pub(crate) fn aria_description(mut self, description: impl Into<SharedString>) -> Self {
        let description = description.into();
        if !description.is_empty() {
            self.description = Some(description);
        }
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
        let size = size.into();
        self.size = Some(size);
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
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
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
        let has_explicit_height = self.inner.style().size.height.is_some();
        let has_explicit_min_height = self.inner.style().min_size.height.is_some();
        let default_min_h = match self.size {
            Some(Size::XSmall) => px(22.),
            Some(Size::Small) => px(28.),
            Some(Size::Large) => px(36.),
            None | Some(Size::Medium) | Some(Size::Size(_)) => px(32.),
        };
        // Never pass `outline()` to Kit's custom variant: it tints the border
        // and background again. Use its unmodified custom edge and our 1px line.
        let button = self
            .inner
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(paint.border)
                    .foreground(paint.ink)
                    .hover(paint.hover)
                    .active(paint.pressed),
            )
            .rounded(RADIUS_CONTROL)
            .when(!has_explicit_height, |button| button.h_auto())
            .when(!has_explicit_height && !has_explicit_min_height, |button| {
                button.min_h(default_min_h)
            })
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
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .child(label),
                    )
            })
            .when(self.disabled, |button| {
                button.border_dashed().cursor_not_allowed()
            })
            .focus_ring(false)
            .focus_visible(|style| focus_outline(style, p));
        let rendered = if self.description.is_some() {
            A11yDescription::new(
                RenderOnce::render(button, window, cx).into_element(),
                self.description,
            )
            .into_any_element()
        } else {
            button.into_any_element()
        };
        crate::panel::reveal_on_focus(rendered)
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
            (p.canvas, p.control_border, p.muted)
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
    id: ElementId,
    inner: BaseSwitch,
    checked: bool,
    disabled: bool,
}

impl Switch {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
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

pub(crate) const MOTION_DETENT: Duration = Duration::from_millis(120);
pub(crate) const MOTION_FAST: Duration = Duration::from_millis(140);
pub(crate) const MOTION_LOCKIN: Duration = Duration::from_millis(210);

/// Smooth ease-out curve approximating `cubic-bezier(0.22, 1, 0.36, 1)`.
pub(crate) fn ease_out_quint(t: f32) -> f32 {
    let inv = 1. - t.clamp(0., 1.);
    1. - inv * inv * inv * inv * inv
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let paint = SwitchPaint::new(p, self.checked, self.disabled);
        let checked = self.checked;
        // Track previous checked state + transition counter so thumb slides smoothly
        // via pure GPU quad offset (0 layout shift) and skips animation on first paint.
        let state_key = ElementId::Name(format!("switch-slide-{:?}", self.id).into());
        let anim_state =
            window.use_keyed_state(state_key, cx, |_, _| (checked, 0u32, None::<Instant>));
        let (prev_checked, mut seq, mut anim_until) = *anim_state.read(cx);
        let now = Instant::now();
        if prev_checked != checked {
            seq = seq.wrapping_add(1).max(1);
            anim_until = Some(now + MOTION_FAST + Duration::from_millis(16));
            anim_state.update(cx, |state, _| *state = (checked, seq, anim_until));
        }
        let animating = seq > 0 && anim_until.is_some_and(|until| now < until);
        let target_x = if checked { 16. } else { 0. };
        let start_x = if checked { 0. } else { 16. };
        let thumb_color = paint.thumb;
        let thumb_id = ElementId::Name(format!("switch-thumb-{:?}-{seq}", self.id).into());
        let paint_thumb = move |x: f32| {
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(bounds.origin.x + px(x), bounds.origin.y),
                                size(px(14.), px(14.)),
                            ),
                            thumb_color,
                        )
                        .corner_radii(Corners::all(px(7.))),
                    );
                },
            )
            .w(px(30.))
            .h(px(14.))
        };
        let thumb = div().w(px(30.)).h(px(14.)).flex_shrink_0().map(|slot| {
            if animating {
                slot.with_animation(
                    thumb_id,
                    Animation::new(MOTION_FAST).with_easing(ease_out_quint),
                    move |slot, delta| {
                        let x = start_x + (target_x - start_x) * delta;
                        slot.child(paint_thumb(x))
                    },
                )
                .into_any_element()
            } else {
                slot.child(paint_thumb(target_x)).into_any_element()
            }
        });
        crate::panel::reveal_on_focus(
            self.inner
                .flex()
                .items_center()
                .justify_start()
                .w(px(36.))
                .h(px(20.))
                .px(px(2.))
                .rounded(RADIUS_PILL)
                .border_1()
                .border_color(paint.border)
                .bg(paint.track)
                .when(self.disabled, |track| {
                    track.border_dashed().cursor_not_allowed()
                })
                .when(!self.disabled, |track| {
                    track.cursor_pointer().hover(move |style| {
                        style.border_color(if checked { p.accent_hover } else { p.ink })
                    })
                })
                .focus_visible(|style| focus_outline(style, p))
                .child(thumb),
        )
    }
}

/// Dual-layer slider thumb paint so the thumb never disappears against dark
/// Aerospace Signal Orange (`#F9733A`) or recessed wells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SliderThumbPaint {
    pub(crate) fill: Hsla,
    pub(crate) border: Hsla,
}

pub(crate) fn slider_thumb_paint(p: Palette, disabled: bool) -> SliderThumbPaint {
    if disabled {
        SliderThumbPaint {
            fill: p.canvas,
            border: p.control_border,
        }
    } else if p.mode.is_dark() {
        SliderThumbPaint {
            fill: p.ink,
            border: p.on_accent,
        }
    } else {
        SliderThumbPaint {
            fill: p.on_accent,
            border: p.ink,
        }
    }
}

pub(crate) fn page_heading(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let id = id.into();
    let text = text.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(text.clone())
        .font(display_font(cx))
        .text_size(PAGE_TITLE)
        .line_height(LH_PAGE_TITLE)
        .font_weight(FontWeight::BOLD)
        .child(text)
}

pub(crate) fn section_heading(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let id = id.into();
    let text = text.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(text.clone())
        .font(display_font(cx))
        .text_size(SECTION_TITLE)
        .line_height(LH_SECTION_TITLE)
        .font_weight(FontWeight::BOLD)
        .child(text)
}

fn is_ascii_number_or_code(token: &str) -> bool {
    let trimmed =
        token.trim_matches(|ch: char| matches!(ch, '(' | ')' | '[' | ']' | ',' | ';' | '.'));
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return false;
    }
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let valid_chars = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.' | b'/' | b':' | b'%' | b'_')
    });
    if has_digit && valid_chars {
        return true;
    }
    trimmed.len() >= 8 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_unit_after_number(token: &str) -> bool {
    let trimmed = token.trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ';' | '.'));
    matches!(
        trimmed,
        "dB" | "Hz" | "kHz" | "MHz" | "mm" | "ms" | "s" | "mW" | "V" | "Ω" | "bit" | "bits"
    )
}

fn promote_space_before_unit(raw: &mut [(bool, usize, usize)], text: &str) {
    let len = raw.len();
    if len >= 2 && raw[len - 2].0 && !raw[len - 1].0 && text[..raw[len - 1].2].ends_with(' ') {
        raw[len - 1].0 = true;
    }
}

/// Partition `text` into `(is_mono, byte_start, byte_end)` runs so Chinese prose
/// stays in `ui_font` while numeric readings, units, VID:PID, and hex values use
/// `mono_font` (`tnum=1`, `calt=0`).
pub(crate) fn split_telemetry_runs(text: &str) -> Vec<(bool, usize, usize)> {
    let mut raw = Vec::<(bool, usize, usize)>::new();
    let mut prev_was_number = false;
    let mut cursor = 0usize;
    let bytes = text.as_bytes();
    while cursor < bytes.len() {
        let ch = text[cursor..].chars().next().unwrap();
        if ch.is_ascii_whitespace() {
            let start = cursor;
            cursor += ch.len_utf8();
            raw.push((false, start, cursor));
            continue;
        }
        if ch.is_ascii() {
            let start = cursor;
            while cursor < bytes.len() {
                let next = text[cursor..].chars().next().unwrap();
                if !next.is_ascii() || next.is_ascii_whitespace() {
                    break;
                }
                cursor += next.len_utf8();
            }
            let token = &text[start..cursor];
            let is_num = is_ascii_number_or_code(token);
            let is_unit = prev_was_number && is_unit_after_number(token);
            if is_unit {
                promote_space_before_unit(&mut raw, text);
                raw.push((true, start, cursor));
            } else {
                raw.push((is_num, start, cursor));
            }
            prev_was_number = is_num;
        } else {
            let start = cursor;
            cursor += ch.len_utf8();
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let is_omega_unit = prev_was_number && is_unit_after_number(s);
            if is_omega_unit {
                promote_space_before_unit(&mut raw, text);
                raw.push((true, start, cursor));
                prev_was_number = false;
            } else {
                raw.push((false, start, cursor));
                prev_was_number = false;
            }
        }
    }
    let mut merged = Vec::<(bool, usize, usize)>::new();
    for (mono, start, end) in raw {
        if let Some((last_mono, _, last_end)) = merged.last_mut()
            && *last_mono == mono
            && *last_end == start
        {
            *last_end = end;
        } else {
            merged.push((mono, start, end));
        }
    }
    merged
}

pub(crate) fn mixed_telemetry_text(
    text: impl Into<SharedString>,
    color: Hsla,
    cx: &App,
) -> StyledText {
    let text = text.into();
    let ui = ui_font(cx);
    let mono = mono_font(cx);
    let runs = split_telemetry_runs(text.as_ref())
        .into_iter()
        .map(|(is_mono, start, end)| TextRun {
            len: end - start,
            font: if is_mono { mono.clone() } else { ui.clone() },
            color,
            ..Default::default()
        })
        .collect();
    StyledText::new(text).with_runs(runs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeTone {
    Info,
    Warning,
    Danger,
    Online,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NoticePaint {
    pub(crate) fill: Hsla,
    pub(crate) border: Hsla,
    pub(crate) icon: Hsla,
    pub(crate) title: Hsla,
    pub(crate) detail: Hsla,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) is_tinted: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) decorative_border: bool,
}

impl NoticeTone {
    /// Enforce Zero-Gray-On-Tint: tinted surfaces (`accent_subtle`, `warning_bg`)
    /// always pair with hue-matched high-contrast ink or `p.ink`, never `p.muted`.
    pub(crate) fn paint(self, p: Palette) -> NoticePaint {
        match self {
            Self::Info => NoticePaint {
                fill: p.well,
                border: p.control_border,
                icon: p.accent_ink,
                title: p.ink,
                detail: p.secondary,
                is_tinted: false,
                decorative_border: false,
            },
            Self::Warning => NoticePaint {
                fill: p.warning_bg,
                border: p.warning_border,
                icon: p.warning_mark,
                title: p.warning_ink,
                detail: p.warning_ink,
                is_tinted: true,
                decorative_border: true,
            },
            Self::Danger => NoticePaint {
                fill: p.danger_bg,
                border: p.danger,
                icon: p.danger_ink,
                title: p.danger_ink,
                detail: p.ink,
                is_tinted: true,
                decorative_border: false,
            },
            Self::Online => NoticePaint {
                fill: p.well,
                border: p.online,
                icon: p.online_ink,
                title: p.ink,
                detail: p.secondary,
                is_tinted: false,
                decorative_border: false,
            },
        }
    }

    fn icon(self) -> AssetIcon {
        match self {
            Self::Info => AssetIcon::Info,
            Self::Warning => AssetIcon::TriangleAlert,
            Self::Danger => AssetIcon::CircleAlert,
            Self::Online => AssetIcon::CircleCheck,
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct NoticeBar {
    id: SharedString,
    tone: NoticeTone,
    title: SharedString,
    detail: Option<SharedString>,
    alert: bool,
    dismiss: Option<Button>,
}

impl NoticeBar {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        tone: NoticeTone,
        title: impl Into<SharedString>,
    ) -> Self {
        let alert = matches!(tone, NoticeTone::Warning | NoticeTone::Danger);
        Self {
            id: id.into(),
            tone,
            title: title.into(),
            detail: None,
            alert,
            dismiss: None,
        }
    }

    pub(crate) fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail = detail.into();
        if !detail.is_empty() {
            self.detail = Some(detail);
        }
        self
    }

    pub(crate) fn alert(mut self, alert: bool) -> Self {
        self.alert = alert;
        self
    }

    pub(crate) fn dismiss(mut self, dismiss: Button) -> Self {
        self.dismiss = Some(dismiss);
        self
    }
}

impl RenderOnce for NoticeBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let paint = self.tone.paint(p);
        let id = self.id;
        let title_id: SharedString = format!("{id}-title").into();
        let detail_id: SharedString = format!("{id}-detail").into();
        let summary: SharedString = match &self.detail {
            Some(detail) => format!("{}：{}", self.title, detail).into(),
            None => self.title.clone(),
        };
        div()
            .id(id.clone())
            .accessibility_id(id)
            .when(self.alert, |bar| bar.role(Role::Alert).aria_label(summary))
            .flex()
            .items_start()
            .gap_3()
            .flex_shrink_0()
            .rounded(RADIUS_SHARP)
            .border_1()
            .border_color(paint.border)
            .bg(paint.fill)
            .px_4()
            .py_3()
            .child(
                Icon::new(self.tone.icon())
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
                        div()
                            .id(title_id.clone())
                            .accessibility_id(title_id)
                            .role(Role::Label)
                            .aria_value(self.title.clone())
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(paint.title)
                            .whitespace_normal()
                            .child(self.title),
                    )
                    .when_some(self.detail, |column, text| {
                        column.child(
                            div()
                                .id(detail_id.clone())
                                .accessibility_id(detail_id)
                                .role(Role::Label)
                                .aria_value(text.clone())
                                .text_size(CAPTION)
                                .line_height(px(18.))
                                .whitespace_normal()
                                .child(mixed_telemetry_text(text, paint.detail, cx)),
                        )
                    }),
            )
            .when_some(self.dismiss, |bar, button| {
                let has_name = button.has_accessible_name;
                bar.child(
                    button
                        .ghost()
                        .small()
                        .icon(IconName::Close)
                        .when(!has_name, |b| b.accessibility_label("关闭提示"))
                        .tooltip("关闭提示"),
                )
            })
    }
}

#[allow(dead_code)]
pub(crate) fn disclosure_toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    expanded: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .outline()
        .icon(if expanded {
            AssetIcon::ChevronDown
        } else {
            AssetIcon::ChevronRight
        })
        .aria_expanded(expanded)
        .label(label)
        .on_click(on_click)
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
        .rounded(RADIUS_CONTROL)
        .text_size(BODY)
        .text_color(p.accent_ink)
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
        .rounded(RADIUS_SHARP)
        .px(px(6.))
        .py(px(2.))
        .bg(p.well)
        .text_color(ink)
        .text_size(CAPTION)
        .child(label)
}

/// Linear rotating progress indicator using `RefreshCw`.
/// `AnimationExt::with_animation` automatically stops in a static state when
/// `App::reduce_motion` is enabled.
pub(crate) fn busy_spinner(id: impl Into<ElementId>, size: Pixels, color: Hsla) -> AnyElement {
    Icon::new(IconName::RefreshCw)
        .size(size)
        .flex_shrink_0()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(Duration::from_millis(900))
                .repeat()
                .with_easing(linear),
            |icon, delta| icon.transform(Transformation::rotate(percentage(delta.clamp(0., 1.)))),
        )
        .into_any_element()
}

/// Transparent wrapper that attaches an AccessKit description directly onto
/// an inner element's accessibility node (e.g. `BaseSlider` or `NumberInput`)
/// without introducing extra layout or accessibility wrapper nodes.
pub(crate) struct A11yDescription<E> {
    inner: E,
    description: Option<SharedString>,
}

impl<E> A11yDescription<E> {
    pub(crate) fn new(inner: E, description: Option<SharedString>) -> Self {
        Self { inner, description }
    }
}

impl<E: Element> Element for A11yDescription<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner
            .prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .paint(id, inspector, bounds, layout, prepaint, window, cx)
    }

    fn a11y_role(&self) -> Option<Role> {
        self.inner.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.inner.write_a11y_info(node);
        if let Some(description) = &self.description {
            node.set_description(description.to_string());
        }
    }

    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut A11ySubtreeBuilder,
    ) {
        self.inner.a11y_synthetic_children(prepaint, builder);
    }
}

/// Perpendicular-offset chamfer factor `2 - sqrt(2)` for a 45° corner bevel.
/// Shifting every edge inward by normal distance `d` moves the diagonal to
/// `x + y = c + d*sqrt(2)`, so relative to `(left, top) = (d, d)` the vertex
/// offset becomes `c' = c - d * (2 - sqrt(2))`.
pub(super) const CHAMFER_NORMAL_FACTOR: f32 = 2.0 - std::f32::consts::SQRT_2;

/// Build an 8-vertex 45° chamfered polygon matching DESIGN.md's structural
/// chamfer geometry. Inset by `inset` (positive shrinks inward, negative grows outward).
pub(super) fn build_chamfer_path(
    bounds: Bounds<Pixels>,
    chamfer: Pixels,
    inset: Pixels,
    stroke_width: Option<Pixels>,
) -> Option<gpui_kit::Path> {
    build_chamfer_path_styled(bounds, chamfer, inset, stroke_width, None)
}

pub(super) fn build_chamfer_path_styled(
    bounds: Bounds<Pixels>,
    chamfer: Pixels,
    inset: Pixels,
    stroke_width: Option<Pixels>,
    dash: Option<&[Pixels]>,
) -> Option<gpui_kit::Path> {
    let left = bounds.origin.x + inset;
    let top = bounds.origin.y + inset;
    let right = bounds.origin.x + bounds.size.width - inset;
    let bottom = bounds.origin.y + bounds.size.height - inset;
    if right <= left || bottom <= top {
        return None;
    }
    let max_c = ((right - left).min(bottom - top)) * 0.5;
    let c = (chamfer - inset * CHAMFER_NORMAL_FACTOR)
        .max(px(0.))
        .min(max_c);
    let mut builder = match stroke_width {
        None => PathBuilder::fill(),
        Some(width) => {
            let stroke = PathBuilder::stroke(width);
            match dash {
                Some(pattern) => stroke.dash_array(pattern),
                None => stroke,
            }
        }
    };
    builder.move_to(point(left + c, top));
    builder.line_to(point(right - c, top));
    builder.line_to(point(right, top + c));
    builder.line_to(point(right, bottom - c));
    builder.line_to(point(right - c, bottom));
    builder.line_to(point(left + c, bottom));
    builder.line_to(point(left, bottom - c));
    builder.line_to(point(left, top + c));
    builder.close();
    builder.build().ok()
}

/// Paint a `6px` 45° chamfered background surface + `1px` machined top/bottom bevel +
/// `1px` outer border as an absolute non-interactive layer beneath a container's children.
pub(crate) fn chamfer_backdrop(
    fill_bg: impl Into<Background>,
    border: Hsla,
    chamfer: Pixels,
    p: Palette,
) -> AnyElement {
    let fill_bg = fill_bg.into();
    let is_dark = p.mode.is_dark();
    let top_specular = if is_dark {
        p.ink.opacity(0.08)
    } else {
        Hsla::from(rgb(0xffffff)).opacity(0.90)
    };
    let bottom_lip = if is_dark {
        hsla(0., 0., 0., 0.42)
    } else {
        p.border_strong.opacity(0.32)
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(0.), None) {
                window.paint_path(path, fill_bg);
            }
            if bounds.size.width > chamfer * 2. && bounds.size.height > px(4.) {
                let c = chamfer.min(bounds.size.width.min(bounds.size.height) * 0.5);
                let span_w = (bounds.size.width - c * 2.).max(px(0.));
                let x = bounds.origin.x + c;
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.origin.y + px(1.)), size(span_w, px(1.))),
                    top_specular,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(x, bounds.origin.y + bounds.size.height - px(2.)),
                        size(span_w, px(1.)),
                    ),
                    bottom_lip,
                ));
            }
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(0.5), Some(px(1.))) {
                window.paint_path(path, border);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Paint a recessed `6px` 45° chamfered well surface with a `1px` top inner dark edge
/// and `1px` border (used for sunken chart/scope surfaces).
pub(crate) fn chamfer_recessed_backdrop(
    fill_bg: impl Into<Background>,
    border: Hsla,
    chamfer: Pixels,
    p: Palette,
) -> AnyElement {
    let fill_bg = fill_bg.into();
    let inner_shadow = if p.mode.is_dark() {
        hsla(0., 0., 0., 0.48)
    } else {
        p.ink.opacity(0.08)
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(0.), None) {
                window.paint_path(path, fill_bg);
            }
            if bounds.size.width > chamfer * 2. && bounds.size.height > px(3.) {
                let c = chamfer.min(bounds.size.width.min(bounds.size.height) * 0.5);
                let span_w = (bounds.size.width - c * 2.).max(px(0.));
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.origin.x + c, bounds.origin.y + px(1.)),
                        size(span_w, px(1.)),
                    ),
                    inner_shadow,
                ));
            }
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(0.5), Some(px(1.))) {
                window.paint_path(path, border);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Paint a recessed matte `6px` chamfered surface with a `1px` dashed border
/// (used for offline device cards so they separate structurally from online armor cards).
pub(crate) fn chamfer_dashed_backdrop(
    fill_bg: impl Into<Background>,
    border: Hsla,
    chamfer: Pixels,
) -> AnyElement {
    let fill_bg = fill_bg.into();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(0.), None) {
                window.paint_path(path, fill_bg);
            }
            if let Some(path) = build_chamfer_path_styled(
                bounds,
                chamfer,
                px(0.5),
                Some(px(1.)),
                Some(&[px(5.), px(4.)]),
            ) {
                window.paint_path(path, border);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Paint an optional `2px` accent chamfered keyboard focus outline with `1px`
/// canvas clearance outside the element bounds (zero layout shift).
pub(crate) fn chamfer_focus_ring(chamfer: Pixels, p: Palette) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                return;
            }
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(-0.5), Some(px(1.))) {
                window.paint_path(path, p.canvas);
            }
            if let Some(path) = build_chamfer_path(bounds, chamfer, px(-2.), Some(px(2.))) {
                window.paint_path(path, p.accent);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Fixed-width topbar confirmation readout for empty-detail success states
/// (zero layout shift when appearing/disappearing).
pub(crate) fn topbar_success_badge(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    p: Palette,
) -> AnyElement {
    let id = id.into();
    let title = title.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(title.clone())
        .aria_value(title.clone())
        .flex()
        .items_center()
        .gap_2()
        .child(
            Icon::new(IconName::CircleCheck)
                .size_4()
                .flex_shrink_0()
                .text_color(p.online_ink),
        )
        .child(
            div()
                .text_size(CAPTION)
                .line_height(px(16.))
                .text_color(p.online_ink)
                .whitespace_nowrap()
                .child(title),
        )
        .into_any_element()
}

/// Theme-aware vector logo matching `assets/brand/logo-mark.svg` geometry
/// (`viewBox="112 112 800 800"`): two chamfered brackets in `p.ink` and a
/// central diamond core in `p.accent` (Sulfur in dark #05, Signal Orange in light #L3).
pub(crate) fn brand_mark(size: Pixels, p: Palette) -> AnyElement {
    brand_mark_tinted(size, p.ink, p.accent)
}

pub(crate) fn brand_mark_tinted(size: Pixels, bracket: Hsla, core: Hsla) -> AnyElement {
    const LEFT_BRACKET: &[(f32, f32)] = &[
        (432., 306.),
        (512., 306.),
        (512., 354.),
        (354., 512.),
        (472., 630.),
        (472., 662.),
        (388., 662.),
        (280., 554.),
        (280., 458.),
    ];
    const RIGHT_BRACKET: &[(f32, f32)] = &[
        (592., 718.),
        (512., 718.),
        (512., 670.),
        (670., 512.),
        (552., 394.),
        (552., 362.),
        (636., 362.),
        (744., 470.),
        (744., 566.),
    ];
    const DIAMOND: &[(f32, f32)] = &[(512., 412.), (612., 512.), (512., 612.), (412., 512.)];

    let paint_poly =
        |bounds: Bounds<Pixels>, coords: &[(f32, f32)], color: Hsla, window: &mut Window| {
            let map = |x: f32, y: f32| {
                point(
                    bounds.origin.x + bounds.size.width * ((x - 112.) / 800.),
                    bounds.origin.y + bounds.size.height * ((y - 112.) / 800.),
                )
            };
            let mut builder = PathBuilder::fill();
            if let Some((first, rest)) = coords.split_first() {
                builder.move_to(map(first.0, first.1));
                for &(x, y) in rest {
                    builder.line_to(map(x, y));
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }
        };

    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            paint_poly(bounds, LEFT_BRACKET, bracket, window);
            paint_poly(bounds, RIGHT_BRACKET, bracket, window);
            paint_poly(bounds, DIAMOND, core, window);
        },
    )
    .size(size)
    .flex_shrink_0()
    .into_any_element()
}
