//! Standard Windows `SendInput` wrapper with injectable `HostInputSink` and
//! deterministic stuck-key release tracking (`HeldInputTracker`).

use std::fmt;

/// Standard mouse buttons supported by host input injection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HostMouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// An input item currently held down by the host backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeldInput {
    Key(u16),
    Mouse(HostMouseButton),
}

/// Error returned by a [`HostInputSink`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostInputError {
    UnsupportedPlatform,
    UnknownHidUsage(u16),
    SendFailed {
        expected: usize,
        sent: usize,
        code: u32,
    },
}

impl fmt::Display for HostInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("host input injection requires Windows"),
            Self::UnknownHidUsage(usage) => {
                write!(f, "no Set 1 scan code mapping for HID usage {usage:#04x}")
            }
            Self::SendFailed {
                expected,
                sent,
                code,
            } => write!(
                f,
                "SendInput sent {sent}/{expected} events (Windows error {code})"
            ),
        }
    }
}

impl std::error::Error for HostInputError {}

/// Injectable output backend using USB HID Usage Page `0x07` key codes.
pub trait HostInputSink {
    fn key_down(&mut self, hid_usage: u16) -> Result<(), HostInputError>;
    fn key_up(&mut self, hid_usage: u16) -> Result<(), HostInputError>;
    fn mouse_down(&mut self, button: HostMouseButton) -> Result<(), HostInputError>;
    fn mouse_up(&mut self, button: HostMouseButton) -> Result<(), HostInputError>;
    fn mouse_move_rel(&mut self, dx: i32, dy: i32) -> Result<(), HostInputError>;
    fn mouse_wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), HostInputError>;
}

/// Tracks every key and mouse button pressed by the software macro backend and
/// releases them in reverse press order on pause, disconnect, unbind, or exit.
#[derive(Clone, Debug, Default)]
pub struct HeldInputTracker {
    held: Vec<HeldInput>,
}

impl HeldInputTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn held_count(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn held_inputs(&self) -> &[HeldInput] {
        &self.held
    }

    pub fn key_down(
        &mut self,
        sink: &mut dyn HostInputSink,
        hid_usage: u16,
    ) -> Result<(), HostInputError> {
        sink.key_down(hid_usage)?;
        let item = HeldInput::Key(hid_usage);
        if !self.held.contains(&item) {
            self.held.push(item);
        }
        Ok(())
    }

    pub fn key_up(
        &mut self,
        sink: &mut dyn HostInputSink,
        hid_usage: u16,
    ) -> Result<(), HostInputError> {
        sink.key_up(hid_usage)?;
        self.held.retain(|item| *item != HeldInput::Key(hid_usage));
        Ok(())
    }

    pub fn mouse_down(
        &mut self,
        sink: &mut dyn HostInputSink,
        button: HostMouseButton,
    ) -> Result<(), HostInputError> {
        sink.mouse_down(button)?;
        let item = HeldInput::Mouse(button);
        if !self.held.contains(&item) {
            self.held.push(item);
        }
        Ok(())
    }

    pub fn mouse_up(
        &mut self,
        sink: &mut dyn HostInputSink,
        button: HostMouseButton,
    ) -> Result<(), HostInputError> {
        sink.mouse_up(button)?;
        self.held.retain(|item| *item != HeldInput::Mouse(button));
        Ok(())
    }

    /// Release every held input in reverse press order. Even if an individual
    /// release fails, all remaining inputs are still attempted so a single error
    /// never strands other held keys.
    pub fn release_all(&mut self, sink: &mut dyn HostInputSink) -> Result<(), Vec<HostInputError>> {
        let pending = std::mem::take(&mut self.held);
        let mut errors = Vec::new();
        let mut still_held = Vec::new();
        for item in pending.into_iter().rev() {
            let result = match item {
                HeldInput::Key(usage) => sink.key_up(usage),
                HeldInput::Mouse(button) => sink.mouse_up(button),
            };
            if let Err(err) = result {
                errors.push(err);
                still_held.push(item);
            }
        }
        still_held.reverse();
        self.held = still_held;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Convenience wrapper pairing a [`HostInputSink`] with a [`HeldInputTracker`]
/// that releases any remaining held inputs on `Drop`.
pub struct TrackedHostInput<S: HostInputSink> {
    sink: S,
    tracker: HeldInputTracker,
}

impl<S: HostInputSink> TrackedHostInput<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            tracker: HeldInputTracker::new(),
        }
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    pub fn tracker(&self) -> &HeldInputTracker {
        &self.tracker
    }

    pub fn key_down(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
        self.tracker.key_down(&mut self.sink, hid_usage)
    }

    pub fn key_up(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
        self.tracker.key_up(&mut self.sink, hid_usage)
    }

    pub fn mouse_down(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
        self.tracker.mouse_down(&mut self.sink, button)
    }

    pub fn mouse_up(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
        self.tracker.mouse_up(&mut self.sink, button)
    }

    pub fn mouse_move_rel(&mut self, dx: i32, dy: i32) -> Result<(), HostInputError> {
        self.sink.mouse_move_rel(dx, dy)
    }

    pub fn mouse_wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), HostInputError> {
        self.sink.mouse_wheel(delta, horizontal)
    }

    pub fn release_all(&mut self) -> Result<(), Vec<HostInputError>> {
        self.tracker.release_all(&mut self.sink)
    }
}

impl<S: HostInputSink> Drop for TrackedHostInput<S> {
    fn drop(&mut self) {
        let _ = self.tracker.release_all(&mut self.sink);
    }
}

/// Map a USB HID Usage Page `0x07` key code to `(scan_code, extended)`.
pub fn hid_usage_to_scancode(hid_usage: u16) -> Option<(u16, bool)> {
    let pair = match hid_usage {
        0x04 => (0x1E, false), // KeyA
        0x05 => (0x30, false), // KeyB
        0x06 => (0x2E, false), // KeyC
        0x07 => (0x20, false), // KeyD
        0x08 => (0x12, false), // KeyE
        0x09 => (0x21, false), // KeyF
        0x0A => (0x22, false), // KeyG
        0x0B => (0x23, false), // KeyH
        0x0C => (0x17, false), // KeyI
        0x0D => (0x24, false), // KeyJ
        0x0E => (0x25, false), // KeyK
        0x0F => (0x26, false), // KeyL
        0x10 => (0x32, false), // KeyM
        0x11 => (0x31, false), // KeyN
        0x12 => (0x18, false), // KeyO
        0x13 => (0x19, false), // KeyP
        0x14 => (0x10, false), // KeyQ
        0x15 => (0x13, false), // KeyR
        0x16 => (0x1F, false), // KeyS
        0x17 => (0x14, false), // KeyT
        0x18 => (0x16, false), // KeyU
        0x19 => (0x2F, false), // KeyV
        0x1A => (0x11, false), // KeyW
        0x1B => (0x2D, false), // KeyX
        0x1C => (0x15, false), // KeyY
        0x1D => (0x2C, false), // KeyZ
        0x1E => (0x02, false), // Digit1
        0x1F => (0x03, false), // Digit2
        0x20 => (0x04, false), // Digit3
        0x21 => (0x05, false), // Digit4
        0x22 => (0x06, false), // Digit5
        0x23 => (0x07, false), // Digit6
        0x24 => (0x08, false), // Digit7
        0x25 => (0x09, false), // Digit8
        0x26 => (0x0A, false), // Digit9
        0x27 => (0x0B, false), // Digit0
        0x28 => (0x1C, false), // Enter
        0x29 => (0x01, false), // Escape
        0x2A => (0x0E, false), // Backspace
        0x2B => (0x0F, false), // Tab
        0x2C => (0x39, false), // Space
        0x2D => (0x0C, false), // Minus
        0x2E => (0x0D, false), // Equal
        0x2F => (0x1A, false), // BracketLeft
        0x30 => (0x1B, false), // BracketRight
        0x31 => (0x2B, false), // Backslash
        0x33 => (0x27, false), // Semicolon
        0x34 => (0x28, false), // Quote
        0x35 => (0x29, false), // Backquote
        0x36 => (0x33, false), // Comma
        0x37 => (0x34, false), // Period
        0x38 => (0x35, false), // Slash
        0x39 => (0x3A, false), // CapsLock
        0x3A => (0x3B, false), // F1
        0x3B => (0x3C, false), // F2
        0x3C => (0x3D, false), // F3
        0x3D => (0x3E, false), // F4
        0x3E => (0x3F, false), // F5
        0x3F => (0x40, false), // F6
        0x40 => (0x41, false), // F7
        0x41 => (0x42, false), // F8
        0x42 => (0x43, false), // F9
        0x43 => (0x44, false), // F10
        0x44 => (0x57, false), // F11
        0x45 => (0x58, false), // F12
        0x46 => (0x37, true),  // PrintScreen
        0x47 => (0x46, false), // ScrollLock
        0x49 => (0x52, true),  // Insert
        0x4A => (0x47, true),  // Home
        0x4B => (0x49, true),  // PageUp
        0x4C => (0x53, true),  // Delete
        0x4D => (0x4F, true),  // End
        0x4E => (0x51, true),  // PageDown
        0x4F => (0x4D, true),  // ArrowRight
        0x50 => (0x4B, true),  // ArrowLeft
        0x51 => (0x50, true),  // ArrowDown
        0x52 => (0x48, true),  // ArrowUp
        0x54 => (0x35, true),  // NumpadDivide
        0x55 => (0x37, false), // NumpadMultiply
        0x56 => (0x4A, false), // NumpadSubtract
        0x57 => (0x4E, false), // NumpadAdd
        0x58 => (0x1C, true),  // NumpadEnter
        0x59 => (0x4F, false), // Numpad1
        0x5A => (0x50, false), // Numpad2
        0x5B => (0x51, false), // Numpad3
        0x5C => (0x4B, false), // Numpad4
        0x5D => (0x4C, false), // Numpad5
        0x5E => (0x4D, false), // Numpad6
        0x5F => (0x47, false), // Numpad7
        0x60 => (0x48, false), // Numpad8
        0x61 => (0x49, false), // Numpad9
        0x62 => (0x52, false), // Numpad0
        0x63 => (0x53, false), // NumpadDecimal
        0x68 => (0x64, false), // F13
        0x69 => (0x65, false), // F14
        0x6A => (0x66, false), // F15
        0x6B => (0x67, false), // F16
        0x6C => (0x68, false), // F17
        0x6D => (0x69, false), // F18
        0x6E => (0x6A, false), // F19
        0x6F => (0x6B, false), // F20
        0x70 => (0x6C, false), // F21
        0x71 => (0x6D, false), // F22
        0x72 => (0x6E, false), // F23
        0x73 => (0x76, false), // F24
        0xE0 => (0x1D, false), // LeftCtrl
        0xE1 => (0x2A, false), // LeftShift
        0xE2 => (0x38, false), // LeftAlt
        0xE3 => (0x5B, true),  // LeftMeta
        0xE4 => (0x1D, true),  // RightCtrl
        0xE5 => (0x36, false), // RightShift
        0xE6 => (0x38, true),  // RightAlt
        0xE7 => (0x5C, true),  // RightMeta
        _ => return None,
    };
    Some(pair)
}

/// Standard Windows `SendInput` backend. Never invoked by unit tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsSendInputSink;

impl WindowsSendInputSink {
    pub fn new() -> Self {
        Self
    }
}

impl HostInputSink for WindowsSendInputSink {
    fn key_down(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_key(hid_usage, false)
        }
        #[cfg(not(windows))]
        {
            let _ = hid_usage;
            Err(HostInputError::UnsupportedPlatform)
        }
    }

    fn key_up(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_key(hid_usage, true)
        }
        #[cfg(not(windows))]
        {
            let _ = hid_usage;
            Err(HostInputError::UnsupportedPlatform)
        }
    }

    fn mouse_down(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_mouse_button(button, false)
        }
        #[cfg(not(windows))]
        {
            let _ = button;
            Err(HostInputError::UnsupportedPlatform)
        }
    }

    fn mouse_up(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_mouse_button(button, true)
        }
        #[cfg(not(windows))]
        {
            let _ = button;
            Err(HostInputError::UnsupportedPlatform)
        }
    }

    fn mouse_move_rel(&mut self, dx: i32, dy: i32) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_mouse_move_rel(dx, dy)
        }
        #[cfg(not(windows))]
        {
            let _ = (dx, dy);
            Err(HostInputError::UnsupportedPlatform)
        }
    }

    fn mouse_wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), HostInputError> {
        #[cfg(windows)]
        {
            crate::windows::send_mouse_wheel(delta, horizontal)
        }
        #[cfg(not(windows))]
        {
            let _ = (delta, horizontal);
            Err(HostInputError::UnsupportedPlatform)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum RecordedOp {
        KeyDown(u16),
        KeyUp(u16),
        MouseDown(HostMouseButton),
        MouseUp(HostMouseButton),
        Move(i32, i32),
        Wheel(i32, bool),
    }

    struct MockSink {
        ops: Rc<RefCell<Vec<RecordedOp>>>,
        fail_key_up: Option<u16>,
    }

    impl MockSink {
        fn new() -> (Self, Rc<RefCell<Vec<RecordedOp>>>) {
            let ops = Rc::new(RefCell::new(Vec::new()));
            (
                Self {
                    ops: Rc::clone(&ops),
                    fail_key_up: None,
                },
                ops,
            )
        }
    }

    impl HostInputSink for MockSink {
        fn key_down(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
            self.ops.borrow_mut().push(RecordedOp::KeyDown(hid_usage));
            Ok(())
        }

        fn key_up(&mut self, hid_usage: u16) -> Result<(), HostInputError> {
            if self.fail_key_up == Some(hid_usage) {
                return Err(HostInputError::SendFailed {
                    expected: 1,
                    sent: 0,
                    code: 5,
                });
            }
            self.ops.borrow_mut().push(RecordedOp::KeyUp(hid_usage));
            Ok(())
        }

        fn mouse_down(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
            self.ops.borrow_mut().push(RecordedOp::MouseDown(button));
            Ok(())
        }

        fn mouse_up(&mut self, button: HostMouseButton) -> Result<(), HostInputError> {
            self.ops.borrow_mut().push(RecordedOp::MouseUp(button));
            Ok(())
        }

        fn mouse_move_rel(&mut self, dx: i32, dy: i32) -> Result<(), HostInputError> {
            self.ops.borrow_mut().push(RecordedOp::Move(dx, dy));
            Ok(())
        }

        fn mouse_wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), HostInputError> {
            self.ops
                .borrow_mut()
                .push(RecordedOp::Wheel(delta, horizontal));
            Ok(())
        }
    }

    #[test]
    fn release_all_emits_ups_in_reverse_order_and_clears_tracker() {
        let (mut sink, ops) = MockSink::new();
        let mut tracker = HeldInputTracker::new();
        tracker.key_down(&mut sink, 0xE0).unwrap(); // LeftCtrl
        tracker.key_down(&mut sink, 0x06).unwrap(); // KeyC
        tracker.key_down(&mut sink, 0x06).unwrap(); // Duplicate press must not double-track
        tracker
            .mouse_down(&mut sink, HostMouseButton::Left)
            .unwrap();
        assert_eq!(tracker.held_count(), 3);

        tracker.release_all(&mut sink).unwrap();
        assert!(tracker.is_empty());
        assert_eq!(
            *ops.borrow(),
            vec![
                RecordedOp::KeyDown(0xE0),
                RecordedOp::KeyDown(0x06),
                RecordedOp::KeyDown(0x06),
                RecordedOp::MouseDown(HostMouseButton::Left),
                RecordedOp::MouseUp(HostMouseButton::Left),
                RecordedOp::KeyUp(0x06),
                RecordedOp::KeyUp(0xE0),
            ]
        );
    }

    #[test]
    fn release_all_attempts_remaining_keys_even_when_one_release_fails() {
        let (mut sink, ops) = MockSink::new();
        sink.fail_key_up = Some(0x06);
        let mut tracker = HeldInputTracker::new();
        tracker.key_down(&mut sink, 0xE0).unwrap();
        tracker.key_down(&mut sink, 0x06).unwrap();
        tracker
            .mouse_down(&mut sink, HostMouseButton::Right)
            .unwrap();

        let errs = tracker.release_all(&mut sink).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(tracker.held_inputs(), &[HeldInput::Key(0x06)]);
        assert_eq!(
            *ops.borrow(),
            vec![
                RecordedOp::KeyDown(0xE0),
                RecordedOp::KeyDown(0x06),
                RecordedOp::MouseDown(HostMouseButton::Right),
                RecordedOp::MouseUp(HostMouseButton::Right),
                RecordedOp::KeyUp(0xE0),
            ]
        );

        // Retry after transient failure releases the last remaining key.
        sink.fail_key_up = None;
        tracker.release_all(&mut sink).unwrap();
        assert!(tracker.is_empty());
    }

    #[test]
    fn tracked_host_input_releases_held_keys_on_drop() {
        let (sink, ops) = MockSink::new();
        {
            let mut input = TrackedHostInput::new(sink);
            input.key_down(0xE1).unwrap();
            input.mouse_down(HostMouseButton::Back).unwrap();
        }
        assert_eq!(
            *ops.borrow(),
            vec![
                RecordedOp::KeyDown(0xE1),
                RecordedOp::MouseDown(HostMouseButton::Back),
                RecordedOp::MouseUp(HostMouseButton::Back),
                RecordedOp::KeyUp(0xE1),
            ]
        );
    }

    #[test]
    fn hid_usage_scancode_roundtrips_with_raw_input_decoder() {
        for usage in [
            0x04u16, 0x1E, 0x28, 0x29, 0x3A, 0x4F, 0x58, 0xE0, 0xE4, 0xE7,
        ] {
            let (scan, ext) = hid_usage_to_scancode(usage).unwrap();
            let flags = if ext { crate::RAW_KEY_E0 } else { 0 };
            let (decoded, _name) = crate::scancode_to_hid_usage(scan, flags).unwrap();
            assert_eq!(decoded.usage, usage);
        }
    }
}
