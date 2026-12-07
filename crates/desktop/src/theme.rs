//! Native tokens for DESIGN.md, including the GPUI Kit controls used by RigPanel.

use std::{rc::Rc, sync::LazyLock};

use gpui_kit::{
    App, Font, FontFallbacks, FontFeatures, Hsla, Pixels, SharedString, Styled,
    base::box_shadow,
    component::{ActiveTheme, Theme, ThemeConfig, ThemeMode},
    font, px, rgb,
};

pub(crate) mod controls;

pub(crate) const RADIUS_XS: Pixels = px(4.);
pub(crate) const RADIUS_SM: Pixels = px(6.);
pub(crate) const RADIUS_MD: Pixels = px(10.);
pub(crate) const RADIUS_CARD: Pixels = px(12.);
pub(crate) const RADIUS_PILL: Pixels = px(999.);

pub(crate) const PAGE_TITLE: Pixels = px(20.);
pub(crate) const SECTION_TITLE: Pixels = px(15.);
pub(crate) const CARD_TITLE: Pixels = px(14.);
pub(crate) const BODY: Pixels = px(13.);
pub(crate) const CAPTION: Pixels = px(12.);

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) canvas: Hsla,
    pub(crate) surface: Hsla,
    pub(crate) raised: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) border: Hsla,
    pub(crate) border_strong: Hsla,
    pub(crate) control_border: Hsla,
    pub(crate) ink: Hsla,
    pub(crate) muted: Hsla,
    pub(crate) faint: Hsla,
    pub(crate) accent: Hsla,
    pub(crate) accent_hover: Hsla,
    pub(crate) accent_subtle: Hsla,
    pub(crate) accent_fill: Hsla,
    pub(crate) accent_fill_hover: Hsla,
    pub(crate) link: Hsla,
    pub(crate) on_accent: Hsla,
    pub(crate) online: Hsla,
    pub(crate) warning: Hsla,
    pub(crate) danger: Hsla,
    pub(crate) danger_ink: Hsla,
    pub(crate) danger_fill: Hsla,
    pub(crate) danger_fill_hover: Hsla,
    pub(crate) offline: Hsla,
}

impl Palette {
    pub(crate) fn new(cx: &App) -> Self {
        Self::for_mode(cx.theme().mode)
    }

    pub(crate) fn for_mode(mode: ThemeMode) -> Self {
        let tone = |dark, light| rgb(if mode.is_dark() { dark } else { light }).into();
        let fixed = |hex| rgb(hex).into();
        Self {
            canvas: tone(0x111316, 0xf4f5f7),
            surface: tone(0x181b20, 0xffffff),
            raised: tone(0x20242b, 0xf8f9fb),
            hover: tone(0x262b33, 0xeceff3),
            border: tone(0x2b303a, 0xdde1e8),
            border_strong: tone(0x3b4250, 0xc4cbd6),
            control_border: tone(0x788497, 0x6c7787),
            ink: tone(0xeef1f5, 0x14171c),
            muted: tone(0x9aa3b2, 0x555e6e),
            faint: tone(0x687182, 0x8690a0),
            accent: fixed(0x2f7cf6),
            accent_hover: fixed(0x468cf8),
            accent_subtle: tone(0x192840, 0xe8f1fe),
            accent_fill: fixed(0x2c72e0),
            accent_fill_hover: fixed(0x3c75cc),
            link: tone(0x86b5ff, 0x1a5fae),
            on_accent: fixed(0xffffff),
            online: tone(0x22b573, 0x137846),
            warning: tone(0xe59a24, 0x895808),
            danger: fixed(0xe04f5f),
            danger_ink: tone(0xff8e9b, 0xa92742),
            danger_fill: fixed(0xb73547),
            danger_fill_hover: fixed(0xa93242),
            offline: fixed(0x687182),
        }
    }

    /// Marks and small text have distinct ink roles in the design system.
    pub(crate) fn state_ink(self, color: Hsla) -> Hsla {
        if color == self.accent {
            self.link
        } else if color == self.danger {
            self.danger_ink
        } else if color == self.offline {
            self.muted
        } else {
            color
        }
    }

    pub(crate) fn chart_guide(self) -> Hsla {
        self.muted.opacity(0.78)
    }
}

/// An opaque 2px keyboard outline with a 1px canvas gap, including around
/// filled and selected controls. Shadows paint outside without moving layout.
pub(crate) fn focus_outline<S: Styled>(style: S, p: Palette) -> S {
    style.shadow(vec![
        box_shadow(0., 0., 0., 3., p.accent),
        box_shadow(0., 0., 0., 1., p.canvas),
    ])
}

fn ui_fallbacks() -> FontFallbacks {
    static FALLBACKS: LazyLock<FontFallbacks> = LazyLock::new(|| {
        FontFallbacks::from_fonts(vec!["Microsoft YaHei UI".into(), "Segoe UI".into()])
    });
    FALLBACKS.clone()
}

pub(crate) fn ui_font(cx: &App) -> Font {
    Font {
        fallbacks: Some(ui_fallbacks()),
        ..font(cx.theme().font_family.clone())
    }
}

pub(crate) fn mono_font(cx: &App) -> Font {
    static FEATURES: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(vec![("tnum".into(), 1), ("calt".into(), 0)].into()));
    static FALLBACKS: LazyLock<FontFallbacks> = LazyLock::new(|| {
        FontFallbacks::from_fonts(vec![
            "Consolas".into(),
            "Microsoft YaHei UI".into(),
            "Segoe UI".into(),
        ])
    });
    Font {
        features: FEATURES.clone(),
        fallbacks: Some(FALLBACKS.clone()),
        ..font(cx.theme().mono_font_family.clone())
    }
}

pub(crate) fn install(cx: &mut App) {
    let installed = cx.text_system().all_font_names();
    let choose = |preferred: &[&'static str]| -> SharedString {
        preferred
            .iter()
            .copied()
            .find(|candidate| installed.iter().any(|name| name == candidate))
            .unwrap_or(".SystemUIFont")
            .into()
    };
    let ui = choose(&["Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI"]);
    let mono = choose(&["Cascadia Mono", "Consolas"]);
    Theme::update(cx, |theme| {
        theme.light_theme = Rc::new(config(ThemeMode::Light, ui.clone(), mono.clone()));
        theme.dark_theme = Rc::new(config(ThemeMode::Dark, ui, mono));
    });
    Theme::sync_system_appearance(None, cx);
}

fn config(mode: ThemeMode, ui: SharedString, mono: SharedString) -> ThemeConfig {
    let p = Palette::for_mode(mode);
    let mut config = ThemeConfig::default();
    config.name = if mode.is_dark() {
        "RigPanel Dark"
    } else {
        "RigPanel Light"
    }
    .into();
    config.mode = mode;
    // Keep GPUI Kit's rem grid at 16px; app text roles set their own px size.
    config.font_size = Some(16.);
    config.font_family = Some(ui);
    config.mono_font_size = Some(f32::from(CAPTION));
    config.mono_font_family = Some(mono);
    config.radius = Some(f32::from(RADIUS_SM) as usize);
    config.radius_lg = Some(f32::from(RADIUS_MD) as usize);
    config.shadow = Some(false);

    let color = |value: Hsla| {
        let rgb = value.to_rgb();
        let byte = |channel: f32| (channel * 255.).round() as u8;
        Some(format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b)).into())
    };
    let c = &mut config.colors;
    c.background = color(p.canvas);
    c.foreground = color(p.ink);
    c.border = color(p.border);
    c.input = color(p.control_border);
    c.popover = color(p.surface);
    c.popover_foreground = color(p.ink);
    c.muted = color(p.raised);
    c.muted_foreground = color(p.muted);
    c.accent = color(p.accent_subtle);
    c.accent_foreground = color(p.ink);
    c.selection = color(p.accent_subtle);
    c.caret = color(p.accent);
    c.ring = color(p.accent);
    c.primary = color(p.accent);
    c.primary_hover = color(p.accent_hover);
    c.primary_foreground = color(p.on_accent);
    c.button_primary = color(p.accent_fill);
    c.button_primary_hover = color(p.accent_fill_hover);
    c.button_primary_active = color(p.accent_fill);
    c.button_primary_foreground = color(p.on_accent);
    c.button = color(p.raised);
    c.button_hover = color(p.hover);
    c.button_active = color(p.accent_subtle);
    c.button_foreground = color(p.ink);
    c.secondary = color(p.raised);
    c.secondary_hover = color(p.hover);
    c.secondary_active = color(p.accent_subtle);
    c.secondary_foreground = color(p.ink);
    c.link = color(p.link);
    c.link_hover = color(p.link);
    c.link_active = color(p.link);
    c.button_danger = color(p.danger_fill);
    c.button_danger_hover = color(p.danger_fill_hover);
    c.button_danger_active = color(p.danger_fill);
    c.button_danger_foreground = color(p.on_accent);
    c.success = color(p.online);
    c.warning = color(p.warning);
    c.danger = color(p.danger_ink);
    c.skeleton = color(p.faint);
    c.info = color(p.accent);
    c.slider_bar = color(p.accent);
    c.slider_thumb = color(p.on_accent);
    c.switch = color(p.control_border);
    c.switch_thumb = color(p.on_accent);
    c.list = color(p.surface);
    c.list_hover = color(p.hover);
    c.list_active = color(p.accent_subtle);
    c.list_active_border = color(p.accent);
    c.scrollbar = color(p.canvas);
    c.scrollbar_thumb = color(p.control_border);
    c.scrollbar_thumb_hover = color(p.muted);
    c.title_bar = color(p.canvas);
    c.title_bar_border = color(p.border);
    config
}

#[cfg(test)]
mod tests;
