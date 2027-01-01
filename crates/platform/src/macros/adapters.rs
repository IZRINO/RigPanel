//! Concrete Windows adapters connecting `rigpanel-devices` primitives
//! (`RawInputObserver`, `TrackedHostInput`/`WindowsSendInputSink`, and
//! topology-proven `core_audio` volume/mute control) to the pure-Rust macro
//! and profile boundary traits.

use super::{
    DevicePatchExecutor, HostInputError, HostInputEvent, HostInputSink, RawDeviceKey,
    RawInputEvent, RawInputSource,
};
use crate::profiles::{ApplyOutcome, TargetAvailability};
use rigpanel_devices::{
    HeldInput, HostMouseButton, RawInputObserver, RawInputState, TrackedHostInput, UsbId,
    WindowsSendInputSink,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, CapabilityId, LogicalDeviceId, Setting, SettingKey,
    SettingValue,
};
use rigpanel_transports::{
    AudioEndpointFlow, CoreAudioEndpoint, CoreAudioEndpointState, CoreAudioError, CoreAudioPort,
    CoreAudioTarget, VOLUME_READBACK_EPSILON, read_endpoint_state, read_usb_audio_state,
    resolve_target_endpoint, resolve_usb_audio_endpoint, set_usb_audio_mute, set_usb_audio_volume,
    write_mute_verified, write_volume_verified,
};
use std::collections::BTreeMap;
use std::time::Instant;

/// Convert a read-only `rigpanel_devices::RawInputEvent` into canonical
/// macro runtime edge events.
///
/// Strictly rejects any identifier starting with `VK_` / `0x` or outside
/// `CanonicalInputId`'s USB HID Usage allowlist. Wheel impulses become a
/// momentary `(pressed: true, pressed: false)` pair so they never stick in
/// held-input state.
pub fn convert_raw_input_event(
    event: rigpanel_devices::RawInputEvent,
    timestamp: Instant,
) -> Vec<RawInputEvent> {
    let name = event.canonical_name;
    if name.len() >= 3 && name[..3].eq_ignore_ascii_case("vk_") {
        return Vec::new();
    }
    let Ok(input) = CanonicalInputId::parse(name) else {
        return Vec::new();
    };
    let device = RawDeviceKey::from(event.device);
    match event.state {
        RawInputState::Pressed => vec![RawInputEvent {
            device,
            input,
            pressed: true,
            timestamp,
        }],
        RawInputState::Released => vec![RawInputEvent {
            device,
            input,
            pressed: false,
            timestamp,
        }],
        RawInputState::Impulse { delta } if delta != 0 => vec![
            RawInputEvent {
                device,
                input: input.clone(),
                pressed: true,
                timestamp,
            },
            RawInputEvent {
                device,
                input,
                pressed: false,
                timestamp,
            },
        ],
        RawInputState::Impulse { .. } => Vec::new(),
    }
}

/// Zero-polling read-only Raw Input adapter backed by
/// `rigpanel_devices::RawInputObserver` (`RIDEV_INPUTSINK | RIDEV_DEVNOTIFY`).
pub struct WindowsRawInputSource {
    observer: Option<RawInputObserver>,
}

impl Default for WindowsRawInputSource {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsRawInputSource {
    pub fn new() -> Self {
        Self { observer: None }
    }

    pub fn is_running(&self) -> bool {
        self.observer.is_some()
    }
}

impl RawInputSource for WindowsRawInputSource {
    fn start(&mut self, sink: Box<dyn FnMut(RawInputEvent) + Send>) -> Result<(), String> {
        self.stop();
        let sink = std::sync::Arc::new(std::sync::Mutex::new(sink));
        let observer = RawInputObserver::start(move |event| {
            let converted = convert_raw_input_event(event, Instant::now());
            if converted.is_empty() {
                return;
            }
            if let Ok(mut guard) = sink.lock() {
                for item in converted {
                    guard(item);
                }
            }
        })
        .map_err(|err| err.to_string())?;
        self.observer = Some(observer);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut observer) = self.observer.take() {
            observer.stop();
        }
    }
}

impl Drop for WindowsRawInputSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Map a canonical keyboard `CanonicalInputId` to USB HID Usage Page `0x07`.
/// Never accepts `VK_*` or vendor extended identifiers.
pub fn canonical_input_to_hid_usage(input: &CanonicalInputId) -> Option<u16> {
    let usage = match input.as_str() {
        "KeyA" => 0x04,
        "KeyB" => 0x05,
        "KeyC" => 0x06,
        "KeyD" => 0x07,
        "KeyE" => 0x08,
        "KeyF" => 0x09,
        "KeyG" => 0x0A,
        "KeyH" => 0x0B,
        "KeyI" => 0x0C,
        "KeyJ" => 0x0D,
        "KeyK" => 0x0E,
        "KeyL" => 0x0F,
        "KeyM" => 0x10,
        "KeyN" => 0x11,
        "KeyO" => 0x12,
        "KeyP" => 0x13,
        "KeyQ" => 0x14,
        "KeyR" => 0x15,
        "KeyS" => 0x16,
        "KeyT" => 0x17,
        "KeyU" => 0x18,
        "KeyV" => 0x19,
        "KeyW" => 0x1A,
        "KeyX" => 0x1B,
        "KeyY" => 0x1C,
        "KeyZ" => 0x1D,
        "Digit1" => 0x1E,
        "Digit2" => 0x1F,
        "Digit3" => 0x20,
        "Digit4" => 0x21,
        "Digit5" => 0x22,
        "Digit6" => 0x23,
        "Digit7" => 0x24,
        "Digit8" => 0x25,
        "Digit9" => 0x26,
        "Digit0" => 0x27,
        "Enter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2A,
        "Tab" => 0x2B,
        "Space" => 0x2C,
        "Minus" => 0x2D,
        "Equal" => 0x2E,
        "BracketLeft" => 0x2F,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        "F1" => 0x3A,
        "F2" => 0x3B,
        "F3" => 0x3C,
        "F4" => 0x3D,
        "F5" => 0x3E,
        "F6" => 0x3F,
        "F7" => 0x40,
        "F8" => 0x41,
        "F9" => 0x42,
        "F10" => 0x43,
        "F11" => 0x44,
        "F12" => 0x45,
        "PrintScreen" => 0x46,
        "ScrollLock" => 0x47,
        "Pause" => 0x48,
        "Insert" => 0x49,
        "Home" => 0x4A,
        "PageUp" => 0x4B,
        "Delete" => 0x4C,
        "End" => 0x4D,
        "PageDown" => 0x4E,
        "ArrowRight" => 0x4F,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        "NumpadDivide" => 0x54,
        "NumpadMultiply" => 0x55,
        "NumpadSubtract" => 0x56,
        "NumpadAdd" => 0x57,
        "NumpadEnter" => 0x58,
        "Numpad1" => 0x59,
        "Numpad2" => 0x5A,
        "Numpad3" => 0x5B,
        "Numpad4" => 0x5C,
        "Numpad5" => 0x5D,
        "Numpad6" => 0x5E,
        "Numpad7" => 0x5F,
        "Numpad8" => 0x60,
        "Numpad9" => 0x61,
        "Numpad0" => 0x62,
        "NumpadDecimal" => 0x63,
        "F13" => 0x68,
        "F14" => 0x69,
        "F15" => 0x6A,
        "F16" => 0x6B,
        "F17" => 0x6C,
        "F18" => 0x6D,
        "F19" => 0x6E,
        "F20" => 0x6F,
        "F21" => 0x70,
        "F22" => 0x71,
        "F23" => 0x72,
        "F24" => 0x73,
        "LeftCtrl" => 0xE0,
        "LeftShift" => 0xE1,
        "LeftAlt" => 0xE2,
        "LeftMeta" => 0xE3,
        "RightCtrl" => 0xE4,
        "RightShift" => 0xE5,
        "RightAlt" => 0xE6,
        "RightMeta" => 0xE7,
        _ => return None,
    };
    Some(usage)
}

/// Map a USB HID Usage Page `0x07` key code back to its [`CanonicalInputId`].
pub fn hid_usage_to_canonical_input(usage: u16) -> Option<CanonicalInputId> {
    let name = match usage {
        0x04 => "KeyA",
        0x05 => "KeyB",
        0x06 => "KeyC",
        0x07 => "KeyD",
        0x08 => "KeyE",
        0x09 => "KeyF",
        0x0A => "KeyG",
        0x0B => "KeyH",
        0x0C => "KeyI",
        0x0D => "KeyJ",
        0x0E => "KeyK",
        0x0F => "KeyL",
        0x10 => "KeyM",
        0x11 => "KeyN",
        0x12 => "KeyO",
        0x13 => "KeyP",
        0x14 => "KeyQ",
        0x15 => "KeyR",
        0x16 => "KeyS",
        0x17 => "KeyT",
        0x18 => "KeyU",
        0x19 => "KeyV",
        0x1A => "KeyW",
        0x1B => "KeyX",
        0x1C => "KeyY",
        0x1D => "KeyZ",
        0x1E => "Digit1",
        0x1F => "Digit2",
        0x20 => "Digit3",
        0x21 => "Digit4",
        0x22 => "Digit5",
        0x23 => "Digit6",
        0x24 => "Digit7",
        0x25 => "Digit8",
        0x26 => "Digit9",
        0x27 => "Digit0",
        0x28 => "Enter",
        0x29 => "Escape",
        0x2A => "Backspace",
        0x2B => "Tab",
        0x2C => "Space",
        0x2D => "Minus",
        0x2E => "Equal",
        0x2F => "BracketLeft",
        0x30 => "BracketRight",
        0x31 => "Backslash",
        0x33 => "Semicolon",
        0x34 => "Quote",
        0x35 => "Backquote",
        0x36 => "Comma",
        0x37 => "Period",
        0x38 => "Slash",
        0x39 => "CapsLock",
        0x3A => "F1",
        0x3B => "F2",
        0x3C => "F3",
        0x3D => "F4",
        0x3E => "F5",
        0x3F => "F6",
        0x40 => "F7",
        0x41 => "F8",
        0x42 => "F9",
        0x43 => "F10",
        0x44 => "F11",
        0x45 => "F12",
        0x46 => "PrintScreen",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4A => "Home",
        0x4B => "PageUp",
        0x4C => "Delete",
        0x4D => "End",
        0x4E => "PageDown",
        0x4F => "ArrowRight",
        0x50 => "ArrowLeft",
        0x51 => "ArrowDown",
        0x52 => "ArrowUp",
        0x54 => "NumpadDivide",
        0x55 => "NumpadMultiply",
        0x56 => "NumpadSubtract",
        0x57 => "NumpadAdd",
        0x58 => "NumpadEnter",
        0x59 => "Numpad1",
        0x5A => "Numpad2",
        0x5B => "Numpad3",
        0x5C => "Numpad4",
        0x5D => "Numpad5",
        0x5E => "Numpad6",
        0x5F => "Numpad7",
        0x60 => "Numpad8",
        0x61 => "Numpad9",
        0x62 => "Numpad0",
        0x63 => "NumpadDecimal",
        0x68 => "F13",
        0x69 => "F14",
        0x6A => "F15",
        0x6B => "F16",
        0x6C => "F17",
        0x6D => "F18",
        0x6E => "F19",
        0x6F => "F20",
        0x70 => "F21",
        0x71 => "F22",
        0x72 => "F23",
        0x73 => "F24",
        0xE0 => "LeftCtrl",
        0xE1 => "LeftShift",
        0xE2 => "LeftAlt",
        0xE3 => "LeftMeta",
        0xE4 => "RightCtrl",
        0xE5 => "RightShift",
        0xE6 => "RightAlt",
        0xE7 => "RightMeta",
        _ => return None,
    };
    CanonicalInputId::parse(name).ok()
}

/// Map a standard mouse button [`CanonicalInputId`] to [`HostMouseButton`].
pub fn canonical_input_to_mouse_button(input: &CanonicalInputId) -> Option<HostMouseButton> {
    match input.as_str() {
        "mouse_left" => Some(HostMouseButton::Left),
        "mouse_right" => Some(HostMouseButton::Right),
        "mouse_middle" => Some(HostMouseButton::Middle),
        "mouse_back" => Some(HostMouseButton::Back),
        "mouse_forward" => Some(HostMouseButton::Forward),
        _ => None,
    }
}

/// Map a [`HostMouseButton`] back to its [`CanonicalInputId`].
pub fn mouse_button_to_canonical_input(button: HostMouseButton) -> CanonicalInputId {
    let name = match button {
        HostMouseButton::Left => "mouse_left",
        HostMouseButton::Right => "mouse_right",
        HostMouseButton::Middle => "mouse_middle",
        HostMouseButton::Back => "mouse_back",
        HostMouseButton::Forward => "mouse_forward",
    };
    CanonicalInputId::parse(name).expect("standard mouse button is canonical")
}

/// Adapter pairing any `rigpanel_devices::HostInputSink` with stuck-key
/// tracking (`TrackedHostInput`) so `release_all()` and `Drop` always clean up.
pub struct TrackedHostInputAdapter<S: rigpanel_devices::HostInputSink> {
    inner: TrackedHostInput<S>,
}

impl<S: rigpanel_devices::HostInputSink> TrackedHostInputAdapter<S> {
    pub fn new(sink: S) -> Self {
        Self {
            inner: TrackedHostInput::new(sink),
        }
    }

    pub fn inner(&self) -> &TrackedHostInput<S> {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut TrackedHostInput<S> {
        &mut self.inner
    }
}

/// Production Windows `SendInput` adapter with automatic stuck-key release on
/// `release_all()` and `Drop`.
pub type WindowsHostInputSink = TrackedHostInputAdapter<WindowsSendInputSink>;

impl WindowsHostInputSink {
    pub fn new_windows() -> Self {
        Self::new(WindowsSendInputSink::new())
    }
}

fn held_item_to_canonical(item: HeldInput) -> Option<CanonicalInputId> {
    match item {
        HeldInput::Key(usage) => hid_usage_to_canonical_input(usage),
        HeldInput::Mouse(button) => Some(mouse_button_to_canonical_input(button)),
    }
}

impl<S: rigpanel_devices::HostInputSink> HostInputSink for TrackedHostInputAdapter<S> {
    fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError> {
        match event {
            HostInputEvent::KeyDown(input) => {
                let usage = canonical_input_to_hid_usage(&input)
                    .ok_or(HostInputError::UnsupportedInput(input))?;
                self.inner
                    .key_down(usage)
                    .map_err(|err| HostInputError::InjectionFailed(err.to_string()))
            }
            HostInputEvent::KeyUp(input) => {
                let usage = canonical_input_to_hid_usage(&input)
                    .ok_or(HostInputError::UnsupportedInput(input))?;
                self.inner
                    .key_up(usage)
                    .map_err(|err| HostInputError::InjectionFailed(err.to_string()))
            }
            HostInputEvent::MouseDown(input) => {
                let button = canonical_input_to_mouse_button(&input)
                    .ok_or(HostInputError::UnsupportedInput(input))?;
                self.inner
                    .mouse_down(button)
                    .map_err(|err| HostInputError::InjectionFailed(err.to_string()))
            }
            HostInputEvent::MouseUp(input) => {
                let button = canonical_input_to_mouse_button(&input)
                    .ok_or(HostInputError::UnsupportedInput(input))?;
                self.inner
                    .mouse_up(button)
                    .map_err(|err| HostInputError::InjectionFailed(err.to_string()))
            }
            HostInputEvent::MouseMoveRel { dx, dy } => self
                .inner
                .mouse_move_rel(i32::from(dx), i32::from(dy))
                .map_err(|err| HostInputError::InjectionFailed(err.to_string())),
            HostInputEvent::MouseWheel { delta_x, delta_y } => {
                if delta_y != 0 {
                    self.inner
                        .mouse_wheel(i32::from(delta_y), false)
                        .map_err(|err| HostInputError::InjectionFailed(err.to_string()))?;
                }
                if delta_x != 0 {
                    self.inner
                        .mouse_wheel(i32::from(delta_x), true)
                        .map_err(|err| HostInputError::InjectionFailed(err.to_string()))?;
                }
                Ok(())
            }
        }
    }

    fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError> {
        let before: Vec<HeldInput> = self.inner.tracker().held_inputs().to_vec();
        let result = self.inner.release_all();
        let remaining = self.inner.tracker().held_inputs();
        if let Err(errs) = result {
            let joined = errs
                .into_iter()
                .map(|err| err.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(HostInputError::InjectionFailed(joined));
        }
        Ok(before
            .into_iter()
            .filter(|item| !remaining.contains(item))
            .filter_map(held_item_to_canonical)
            .collect())
    }
}

/// Abstract CoreAudio operations strictly scoped to topology-proven USB targets.
pub trait CoreAudioBackend {
    fn resolve_target(&self, target: CoreAudioTarget) -> Result<CoreAudioEndpoint, CoreAudioError>;
    fn read_state(
        &self,
        endpoint: &CoreAudioEndpoint,
    ) -> Result<CoreAudioEndpointState, CoreAudioError>;
    fn write_volume(
        &self,
        endpoint: &CoreAudioEndpoint,
        volume: f32,
    ) -> Result<f32, CoreAudioError>;
    fn write_mute(&self, endpoint: &CoreAudioEndpoint, mute: bool) -> Result<bool, CoreAudioError>;
}

/// Production Windows CoreAudio backend delegating strictly to
/// `rigpanel_transports` topology-proven USB audio APIs (zero default-endpoint
/// fallback, zero audio stream opening).
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsCoreAudioBackend;

impl CoreAudioBackend for WindowsCoreAudioBackend {
    fn resolve_target(&self, target: CoreAudioTarget) -> Result<CoreAudioEndpoint, CoreAudioError> {
        resolve_usb_audio_endpoint(target)
    }

    fn read_state(
        &self,
        endpoint: &CoreAudioEndpoint,
    ) -> Result<CoreAudioEndpointState, CoreAudioError> {
        read_usb_audio_state(endpoint)
    }

    fn write_volume(
        &self,
        endpoint: &CoreAudioEndpoint,
        volume: f32,
    ) -> Result<f32, CoreAudioError> {
        set_usb_audio_volume(endpoint, volume)
    }

    fn write_mute(&self, endpoint: &CoreAudioEndpoint, mute: bool) -> Result<bool, CoreAudioError> {
        set_usb_audio_mute(endpoint, mute)
    }
}

/// Testable adapter wrapping any [`CoreAudioPort`] with readback verification.
pub struct PortCoreAudioBackend<P: CoreAudioPort> {
    port: P,
    volume_epsilon: f32,
}

impl<P: CoreAudioPort> PortCoreAudioBackend<P> {
    pub fn new(port: P) -> Self {
        Self {
            port,
            volume_epsilon: VOLUME_READBACK_EPSILON,
        }
    }

    pub fn with_epsilon(mut self, epsilon: f32) -> Self {
        self.volume_epsilon = epsilon;
        self
    }

    pub fn port(&self) -> &P {
        &self.port
    }
}

impl<P: CoreAudioPort> CoreAudioBackend for PortCoreAudioBackend<P> {
    fn resolve_target(&self, target: CoreAudioTarget) -> Result<CoreAudioEndpoint, CoreAudioError> {
        resolve_target_endpoint(&self.port, target)
    }

    fn read_state(
        &self,
        endpoint: &CoreAudioEndpoint,
    ) -> Result<CoreAudioEndpointState, CoreAudioError> {
        read_endpoint_state(&self.port, endpoint)
    }

    fn write_volume(
        &self,
        endpoint: &CoreAudioEndpoint,
        volume: f32,
    ) -> Result<f32, CoreAudioError> {
        write_volume_verified(&self.port, endpoint, volume, self.volume_epsilon)
    }

    fn write_mute(&self, endpoint: &CoreAudioEndpoint, mute: bool) -> Result<bool, CoreAudioError> {
        write_mute_verified(&self.port, endpoint, mute)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RegisteredAudioEndpoint {
    usb: UsbId,
    flow: AudioEndpointFlow,
    authorized: bool,
}

/// [`DevicePatchExecutor`] controlling Windows USB endpoint volume and mute
/// exclusively via topology-proven `UsbId` ancestry (zero default-endpoint
/// fallback).
pub struct CoreAudioEndpointController<B: CoreAudioBackend = WindowsCoreAudioBackend> {
    backend: B,
    endpoints: BTreeMap<LogicalDeviceId, RegisteredAudioEndpoint>,
}

impl CoreAudioEndpointController<WindowsCoreAudioBackend> {
    pub fn windows() -> Self {
        Self::new(WindowsCoreAudioBackend)
    }
}

impl<B: CoreAudioBackend> CoreAudioEndpointController<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            endpoints: BTreeMap::new(),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Explicitly bind a logical device to its physical `UsbId` and audio flow.
    /// Unregistered or unauthorized devices are never touched.
    pub fn register_endpoint(
        &mut self,
        target: LogicalDeviceId,
        usb: UsbId,
        flow: AudioEndpointFlow,
        authorized: bool,
    ) {
        self.endpoints.insert(
            target,
            RegisteredAudioEndpoint {
                usb,
                flow,
                authorized,
            },
        );
    }

    pub fn remove_endpoint(&mut self, target: &LogicalDeviceId) {
        self.endpoints.remove(target);
    }

    /// Direct read on a topology-proven USB endpoint (never default endpoint).
    pub fn read_usb_state(
        &self,
        model: UsbId,
        flow: AudioEndpointFlow,
    ) -> Result<CoreAudioEndpointState, CoreAudioError> {
        let ep = self
            .backend
            .resolve_target(CoreAudioTarget::ProvenUsb { model, flow })?;
        self.backend.read_state(&ep)
    }

    /// Direct verified volume write (`0.0..=1.0`) on a topology-proven USB endpoint.
    pub fn set_usb_volume_verified(
        &self,
        model: UsbId,
        flow: AudioEndpointFlow,
        volume: f32,
    ) -> Result<f32, CoreAudioError> {
        rigpanel_transports::validate_volume(volume)?;
        let ep = self
            .backend
            .resolve_target(CoreAudioTarget::ProvenUsb { model, flow })?;
        self.backend.write_volume(&ep, volume)
    }

    /// Direct verified mute write on a topology-proven USB endpoint.
    pub fn set_usb_mute_verified(
        &self,
        model: UsbId,
        flow: AudioEndpointFlow,
        mute: bool,
    ) -> Result<bool, CoreAudioError> {
        let ep = self
            .backend
            .resolve_target(CoreAudioTarget::ProvenUsb { model, flow })?;
        self.backend.write_mute(&ep, mute)
    }

    fn resolve_registered(
        &self,
        target: &LogicalDeviceId,
    ) -> Result<CoreAudioEndpoint, TargetAvailability> {
        let Some(entry) = self.endpoints.get(target) else {
            return Err(TargetAvailability::Offline);
        };
        if !entry.authorized {
            return Err(TargetAvailability::Unauthorized);
        }
        self.backend
            .resolve_target(CoreAudioTarget::ProvenUsb {
                model: entry.usb,
                flow: entry.flow,
            })
            .map_err(|err| match err {
                CoreAudioError::EndpointNotFound | CoreAudioError::UnsupportedPlatform => {
                    TargetAvailability::Offline
                }
                CoreAudioError::AmbiguousEndpoint { .. } => TargetAvailability::Ambiguous,
                CoreAudioError::DefaultEndpointForbidden
                | CoreAudioError::TopologyUnproven
                | CoreAudioError::Windows { .. }
                | CoreAudioError::InvalidVolume(_)
                | CoreAudioError::VolumeReadbackMismatch { .. }
                | CoreAudioError::MuteReadbackMismatch { .. } => TargetAvailability::Unverified,
            })
    }
}

fn is_supported_audio_key(key: &SettingKey) -> bool {
    matches!(
        key,
        SettingKey::Standard(CapabilityId::AudioDeviceVolume | CapabilityId::AudioDeviceMute)
    )
}

fn scalar_to_percent(volume: f32) -> u8 {
    (volume * 100.0).round().clamp(0.0, 100.0) as u8
}

impl<B: CoreAudioBackend> DevicePatchExecutor for CoreAudioEndpointController<B> {
    fn check_target(&self, target: &LogicalDeviceId, key: &SettingKey) -> TargetAvailability {
        if !is_supported_audio_key(key) {
            return TargetAvailability::Unsupported;
        }
        match self.resolve_registered(target) {
            Ok(_) => TargetAvailability::Ready,
            Err(reason) => reason,
        }
    }

    fn read_verified(
        &self,
        target: &LogicalDeviceId,
        key: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        if !is_supported_audio_key(key) {
            return Err(CapabilityError::UnsupportedCapability);
        }
        let ep = self
            .resolve_registered(target)
            .map_err(|avail| match avail {
                TargetAvailability::Unauthorized => CapabilityError::PermissionDenied,
                TargetAvailability::Ambiguous => CapabilityError::TargetAmbiguous,
                TargetAvailability::Offline => CapabilityError::TargetInvalid,
                _ => CapabilityError::Unconfirmed,
            })?;
        let state = self
            .backend
            .read_state(&ep)
            .map_err(|_| CapabilityError::Unconfirmed)?;
        match key {
            SettingKey::Standard(CapabilityId::AudioDeviceVolume) => Ok(Some(
                SettingValue::Standard(Setting::DeviceVolume(scalar_to_percent(state.volume))),
            )),
            SettingKey::Standard(CapabilityId::AudioDeviceMute) => Ok(Some(
                SettingValue::Standard(Setting::DeviceMute(state.mute)),
            )),
            _ => Err(CapabilityError::UnsupportedCapability),
        }
    }

    fn apply_setting(&mut self, target: &LogicalDeviceId, value: &SettingValue) -> ApplyOutcome {
        let key = value.key();
        if !is_supported_audio_key(&key) {
            return ApplyOutcome::not_executed("unsupported CoreAudio capability");
        }
        let ep = match self.resolve_registered(target) {
            Ok(ep) => ep,
            Err(avail) => {
                return ApplyOutcome::not_executed(format!(
                    "CoreAudio target not ready ({avail:?})"
                ));
            }
        };
        match value {
            SettingValue::Standard(Setting::DeviceVolume(percent)) => {
                if *percent > 100 {
                    return ApplyOutcome::not_executed(format!(
                        "volume percent out of range: {percent}"
                    ));
                }
                let scalar = f32::from(*percent) / 100.0;
                match self.backend.write_volume(&ep, scalar) {
                    Ok(actual) => ApplyOutcome::verified(SettingValue::Standard(
                        Setting::DeviceVolume(scalar_to_percent(actual)),
                    )),
                    Err(CoreAudioError::VolumeReadbackMismatch { expected, actual }) => {
                        ApplyOutcome::unverified_not_restored(format!(
                            "volume readback mismatch: expected {expected:.4}, got {actual:.4}"
                        ))
                    }
                    Err(err) => ApplyOutcome::not_executed(err.to_string()),
                }
            }
            SettingValue::Standard(Setting::DeviceMute(mute)) => {
                match self.backend.write_mute(&ep, *mute) {
                    Ok(actual) => {
                        ApplyOutcome::verified(SettingValue::Standard(Setting::DeviceMute(actual)))
                    }
                    Err(CoreAudioError::MuteReadbackMismatch { expected, actual }) => {
                        ApplyOutcome::unverified_not_restored(format!(
                            "mute readback mismatch: expected {expected}, got {actual}"
                        ))
                    }
                    Err(err) => ApplyOutcome::not_executed(err.to_string()),
                }
            }
            _ => ApplyOutcome::not_executed("value type does not match CoreAudio capability"),
        }
    }
}

#[cfg(test)]
#[path = "adapters_tests.rs"]
mod tests;
