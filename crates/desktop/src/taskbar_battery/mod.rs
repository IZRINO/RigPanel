//! Native Windows 10 / 11 layered taskbar battery widget (`Issue #44`, ADR 0013).
//!
//! Architecture summary (strict clean-room implementation, zero Explorer DLL injection,
//! zero DeskBand COM, zero WebView2/Chromium):
//! - [`model`]: pure public types, geometry primitives, and `DESIGN.md` palette/contrast tokens.
//! - [`controller`]: Seam 1A headless multi-device projection, severity sorting, progressive
//!   collapse, width hysteresis, and flyout interaction state machine.
//! - [`layout`]: Seam 1B pure Win10 classic (4-edge non-destructive free-space avoidance) and
//!   Win11 XAML (`laid_out_classic`, dual-candidate centering, `SystemTray.*` split, tray-edge
//!   lag guard, fallback reserves) geometry solver plus 4-edge flyout anchoring.
//! - [`surface`]: Seam 2 offscreen DirectWrite grayscale (`DWRITE_TEXTURE_ALIASED_1x1`) + CPU
//!   anti-aliased vector silhouette rasterizer producing strict **premultiplied BGRA** buffers
//!   isolated from GPUI `RenderImage` straight BGRA.
//! - `win32`: thin layered child strip host, read-only MTA UIA observer thread, and independent
//!   non-activating topmost flyout window.
//!
//! [`TaskbarBatteryHost`] is strictly lazy: when `config.enabled == false`, zero threads,
//! zero windows, and zero pixel buffers are created.

#[allow(dead_code)]
pub mod controller;
#[allow(dead_code)]
pub mod layout;
#[allow(dead_code)]
pub mod model;
#[allow(dead_code)]
pub mod surface;
#[allow(dead_code)]
mod win32;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use model::{
    ConnectionBadge, DensityPreference, DeviceIconKind, TaskbarDeviceEntry, TaskbarWidgetConfig,
    TaskbarWidgetEvent, TelemetrySource,
};

use std::sync::{Arc, Mutex};

/// Public facade owning the optional native taskbar widget worker thread.
///
/// When `config.enabled == false`, constructing the host spawns **zero** Win32/UIA threads,
/// creates **zero** HWNDs, and allocates **zero** pixel buffers. Enabling spawns the host
/// lazily; disabling or dropping tears down all resources cleanly.
#[allow(dead_code)]
pub struct TaskbarBatteryHost {
    config: TaskbarWidgetConfig,
    entries: Vec<TaskbarDeviceEntry>,
    on_event: Arc<dyn Fn(TaskbarWidgetEvent) + Send + Sync>,
    runtime: Option<win32::Win32Runtime>,
    last_error: Arc<Mutex<Option<String>>>,
}

#[allow(dead_code)]
impl TaskbarBatteryHost {
    /// Creates a lazy host. No threads, windows, or buffers are created while `enabled` is false.
    pub fn new(
        config: TaskbarWidgetConfig,
        on_event: impl Fn(TaskbarWidgetEvent) + Send + Sync + 'static,
    ) -> Self {
        let mut host = Self {
            config: config.clone(),
            entries: Vec::new(),
            on_event: Arc::new(on_event),
            runtime: None,
            last_error: Arc::new(Mutex::new(None)),
        };
        if config.enabled {
            host.start_runtime();
        }
        host
    }

    /// Returns true if the native Win32 worker thread is currently active.
    pub fn is_running(&self) -> bool {
        self.runtime.is_some()
    }

    /// Updates widget configuration, starting or tearing down the worker lazily on enable toggles.
    pub fn set_config(&mut self, config: TaskbarWidgetConfig) {
        let was_enabled = self.config.enabled;
        self.config = config.clone();
        match (was_enabled, config.enabled) {
            (false, true) => {
                self.start_runtime();
            }
            (true, false) => {
                self.stop_runtime();
            }
            (true, true) => {
                if let Some(rt) = &self.runtime {
                    rt.send_config(config);
                }
            }
            (false, false) => {}
        }
    }

    /// Replaces the current multi-device battery snapshot. Ignored without spawning while disabled.
    pub fn set_entries(&mut self, entries: Vec<TaskbarDeviceEntry>) {
        self.entries = entries.clone();
        if let Some(rt) = &self.runtime {
            rt.send_entries(entries);
        }
    }

    /// Returns the most recent runtime startup/Win32 error, if any.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|err| err.clone())
    }

    fn start_runtime(&mut self) {
        if self.runtime.is_some() {
            return;
        }
        let config = self.config.clone();
        let entries = self.entries.clone();
        let on_event = Arc::clone(&self.on_event);
        match win32::Win32Runtime::spawn(config, entries, on_event) {
            Ok(rt) => {
                if let Ok(mut err) = self.last_error.lock() {
                    *err = None;
                }
                self.runtime = Some(rt);
            }
            Err(message) => {
                if let Ok(mut err) = self.last_error.lock() {
                    *err = Some(message);
                }
            }
        }
    }

    fn stop_runtime(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown();
        }
    }
}

impl Drop for TaskbarBatteryHost {
    fn drop(&mut self) {
        self.stop_runtime();
    }
}
