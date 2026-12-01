//! Native tokens for DESIGN.md, including the GPUI Kit controls used by RigPanel.

use std::{rc::Rc, sync::LazyLock};

use gpui_kit::{
    App, Font, FontFallbacks, FontFeatures, Hsla, Pixels, SharedString,
    component::{ActiveTheme, Theme, ThemeConfig, ThemeMode},
    font, px, rgb,
};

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
    pub(crate) ink: Hsla,
    pub(crate) muted: Hsla,
    pub(crate) faint: Hsla,
    pub(crate) accent: Hsla,
    pub(crate) accent_hover: Hsla,
    pub(crate) accent_subtle: Hsla,
    pub(crate) on_accent: Hsla,
    pub(crate) online: Hsla,
    pub(crate) warning: Hsla,
    pub(crate) danger: Hsla,
    pub(crate) offline: Hsla,
}

impl Palette {
    pub(crate) fn new(cx: &App) -> Self {
        Self::for_mode(cx.theme().mode)
    }

    fn for_mode(mode: ThemeMode) -> Self {
        let tone = |dark, light| rgb(if mode.is_dark() { dark } else { light }).into();
        let fixed = |hex| rgb(hex).into();
        Self {
            canvas: tone(0x111316, 0xf4f5f7),
            surface: tone(0x181b20, 0xffffff),
            raised: tone(0x20242b, 0xf8f9fb),
            hover: tone(0x262b33, 0xeceff3),
            border: tone(0x2b303a, 0xdde1e8),
            border_strong: tone(0x3b4250, 0xc4cbd6),
            ink: tone(0xeef1f5, 0x14171c),
            muted: tone(0x9aa3b2, 0x555e6e),
            faint: tone(0x687182, 0x8690a0),
            accent: fixed(0x2f7cf6),
            accent_hover: fixed(0x468cf8),
            accent_subtle: tone(0x192840, 0xe8f1fe),
            on_accent: fixed(0xffffff),
            online: fixed(0x22b573),
            warning: fixed(0xe59a24),
            danger: fixed(0xe04f5f),
            offline: fixed(0x687182),
        }
    }

    /// State colors remain unchanged for icons and marks. Text blends toward
    /// the page ink when using the same hue for an accessible small readout.
    pub(crate) fn state_ink(self, color: Hsla) -> Hsla {
        readable(color, self.ink, self.surface)
    }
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
    Font {
        features: FEATURES.clone(),
        fallbacks: Some(ui_fallbacks()),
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

    // Keep the signature blue for marks and tracks; filled CTAs shift just
    // enough toward black to keep 13px white text readable in both modes.
    let fill = |color| readable(color, Palette::for_mode(ThemeMode::Light).ink, p.on_accent);
    let color = |value: Hsla| {
        let rgb = value.to_rgb();
        let byte = |channel: f32| (channel * 255.).round() as u8;
        Some(format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b)).into())
    };
    let c = &mut config.colors;
    c.background = color(p.canvas);
    c.foreground = color(p.ink);
    c.border = color(p.border);
    c.input = color(p.border_strong);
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
    c.button_primary = color(fill(p.accent));
    c.button_primary_hover = color(fill(p.accent_hover));
    c.button_primary_active = color(fill(p.accent));
    c.button_primary_foreground = color(p.on_accent);
    c.button = color(p.raised);
    c.button_hover = color(p.hover);
    c.button_active = color(p.accent_subtle);
    c.button_foreground = color(p.ink);
    c.secondary = color(p.raised);
    c.secondary_hover = color(p.hover);
    c.secondary_active = color(p.accent_subtle);
    c.secondary_foreground = color(p.ink);
    c.button_danger = color(fill(p.danger));
    c.button_danger_hover = color(fill(p.danger.blend(p.on_accent.opacity(0.12))));
    c.button_danger_foreground = color(p.on_accent);
    c.success = color(p.online);
    c.warning = color(p.warning);
    c.danger = color(p.danger);
    c.info = color(p.accent);
    c.slider_bar = color(p.accent);
    c.slider_thumb = color(p.surface);
    c.list = color(p.surface);
    c.list_hover = color(p.hover);
    c.list_active = color(p.accent_subtle);
    c.list_active_border = color(p.accent);
    c.scrollbar = color(p.canvas);
    c.scrollbar_thumb = color(p.border_strong);
    c.scrollbar_thumb_hover = color(p.faint);
    c.title_bar = color(p.canvas);
    c.title_bar_border = color(p.border);
    config
}

fn readable(color: Hsla, toward: Hsla, background: Hsla) -> Hsla {
    for step in 0..=20 {
        let value = color.blend(toward.opacity(step as f32 / 20.));
        if contrast(value, background) >= 4.55 {
            return value;
        }
    }
    toward
}

fn contrast(a: Hsla, b: Hsla) -> f32 {
    let luminance = |value: Hsla| {
        let rgb = value.to_rgb();
        let linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use gpui_kit::Rgba;

    use super::{Palette, ThemeMode, config, contrast};

    #[test]
    fn normal_text_and_colored_readouts_are_readable_in_both_themes() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let p = Palette::for_mode(mode);
            for base in [p.canvas, p.surface, p.raised, p.hover] {
                assert!(contrast(p.ink, base) >= 4.5);
                assert!(contrast(p.muted, base) >= 4.5);
            }
            for state in [p.online, p.warning, p.danger, p.offline] {
                assert!(contrast(p.state_ink(state), p.surface) >= 4.5);
            }
            let config = config(mode, "Segoe UI".into(), "Consolas".into());
            for fill in [
                config.colors.button_primary,
                config.colors.button_primary_hover,
            ] {
                let fill = Rgba::try_from(fill.unwrap().as_ref()).unwrap();
                assert!(contrast(fill.into(), p.on_accent) >= 4.5);
            }
        }
    }
}
