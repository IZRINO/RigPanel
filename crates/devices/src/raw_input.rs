//! Read-only Windows Raw Input observer yielding USB HID usages and canonical
//! input names tagged with a physical device disambiguator.
//!
//! Windows `VK_*` codes are never emitted as canonical identifiers, and standard
//! input is never intercepted, suppressed, or blocked.

use std::fmt;

use crate::UsbId;

/// Raw Input keyboard flag bits (`RI_KEY_*`) replicated for cross-platform decoding tests.
pub const RAW_KEY_BREAK: u16 = 0x0001;
pub const RAW_KEY_E0: u16 = 0x0002;
pub const RAW_KEY_E1: u16 = 0x0004;

/// Raw Input mouse button flag bits (`RI_MOUSE_*`).
pub const RAW_MOUSE_LEFT_DOWN: u16 = 0x0001;
pub const RAW_MOUSE_LEFT_UP: u16 = 0x0002;
pub const RAW_MOUSE_RIGHT_DOWN: u16 = 0x0004;
pub const RAW_MOUSE_RIGHT_UP: u16 = 0x0008;
pub const RAW_MOUSE_MIDDLE_DOWN: u16 = 0x0010;
pub const RAW_MOUSE_MIDDLE_UP: u16 = 0x0020;
pub const RAW_MOUSE_BUTTON_4_DOWN: u16 = 0x0040;
pub const RAW_MOUSE_BUTTON_4_UP: u16 = 0x0080;
pub const RAW_MOUSE_BUTTON_5_DOWN: u16 = 0x0100;
pub const RAW_MOUSE_BUTTON_5_UP: u16 = 0x0200;
pub const RAW_MOUSE_WHEEL: u16 = 0x0400;
pub const RAW_MOUSE_HWHEEL: u16 = 0x0800;

/// USB HID Usage Pages emitted by the read-only Raw Input observer.
pub const HID_PAGE_KEYBOARD: u16 = 0x0007;
pub const HID_PAGE_BUTTON: u16 = 0x0009;
pub const HID_PAGE_CONSUMER: u16 = 0x000C;

/// Physical device disambiguator preventing cross-triggers between identical-model devices.
/// Raw device interface paths are hashed and never stored or logged in plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RawDeviceKey {
    pub usb: Option<UsbId>,
    pub device_handle: u64,
    pub path_hash: u64,
}

impl RawDeviceKey {
    pub const fn is_attributed(&self) -> bool {
        self.device_handle != 0 || self.path_hash != 0
    }
}

/// USB HID Usage pair (`usage_page`, `usage_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RawHidUsage {
    pub page: u16,
    pub usage: u16,
}

/// Edge state of a decoded Raw Input event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RawInputState {
    Pressed,
    Released,
    Impulse { delta: i16 },
}

/// Decoded read-only input event anchored to USB HID Usage semantics and a physical device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RawInputEvent {
    pub device: RawDeviceKey,
    pub hid_usage: RawHidUsage,
    pub canonical_name: &'static str,
    pub state: RawInputState,
}

/// Error returned when starting the Raw Input observer.
#[derive(Debug)]
pub enum RawInputError {
    UnsupportedPlatform,
    Windows { operation: &'static str, code: u32 },
}

impl fmt::Display for RawInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("Raw Input observer requires Windows"),
            Self::Windows { operation, code } => write!(f, "{operation}: Windows error {code}"),
        }
    }
}

impl std::error::Error for RawInputError {}

/// Deterministic 64-bit FNV-1a hash of a case-normalized device interface path.
pub fn hash_device_path(path: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Extract `UsbId` (`VID_xxxx&PID_yyyy`) from a Windows Raw Input device interface path.
pub fn parse_usb_id_from_device_path(path: &str) -> Option<UsbId> {
    let bytes = path.as_bytes();
    let vid = find_hex_tag(bytes, b"VID_")?;
    let pid = find_hex_tag(bytes, b"PID_")?;
    (vid != 0).then_some(UsbId { vid, pid })
}

fn find_hex_tag(haystack: &[u8], tag: &[u8; 4]) -> Option<u16> {
    let window_len = tag.len() + 4;
    if haystack.len() < window_len {
        return None;
    }
    for start in 0..=haystack.len() - window_len {
        if haystack[start..start + 4].eq_ignore_ascii_case(tag) {
            let digits = &haystack[start + 4..start + 8];
            if digits.iter().all(u8::is_ascii_hexdigit) {
                let text = std::str::from_utf8(digits).ok()?;
                return u16::from_str_radix(text, 16).ok();
            }
        }
    }
    None
}

/// Map a hardware Set 1 scan code + Raw Input `RI_KEY_*` flags to USB HID Usage Page `0x07`
/// and canonical key name (never Windows `VK_*`).
pub fn scancode_to_hid_usage(make_code: u16, flags: u16) -> Option<(RawHidUsage, &'static str)> {
    if make_code == 0 || make_code == 0xFF {
        return None;
    }
    let e0 = (flags & RAW_KEY_E0) != 0;
    let e1 = (flags & RAW_KEY_E1) != 0;
    if e1 {
        return match make_code {
            0x1D | 0x45 => Some((
                RawHidUsage {
                    page: HID_PAGE_KEYBOARD,
                    usage: 0x48,
                },
                "Pause",
            )),
            _ => None,
        };
    }

    let (usage, name): (u16, &'static str) = if e0 {
        match make_code {
            0x1C => (0x58, "NumpadEnter"),
            0x1D => (0xE4, "RightCtrl"),
            0x35 => (0x54, "NumpadDivide"),
            0x37 => (0x46, "PrintScreen"),
            0x38 => (0xE6, "RightAlt"),
            0x47 => (0x4A, "Home"),
            0x48 => (0x52, "ArrowUp"),
            0x49 => (0x4B, "PageUp"),
            0x4B => (0x50, "ArrowLeft"),
            0x4D => (0x4F, "ArrowRight"),
            0x4F => (0x4D, "End"),
            0x50 => (0x51, "ArrowDown"),
            0x51 => (0x4E, "PageDown"),
            0x52 => (0x49, "Insert"),
            0x53 => (0x4C, "Delete"),
            0x5B => (0xE3, "LeftMeta"),
            0x5C => (0xE7, "RightMeta"),
            _ => return None,
        }
    } else {
        match make_code {
            0x01 => (0x29, "Escape"),
            0x02 => (0x1E, "Digit1"),
            0x03 => (0x1F, "Digit2"),
            0x04 => (0x20, "Digit3"),
            0x05 => (0x21, "Digit4"),
            0x06 => (0x22, "Digit5"),
            0x07 => (0x23, "Digit6"),
            0x08 => (0x24, "Digit7"),
            0x09 => (0x25, "Digit8"),
            0x0A => (0x26, "Digit9"),
            0x0B => (0x27, "Digit0"),
            0x0C => (0x2D, "Minus"),
            0x0D => (0x2E, "Equal"),
            0x0E => (0x2A, "Backspace"),
            0x0F => (0x2B, "Tab"),
            0x10 => (0x14, "KeyQ"),
            0x11 => (0x1A, "KeyW"),
            0x12 => (0x08, "KeyE"),
            0x13 => (0x15, "KeyR"),
            0x14 => (0x17, "KeyT"),
            0x15 => (0x1C, "KeyY"),
            0x16 => (0x18, "KeyU"),
            0x17 => (0x0C, "KeyI"),
            0x18 => (0x12, "KeyO"),
            0x19 => (0x13, "KeyP"),
            0x1A => (0x2F, "BracketLeft"),
            0x1B => (0x30, "BracketRight"),
            0x1C => (0x28, "Enter"),
            0x1D => (0xE0, "LeftCtrl"),
            0x1E => (0x04, "KeyA"),
            0x1F => (0x16, "KeyS"),
            0x20 => (0x07, "KeyD"),
            0x21 => (0x09, "KeyF"),
            0x22 => (0x0A, "KeyG"),
            0x23 => (0x0B, "KeyH"),
            0x24 => (0x0D, "KeyJ"),
            0x25 => (0x0E, "KeyK"),
            0x26 => (0x0F, "KeyL"),
            0x27 => (0x33, "Semicolon"),
            0x28 => (0x34, "Quote"),
            0x29 => (0x35, "Backquote"),
            0x2A => (0xE1, "LeftShift"),
            0x2B => (0x31, "Backslash"),
            0x2C => (0x1D, "KeyZ"),
            0x2D => (0x1B, "KeyX"),
            0x2E => (0x06, "KeyC"),
            0x2F => (0x19, "KeyV"),
            0x30 => (0x05, "KeyB"),
            0x31 => (0x11, "KeyN"),
            0x32 => (0x10, "KeyM"),
            0x33 => (0x36, "Comma"),
            0x34 => (0x37, "Period"),
            0x35 => (0x38, "Slash"),
            0x36 => (0xE5, "RightShift"),
            0x37 => (0x55, "NumpadMultiply"),
            0x38 => (0xE2, "LeftAlt"),
            0x39 => (0x2C, "Space"),
            0x3A => (0x39, "CapsLock"),
            0x3B => (0x3A, "F1"),
            0x3C => (0x3B, "F2"),
            0x3D => (0x3C, "F3"),
            0x3E => (0x3D, "F4"),
            0x3F => (0x3E, "F5"),
            0x40 => (0x3F, "F6"),
            0x41 => (0x40, "F7"),
            0x42 => (0x41, "F8"),
            0x43 => (0x42, "F9"),
            0x44 => (0x43, "F10"),
            0x46 => (0x47, "ScrollLock"),
            0x47 => (0x5F, "Numpad7"),
            0x48 => (0x60, "Numpad8"),
            0x49 => (0x61, "Numpad9"),
            0x4A => (0x56, "NumpadSubtract"),
            0x4B => (0x5C, "Numpad4"),
            0x4C => (0x5D, "Numpad5"),
            0x4D => (0x5E, "Numpad6"),
            0x4E => (0x57, "NumpadAdd"),
            0x4F => (0x59, "Numpad1"),
            0x50 => (0x5A, "Numpad2"),
            0x51 => (0x5B, "Numpad3"),
            0x52 => (0x62, "Numpad0"),
            0x53 => (0x63, "NumpadDecimal"),
            0x57 => (0x44, "F11"),
            0x58 => (0x45, "F12"),
            0x64 => (0x68, "F13"),
            0x65 => (0x69, "F14"),
            0x66 => (0x6A, "F15"),
            0x67 => (0x6B, "F16"),
            0x68 => (0x6C, "F17"),
            0x69 => (0x6D, "F18"),
            0x6A => (0x6E, "F19"),
            0x6B => (0x6F, "F20"),
            0x6C => (0x70, "F21"),
            0x6D => (0x71, "F22"),
            0x6E => (0x72, "F23"),
            0x76 => (0x73, "F24"),
            _ => return None,
        }
    };
    Some((
        RawHidUsage {
            page: HID_PAGE_KEYBOARD,
            usage,
        },
        name,
    ))
}

/// Decode Raw Input mouse button and wheel flags into canonical events.
pub fn decode_raw_mouse_buttons(
    button_flags: u16,
    button_data: u16,
) -> Vec<(RawHidUsage, &'static str, RawInputState)> {
    let mut out = Vec::new();
    let buttons = [
        (RAW_MOUSE_LEFT_DOWN, 1, "mouse_left", RawInputState::Pressed),
        (RAW_MOUSE_LEFT_UP, 1, "mouse_left", RawInputState::Released),
        (
            RAW_MOUSE_RIGHT_DOWN,
            2,
            "mouse_right",
            RawInputState::Pressed,
        ),
        (
            RAW_MOUSE_RIGHT_UP,
            2,
            "mouse_right",
            RawInputState::Released,
        ),
        (
            RAW_MOUSE_MIDDLE_DOWN,
            3,
            "mouse_middle",
            RawInputState::Pressed,
        ),
        (
            RAW_MOUSE_MIDDLE_UP,
            3,
            "mouse_middle",
            RawInputState::Released,
        ),
        (
            RAW_MOUSE_BUTTON_4_DOWN,
            4,
            "mouse_back",
            RawInputState::Pressed,
        ),
        (
            RAW_MOUSE_BUTTON_4_UP,
            4,
            "mouse_back",
            RawInputState::Released,
        ),
        (
            RAW_MOUSE_BUTTON_5_DOWN,
            5,
            "mouse_forward",
            RawInputState::Pressed,
        ),
        (
            RAW_MOUSE_BUTTON_5_UP,
            5,
            "mouse_forward",
            RawInputState::Released,
        ),
    ];
    for (mask, usage, name, state) in buttons {
        if (button_flags & mask) != 0 {
            out.push((
                RawHidUsage {
                    page: HID_PAGE_BUTTON,
                    usage,
                },
                name,
                state,
            ));
        }
    }
    let delta = button_data as i16;
    if (button_flags & RAW_MOUSE_WHEEL) != 0 && delta != 0 {
        let name = if delta > 0 { "wheel_up" } else { "wheel_down" };
        out.push((
            RawHidUsage {
                page: HID_PAGE_CONSUMER,
                usage: 0x0238,
            },
            name,
            RawInputState::Impulse { delta },
        ));
    }
    if (button_flags & RAW_MOUSE_HWHEEL) != 0 && delta != 0 {
        let name = if delta > 0 {
            "wheel_right"
        } else {
            "wheel_left"
        };
        out.push((
            RawHidUsage {
                page: HID_PAGE_CONSUMER,
                usage: 0x0238,
            },
            name,
            RawInputState::Impulse { delta },
        ));
    }
    out
}

/// Read-only `Raw Input` (`RIDEV_INPUTSINK`) observer running on a dedicated message-loop thread.
pub struct RawInputObserver {
    #[cfg(windows)]
    inner: Option<crate::windows::RawInputObserver>,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl RawInputObserver {
    pub fn start(
        on_event: impl Fn(RawInputEvent) + Send + Sync + 'static,
    ) -> Result<Self, RawInputError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: Some(crate::windows::RawInputObserver::start(on_event)?),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = on_event;
            Err(RawInputError::UnsupportedPlatform)
        }
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        if let Some(mut inner) = self.inner.take() {
            inner.stop();
        }
    }
}

impl Drop for RawInputObserver {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_model_devices_stay_distinct_by_handle_and_path_hash() {
        let path_a = r"\\?\HID#VID_046D&PID_C547&MI_00#7&11111111&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";
        let path_b = r"\\?\HID#VID_046D&PID_C547&MI_00#7&22222222&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";
        let key_a = RawDeviceKey {
            usb: parse_usb_id_from_device_path(path_a),
            device_handle: 0x1001,
            path_hash: hash_device_path(path_a),
        };
        let key_b = RawDeviceKey {
            usb: parse_usb_id_from_device_path(path_b),
            device_handle: 0x1002,
            path_hash: hash_device_path(path_b),
        };
        assert_eq!(
            key_a.usb,
            Some(UsbId {
                vid: 0x046d,
                pid: 0xc547
            })
        );
        assert_eq!(key_a.usb, key_b.usb);
        assert_ne!(key_a, key_b);
        assert_ne!(key_a.path_hash, key_b.path_hash);
        assert!(key_a.is_attributed());
    }

    #[test]
    fn scancode_mapping_emits_hid_usage_and_canonical_names_never_vk() {
        let (a_usage, a_name) = scancode_to_hid_usage(0x1E, 0).unwrap();
        assert_eq!(
            a_usage,
            RawHidUsage {
                page: HID_PAGE_KEYBOARD,
                usage: 0x04
            }
        );
        assert_eq!(a_name, "KeyA");

        let (rctrl_usage, rctrl_name) = scancode_to_hid_usage(0x1D, RAW_KEY_E0).unwrap();
        assert_eq!(rctrl_usage.usage, 0xE4);
        assert_eq!(rctrl_name, "RightCtrl");

        let (lctrl_usage, lctrl_name) = scancode_to_hid_usage(0x1D, 0).unwrap();
        assert_eq!(lctrl_usage.usage, 0xE0);
        assert_eq!(lctrl_name, "LeftCtrl");

        let (np_enter_usage, np_enter_name) = scancode_to_hid_usage(0x1C, RAW_KEY_E0).unwrap();
        assert_eq!(np_enter_usage.usage, 0x58);
        assert_eq!(np_enter_name, "NumpadEnter");

        assert!(scancode_to_hid_usage(0x00, 0).is_none());
        assert!(scancode_to_hid_usage(0xFF, 0).is_none());

        for code in 0x01u16..=0x7F {
            for flags in [0u16, RAW_KEY_E0, RAW_KEY_E1] {
                if let Some((_usage, name)) = scancode_to_hid_usage(code, flags) {
                    assert!(
                        !name.to_ascii_lowercase().starts_with("vk_"),
                        "canonical name must never use VK_*: {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn mouse_decoder_handles_buttons_and_wheel_impulses() {
        let events = decode_raw_mouse_buttons(
            RAW_MOUSE_BUTTON_4_DOWN | RAW_MOUSE_BUTTON_5_UP | RAW_MOUSE_WHEEL,
            120,
        );
        assert_eq!(
            events,
            vec![
                (
                    RawHidUsage {
                        page: HID_PAGE_BUTTON,
                        usage: 4
                    },
                    "mouse_back",
                    RawInputState::Pressed
                ),
                (
                    RawHidUsage {
                        page: HID_PAGE_BUTTON,
                        usage: 5
                    },
                    "mouse_forward",
                    RawInputState::Released
                ),
                (
                    RawHidUsage {
                        page: HID_PAGE_CONSUMER,
                        usage: 0x0238
                    },
                    "wheel_up",
                    RawInputState::Impulse { delta: 120 }
                ),
            ]
        );
    }

    #[test]
    fn device_path_hash_is_case_insensitive_and_vid_zero_rejected() {
        let lower = r"\\?\hid#vid_054c&pid_0fc0#1#{abc}";
        let upper = r"\\?\HID#VID_054C&PID_0FC0#1#{ABC}";
        assert_eq!(hash_device_path(lower), hash_device_path(upper));
        assert_eq!(
            parse_usb_id_from_device_path(r"\\?\HID#VID_0000&PID_0FC0#1"),
            None
        );
    }
}
