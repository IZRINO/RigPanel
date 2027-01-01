//! Optional OS transport boundaries physically isolated from `rigpanel-devices`
//! so the sandboxed worker never pulls `windows` 0.62 or Bluetooth WinRT features.

#[cfg(feature = "core-audio")]
mod core_audio;
#[cfg(feature = "core-audio")]
pub use core_audio::{
    AudioEndpointFlow, CoreAudioEndpoint, CoreAudioEndpointCandidate, CoreAudioEndpointState,
    CoreAudioError, CoreAudioPort, CoreAudioTarget, MAX_TOPOLOGY_WALK_HOPS,
    VOLUME_READBACK_EPSILON, nearest_physical_usb, read_endpoint_state, read_usb_audio_state,
    resolve_proven_endpoints, resolve_target_endpoint, resolve_usb_audio_endpoint,
    resolve_usb_audio_endpoints, set_usb_audio_mute, set_usb_audio_volume, validate_volume,
    verify_endpoint_topology, write_mute_verified, write_volume_verified,
};

#[cfg(feature = "ble-gatt")]
mod ble_gatt;
#[cfg(feature = "ble-gatt")]
pub use ble_gatt::{
    BATTERY_LEVEL_CHARACTERISTIC_UUID, BATTERY_SERVICE_UUID, BleGattClient, BleGattError,
    BleLinkState, BleLinkStateMachine, BleLinkTransition, BleSupervisionTimeout, BleUuid,
    DEFAULT_BLE_SUPERVISION_TIMEOUT, DEVICE_INFO_SERVICE_UUID,
    FIRMWARE_REVISION_CHARACTERISTIC_UUID, GattWhitelist, MANUFACTURER_NAME_CHARACTERISTIC_UUID,
    MAX_BLE_SUPERVISION_TIMEOUT, MAX_GATT_VALUE_BYTES, MIN_BLE_SUPERVISION_TIMEOUT,
    MODEL_NUMBER_CHARACTERISTIC_UUID,
};

#[cfg(all(windows, any(feature = "core-audio", feature = "ble-gatt")))]
mod windows;
