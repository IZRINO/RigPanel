//! Pure-Rust, zero-`mlua` macro orchestration core: binding resolution,
//! ADR 0016 execution planning, event-driven `IrRuntime`, atomic
//! `MacroLibrary` storage, and clean transport/compiler boundary traits.

pub mod adapters;
pub mod compiler;
pub mod library;
pub mod planner;
pub mod resolver;
pub mod runtime;
#[cfg(test)]
mod tests;

use std::fmt;
use std::time::Instant;

pub use crate::profiles::{ApplyOutcome, ApplyState, TargetAvailability};
pub use adapters::{
    CoreAudioBackend, CoreAudioEndpointController, PortCoreAudioBackend, TrackedHostInputAdapter,
    WindowsCoreAudioBackend, WindowsHostInputSink, WindowsRawInputSource,
    canonical_input_to_hid_usage, canonical_input_to_mouse_button, convert_raw_input_event,
    hid_usage_to_canonical_input, mouse_button_to_canonical_input,
};
pub use compiler::{WorkerMacroCompiler, compile_macro_with};
pub use library::{
    MACRO_LIBRARY_SCHEMA_VERSION, MAX_MACRO_ENTRIES, MAX_MACRO_FILE_BYTES, MAX_MACRO_SOURCE_BYTES,
    MacroCompileStatus, MacroEntryKind, MacroLibrary, MacroLibraryEntry, MacroLibraryError,
};
pub use planner::{
    BackendBadge, BlockReason, ExecutionPlanner, ExecutionRoute, OnboardFailureAction,
    OnboardFlashResult, OnboardIncompatibility, PlannedOutcome, PlannerPolicy, RuleActionKind,
    apply_onboard_rules, classify_actions, flash_onboard_rule, to_onboard_macro_ir,
};
pub use resolver::{
    BindingPermissions, BindingResolver, OnlineDeviceSurface, ResolvedRule, ResolverContext,
    RuleBindingState, SuspendReason, is_standard_hid_input,
};
pub use rigpanel_devices::RawDeviceKey;
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, LogicalDeviceId, MacroProgram, OnboardMacroIr, SettingKey,
    SettingValue,
};
pub use runtime::{
    DeviceControlDispatch, DeviceTakeoverRecord, IrRuntime, LayerState, RuntimeEvents,
};
use serde::{Deserialize, Serialize};

/// Typed reason why active host macro outputs were released via `release_all()`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroReleaseReason {
    WindowClose,
    PowerSuspend,
    Shutdown,
    GlobalPause,
    ForegroundPause,
    DeviceDisconnect,
    ManualRelease,
}

impl MacroReleaseReason {
    pub const fn display_label(&self) -> &'static str {
        match self {
            Self::WindowClose => "窗口关闭",
            Self::PowerSuspend => "系统休眠",
            Self::Shutdown => "程序退出",
            Self::GlobalPause => "全局暂停",
            Self::ForegroundPause => "前台策略暂停",
            Self::DeviceDisconnect => "设备断开",
            Self::ManualRelease => "手动释放",
        }
    }
}

impl fmt::Display for MacroReleaseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_label())
    }
}

/// Read-only input edge event tagged with its physical source device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawInputEvent {
    pub device: RawDeviceKey,
    pub input: CanonicalInputId,
    pub pressed: bool,
    pub timestamp: Instant,
}

/// Event delivered by a zero-polling OS foreground/process observer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForegroundEvent {
    FocusChanged { pid: u32, executable: String },
    ProcessStarted { pid: u32, executable: String },
    ProcessExited { pid: u32 },
}

/// Zero-polling foreground window / process lifecycle boundary trait.
pub trait ForegroundSource {
    fn start(&mut self, sink: Box<dyn FnMut(ForegroundEvent) + Send>) -> Result<(), String>;
    fn stop(&mut self);
}

/// Zero-polling read-only Raw Input observer boundary trait.
pub trait RawInputSource {
    fn start(&mut self, sink: Box<dyn FnMut(RawInputEvent) + Send>) -> Result<(), String>;
    fn stop(&mut self);
}

/// Host OS input injection event emitted by `HostOSBackend` via `SendInput`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostInputEvent {
    KeyDown(CanonicalInputId),
    KeyUp(CanonicalInputId),
    MouseDown(CanonicalInputId),
    MouseUp(CanonicalInputId),
    MouseMoveRel { dx: i16, dy: i16 },
    MouseWheel { delta_x: i16, delta_y: i16 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostInputError {
    UnsupportedInput(CanonicalInputId),
    InjectionFailed(String),
}

impl fmt::Display for HostInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedInput(input) => write!(f, "unsupported host input: {input}"),
            Self::InjectionFailed(reason) => write!(f, "host input injection failed: {reason}"),
        }
    }
}

impl std::error::Error for HostInputError {}

/// Injectable host input sink so tests never emit real OS keyboard/mouse events.
pub trait HostInputSink {
    fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError>;
    fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroCompileError {
    pub message: String,
    pub timed_out: bool,
}

impl MacroCompileError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            timed_out: false,
        }
    }

    pub fn timed_out(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            timed_out: true,
        }
    }
}

impl fmt::Display for MacroCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for MacroCompileError {}

/// Boundary trait delegating `*.macro.luau` Compile-Once evaluation to the
/// isolated `rigpanel-worker.exe` sandbox (keeping `rigpanel-platform` zero-`mlua`).
pub trait MacroCompileBackend {
    fn compile_luau(
        &self,
        source: &str,
        timeout: std::time::Duration,
    ) -> Result<MacroProgram, MacroCompileError>;
}

/// Device control-plane boundary shared by Profiles, Foreground Linkage, and
/// `DeviceControlBackend` / `OnboardFirmwareBackend`.
pub trait DevicePatchExecutor {
    /// Inspect whether `target` currently holds an online, authorized, verified,
    /// and unambiguous session for `key`. Must not perform writes.
    fn check_target(&self, target: &LogicalDeviceId, key: &SettingKey) -> TargetAvailability;

    /// Read the currently verified value for `(target, key)`.
    /// Returns `Ok(None)` when no verified reading is currently available.
    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError>;

    /// Apply `value` without speculative retry on uncertain failures.
    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome;

    /// Compile and flash an `OnboardMacroIr` into `slot` on `target` via
    /// `GrantClass::Onboard` + v4 `encode` + `WorkerFence` + `CompareAndCommit`.
    /// Must NEVER fall back to `HostOSBackend` on failure.
    fn apply_onboard_macro(
        &mut self,
        _target: &LogicalDeviceId,
        _slot: u16,
        _ir: &OnboardMacroIr,
    ) -> ApplyOutcome {
        ApplyOutcome::not_executed("onboard macro executor unavailable")
    }
}
