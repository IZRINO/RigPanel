//! Shared public domain types, geometry primitives, and `DESIGN.md` color/contrast tokens.

/// Peripheral category silhouette icon rendered on the taskbar strip and flyout card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceIconKind {
    Mouse,
    Keyboard,
    AudioBox,
    DacAmp,
    #[allow(dead_code)]
    Headset,
    #[allow(dead_code)]
    Gamepad,
    #[allow(dead_code)]
    Receiver,
    #[allow(dead_code)]
    Generic,
}

#[cfg(test)]
impl DeviceIconKind {
    pub const ALL: [Self; 8] = [
        Self::Mouse,
        Self::Keyboard,
        Self::AudioBox,
        Self::DacAmp,
        Self::Headset,
        Self::Gamepad,
        Self::Receiver,
        Self::Generic,
    ];
}

/// Active transport label shown in the flyout card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionBadge {
    Usb,
    Wireless24g,
    Ble,
}

impl ConnectionBadge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Wireless24g => "2.4G",
            Self::Ble => "BLE",
        }
    }
}

/// Whether a telemetry sample originated from an unsolicited push report or fallback polling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TelemetrySource {
    Push,
    FallbackPoll,
}

impl TelemetrySource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Push => "主动推送",
            Self::FallbackPoll => "回退查询",
        }
    }
}

/// User preference for horizontal/vertical density on the taskbar strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DensityPreference {
    #[default]
    Adaptive,
    Inline,
    Compact,
}

/// One authorized online wireless device reading projected onto the taskbar widget.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskbarDeviceEntry {
    pub logical_key: String,
    pub plugin_id: String,
    pub name: String,
    pub short_name: String,
    pub icon: DeviceIconKind,
    pub connection: ConnectionBadge,
    pub percent: u8,
    pub charging: bool,
    pub power_saving: bool,
    pub voltage_mv: Option<u16>,
    pub source: TelemetrySource,
    pub age_secs: u64,
}

/// Configuration for the taskbar battery widget. Defaults to `enabled: false`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskbarWidgetConfig {
    pub enabled: bool,
    pub density: DensityPreference,
    pub low_battery_threshold: u8,
    pub hidden_logical_keys: Vec<String>,
}

impl Default for TaskbarWidgetConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            density: DensityPreference::Adaptive,
            low_battery_threshold: DEFAULT_LOW_BATTERY_THRESHOLD,
            hidden_logical_keys: Vec::new(),
        }
    }
}

/// Default low-battery alert threshold matching `DESIGN.md`.
pub const DEFAULT_LOW_BATTERY_THRESHOLD: u8 = 20;
/// Critical threshold upper bound matching `DESIGN.md`.
pub const CRITICAL_BATTERY_THRESHOLD: u8 = 10;
/// Minimum configurable low-battery threshold.
pub const MIN_LOW_BATTERY_THRESHOLD: u8 = 10;
/// Maximum configurable low-battery threshold.
pub const MAX_LOW_BATTERY_THRESHOLD: u8 = 50;

/// Events emitted by the taskbar widget back to the desktop coordinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskbarWidgetEvent {
    OpenDevice { plugin_id: String },
    SystemPausedChanged(bool),
}

/// Cross-surface battery severity ranking:
/// `Critical (0..=10%) > Low (<= threshold) > Charging > Normal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BatterySeverity {
    Critical = 0,
    Low = 1,
    Charging = 2,
    Normal = 3,
}

/// Clamps user-configured low-battery threshold into `10..=50`.
pub const fn clamp_low_threshold(raw: u8) -> u8 {
    if raw < MIN_LOW_BATTERY_THRESHOLD {
        MIN_LOW_BATTERY_THRESHOLD
    } else if raw > MAX_LOW_BATTERY_THRESHOLD {
        MAX_LOW_BATTERY_THRESHOLD
    } else {
        raw
    }
}

/// Classifies severity using parameterized low threshold. Returns `None` for invalid `percent > 100`.
pub const fn classify_severity(
    percent: u8,
    charging: bool,
    low_threshold: u8,
) -> Option<BatterySeverity> {
    if percent > 100 {
        return None;
    }
    let threshold = clamp_low_threshold(low_threshold);
    if percent <= CRITICAL_BATTERY_THRESHOLD {
        Some(BatterySeverity::Critical)
    } else if percent <= threshold {
        Some(BatterySeverity::Low)
    } else if charging {
        Some(BatterySeverity::Charging)
    } else {
        Some(BatterySeverity::Normal)
    }
}

/// Docked screen edge of a Windows taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskbarEdge {
    Bottom,
    Top,
    Left,
    Right,
}

impl TaskbarEdge {
    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    #[allow(dead_code)]
    pub const fn is_horizontal(self) -> bool {
        !self.is_vertical()
    }
}

/// Pure screen-space rectangle (`left..right`, `top..bottom`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn is_valid(self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    pub const fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    #[allow(dead_code)]
    pub const fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    pub const fn covers(self, other: Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let r = Self::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        r.is_valid().then_some(r)
    }
}

/// Invisible DWM frame margins (`window_rect - extended_frame_bounds`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl FrameInsets {
    pub const fn from_window_and_frame(window_rect: Rect, extended_frame: Rect) -> Self {
        let l = extended_frame.left - window_rect.left;
        let t = extended_frame.top - window_rect.top;
        let r = window_rect.right - extended_frame.right;
        let b = window_rect.bottom - extended_frame.bottom;
        Self {
            left: if l > 0 { l } else { 0 },
            top: if t > 0 { t } else { 0 },
            right: if r > 0 { r } else { 0 },
            bottom: if b > 0 { b } else { 0 },
        }
    }
}

/// Simple RGB color (`0..=255` sRGB channels) decoupled from GPUI types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Self {
            r: ((v >> 16) & 0xff) as u8,
            g: ((v >> 8) & 0xff) as u8,
            b: (v & 0xff) as u8,
        }
    }
}

/// Palette subset synchronized verbatim with `DESIGN.md` and `theme.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WidgetPalette {
    pub light: bool,
    pub surface: Rgb,
    pub surface_hover: Rgb,
    pub well: Rgb,
    pub border: Rgb,
    pub border_strong: Rgb,
    pub ink: Rgb,
    pub secondary: Rgb,
    pub muted: Rgb,
    pub danger: Rgb,
    pub warning: Rgb,
    pub warning_ink: Rgb,
    pub danger_ink: Rgb,
    pub online: Rgb,
    pub online_ink: Rgb,
    pub bolt: Rgb,
    pub bolt_halo: Rgb,
}

impl WidgetPalette {
    /// Returns the exact `DESIGN.md` palette for dark (`#05`) or light (`#L3`) taskbar mode.
    pub const fn for_taskbar(light_taskbar: bool) -> Self {
        if light_taskbar {
            Self {
                light: true,
                surface: Rgb::hex(0xf8fafb),
                surface_hover: Rgb::hex(0xe6ecf0),
                well: Rgb::hex(0xe1e7ec),
                border: Rgb::hex(0xb5c0c9),
                border_strong: Rgb::hex(0x95a4b1),
                ink: Rgb::hex(0x141b21),
                secondary: Rgb::hex(0x33414e),
                muted: Rgb::hex(0x4e5e6c),
                danger: Rgb::hex(0xb82633),
                warning: Rgb::hex(0xa6421c),
                warning_ink: Rgb::hex(0x7a280e),
                danger_ink: Rgb::hex(0xb82633),
                online: Rgb::hex(0x13785a),
                online_ink: Rgb::hex(0x0f6b50),
                // Pure carbon bolt + pure white halo => >19:1 bolt-to-halo and >18:1 on light bar.
                bolt: Rgb::hex(0x0b0e11),
                bolt_halo: Rgb::hex(0xffffff),
            }
        } else {
            Self {
                light: false,
                surface: Rgb::hex(0x151b21),
                surface_hover: Rgb::hex(0x1c242c),
                well: Rgb::hex(0x0f1419),
                border: Rgb::hex(0x26313b),
                border_strong: Rgb::hex(0x3a4a58),
                ink: Rgb::hex(0xeef3f7),
                secondary: Rgb::hex(0xb8c5d0),
                muted: Rgb::hex(0x8b9ca9),
                danger: Rgb::hex(0xf43f5e),
                warning: Rgb::hex(0xf0c95a),
                warning_ink: Rgb::hex(0xf5e393),
                danger_ink: Rgb::hex(0xff7a90),
                online: Rgb::hex(0x38d39f),
                online_ink: Rgb::hex(0x38d39f),
                // Pure white bolt + carbon halo => >19:1 bolt-to-halo and >17:1 on dark bar.
                bolt: Rgb::hex(0xffffff),
                bolt_halo: Rgb::hex(0x0b0e11),
            }
        }
    }

    /// Semantic icon/fill color matching `theme.rs::Palette::battery_color`.
    pub const fn severity_mark(self, severity: BatterySeverity) -> Rgb {
        match severity {
            BatterySeverity::Critical => self.danger,
            BatterySeverity::Low => self.warning,
            BatterySeverity::Charging => self.online,
            BatterySeverity::Normal => self.muted,
        }
    }

    /// Semantic text ink color preserving contrast on tinted/surface backgrounds.
    pub const fn severity_ink(self, severity: BatterySeverity) -> Rgb {
        match severity {
            BatterySeverity::Critical => self.danger_ink,
            BatterySeverity::Low => self.warning_ink,
            BatterySeverity::Charging => self.online_ink,
            BatterySeverity::Normal => self.ink,
        }
    }
}

/// Relative WCAG luminance of an 8-bit sRGB color.
#[cfg(test)]
pub fn srgb_luminance(c: Rgb) -> f32 {
    let linear = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// WCAG 2.1 contrast ratio between two opaque sRGB colors.
#[cfg(test)]
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let la = srgb_luminance(a);
    let lb = srgb_luminance(b);
    let hi = la.max(lb);
    let lo = la.min(lb);
    (hi + 0.05) / (lo + 0.05)
}

/// Scales a logical-pixel measurement at 96 DPI to physical pixels, rounding to nearest integer.
pub fn scale_px(logical_px: i32, dpi: u32) -> i32 {
    let effective_dpi = dpi.max(96) as i64;
    ((i64::from(logical_px) * effective_dpi + 48) / 96) as i32
}

/// Scales a floating-point logical-pixel measurement to physical pixels.
pub fn scale_f32(logical_px: f32, dpi: u32) -> f32 {
    logical_px * (dpi.max(96) as f32 / 96.0)
}
