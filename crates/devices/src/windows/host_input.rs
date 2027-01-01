//! Standard Windows `SendInput` wrapper (`windows-sys 0.61.2`).
//!
//! Uses hardware Set 1 scan codes (`KEYEVENTF_SCANCODE`) mapped from USB HID
//! Usage Page `0x07` so injection stays independent of OS keyboard layout.

use std::mem::size_of;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{XBUTTON1, XBUTTON2};

use crate::host_input::{HostInputError, HostMouseButton, hid_usage_to_scancode};

pub(crate) fn send_key(hid_usage: u16, key_up: bool) -> Result<(), HostInputError> {
    let (scan_code, extended) =
        hid_usage_to_scancode(hid_usage).ok_or(HostInputError::UnknownHidUsage(hid_usage))?;
    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: scan_code,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_input(input)
}

pub(crate) fn send_mouse_button(
    button: HostMouseButton,
    button_up: bool,
) -> Result<(), HostInputError> {
    let (flags, mouse_data) = match (button, button_up) {
        (HostMouseButton::Left, false) => (MOUSEEVENTF_LEFTDOWN, 0),
        (HostMouseButton::Left, true) => (MOUSEEVENTF_LEFTUP, 0),
        (HostMouseButton::Right, false) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (HostMouseButton::Right, true) => (MOUSEEVENTF_RIGHTUP, 0),
        (HostMouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (HostMouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEUP, 0),
        (HostMouseButton::Back, false) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
        (HostMouseButton::Back, true) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
        (HostMouseButton::Forward, false) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
        (HostMouseButton::Forward, true) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_input(input)
}

pub(crate) fn send_mouse_move_rel(dx: i32, dy: i32) -> Result<(), HostInputError> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_input(input)
}

pub(crate) fn send_mouse_wheel(delta: i32, horizontal: bool) -> Result<(), HostInputError> {
    let flags = if horizontal {
        MOUSEEVENTF_HWHEEL
    } else {
        MOUSEEVENTF_WHEEL
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_input(input)
}

fn dispatch_input(input: INPUT) -> Result<(), HostInputError> {
    // SAFETY: dispatches one initialized INPUT struct matching the Win32 ABI.
    let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) } as usize;
    if sent != 1 {
        // SAFETY: read immediately after SendInput failure.
        let code = unsafe { GetLastError() };
        return Err(HostInputError::SendFailed {
            expected: 1,
            sent,
            code,
        });
    }
    Ok(())
}
