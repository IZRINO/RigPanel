//! Windows CoreAudio implementation (feature `core-audio`, `windows 0.62`).
//!
//! Uses ONLY `IMMDeviceEnumerator::EnumAudioEndpoints`, `IPropertyStore`
//! (`PKEY_Device_InstanceId`), PnP `CM_*` parent walks, and `IAudioEndpointVolume`.
//! Never invokes default audio endpoint APIs and never opens audio streams.

use std::ptr::null;

use rigpanel_devices::UsbId;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_InstanceId;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::core::{HSTRING, PWSTR};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DRP_HARDWAREID, CM_Get_DevNode_Registry_PropertyW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows_sys::Win32::System::Registry::REG_MULTI_SZ;

use crate::core_audio::{
    AudioEndpointFlow, CoreAudioEndpoint, CoreAudioEndpointCandidate, CoreAudioEndpointState,
    CoreAudioError, CoreAudioPort, CoreAudioTarget, VOLUME_READBACK_EPSILON, read_endpoint_state,
    resolve_proven_endpoints, resolve_target_endpoint, write_mute_verified, write_volume_verified,
};

struct ComGuard {
    uninitialize: bool,
}

impl ComGuard {
    fn init_mta() -> Result<Self, CoreAudioError> {
        // SAFETY: standard per-thread COM initialization; no external pointers.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { uninitialize: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // Caller thread already initialized COM in another apartment mode.
            Ok(Self {
                uninitialize: false,
            })
        } else {
            Err(CoreAudioError::Windows {
                operation: "CoInitializeEx",
                code: hr.0,
            })
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: balances a successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct PropVariantGuard(PROPVARIANT);

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        // SAFETY: owns the PROPVARIANT returned by IPropertyStore::GetValue.
        unsafe {
            let _ = PropVariantClear(&mut self.0);
        }
    }
}

struct WindowsCoreAudio {
    _com: ComGuard,
    enumerator: IMMDeviceEnumerator,
}

impl WindowsCoreAudio {
    fn open() -> Result<Self, CoreAudioError> {
        let com = ComGuard::init_mta()?;
        // SAFETY: COM is initialized on this thread; CLSID selects the system enumerator.
        let enumerator: IMMDeviceEnumerator = unsafe {
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }
        .map_err(|err| CoreAudioError::Windows {
            operation: "CoCreateInstance(MMDeviceEnumerator)",
            code: err.code().0,
        })?;
        Ok(Self {
            _com: com,
            enumerator,
        })
    }

    fn activate_volume(&self, endpoint_id: &str) -> Result<IAudioEndpointVolume, CoreAudioError> {
        let id = HSTRING::from(endpoint_id);
        // SAFETY: enumerator is live on this COM thread and `id` is a valid HSTRING.
        let device =
            unsafe { self.enumerator.GetDevice(&id) }.map_err(|err| CoreAudioError::Windows {
                operation: "IMMDeviceEnumerator::GetDevice",
                code: err.code().0,
            })?;
        // SAFETY: activating IAudioEndpointVolume never opens an audio stream.
        unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.map_err(|err| {
            CoreAudioError::Windows {
                operation: "IMMDevice::Activate(IAudioEndpointVolume)",
                code: err.code().0,
            }
        })
    }
}

fn data_flow(flow: AudioEndpointFlow) -> EDataFlow {
    match flow {
        AudioEndpointFlow::Render => eRender,
        AudioEndpointFlow::Capture => eCapture,
    }
}

fn pwstr_to_string_free(ptr: PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: pointer returned by IMMDevice::GetId is NUL-terminated UTF-16 task memory.
    let result = unsafe { ptr.to_string() }.ok();
    // SAFETY: always release task-allocated memory returned by GetId.
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    result
}

fn read_propvariant_lpwstr(prop: &PROPVARIANT) -> Option<String> {
    // SAFETY: inspect `vt` discriminant before reading the matching union arm.
    unsafe {
        if prop.Anonymous.Anonymous.vt != VT_LPWSTR {
            return None;
        }
        let ptr = prop.Anonymous.Anonymous.Anonymous.pwszVal;
        if ptr.is_null() {
            return None;
        }
        ptr.to_string().ok()
    }
}

impl CoreAudioPort for WindowsCoreAudio {
    fn list_active_endpoints(
        &self,
        flow: AudioEndpointFlow,
    ) -> Result<Vec<CoreAudioEndpointCandidate>, CoreAudioError> {
        // SAFETY: strictly enumerates active endpoints; never calls default-endpoint lookup.
        let collection = unsafe {
            self.enumerator
                .EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE)
        }
        .map_err(|err| CoreAudioError::Windows {
            operation: "IMMDeviceEnumerator::EnumAudioEndpoints",
            code: err.code().0,
        })?;
        let count = unsafe { collection.GetCount() }.map_err(|err| CoreAudioError::Windows {
            operation: "IMMDeviceCollection::GetCount",
            code: err.code().0,
        })?;
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let Ok(device) = (unsafe { collection.Item(index) }) else {
                continue;
            };
            let Ok(raw_id) = (unsafe { device.GetId() }) else {
                continue;
            };
            let Some(endpoint_id) = pwstr_to_string_free(raw_id) else {
                continue;
            };
            let instance_id = (unsafe { device.OpenPropertyStore(STGM_READ) })
                .ok()
                .and_then(|store| {
                    let value = unsafe { store.GetValue(&PKEY_Device_InstanceId) }.ok()?;
                    let guard = PropVariantGuard(value);
                    read_propvariant_lpwstr(&guard.0)
                });
            out.push(CoreAudioEndpointCandidate {
                endpoint_id,
                instance_id,
                is_default_fallback: false,
            });
        }
        Ok(out)
    }

    fn locate_devinst(&self, instance_id: &str) -> Option<u32> {
        let mut wide: Vec<u16> = instance_id.encode_utf16().collect();
        wide.push(0);
        let mut devinst = 0u32;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `devinst` is valid writable storage.
        let status =
            unsafe { CM_Locate_DevNodeW(&mut devinst, wide.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        (status == CR_SUCCESS).then_some(devinst)
    }

    fn parent_devinst(&self, devinst: u32) -> Option<u32> {
        let mut parent = 0u32;
        // SAFETY: `devinst` is a local DEVINST and `parent` is valid writable storage.
        let status = unsafe { CM_Get_Parent(&mut parent, devinst, 0) };
        (status == CR_SUCCESS).then_some(parent)
    }

    fn hardware_ids(&self, devinst: u32) -> Vec<String> {
        let mut words = vec![0u16; 256];
        for _ in 0..2 {
            let mut reg_type = 0u32;
            let mut bytes = (words.len() * 2) as u32;
            // SAFETY: buffer size passed in bytes matches `words`.
            let status = unsafe {
                CM_Get_DevNode_Registry_PropertyW(
                    devinst,
                    CM_DRP_HARDWAREID,
                    &mut reg_type,
                    words.as_mut_ptr().cast(),
                    &mut bytes,
                    0,
                )
            };
            if status == CR_SUCCESS {
                if reg_type != REG_MULTI_SZ
                    || !bytes.is_multiple_of(2)
                    || bytes as usize > words.len() * 2
                {
                    return Vec::new();
                }
                let data = &words[..bytes as usize / 2];
                if !data.ends_with(&[0, 0]) {
                    return Vec::new();
                }
                return data
                    .split(|&word| word == 0)
                    .take_while(|id| !id.is_empty())
                    .filter_map(|id| String::from_utf16(id).ok())
                    .collect();
            }
            if status == CR_BUFFER_SMALL && bytes.is_multiple_of(2) && bytes <= 65_536 {
                words.resize(bytes as usize / 2, 0);
                continue;
            }
            break;
        }
        Vec::new()
    }

    fn get_volume(&self, endpoint_id: &str) -> Result<f32, CoreAudioError> {
        let volume = self.activate_volume(endpoint_id)?;
        // SAFETY: valid IAudioEndpointVolume interface on active COM apartment.
        unsafe { volume.GetMasterVolumeLevelScalar() }.map_err(|err| CoreAudioError::Windows {
            operation: "IAudioEndpointVolume::GetMasterVolumeLevelScalar",
            code: err.code().0,
        })
    }

    fn set_volume(&self, endpoint_id: &str, level: f32) -> Result<(), CoreAudioError> {
        let volume = self.activate_volume(endpoint_id)?;
        // SAFETY: caller validated `level` is finite and within 0.0..=1.0.
        unsafe { volume.SetMasterVolumeLevelScalar(level, null()) }.map_err(|err| {
            CoreAudioError::Windows {
                operation: "IAudioEndpointVolume::SetMasterVolumeLevelScalar",
                code: err.code().0,
            }
        })
    }

    fn get_mute(&self, endpoint_id: &str) -> Result<bool, CoreAudioError> {
        let volume = self.activate_volume(endpoint_id)?;
        // SAFETY: valid IAudioEndpointVolume interface.
        unsafe { volume.GetMute() }
            .map(|muted| muted.as_bool())
            .map_err(|err| CoreAudioError::Windows {
                operation: "IAudioEndpointVolume::GetMute",
                code: err.code().0,
            })
    }

    fn set_mute(&self, endpoint_id: &str, mute: bool) -> Result<(), CoreAudioError> {
        let volume = self.activate_volume(endpoint_id)?;
        // SAFETY: valid IAudioEndpointVolume interface.
        unsafe { volume.SetMute(mute, null()) }.map_err(|err| CoreAudioError::Windows {
            operation: "IAudioEndpointVolume::SetMute",
            code: err.code().0,
        })
    }
}

pub(crate) fn resolve_usb_audio_endpoints(
    model: UsbId,
    flow: AudioEndpointFlow,
) -> Result<Vec<CoreAudioEndpoint>, CoreAudioError> {
    let audio = WindowsCoreAudio::open()?;
    resolve_proven_endpoints(&audio, model, flow)
}

pub(crate) fn resolve_usb_audio_endpoint(
    target: CoreAudioTarget,
) -> Result<CoreAudioEndpoint, CoreAudioError> {
    let audio = WindowsCoreAudio::open()?;
    resolve_target_endpoint(&audio, target)
}

pub(crate) fn read_usb_audio_state(
    endpoint: &CoreAudioEndpoint,
) -> Result<CoreAudioEndpointState, CoreAudioError> {
    let audio = WindowsCoreAudio::open()?;
    read_endpoint_state(&audio, endpoint)
}

pub(crate) fn set_usb_audio_volume(
    endpoint: &CoreAudioEndpoint,
    volume: f32,
) -> Result<f32, CoreAudioError> {
    let audio = WindowsCoreAudio::open()?;
    write_volume_verified(&audio, endpoint, volume, VOLUME_READBACK_EPSILON)
}

pub(crate) fn set_usb_audio_mute(
    endpoint: &CoreAudioEndpoint,
    mute: bool,
) -> Result<bool, CoreAudioError> {
    let audio = WindowsCoreAudio::open()?;
    write_mute_verified(&audio, endpoint, mute)
}
