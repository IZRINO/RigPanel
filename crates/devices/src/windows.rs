use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Parent, CM_Locate_DevNodeW, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVINFO_DATA, SPDRP_HARDWAREID, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
};
use windows_sys::Win32::Devices::Usb::GUID_DEVINTERFACE_USB_DEVICE;
use windows_sys::Win32::Foundation::{
    ERROR_DEVICE_NOT_CONNECTED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_NO_MORE_ITEMS,
    ERROR_NO_SUCH_DEVINST, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Media::Audio::{DEVINTERFACE_AUDIO_CAPTURE, DEVINTERFACE_AUDIO_RENDER};
use windows_sys::Win32::System::Registry::REG_MULTI_SZ;
use windows_sys::core::GUID;

use super::{DiscoveryError, Flow, Inventory, UsbDevice, UsbId, UsbPresence};

mod events;
use events::PowerRegistration;
pub(super) use events::{DirectoryWatcher, KernelEventBus};

#[cfg(feature = "core-audio")]
mod core_audio;
#[cfg(feature = "core-audio")]
pub(super) use core_audio::{
    read_usb_audio_state, resolve_usb_audio_endpoint, resolve_usb_audio_endpoints,
    set_usb_audio_mute, set_usb_audio_volume,
};

#[cfg(feature = "ble-gatt")]
mod ble_gatt;
#[cfg(feature = "ble-gatt")]
pub(super) use ble_gatt::BleGattWorker;

mod foreground;
pub(super) use foreground::ForegroundObserver;

mod raw_input;
pub(super) use raw_input::RawInputObserver;

mod host_input;
pub(super) use host_input::{send_key, send_mouse_button, send_mouse_move_rel, send_mouse_wheel};

mod hid;
pub(super) use hid::{
    DirectHidCollectionSet, DirectHidEventReader, DirectHidSession, HidEventStopHandle, HidSession,
    hid_collection_topologies, list_hid_collections, open_direct_hid, open_direct_hid_event_reader,
    open_direct_hid_matcher, open_direct_hid_set, open_hid, query_hid,
};

pub(super) fn connected_usb(models: &[UsbId]) -> Result<Vec<UsbId>, DiscoveryError> {
    Ok(scan_usb(models)?
        .physical
        .into_values()
        .flatten()
        .map(|device| device.id)
        .collect())
}

pub(super) fn usb_presence_and_models(
    models: &[UsbId],
    require_all_ids: bool,
) -> Result<(Vec<UsbPresence>, Vec<UsbId>), DiscoveryError> {
    let before = hid::power_generation().ok();
    let inventory = scan_usb_with_evidence(models, require_all_ids)?;
    let mut models = inventory.presence(models, before, |node| hid::arrival(node).ok());
    if before.is_some() && hid::power_generation().ok() != before {
        for model in &mut models {
            model.evidence = None;
        }
    }
    Ok((models, inventory.model_ids()))
}

fn scan_usb(models: &[UsbId]) -> Result<Inventory, DiscoveryError> {
    scan_usb_with_evidence(models, false)
}

fn scan_usb_strict(model: UsbId) -> Result<Inventory, DiscoveryError> {
    scan_usb_with_evidence(&[model], true)
}

fn scan_usb_with_evidence(
    models: &[UsbId],
    require_all_ids: bool,
) -> Result<Inventory, DiscoveryError> {
    let mut inventory = Inventory::new(models);
    let usb = DeviceSet::present(&GUID_DEVINTERFACE_USB_DEVICE)?;
    usb.visit(|info| {
        let ids = usb.hardware_ids(info)?;
        if require_all_ids && ids.is_empty() {
            return Err(DiscoveryError::Windows {
                operation: "read physical USB model IDs",
                code: ERROR_INVALID_DATA,
            });
        }
        inventory.usb(info.DevInst, ids.iter().map(String::as_str));
        Ok(())
    })?;
    Ok(inventory)
}

pub(super) fn discover(models: &[UsbId]) -> Result<Vec<UsbDevice>, DiscoveryError> {
    let mut inventory = scan_usb(models)?;
    if !inventory.physical.values().any(Option::is_some) {
        return Ok(Vec::new());
    }

    let known = collect_endpoints(&mut inventory);
    Ok(inventory.finish(known))
}

/// Endpoint lookup is optional. Losing an endpoint during hotplug cannot erase
/// a positively identified USB box or turn partial counts into reported zeros.
fn collect_endpoints(inventory: &mut Inventory) -> bool {
    let mut root = 0;
    // SAFETY: null ID requests the local root; Windows fills a single DEVINST.
    if unsafe { CM_Locate_DevNodeW(&mut root, null(), 0) } != CR_SUCCESS {
        return false;
    }
    for (guid, flow) in [
        (&DEVINTERFACE_AUDIO_RENDER, Flow::Playback),
        (&DEVINTERFACE_AUDIO_CAPTURE, Flow::Capture),
    ] {
        let Ok(set) = DeviceSet::present(guid) else {
            return false;
        };
        let mut complete = true;
        let result = set.visit(|info| {
            complete &= inventory.endpoint(info.DevInst, flow, root, parent);
            Ok(())
        });
        if result.is_err() || !complete {
            return false;
        }
    }
    true
}

fn parent(node: u32) -> Option<u32> {
    let mut parent = 0;
    // SAFETY: the node is a local DEVINST, the out pointer is valid for a u32.
    let status = unsafe { CM_Get_Parent(&mut parent, node, 0) };
    (status == CR_SUCCESS).then_some(parent)
}

struct DeviceSet(HDEVINFO);

impl DeviceSet {
    fn present(guid: &GUID) -> Result<Self, DiscoveryError> {
        // SAFETY: class GUID is live; no device path, remote machine or window.
        let handle = unsafe {
            SetupDiGetClassDevsW(
                guid,
                null(),
                null_mut(),
                DIGCF_DEVICEINTERFACE | DIGCF_PRESENT,
            )
        };
        if handle == INVALID_HANDLE_VALUE as HDEVINFO {
            return Err(DiscoveryError::Windows {
                operation: "SetupDiGetClassDevsW",
                // SAFETY: read immediately after the failed call above.
                code: unsafe { GetLastError() },
            });
        }
        Ok(Self(handle))
    }

    fn visit(
        &self,
        mut visit: impl FnMut(&SP_DEVINFO_DATA) -> Result<(), DiscoveryError>,
    ) -> Result<(), DiscoveryError> {
        for index in 0.. {
            let mut info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            // SAFETY: self owns a valid HDEVINFO, and cbSize matches the ABI.
            if unsafe { SetupDiEnumDeviceInfo(self.0, index, &mut info) } == 0 {
                // SAFETY: read immediately after failure.
                let code = unsafe { GetLastError() };
                return if code == ERROR_NO_MORE_ITEMS {
                    Ok(())
                } else {
                    Err(DiscoveryError::Windows {
                        operation: "SetupDiEnumDeviceInfo",
                        code,
                    })
                };
            }
            visit(&info)?;
        }
        unreachable!()
    }

    fn hardware_ids(&self, info: &SP_DEVINFO_DATA) -> Result<Vec<String>, DiscoveryError> {
        // REG_MULTI_SZ is UTF-16. An aligned small buffer serves normal USB
        // IDs; grow once, bounded, if a driver supplies a longer property.
        let mut words = vec![0u16; 256];
        for _ in 0..2 {
            let mut kind = 0;
            let mut bytes = 0;
            // SAFETY: buffer is allocated for exactly the supplied capacity.
            let ok = unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    self.0,
                    info,
                    SPDRP_HARDWAREID,
                    &mut kind,
                    words.as_mut_ptr().cast(),
                    (words.len() * 2) as u32,
                    &mut bytes,
                )
            };
            if ok != 0 {
                if kind != REG_MULTI_SZ || bytes % 2 != 0 || bytes as usize > words.len() * 2 {
                    return Ok(Vec::new());
                }
                let data = &words[..bytes as usize / 2];
                if !data.ends_with(&[0, 0]) {
                    return Ok(Vec::new());
                }
                return Ok(data
                    .split(|&word| word == 0)
                    .take_while(|id| !id.is_empty())
                    .filter_map(|id| String::from_utf16(id).ok())
                    .collect());
            }
            // SAFETY: no intervening Windows API call after the failed read.
            let code = unsafe { GetLastError() };
            match code {
                ERROR_NO_SUCH_DEVINST | ERROR_DEVICE_NOT_CONNECTED | ERROR_INVALID_DATA => break,
                ERROR_INSUFFICIENT_BUFFER if bytes % 2 == 0 && bytes <= 65536 => {
                    words.resize(bytes as usize / 2, 0);
                }
                ERROR_INSUFFICIENT_BUFFER => break,
                _ => {
                    return Err(DiscoveryError::Windows {
                        operation: "SetupDiGetDeviceRegistryPropertyW",
                        code,
                    });
                }
            }
        }
        // No usable model information: still retain the physical boundary so
        // this device's endpoints are never assigned to an upstream device.
        Ok(Vec::new())
    }
}

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: the sole owner releases the successful SetupDiGetClassDevsW.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}
