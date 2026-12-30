//! Seam 1A: Headless multi-device projection, severity ordering, collapse, width hysteresis,
//! and flyout interaction state machine. Zero HWND/COM/UIA/Explorer/HID/Registry dependencies.

use std::time::{Duration, Instant};

use super::model::{
    BatterySeverity, DensityPreference, DeviceIconKind, TaskbarDeviceEntry, TaskbarWidgetConfig,
    TaskbarWidgetEvent, clamp_low_threshold, classify_severity,
};

/// Delay before a hover-opened preview flyout dismisses after pointer leaves both surfaces.
pub const HOVER_DISMISS_DELAY: Duration = Duration::from_millis(350);

/// Duration for holding peak strip width so `99% -> 100%` / `10% -> 9%` transitions do not jitter.
pub const WIDTH_HYSTERESIS_HOLD: Duration = Duration::from_secs(15);

/// Maximum number of devices displayed inline in `Adaptive` mode before collapsing to `+N`.
pub const MAX_ADAPTIVE_INLINE: usize = 3;

/// Validated, severity-ordered entry ready for layout and rendering.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectedEntry {
    pub entry: TaskbarDeviceEntry,
    pub severity: BatterySeverity,
    pub percent_text: String,
}

/// Progressive collapse state selected by the layout solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollapseMode {
    /// All visible entries laid out inline (horizontal row or vertical stack).
    Inline,
    /// Priority entry plus `+N` remaining-count badge.
    PriorityPlusBadge { hidden_count: usize },
    /// Minimal compact pill showing only the highest-priority device icon and percentage.
    CompactPill,
    /// Not even the minimum compact pill fits without overlapping tray or taskbar buttons.
    HiddenInsufficientSpace,
}

/// Visibility summary reported by the controller/layout layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidgetVisibility {
    Visible,
    HiddenNoEntries,
    HiddenInsufficientSpace,
    HiddenFullscreen,
    HiddenAutoHideTucked,
    HiddenPaused,
}

/// Output of projecting entries for a specific collapse mode.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StripProjection {
    pub mode: CollapseMode,
    pub items: Vec<ProjectedEntry>,
    pub badge_text: Option<String>,
}

/// Filters hidden keys, rejects `percent > 100` (never fabricates `100%`), and sorts by:
/// `Critical > Low > Charging > Normal`, then lowest `percent`, then stable `logical_key`.
pub fn project_entries(
    entries: &[TaskbarDeviceEntry],
    config: &TaskbarWidgetConfig,
) -> Vec<ProjectedEntry> {
    let threshold = clamp_low_threshold(config.low_battery_threshold);
    let mut projected: Vec<ProjectedEntry> = entries
        .iter()
        .filter(|e| {
            !config
                .hidden_logical_keys
                .iter()
                .any(|k| k == &e.logical_key)
        })
        .filter_map(|e| {
            let severity = classify_severity(e.percent, e.charging, threshold)?;
            Some(ProjectedEntry {
                entry: e.clone(),
                severity,
                percent_text: format!("{}%", e.percent),
            })
        })
        .collect();

    projected.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.entry.percent.cmp(&b.entry.percent))
            .then_with(|| a.entry.logical_key.cmp(&b.entry.logical_key))
    });
    projected
}

/// Builds the [`StripProjection`] for a requested [`CollapseMode`].
pub fn build_strip_projection(projected: &[ProjectedEntry], mode: CollapseMode) -> StripProjection {
    match mode {
        CollapseMode::Inline => StripProjection {
            mode,
            items: projected.to_vec(),
            badge_text: None,
        },
        CollapseMode::PriorityPlusBadge { hidden_count } => {
            let items = projected.first().cloned().into_iter().collect();
            let badge_text = (hidden_count > 0).then(|| format!("+{hidden_count}"));
            StripProjection {
                mode,
                items,
                badge_text,
            }
        }
        CollapseMode::CompactPill => StripProjection {
            mode,
            items: projected.first().cloned().into_iter().collect(),
            badge_text: None,
        },
        CollapseMode::HiddenInsufficientSpace => StripProjection {
            mode,
            items: Vec::new(),
            badge_text: None,
        },
    }
}

/// Returns the ordered list of collapse modes to attempt based on user density preference.
pub fn candidate_collapse_modes(count: usize, density: DensityPreference) -> Vec<CollapseMode> {
    if count == 0 {
        return Vec::new();
    }
    let mut modes = Vec::with_capacity(3);
    match density {
        DensityPreference::Adaptive => {
            if count <= MAX_ADAPTIVE_INLINE {
                modes.push(CollapseMode::Inline);
            }
            if count > 1 {
                modes.push(CollapseMode::PriorityPlusBadge {
                    hidden_count: count - 1,
                });
            }
            modes.push(CollapseMode::CompactPill);
        }
        DensityPreference::Inline => {
            modes.push(CollapseMode::Inline);
            if count > 1 {
                modes.push(CollapseMode::PriorityPlusBadge {
                    hidden_count: count - 1,
                });
            }
            modes.push(CollapseMode::CompactPill);
        }
        DensityPreference::Compact => {
            if count > 1 {
                modes.push(CollapseMode::PriorityPlusBadge {
                    hidden_count: count - 1,
                });
            }
            modes.push(CollapseMode::CompactPill);
        }
    }
    modes
}

/// Holds peak strip width for a short period so single-digit percentage changes do not jitter.
#[derive(Clone, Debug)]
pub struct WidthHysteresis {
    hold: Duration,
    last_key: Option<(usize, CollapseMode, u32, bool)>,
    peak_width: u32,
    peak_at: Option<Instant>,
}

impl Default for WidthHysteresis {
    fn default() -> Self {
        Self::new(WIDTH_HYSTERESIS_HOLD)
    }
}

impl WidthHysteresis {
    pub const fn new(hold: Duration) -> Self {
        Self {
            hold,
            last_key: None,
            peak_width: 0,
            peak_at: None,
        }
    }

    /// Stabilizes width for the same `(item_count, collapse_mode, dpi, vertical)` shape.
    /// Growing updates immediately; shrinking waits until `hold` has elapsed.
    pub fn stabilize(
        &mut self,
        measured_width: u32,
        item_count: usize,
        mode: CollapseMode,
        dpi: u32,
        vertical: bool,
        now: Instant,
    ) -> u32 {
        let key = (item_count, mode, dpi, vertical);
        if self.last_key != Some(key) {
            self.last_key = Some(key);
            self.peak_width = measured_width;
            self.peak_at = Some(now);
            return measured_width;
        }
        if measured_width >= self.peak_width {
            self.peak_width = measured_width;
            self.peak_at = Some(now);
            return measured_width;
        }
        match self.peak_at {
            Some(at) if now.saturating_duration_since(at) < self.hold => self.peak_width,
            _ => {
                self.peak_width = measured_width;
                self.peak_at = Some(now);
                measured_width
            }
        }
    }

    pub fn clear(&mut self) {
        self.last_key = None;
        self.peak_width = 0;
        self.peak_at = None;
    }
}

/// Active flyout presentation mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FlyoutMode {
    #[default]
    Closed,
    HoverPreview,
    Pinned,
}

/// Pure state machine managing strip/flyout hover preview, click pinning, and dismissal.
#[derive(Clone, Debug, Default)]
pub struct FlyoutMachine {
    mode: FlyoutMode,
    pointer_in_strip: bool,
    pointer_in_flyout: bool,
    hover_leave_deadline: Option<Instant>,
    hovered_row: Option<usize>,
}

impl FlyoutMachine {
    pub const fn new() -> Self {
        Self {
            mode: FlyoutMode::Closed,
            pointer_in_strip: false,
            pointer_in_flyout: false,
            hover_leave_deadline: None,
            hovered_row: None,
        }
    }

    #[cfg(test)]
    pub const fn mode(&self) -> FlyoutMode {
        self.mode
    }

    pub const fn is_open(&self) -> bool {
        !matches!(self.mode, FlyoutMode::Closed)
    }

    pub const fn hovered_row(&self) -> Option<usize> {
        self.hovered_row
    }

    pub const fn hover_leave_deadline(&self) -> Option<Instant> {
        self.hover_leave_deadline
    }

    /// Click on the taskbar strip toggles the pinned flyout.
    pub fn on_strip_click(&mut self) {
        self.hover_leave_deadline = None;
        self.mode = match self.mode {
            FlyoutMode::Pinned => {
                self.hovered_row = None;
                FlyoutMode::Closed
            }
            FlyoutMode::Closed | FlyoutMode::HoverPreview => FlyoutMode::Pinned,
        };
    }

    /// Pointer entered the taskbar strip.
    pub fn on_strip_enter(&mut self) {
        self.pointer_in_strip = true;
        self.hover_leave_deadline = None;
        if self.mode == FlyoutMode::Closed {
            self.mode = FlyoutMode::HoverPreview;
        }
    }

    /// Pointer left the taskbar strip.
    pub fn on_strip_leave(&mut self, now: Instant) {
        self.pointer_in_strip = false;
        self.schedule_hover_dismiss_if_needed(now);
    }

    /// Pointer entered the flyout card.
    pub fn on_flyout_enter(&mut self) {
        self.pointer_in_flyout = true;
        self.hover_leave_deadline = None;
    }

    /// Pointer left the flyout card.
    pub fn on_flyout_leave(&mut self, now: Instant) {
        self.pointer_in_flyout = false;
        self.hovered_row = None;
        self.schedule_hover_dismiss_if_needed(now);
    }

    pub fn set_hovered_row(&mut self, row: Option<usize>) {
        self.hovered_row = row;
    }

    /// Advances the `350 ms` hover-leave dismissal deadline. Returns true if state changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.mode == FlyoutMode::HoverPreview
            && let Some(deadline) = self.hover_leave_deadline
            && now >= deadline
        {
            self.close();
            return true;
        }
        false
    }

    /// Pressing `Esc` closes both hover preview and pinned flyout immediately.
    #[cfg(test)]
    pub fn on_escape(&mut self) -> bool {
        self.close()
    }

    /// Clicking outside both strip and flyout closes immediately.
    pub fn on_outside_click(&mut self) -> bool {
        self.close()
    }

    /// Foreground window changing to another app closes immediately.
    #[cfg(test)]
    pub fn on_foreground_change(&mut self) -> bool {
        self.close()
    }

    /// Clicking a device row closes the flyout and returns `OpenDevice { plugin_id }`.
    pub fn on_row_click(&mut self, plugin_id: String) -> TaskbarWidgetEvent {
        self.close();
        TaskbarWidgetEvent::OpenDevice { plugin_id }
    }

    /// Forces the flyout closed and clears pointer/hover tracking. Returns true if it was open.
    pub fn close(&mut self) -> bool {
        let was_open = self.is_open();
        self.mode = FlyoutMode::Closed;
        self.hover_leave_deadline = None;
        self.hovered_row = None;
        was_open
    }

    fn schedule_hover_dismiss_if_needed(&mut self, now: Instant) {
        if self.mode == FlyoutMode::HoverPreview
            && !self.pointer_in_strip
            && !self.pointer_in_flyout
        {
            self.hover_leave_deadline = Some(now + HOVER_DISMISS_DELAY);
        }
    }
}

/// Formats freshness age for the flyout card (e.g., `5s`, `2m`, `1h`).
pub fn format_age(age_secs: u64) -> String {
    if age_secs < 60 {
        format!("{age_secs}s")
    } else if age_secs < 3600 {
        format!("{}m", age_secs / 60)
    } else {
        format!("{}h", age_secs / 3600)
    }
}

/// Formats optional measured voltage in millivolts when provided.
pub fn format_voltage(voltage_mv: Option<u16>) -> Option<String> {
    voltage_mv.map(|mv| format!("{mv} mV"))
}

/// Returns a compact display label for a device icon when textual fallback is needed.
#[allow(dead_code)]
pub const fn icon_accessible_label(icon: DeviceIconKind) -> &'static str {
    match icon {
        DeviceIconKind::Mouse => "鼠标",
        DeviceIconKind::Keyboard => "键盘",
        DeviceIconKind::AudioBox => "音频盒",
        DeviceIconKind::DacAmp => "解码耳放",
        DeviceIconKind::Headset => "耳机",
        DeviceIconKind::Gamepad => "手柄",
        DeviceIconKind::Receiver => "接收器",
        DeviceIconKind::Generic => "外设",
    }
}

/// Stateful headless controller tying config, projected entries, hysteresis, and flyout together.
#[derive(Clone, Debug)]
pub struct TaskbarController {
    config: TaskbarWidgetConfig,
    raw_entries: Vec<TaskbarDeviceEntry>,
    projected: Vec<ProjectedEntry>,
    revision: u64,
    pub hysteresis: WidthHysteresis,
    pub flyout: FlyoutMachine,
}

impl Default for TaskbarController {
    fn default() -> Self {
        Self::new(TaskbarWidgetConfig::default())
    }
}

impl TaskbarController {
    pub fn new(config: TaskbarWidgetConfig) -> Self {
        Self {
            config,
            raw_entries: Vec::new(),
            projected: Vec::new(),
            revision: 0,
            hysteresis: WidthHysteresis::default(),
            flyout: FlyoutMachine::new(),
        }
    }

    pub fn config(&self) -> &TaskbarWidgetConfig {
        &self.config
    }

    pub fn projected(&self) -> &[ProjectedEntry] {
        &self.projected
    }

    #[allow(dead_code)]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set_config(&mut self, config: TaskbarWidgetConfig) {
        if self.config != config {
            self.config = config;
            self.recompute();
            if !self.config.enabled || self.projected.is_empty() {
                self.flyout.close();
                self.hysteresis.clear();
            }
        }
    }

    pub fn set_entries(&mut self, entries: Vec<TaskbarDeviceEntry>) {
        if self.raw_entries != entries {
            self.raw_entries = entries;
            self.recompute();
            if self.projected.is_empty() {
                self.flyout.close();
                self.hysteresis.clear();
            }
        }
    }

    pub fn click_flyout_row(&mut self, index: usize) -> Option<TaskbarWidgetEvent> {
        let entry = self.projected.get(index)?;
        let plugin_id = entry.entry.plugin_id.clone();
        self.revision = self.revision.wrapping_add(1);
        Some(self.flyout.on_row_click(plugin_id))
    }

    fn recompute(&mut self) {
        let next = project_entries(&self.raw_entries, &self.config);
        if next != self.projected {
            self.projected = next;
        }
        self.revision = self.revision.wrapping_add(1);
    }
}
