//! Native tokens for DESIGN.md (RigPanel 2.0 Aero Tactical Desk Rig),
//! including the GPUI Kit controls used by RigPanel.

use std::{rc::Rc, sync::LazyLock};

use gpui_kit::{
    App, Background, Font, FontFallbacks, FontFeatures, Global, Hsla, Pixels, SharedString, Styled,
    base::box_shadow,
    component::{ActiveTheme, Theme, ThemeConfig, ThemeMode},
    font, linear_color_stop, linear_gradient, px, rgb,
};

pub(crate) mod controls;

// RigPanel 2.0 radius tokens: 6px structural chamfer, 3px controls, 2px sharp marks.
pub(crate) const RADIUS_SHARP: Pixels = px(2.);
pub(crate) const RADIUS_CONTROL: Pixels = px(3.);
pub(crate) const RADIUS_CHAMFER: Pixels = px(6.);
pub(crate) const RADIUS_PILL: Pixels = px(999.);

// Typography size tokens (expanded CJK-friendly scale; minimum functional size is 12px).
pub(crate) const PAGE_TITLE: Pixels = px(22.);
pub(crate) const SECTION_TITLE: Pixels = px(17.);
pub(crate) const CARD_TITLE: Pixels = px(15.);
pub(crate) const CHANNEL_ID: Pixels = px(12.);
pub(crate) const BODY: Pixels = px(14.);
pub(crate) const CAPTION: Pixels = px(12.);
pub(crate) const TELEMETRY_HERO: Pixels = px(18.);

// Typography line-height tokens (1.5x–1.57x body leading for CJK readability).
pub(crate) const LH_PAGE_TITLE: Pixels = px(28.);
pub(crate) const LH_SECTION_TITLE: Pixels = px(24.);
pub(crate) const LH_CARD_TITLE: Pixels = px(22.);
pub(crate) const LH_CHANNEL_ID: Pixels = px(16.);
pub(crate) const LH_BODY: Pixels = px(22.);
pub(crate) const LH_CAPTION: Pixels = px(18.);
pub(crate) const LH_TELEMETRY_HERO: Pixels = px(24.);
pub(crate) const LH_TELEMETRY_READOUT: Pixels = px(18.);

pub(crate) const CRITICAL_BATTERY_THRESHOLD: u8 = 10;
pub(crate) const DEFAULT_LOW_BATTERY_THRESHOLD: u8 = 20;
pub(crate) const MIN_LOW_BATTERY_THRESHOLD: u8 = 10;
pub(crate) const MAX_LOW_BATTERY_THRESHOLD: u8 = 50;

static LOW_BATTERY_THRESHOLD: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(DEFAULT_LOW_BATTERY_THRESHOLD);

pub(crate) const fn clamp_low_battery_threshold(low_threshold: u8) -> u8 {
    if low_threshold < MIN_LOW_BATTERY_THRESHOLD {
        MIN_LOW_BATTERY_THRESHOLD
    } else if low_threshold > MAX_LOW_BATTERY_THRESHOLD {
        MAX_LOW_BATTERY_THRESHOLD
    } else {
        low_threshold
    }
}

pub(crate) fn low_battery_threshold() -> u8 {
    clamp_low_battery_threshold(LOW_BATTERY_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed))
}

pub(crate) fn set_low_battery_threshold(threshold: u8) {
    LOW_BATTERY_THRESHOLD.store(
        clamp_low_battery_threshold(threshold),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Unified battery severity priority across main cards and taskbar tray surfaces:
/// Critical (0..=critical) > Low (critical+1..=low) > Charging (>low) > Normal (>low).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatteryTone {
    Critical,
    Low,
    Charging,
    Normal,
}

pub(crate) const fn battery_tone_with_threshold(
    percent: u8,
    charging: bool,
    low_threshold: u8,
) -> Option<BatteryTone> {
    if percent > 100 {
        return None;
    }
    let low = clamp_low_battery_threshold(low_threshold);
    let critical = if low < CRITICAL_BATTERY_THRESHOLD {
        low
    } else {
        CRITICAL_BATTERY_THRESHOLD
    };
    if percent <= critical {
        Some(BatteryTone::Critical)
    } else if percent <= low {
        Some(BatteryTone::Low)
    } else if charging {
        Some(BatteryTone::Charging)
    } else {
        Some(BatteryTone::Normal)
    }
}

#[cfg(test)]
pub(crate) const fn battery_tone(percent: u8, charging: bool) -> Option<BatteryTone> {
    battery_tone_with_threshold(percent, charging, DEFAULT_LOW_BATTERY_THRESHOLD)
}

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) mode: ThemeMode,
    pub(crate) frame: Hsla,
    pub(crate) canvas: Hsla,
    pub(crate) canvas_top: Hsla,
    pub(crate) canvas_bottom: Hsla,
    pub(crate) rail: Hsla,
    pub(crate) topbar: Hsla,
    pub(crate) topbar_end: Hsla,
    pub(crate) surface: Hsla,
    pub(crate) surface_top: Hsla,
    pub(crate) surface_bottom: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) well: Hsla,
    pub(crate) stage: Hsla,
    pub(crate) stage_glow: Hsla,
    pub(crate) eq_canvas_top: Hsla,
    pub(crate) eq_canvas_bottom: Hsla,
    pub(crate) border: Hsla,
    pub(crate) border_strong: Hsla,
    pub(crate) control_border: Hsla,
    pub(crate) ink: Hsla,
    pub(crate) secondary: Hsla,
    pub(crate) muted: Hsla,
    pub(crate) accent: Hsla,
    pub(crate) accent_hover: Hsla,
    pub(crate) accent_subtle: Hsla,
    pub(crate) accent_fill: Hsla,
    pub(crate) accent_fill_hover: Hsla,
    pub(crate) accent_ink: Hsla,
    #[allow(dead_code)]
    pub(crate) link: Hsla,
    pub(crate) on_accent: Hsla,
    pub(crate) on_danger: Hsla,
    pub(crate) online: Hsla,
    pub(crate) online_ink: Hsla,
    /// High-contrast warning icon/mark alias (`warning_mark`). Small text should
    /// use `warning_ink` or `state_ink(p.warning)`.
    pub(crate) warning: Hsla,
    pub(crate) warning_bg: Hsla,
    pub(crate) warning_ink: Hsla,
    pub(crate) warning_border: Hsla,
    pub(crate) warning_mark: Hsla,
    pub(crate) danger: Hsla,
    pub(crate) danger_bg: Hsla,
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
        let well = tone(0x0f1419, 0xe1e7ec);
        let accent_ink = tone(0xff8e5c, 0xb3350b);
        let warning_mark = tone(0xf0c95a, 0xa6421c);
        let offline = tone(0x7c8f9d, 0x647482);
        Self {
            mode,
            frame: tone(0x090c0f, 0xd5dce2),
            canvas: tone(0x0e1216, 0xe7ebef),
            canvas_top: tone(0x0e1216, 0xedf1f4),
            canvas_bottom: tone(0x0e1216, 0xe5eaef),
            rail: tone(0x10151a, 0xdce2e8),
            topbar: tone(0x12171c, 0xf4f7fa),
            topbar_end: tone(0x10151a, 0xedf1f5),
            surface: tone(0x151b21, 0xf8fafb),
            surface_top: tone(0x181f26, 0xffffff),
            surface_bottom: tone(0x141a20, 0xf3f6f9),
            hover: tone(0x1c242c, 0xe6ecf0),
            well,
            stage: tone(0x0c1014, 0xe1e7ec),
            stage_glow: tone(0x161e26, 0xedf1f5),
            eq_canvas_top: tone(0x0e1318, 0xf8fafc),
            eq_canvas_bottom: tone(0x0b1014, 0xedf2f6),
            border: tone(0x26313b, 0xb5c0c9),
            border_strong: tone(0x3a4a58, 0x95a4b1),
            control_border: tone(0x6a7e8e, 0x5d6e7c),
            ink: tone(0xeef3f7, 0x141b21),
            secondary: tone(0xb8c5d0, 0x33414e),
            muted: tone(0x8b9ca9, 0x4e5e6c),
            accent: tone(0xf9733a, 0xd64515),
            accent_hover: tone(0xff8852, 0xc53c0e),
            accent_subtle: tone(0x261712, 0xfcece6),
            accent_fill: tone(0xf9733a, 0xc53c0e),
            accent_fill_hover: tone(0xff8852, 0xae340b),
            accent_ink,
            link: accent_ink,
            on_accent: tone(0x0b0e11, 0xffffff),
            on_danger: fixed(0xffffff),
            online: tone(0x38d39f, 0x13785a),
            online_ink: tone(0x38d39f, 0x0f6b50),
            warning: warning_mark,
            warning_bg: tone(0x262011, 0xfcece6),
            warning_ink: tone(0xf5e393, 0x7a280e),
            warning_border: tone(0x705f24, 0xe2ac97),
            warning_mark,
            danger: tone(0xf43f5e, 0xb82633),
            danger_bg: tone(0x241216, 0xfdecee),
            danger_ink: tone(0xff7a90, 0xb82633),
            danger_fill: tone(0xc81e3e, 0xb82633),
            danger_fill_hover: tone(0xb41937, 0x9e1f2a),
            offline,
        }
    }

    /// Quiet neutral topbar sheen (zero cross-hue accent wash).
    pub(crate) fn topbar_background(self) -> Background {
        linear_gradient(
            180.,
            linear_color_stop(self.topbar, 0.),
            linear_color_stop(self.topbar_end, 1.),
        )
    }

    /// Subtle vertical canvas backdrop (`#EDF1F4 -> #E5EAEF` in light, solid
    /// `#0E1216` in dark) shared across main page canvases.
    pub(crate) fn canvas_background(self) -> Background {
        if self.canvas_top == self.canvas_bottom {
            self.canvas.into()
        } else {
            linear_gradient(
                180.,
                linear_color_stop(self.canvas_top, 0.),
                linear_color_stop(self.canvas_bottom, 1.),
            )
        }
    }

    /// Vertical micro-gradient for armor/ceramic cards and major panels.
    pub(crate) fn panel_background(self) -> Background {
        linear_gradient(
            180.,
            linear_color_stop(self.surface_top, 0.),
            linear_color_stop(self.surface_bottom, 1.),
        )
    }

    /// Subtle vertical background for the equalizer response canvas.
    pub(crate) fn eq_canvas_background(self) -> Background {
        linear_gradient(
            180.,
            linear_color_stop(self.eq_canvas_top, 0.),
            linear_color_stop(self.eq_canvas_bottom, 1.),
        )
    }

    /// Canonical battery mark color shared by home cards and the taskbar tray icon.
    pub(crate) fn battery_color(self, tone: BatteryTone) -> Hsla {
        match tone {
            BatteryTone::Critical => self.danger,
            BatteryTone::Low => self.warning_mark,
            BatteryTone::Charging => self.online,
            BatteryTone::Normal => self.muted,
        }
    }

    /// Marks and small text have distinct ink roles in the design system.
    pub(crate) fn state_ink(self, color: Hsla) -> Hsla {
        if color == self.accent || color == self.accent_fill || color == self.accent_hover {
            self.accent_ink
        } else if color == self.online {
            self.online_ink
        } else if color == self.warning || color == self.warning_mark {
            self.warning_ink
        } else if color == self.danger
            || color == self.danger_fill
            || color == self.danger_fill_hover
        {
            self.danger_ink
        } else if color == self.offline {
            self.muted
        } else {
            color
        }
    }

    pub(crate) fn accent_linear_rgb(self) -> [f32; 3] {
        let rgb = self.accent.to_rgb();
        let to_linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        [to_linear(rgb.r), to_linear(rgb.g), to_linear(rgb.b)]
    }

    pub(crate) fn chart_guide(self) -> Hsla {
        self.muted.opacity(0.78)
    }

    pub(crate) fn titlebar_button_hover(self) -> Hsla {
        if self.mode.is_dark() {
            self.hover
        } else {
            self.surface
        }
    }

    pub(crate) fn titlebar_button_active(self) -> Hsla {
        self.border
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

struct DisplayFontFamily(SharedString);

impl Global for DisplayFontFamily {}

fn ui_fallbacks() -> FontFallbacks {
    static FALLBACKS: LazyLock<FontFallbacks> = LazyLock::new(|| {
        FontFallbacks::from_fonts(vec![
            "Microsoft YaHei UI".into(),
            "Segoe UI Variable Text".into(),
            "Segoe UI".into(),
        ])
    });
    FALLBACKS.clone()
}

/// Display voice (`Oxanium` bundled OFL subset, CJK fallback to UI font).
pub(crate) fn display_font(cx: &App) -> Font {
    let family = cx
        .try_global::<DisplayFontFamily>()
        .map(|entry| entry.0.clone())
        .unwrap_or_else(|| cx.theme().font_family.clone());
    Font {
        fallbacks: Some(ui_fallbacks()),
        ..font(family)
    }
}

pub(crate) fn ui_font(cx: &App) -> Font {
    Font {
        fallbacks: Some(ui_fallbacks()),
        ..font(cx.theme().font_family.clone())
    }
}

/// Telemetry mono voice (`Martian Mono` bundled OFL subset) with `tnum=1` and `calt=0`.
pub(crate) fn mono_font(cx: &App) -> Font {
    static FEATURES: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(vec![("tnum".into(), 1), ("calt".into(), 0)].into()));
    static FALLBACKS: LazyLock<FontFallbacks> = LazyLock::new(|| {
        FontFallbacks::from_fonts(vec![
            "Cascadia Mono".into(),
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

pub(crate) const BUNDLED_FONTS: &[(&str, &[u8])] = &[
    (
        "Oxanium-SemiBold.ttf",
        include_bytes!("../assets/fonts/Oxanium-SemiBold.ttf"),
    ),
    (
        "Oxanium-Bold.ttf",
        include_bytes!("../assets/fonts/Oxanium-Bold.ttf"),
    ),
    (
        "MartianMono-Regular.ttf",
        include_bytes!("../assets/fonts/MartianMono-Regular.ttf"),
    ),
    (
        "MartianMono-Medium.ttf",
        include_bytes!("../assets/fonts/MartianMono-Medium.ttf"),
    ),
    (
        "MartianMono-SemiBold.ttf",
        include_bytes!("../assets/fonts/MartianMono-SemiBold.ttf"),
    ),
];

/// Register audited SIL OFL 1.1 `Oxanium` and `Martian Mono` Latin/numeric subsets
/// (total <= 240 KiB; zero CJK font binaries bundled).
fn register_bundled_fonts(cx: &App) {
    let fonts = BUNDLED_FONTS
        .iter()
        .map(|(_, bytes)| std::borrow::Cow::Borrowed(*bytes))
        .collect();
    let _ = cx.text_system().add_fonts(fonts);
}

pub(crate) const DISPLAY_FONT_CANDIDATES: &[&str] = &[
    "Oxanium",
    "Segoe UI Variable Display",
    "Segoe UI Variable Text",
    "Segoe UI",
];

// CJK-first resolution avoids mixing Latin variable weights with YaHei fallback breaks.
pub(crate) const UI_FONT_CANDIDATES: &[&str] = &[
    "Noto Sans SC",
    "HarmonyOS Sans SC",
    "HarmonyOS Sans",
    "MiSans",
    "Microsoft YaHei UI",
    "Segoe UI Variable Text",
    "Segoe UI",
];

pub(crate) const MONO_FONT_CANDIDATES: &[&str] = &["Martian Mono", "Cascadia Mono", "Consolas"];

pub(crate) fn choose_font_family(installed: &[String], preferred: &[&'static str]) -> SharedString {
    preferred
        .iter()
        .copied()
        .find(|candidate| installed.iter().any(|name| name == candidate))
        .unwrap_or(".SystemUIFont")
        .into()
}

pub(crate) fn install(cx: &mut App) {
    register_bundled_fonts(cx);
    let installed = cx.text_system().all_font_names();
    let display = choose_font_family(&installed, DISPLAY_FONT_CANDIDATES);
    let ui = choose_font_family(&installed, UI_FONT_CANDIDATES);
    let mono = choose_font_family(&installed, MONO_FONT_CANDIDATES);
    cx.set_global(DisplayFontFamily(display));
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
    config.radius = Some(f32::from(RADIUS_CONTROL) as usize);
    config.radius_lg = Some(f32::from(RADIUS_CHAMFER) as usize);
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
    c.muted = color(p.well);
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
    c.button = color(p.well);
    c.button_hover = color(p.hover);
    c.button_active = color(p.accent_subtle);
    c.button_foreground = color(p.ink);
    c.secondary = color(p.well);
    c.secondary_hover = color(p.hover);
    c.secondary_active = color(p.accent_subtle);
    c.secondary_foreground = color(p.ink);
    c.link = color(p.accent_ink);
    c.link_hover = color(p.accent_ink);
    c.link_active = color(p.accent_ink);
    c.button_danger = color(p.danger_fill);
    c.button_danger_hover = color(p.danger_fill_hover);
    c.button_danger_active = color(p.danger_fill);
    c.button_danger_foreground = color(p.on_danger);
    c.success = color(p.online);
    c.warning = color(p.warning_mark);
    c.danger = color(p.danger_ink);
    c.skeleton = color(p.offline);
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
    c.title_bar = color(p.frame);
    c.title_bar_border = color(p.border);
    config
}

#[cfg(test)]
mod tests;
