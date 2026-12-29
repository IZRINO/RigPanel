//! Device-independent and OS-independent canonical input ontology,
//! 2D `[input_surface]` metadata, and strongly-typed `PatchSelector`.

use crate::CapabilityError;
use crate::model::{
    valid_asset_path_with_extensions, valid_model_element_id, valid_single_line_text,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

pub const MAX_INPUT_VIEWS: usize = 8;
pub const MAX_INPUT_TRIGGERS: usize = 128;
pub const MAX_HOTSPOT_POLYGON_POINTS: usize = 32;

const MAX_INPUT_ID_BYTES: usize = 48;
const MAX_INPUT_LABEL_CHARS: usize = 48;
const MAX_IMAGE_STEM_BYTES: usize = 192;
const MIN_POLYGON_AREA: f32 = 1e-6;

const STANDARD_MOUSE_BUTTONS: &[&str] = &[
    "mouse_left",
    "mouse_right",
    "mouse_middle",
    "mouse_back",
    "mouse_forward",
];

const STANDARD_MOUSE_WHEEL_INPUTS: &[&str] =
    &["wheel_up", "wheel_down", "wheel_left", "wheel_right"];

const STANDARD_KEYBOARD_INPUTS: &[&str] = &[
    "KeyA",
    "KeyB",
    "KeyC",
    "KeyD",
    "KeyE",
    "KeyF",
    "KeyG",
    "KeyH",
    "KeyI",
    "KeyJ",
    "KeyK",
    "KeyL",
    "KeyM",
    "KeyN",
    "KeyO",
    "KeyP",
    "KeyQ",
    "KeyR",
    "KeyS",
    "KeyT",
    "KeyU",
    "KeyV",
    "KeyW",
    "KeyX",
    "KeyY",
    "KeyZ",
    "Digit0",
    "Digit1",
    "Digit2",
    "Digit3",
    "Digit4",
    "Digit5",
    "Digit6",
    "Digit7",
    "Digit8",
    "Digit9",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "Enter",
    "Escape",
    "Backspace",
    "Tab",
    "Space",
    "CapsLock",
    "LeftCtrl",
    "RightCtrl",
    "LeftShift",
    "RightShift",
    "LeftAlt",
    "RightAlt",
    "LeftMeta",
    "RightMeta",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Insert",
    "Delete",
    "PrintScreen",
    "ScrollLock",
    "Pause",
    "Minus",
    "Equal",
    "BracketLeft",
    "BracketRight",
    "Backslash",
    "Semicolon",
    "Quote",
    "Backquote",
    "Comma",
    "Period",
    "Slash",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadEnter",
    "NumpadAdd",
    "NumpadSubtract",
    "NumpadMultiply",
    "NumpadDivide",
    "NumpadDecimal",
];

const STANDARD_MEDIA_INPUTS: &[&str] = &[
    "MediaPlayPause",
    "MediaStop",
    "MediaNextTrack",
    "MediaPrevTrack",
    "VolumeUp",
    "VolumeDown",
    "VolumeMute",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtendedInputKind {
    MouseAux(u8),
    DeviceAux(u8),
    EncoderCw(u8),
    EncoderCcw(u8),
    EncoderPress(u8),
}

fn parse_extended_u8(text: &str) -> Option<u8> {
    is_canonical_u8_decimal(text)
        .then(|| text.parse::<u8>().ok())
        .flatten()
}

fn parse_extended_input(id: &str) -> Option<ExtendedInputKind> {
    if let Some(rest) = id.strip_prefix("mouse_aux:") {
        parse_extended_u8(rest).map(ExtendedInputKind::MouseAux)
    } else if let Some(rest) = id.strip_prefix("device_aux:") {
        parse_extended_u8(rest).map(ExtendedInputKind::DeviceAux)
    } else if let Some(rest) = id.strip_prefix("encoder_cw:") {
        parse_extended_u8(rest).map(ExtendedInputKind::EncoderCw)
    } else if let Some(rest) = id.strip_prefix("encoder_ccw:") {
        parse_extended_u8(rest).map(ExtendedInputKind::EncoderCcw)
    } else if let Some(rest) = id.strip_prefix("encoder_press:") {
        parse_extended_u8(rest).map(ExtendedInputKind::EncoderPress)
    } else {
        None
    }
}

/// Validate a static PNG/WebP resource path under `assets/` using POSIX
/// relative components with no traversal or Windows-reserved names.
pub fn valid_image_asset_path(path: &str) -> bool {
    valid_asset_path_with_extensions(path, &["png", "webp"], MAX_IMAGE_STEM_BYTES)
}

/// Canonical logical input identifier anchored to USB HID Usage semantics.
/// Windows `VK_*` codes and raw vendor keycodes are strictly rejected.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CanonicalInputId(String);

impl CanonicalInputId {
    pub fn parse(id: &str) -> Result<Self, CapabilityError> {
        if !Self::is_valid(id) {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(Self(id.to_owned()))
    }

    pub fn is_valid(id: &str) -> bool {
        if id.is_empty()
            || id.len() > MAX_INPUT_ID_BYTES
            || id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            || (id.len() >= 3 && id[..3].eq_ignore_ascii_case("vk_"))
            || (id.len() >= 2 && id[..2].eq_ignore_ascii_case("0x"))
        {
            return false;
        }
        if STANDARD_MOUSE_BUTTONS.contains(&id)
            || STANDARD_MOUSE_WHEEL_INPUTS.contains(&id)
            || STANDARD_KEYBOARD_INPUTS.contains(&id)
            || STANDARD_MEDIA_INPUTS.contains(&id)
        {
            return true;
        }
        parse_extended_input(id).is_some()
    }

    pub fn extended_kind(&self) -> Option<ExtendedInputKind> {
        parse_extended_input(&self.0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_standard_mouse_button(&self) -> bool {
        STANDARD_MOUSE_BUTTONS.contains(&self.0.as_str())
    }

    pub fn is_standard_mouse(&self) -> bool {
        self.is_standard_mouse_button() || STANDARD_MOUSE_WHEEL_INPUTS.contains(&self.0.as_str())
    }
}

fn is_canonical_u8_decimal(text: &str) -> bool {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if text.len() > 1 && text.starts_with('0') {
        return false;
    }
    text.parse::<u8>().is_ok()
}

impl TryFrom<String> for CanonicalInputId {
    type Error = CapabilityError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if !Self::is_valid(&value) {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(Self(value))
    }
}

impl From<CanonicalInputId> for String {
    fn from(value: CanonicalInputId) -> Self {
        value.0
    }
}

impl FromStr for CanonicalInputId {
    type Err = CapabilityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for CanonicalInputId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CanonicalInputId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerSource {
    StandardHid,
    VendorReport,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSurfaceView {
    pub id: String,
    pub image: String,
}

impl InputSurfaceView {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_element_id(&self.id) || !valid_image_asset_path(&self.image) {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputTriggerSpec {
    pub input: CanonicalInputId,
    pub label: String,
    pub remappable: bool,
    pub source: TriggerSource,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub hotspot_polygon: Vec<[f32; 2]>,
}

impl InputTriggerSpec {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !CanonicalInputId::is_valid(self.input.as_str())
            || !valid_single_line_text(&self.label, MAX_INPUT_LABEL_CHARS)
            || self
                .view
                .as_deref()
                .is_some_and(|view| !valid_model_element_id(view))
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if !self.hotspot_polygon.is_empty()
            && (self.view.is_none()
                || !(3..=MAX_HOTSPOT_POLYGON_POINTS).contains(&self.hotspot_polygon.len())
                || self.hotspot_polygon.iter().any(|point| {
                    !point[0].is_finite()
                        || !point[1].is_finite()
                        || !(0.0..=1.0).contains(&point[0])
                        || !(0.0..=1.0).contains(&point[1])
                })
                || polygon_area(&self.hotspot_polygon) <= MIN_POLYGON_AREA)
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

fn polygon_area(points: &[[f32; 2]]) -> f32 {
    let mut sum = 0.0_f64;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        sum += f64::from(a[0]) * f64::from(b[1]) - f64::from(b[0]) * f64::from(a[1]);
    }
    (0.5 * sum.abs()) as f32
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSurfaceSpec {
    #[serde(default)]
    pub views: Vec<InputSurfaceView>,
    pub triggers: Vec<InputTriggerSpec>,
}

impl InputSurfaceSpec {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.views.len() > MAX_INPUT_VIEWS
            || self.triggers.is_empty()
            || self.triggers.len() > MAX_INPUT_TRIGGERS
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        for (index, view) in self.views.iter().enumerate() {
            view.validate()?;
            if self.views[..index]
                .iter()
                .any(|previous| previous.id == view.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        for (index, trigger) in self.triggers.iter().enumerate() {
            trigger.validate()?;
            if self.triggers[..index]
                .iter()
                .any(|previous| previous.input == trigger.input)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
            if let Some(view_id) = trigger.view.as_deref()
                && !self.views.iter().any(|view| view.id == view_id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        Ok(())
    }

    pub fn trigger(&self, input: &CanonicalInputId) -> Option<&InputTriggerSpec> {
        self.triggers.iter().find(|trigger| &trigger.input == input)
    }
}

/// Selector category declared by a Manifest v4 capability.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectorKind {
    Profile,
    Trigger,
    MacroSlot,
    Band,
    Stage,
    Layer,
}

/// Strongly-typed target selector for Manifest v4 indexed capabilities.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchSelector {
    Profile {
        index: u16,
    },
    Trigger {
        input: CanonicalInputId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer: Option<u16>,
    },
    MacroSlot {
        slot: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<u16>,
    },
    Band {
        index: u16,
    },
    Stage {
        index: u16,
    },
    Layer {
        index: u16,
    },
}

impl PatchSelector {
    pub const fn kind(&self) -> SelectorKind {
        match self {
            Self::Profile { .. } => SelectorKind::Profile,
            Self::Trigger { .. } => SelectorKind::Trigger,
            Self::MacroSlot { .. } => SelectorKind::MacroSlot,
            Self::Band { .. } => SelectorKind::Band,
            Self::Stage { .. } => SelectorKind::Stage,
            Self::Layer { .. } => SelectorKind::Layer,
        }
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        if let Self::Trigger { input, .. } = self
            && !CanonicalInputId::is_valid(input.as_str())
        {
            return Err(CapabilityError::ConstraintViolation);
        }
        Ok(())
    }
}
