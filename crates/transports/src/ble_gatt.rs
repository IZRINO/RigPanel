//! Optional BLE GATT transport boundary with strict UUID whitelisting and
//! an independent 5–20 second supervision-timeout disconnect state machine.

use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, Instant};

/// Bluetooth SIG Base UUID: `0000xxxx-0000-1000-8000-00805F9B34FB`.
const BLUETOOTH_SIG_BASE: u128 = 0x0000_0000_0000_1000_8000_0080_5f9b_34fb;

/// Standard Battery Service (`0x180F`).
pub const BATTERY_SERVICE_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x180F);
/// Standard Battery Level characteristic (`0x2A19`).
pub const BATTERY_LEVEL_CHARACTERISTIC_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x2A19);
/// Standard Device Information Service (`0x180A`).
pub const DEVICE_INFO_SERVICE_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x180A);
/// Standard Model Number String characteristic (`0x2A24`).
pub const MODEL_NUMBER_CHARACTERISTIC_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x2A24);
/// Standard Firmware Revision String characteristic (`0x2A26`).
pub const FIRMWARE_REVISION_CHARACTERISTIC_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x2A26);
/// Standard Manufacturer Name String characteristic (`0x2A29`).
pub const MANUFACTURER_NAME_CHARACTERISTIC_UUID: BleUuid = BleUuid::from_bluetooth_sig_u16(0x2A29);

/// Minimum allowed BLE supervision timeout (distinct from USB < 1 ms unplug).
pub const MIN_BLE_SUPERVISION_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum allowed BLE supervision timeout.
pub const MAX_BLE_SUPERVISION_TIMEOUT: Duration = Duration::from_secs(20);
/// Default BLE supervision timeout.
pub const DEFAULT_BLE_SUPERVISION_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum bytes accepted from a single GATT characteristic read or write.
pub const MAX_GATT_VALUE_BYTES: usize = 512;

/// Canonical 128-bit GATT UUID stored in big-endian RFC 4122 bit layout.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BleUuid(pub u128);

impl BleUuid {
    pub const fn from_u128(value: u128) -> Self {
        Self(value)
    }

    pub const fn from_bluetooth_sig_u16(short: u16) -> Self {
        Self(BLUETOOTH_SIG_BASE | ((short as u128) << 96))
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

impl fmt::Debug for BleUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BleUuid({self})")
    }
}

impl fmt::Display for BleUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let v = self.0;
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            (v >> 96) as u32,
            (v >> 80) as u16,
            (v >> 64) as u16,
            (v >> 48) as u16,
            v & 0xffff_ffff_ffff
        )
    }
}

/// Validated BLE supervision timeout constrained to `5..=20` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BleSupervisionTimeout(Duration);

impl BleSupervisionTimeout {
    pub fn new(duration: Duration) -> Result<Self, BleGattError> {
        if duration < MIN_BLE_SUPERVISION_TIMEOUT || duration > MAX_BLE_SUPERVISION_TIMEOUT {
            return Err(BleGattError::InvalidSupervisionTimeout(duration));
        }
        Ok(Self(duration))
    }

    #[cfg(test)]
    pub(crate) fn from_raw_for_test(duration: Duration) -> Self {
        Self(duration)
    }

    pub const fn as_duration(self) -> Duration {
        self.0
    }
}

impl Default for BleSupervisionTimeout {
    fn default() -> Self {
        Self(DEFAULT_BLE_SUPERVISION_TIMEOUT)
    }
}

/// Strict `(service_uuid, characteristic_uuid)` access policy.
#[derive(Clone, Debug, Default)]
pub struct GattWhitelist {
    readable: BTreeSet<(BleUuid, BleUuid)>,
    writable: BTreeSet<(BleUuid, BleUuid)>,
}

impl GattWhitelist {
    pub fn new() -> Self {
        Self::default()
    }

    /// Standard read-only whitelist covering Battery Service (`0x180F`/`0x2A19`)
    /// and read-only Device Information characteristics (`0x180A`).
    pub fn standard_readonly() -> Self {
        let mut whitelist = Self::new();
        whitelist.allow_read(BATTERY_SERVICE_UUID, BATTERY_LEVEL_CHARACTERISTIC_UUID);
        whitelist.allow_read(DEVICE_INFO_SERVICE_UUID, MODEL_NUMBER_CHARACTERISTIC_UUID);
        whitelist.allow_read(
            DEVICE_INFO_SERVICE_UUID,
            FIRMWARE_REVISION_CHARACTERISTIC_UUID,
        );
        whitelist.allow_read(
            DEVICE_INFO_SERVICE_UUID,
            MANUFACTURER_NAME_CHARACTERISTIC_UUID,
        );
        whitelist
    }

    pub fn allow_read(&mut self, service: BleUuid, characteristic: BleUuid) {
        self.readable.insert((service, characteristic));
    }

    pub fn allow_read_write(&mut self, service: BleUuid, characteristic: BleUuid) {
        self.readable.insert((service, characteristic));
        self.writable.insert((service, characteristic));
    }

    pub fn check_read(
        &self,
        service: BleUuid,
        characteristic: BleUuid,
    ) -> Result<(), BleGattError> {
        if self.readable.contains(&(service, characteristic)) {
            Ok(())
        } else {
            Err(BleGattError::UuidNotWhitelisted {
                service,
                characteristic,
            })
        }
    }

    pub fn check_write(
        &self,
        service: BleUuid,
        characteristic: BleUuid,
    ) -> Result<(), BleGattError> {
        if !self.readable.contains(&(service, characteristic))
            && !self.writable.contains(&(service, characteristic))
        {
            return Err(BleGattError::UuidNotWhitelisted {
                service,
                characteristic,
            });
        }
        if !self.writable.contains(&(service, characteristic)) {
            return Err(BleGattError::WriteNotAllowed {
                service,
                characteristic,
            });
        }
        Ok(())
    }
}

/// BLE link state distinguishing transient supervision loss from hard timeout disconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BleLinkState {
    Disconnected,
    Connecting {
        started_at: Instant,
        deadline: Instant,
    },
    Connected {
        last_seen: Instant,
    },
    /// BLE link dropped below supervision threshold; stays recoverable until `deadline`.
    SupervisionLost {
        lost_at: Instant,
        deadline: Instant,
    },
    /// Supervision timeout elapsed without recovery.
    DisconnectedTimedOut {
        timed_out_at: Instant,
    },
}

/// Result of advancing [`BleLinkStateMachine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BleLinkTransition {
    Unchanged,
    Changed(BleLinkState),
}

/// Pure deterministic BLE supervision-timeout state machine (zero timers or sleeping).
#[derive(Clone, Debug)]
pub struct BleLinkStateMachine {
    timeout: BleSupervisionTimeout,
    state: BleLinkState,
}

impl BleLinkStateMachine {
    pub fn new(timeout: BleSupervisionTimeout) -> Self {
        Self {
            timeout,
            state: BleLinkState::Disconnected,
        }
    }

    pub fn timeout(&self) -> BleSupervisionTimeout {
        self.timeout
    }

    pub fn state(&self) -> BleLinkState {
        self.state
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        match self.state {
            BleLinkState::Connecting { deadline, .. }
            | BleLinkState::SupervisionLost { deadline, .. } => Some(deadline),
            BleLinkState::Disconnected
            | BleLinkState::Connected { .. }
            | BleLinkState::DisconnectedTimedOut { .. } => None,
        }
    }

    pub fn begin_connect(&mut self, now: Instant) -> BleLinkTransition {
        let deadline = now + self.timeout.as_duration();
        let next = BleLinkState::Connecting {
            started_at: now,
            deadline,
        };
        self.set(next)
    }

    pub fn on_connected(&mut self, now: Instant) -> BleLinkTransition {
        self.set(BleLinkState::Connected { last_seen: now })
    }

    /// Valid GATT traffic refreshes `last_seen` and recovers from `SupervisionLost`.
    pub fn on_activity(&mut self, now: Instant) -> BleLinkTransition {
        match self.state {
            BleLinkState::Connected { .. } | BleLinkState::SupervisionLost { .. } => {
                self.set(BleLinkState::Connected { last_seen: now })
            }
            BleLinkState::Disconnected
            | BleLinkState::Connecting { .. }
            | BleLinkState::DisconnectedTimedOut { .. } => BleLinkTransition::Unchanged,
        }
    }

    /// Enter `SupervisionLost` without collapsing instantly like a USB unplug.
    /// Repeated signals during the same supervision window preserve the original deadline.
    pub fn on_link_loss_signal(&mut self, now: Instant) -> BleLinkTransition {
        match self.state {
            BleLinkState::Connected { .. } => self.set(BleLinkState::SupervisionLost {
                lost_at: now,
                deadline: now + self.timeout.as_duration(),
            }),
            BleLinkState::SupervisionLost { .. }
            | BleLinkState::Connecting { .. }
            | BleLinkState::Disconnected
            | BleLinkState::DisconnectedTimedOut { .. } => BleLinkTransition::Unchanged,
        }
    }

    /// Advance timeout-driven transitions at monotonic timestamp `now`.
    pub fn poll_deadline(&mut self, now: Instant) -> BleLinkTransition {
        match self.state {
            BleLinkState::Connecting { deadline, .. }
            | BleLinkState::SupervisionLost { deadline, .. }
                if now >= deadline =>
            {
                self.set(BleLinkState::DisconnectedTimedOut { timed_out_at: now })
            }
            _ => BleLinkTransition::Unchanged,
        }
    }

    /// Explicit clean disconnect (caller closed session or host powered down radio).
    pub fn disconnect(&mut self) -> BleLinkTransition {
        self.set(BleLinkState::Disconnected)
    }

    fn set(&mut self, next: BleLinkState) -> BleLinkTransition {
        if self.state == next {
            BleLinkTransition::Unchanged
        } else {
            self.state = next;
            BleLinkTransition::Changed(next)
        }
    }
}

/// BLE GATT error without exposing raw device addresses or OS instance paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BleGattError {
    UnsupportedPlatform,
    InvalidSupervisionTimeout(Duration),
    UuidNotWhitelisted {
        service: BleUuid,
        characteristic: BleUuid,
    },
    WriteNotAllowed {
        service: BleUuid,
        characteristic: BleUuid,
    },
    PayloadTooLarge {
        len: usize,
        max: usize,
    },
    Timeout,
    NotFound,
    /// Link dropped below supervision threshold and remains recoverable until timeout expiry.
    SupervisionLost,
    Disconnected,
    WorkerStopped,
    Windows {
        operation: &'static str,
        code: i32,
    },
}

impl fmt::Display for BleGattError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("BLE GATT transport requires Windows"),
            Self::InvalidSupervisionTimeout(duration) => write!(
                f,
                "BLE supervision timeout {:?} must be within 5..=20 seconds",
                duration
            ),
            Self::UuidNotWhitelisted {
                service,
                characteristic,
            } => write!(
                f,
                "BLE GATT UUID pair not whitelisted: service={service}, characteristic={characteristic}"
            ),
            Self::WriteNotAllowed {
                service,
                characteristic,
            } => write!(
                f,
                "BLE GATT characteristic is read-only: service={service}, characteristic={characteristic}"
            ),
            Self::PayloadTooLarge { len, max } => {
                write!(f, "BLE GATT payload length {len} exceeds limit {max}")
            }
            Self::Timeout => f.write_str("BLE GATT operation timed out"),
            Self::NotFound => f.write_str("BLE GATT device, service, or characteristic not found"),
            Self::SupervisionLost => {
                f.write_str("BLE GATT link lost supervision (awaiting recovery or timeout)")
            }
            Self::Disconnected => f.write_str("BLE GATT link disconnected"),
            Self::WorkerStopped => f.write_str("BLE GATT worker thread stopped"),
            Self::Windows { operation, code } => {
                write!(f, "{operation}: Windows status {code:#x}")
            }
        }
    }
}

impl std::error::Error for BleGattError {}

/// Dedicated MTA WinRT BLE GATT worker bound to a strict UUID whitelist and timeout.
pub struct BleGattClient {
    #[cfg(windows)]
    inner: crate::windows::BleGattWorker,
    #[cfg(not(windows))]
    _whitelist: GattWhitelist,
    #[cfg(not(windows))]
    _timeout: BleSupervisionTimeout,
}

impl BleGattClient {
    pub fn start(
        whitelist: GattWhitelist,
        timeout: BleSupervisionTimeout,
    ) -> Result<Self, BleGattError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: crate::windows::BleGattWorker::start(whitelist, timeout)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (whitelist, timeout);
            Err(BleGattError::UnsupportedPlatform)
        }
    }

    pub fn read_characteristic(
        &self,
        bluetooth_address: u64,
        service: BleUuid,
        characteristic: BleUuid,
    ) -> Result<Vec<u8>, BleGattError> {
        #[cfg(windows)]
        {
            self.inner
                .read_characteristic(bluetooth_address, service, characteristic)
        }
        #[cfg(not(windows))]
        {
            let _ = (bluetooth_address, service, characteristic);
            Err(BleGattError::UnsupportedPlatform)
        }
    }

    /// Return the current persistent link state for `bluetooth_address` after
    /// advancing any expired supervision deadline.
    pub fn connection_state(&self, bluetooth_address: u64) -> Result<BleLinkState, BleGattError> {
        #[cfg(windows)]
        {
            self.inner.connection_state(bluetooth_address)
        }
        #[cfg(not(windows))]
        {
            let _ = bluetooth_address;
            Err(BleGattError::UnsupportedPlatform)
        }
    }

    /// Explicitly disconnect and clear supervision-loss tracking for `bluetooth_address`.
    pub fn disconnect(&self, bluetooth_address: u64) -> Result<(), BleGattError> {
        #[cfg(windows)]
        {
            self.inner.disconnect(bluetooth_address)
        }
        #[cfg(not(windows))]
        {
            let _ = bluetooth_address;
            Err(BleGattError::UnsupportedPlatform)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_service_and_characteristic_uuids_match_bluetooth_sig() {
        assert_eq!(
            BATTERY_SERVICE_UUID.to_string(),
            "0000180f-0000-1000-8000-00805f9b34fb"
        );
        assert_eq!(
            BATTERY_LEVEL_CHARACTERISTIC_UUID.to_string(),
            "00002a19-0000-1000-8000-00805f9b34fb"
        );
    }

    #[test]
    fn whitelist_allows_battery_read_and_rejects_unlisted_or_write_access() {
        let whitelist = GattWhitelist::standard_readonly();
        assert!(
            whitelist
                .check_read(BATTERY_SERVICE_UUID, BATTERY_LEVEL_CHARACTERISTIC_UUID)
                .is_ok()
        );
        assert_eq!(
            whitelist.check_write(BATTERY_SERVICE_UUID, BATTERY_LEVEL_CHARACTERISTIC_UUID),
            Err(BleGattError::WriteNotAllowed {
                service: BATTERY_SERVICE_UUID,
                characteristic: BATTERY_LEVEL_CHARACTERISTIC_UUID,
            })
        );

        let vendor_service = BleUuid::from_u128(0xdeadbeef_0000_1000_8000_00805f9b34fb);
        let vendor_char = BleUuid::from_u128(0xcafebabe_0000_1000_8000_00805f9b34fb);
        assert_eq!(
            whitelist.check_read(vendor_service, vendor_char),
            Err(BleGattError::UuidNotWhitelisted {
                service: vendor_service,
                characteristic: vendor_char,
            })
        );
        assert_eq!(
            whitelist.check_write(BATTERY_SERVICE_UUID, vendor_char),
            Err(BleGattError::UuidNotWhitelisted {
                service: BATTERY_SERVICE_UUID,
                characteristic: vendor_char,
            })
        );
    }

    #[test]
    fn supervision_timeout_is_bounded_to_5_through_20_seconds() {
        assert!(BleSupervisionTimeout::new(Duration::from_millis(4_999)).is_err());
        assert!(BleSupervisionTimeout::new(Duration::from_secs(0)).is_err());
        assert!(BleSupervisionTimeout::new(Duration::from_secs(5)).is_ok());
        assert!(BleSupervisionTimeout::new(Duration::from_secs(10)).is_ok());
        assert!(BleSupervisionTimeout::new(Duration::from_secs(20)).is_ok());
        assert!(BleSupervisionTimeout::new(Duration::from_millis(20_001)).is_err());
    }

    #[test]
    fn disconnect_state_machine_recovers_within_window_and_times_out_after() {
        let t0 = Instant::now();
        let timeout = BleSupervisionTimeout::new(Duration::from_secs(8)).unwrap();
        let mut sm = BleLinkStateMachine::new(timeout);
        assert_eq!(sm.state(), BleLinkState::Disconnected);
        assert_eq!(sm.next_deadline(), None);

        assert!(matches!(
            sm.begin_connect(t0),
            BleLinkTransition::Changed(BleLinkState::Connecting { .. })
        ));
        assert_eq!(sm.next_deadline(), Some(t0 + Duration::from_secs(8)));

        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            sm.on_connected(t1),
            BleLinkTransition::Changed(BleLinkState::Connected { last_seen: t1 })
        );
        assert_eq!(sm.next_deadline(), None);

        // First link-loss enters SupervisionLost without collapsing immediately.
        let t2 = t1 + Duration::from_secs(2);
        let deadline = t2 + Duration::from_secs(8);
        assert_eq!(
            sm.on_link_loss_signal(t2),
            BleLinkTransition::Changed(BleLinkState::SupervisionLost {
                lost_at: t2,
                deadline,
            })
        );
        // Duplicate link-loss signal must not push the deadline forward.
        assert_eq!(
            sm.on_link_loss_signal(t2 + Duration::from_secs(3)),
            BleLinkTransition::Unchanged
        );
        assert_eq!(sm.next_deadline(), Some(deadline));

        // Activity inside the supervision window recovers cleanly.
        let t3 = t2 + Duration::from_secs(4);
        assert_eq!(
            sm.on_activity(t3),
            BleLinkTransition::Changed(BleLinkState::Connected { last_seen: t3 })
        );

        // Unrecovered supervision loss transitions to DisconnectedTimedOut at deadline.
        let t4 = t3 + Duration::from_secs(1);
        let final_deadline = t4 + Duration::from_secs(8);
        let _ = sm.on_link_loss_signal(t4);
        assert_eq!(
            sm.poll_deadline(final_deadline - Duration::from_millis(1)),
            BleLinkTransition::Unchanged
        );
        assert_eq!(
            sm.poll_deadline(final_deadline),
            BleLinkTransition::Changed(BleLinkState::DisconnectedTimedOut {
                timed_out_at: final_deadline,
            })
        );
        assert_eq!(sm.next_deadline(), None);
        assert_eq!(
            sm.disconnect(),
            BleLinkTransition::Changed(BleLinkState::Disconnected)
        );
    }

    #[test]
    fn connecting_timeout_transitions_to_disconnected_timed_out() {
        let t0 = Instant::now();
        let timeout = BleSupervisionTimeout::new(Duration::from_secs(5)).unwrap();
        let mut sm = BleLinkStateMachine::new(timeout);
        let _ = sm.begin_connect(t0);
        assert_eq!(
            sm.poll_deadline(t0 + Duration::from_secs(4)),
            BleLinkTransition::Unchanged
        );
        let end = t0 + Duration::from_secs(5);
        assert_eq!(
            sm.poll_deadline(end),
            BleLinkTransition::Changed(BleLinkState::DisconnectedTimedOut { timed_out_at: end })
        );
    }
}
