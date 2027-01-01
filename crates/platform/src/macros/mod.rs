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

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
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
    OnboardIncompatibility, PlannedOutcome, PlannerPolicy, RuleActionKind, classify_actions,
    to_onboard_macro_ir,
};
pub use resolver::{
    BindingPermissions, BindingResolver, OnlineDeviceSurface, ResolvedRule, ResolverContext,
    RuleBindingState, SuspendReason, is_standard_hid_input,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, LogicalDeviceId, MacroProgram, OnboardMacroIr, SettingKey,
    SettingValue, UsbId,
};
pub use runtime::{
    DeviceControlDispatch, DeviceTakeoverRecord, IrRuntime, LayerState, RuntimeEvents,
};

/// Physical input device disambiguator so two identical-model peripherals
/// (same VID/PID) never cross-trigger macros, modifiers, or layers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawDeviceKey {
    pub usb: Option<UsbId>,
    pub device_handle: u64,
    pub path_hash: u64,
}

impl RawDeviceKey {
    pub const fn new(usb: Option<UsbId>, device_handle: u64, path_hash: u64) -> Self {
        Self {
            usb,
            device_handle,
            path_hash,
        }
    }

    fn sort_key(&self) -> (Option<(u16, u16)>, u64, u64) {
        (
            self.usb.map(|id| (id.vid, id.pid)),
            self.device_handle,
            self.path_hash,
        )
    }
}

impl Ord for RawDeviceKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for RawDeviceKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Hash for RawDeviceKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.sort_key().hash(state);
    }
}

impl From<rigpanel_devices::RawDeviceKey> for RawDeviceKey {
    fn from(value: rigpanel_devices::RawDeviceKey) -> Self {
        Self::new(value.usb, value.device_handle, value.path_hash)
    }
}

impl From<RawDeviceKey> for rigpanel_devices::RawDeviceKey {
    fn from(value: RawDeviceKey) -> Self {
        Self {
            usb: value.usb,
            device_handle: value.device_handle,
            path_hash: value.path_hash,
        }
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
