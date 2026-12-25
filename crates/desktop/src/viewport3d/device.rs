use std::fmt;

use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_DEVICE_HUNG,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
};
use windows::core::{HRESULT, Interface};

const FEATURE_LEVELS: [D3D_FEATURE_LEVEL; 3] = [
    D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_10_0,
];

/// Locked Stage 1 empirical viewport bounds and staging ring depths.
pub const MAX_HW_WIDTH: u32 = 1280;
pub const MAX_HW_HEIGHT: u32 = 720;
pub const DEFAULT_STAGE_WIDTH: u32 = 960;
pub const DEFAULT_STAGE_HEIGHT: u32 = 480;
pub const HW_RING_DEPTH: usize = 3;

pub const MAX_WARP_WIDTH: u32 = 640;
pub const MAX_WARP_HEIGHT: u32 = 360;
pub const WARP_RING_DEPTH: usize = 2;

/// Clamps requested dimensions preserving aspect ratio (min `1x1`) and selects the
/// locked staging ring depth for hardware vs WARP adapters.
pub fn recommended_viewport_params(
    is_software: bool,
    requested_w: u32,
    requested_h: u32,
) -> (u32, u32, usize) {
    let (max_w, max_h, ring_depth) = if is_software {
        (MAX_WARP_WIDTH, MAX_WARP_HEIGHT, WARP_RING_DEPTH)
    } else {
        (MAX_HW_WIDTH, MAX_HW_HEIGHT, HW_RING_DEPTH)
    };
    let w = requested_w.max(1);
    let h = requested_h.max(1);
    let scale = (max_w as f32 / w as f32)
        .min(max_h as f32 / h as f32)
        .min(1.0);
    let out_w = ((w as f32 * scale).round() as u32).clamp(1, max_w);
    let out_h = ((h as f32 * scale).round() as u32).clamp(1, max_h);
    (out_w, out_h, ring_depth)
}

/// Adapter selection strategy for offscreen D3D11 device creation.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterPreference {
    /// Prefer the first enumerated hardware adapter, falling back to WARP if unavailable.
    HardwareThenWarp,
    /// Force Microsoft Basic Render Driver (WARP) for deterministic software verification.
    Warp,
}

/// Sanitized, model-level DXGI adapter metadata (no instance paths or personal info).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub is_software: bool,
    pub dedicated_video_memory_bytes: u64,
    pub feature_level: D3D_FEATURE_LEVEL,
}

#[allow(dead_code)]
impl AdapterInfo {
    pub fn feature_level_label(&self) -> &'static str {
        match self.feature_level {
            D3D_FEATURE_LEVEL_11_0 => "11_0",
            D3D_FEATURE_LEVEL_10_1 => "10_1",
            D3D_FEATURE_LEVEL_10_0 => "10_0",
            _ => "other",
        }
    }
}

/// Errors emitted by the offscreen D3D11 bridge and renderer.
#[derive(Debug, Clone)]
pub enum ViewportError {
    InvalidConfig(&'static str),
    DeviceLost {
        op: &'static str,
        hresult: i32,
        reason: &'static str,
    },
    ShaderCompile {
        stage: &'static str,
        message: String,
    },
    Dx {
        op: &'static str,
        hresult: i32,
        message: String,
    },
}

impl fmt::Display for ViewportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid viewport config: {msg}"),
            Self::DeviceLost {
                op,
                hresult,
                reason,
            } => {
                write!(
                    f,
                    "D3D11 device lost during {op}: {reason} (0x{hresult:08x})"
                )
            }
            Self::ShaderCompile { stage, message } => {
                write!(f, "HLSL {stage} compile failed: {message}")
            }
            Self::Dx {
                op,
                hresult,
                message,
            } => {
                write!(f, "D3D11 error during {op} (0x{hresult:08x}): {message}")
            }
        }
    }
}

impl std::error::Error for ViewportError {}

/// Returns `true` when `hr` indicates the D3D11 device must be torn down and recreated.
pub fn is_device_lost_hr(hr: HRESULT) -> bool {
    matches!(
        hr,
        DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

pub fn device_lost_reason(hr: HRESULT) -> &'static str {
    match hr {
        DXGI_ERROR_DEVICE_REMOVED => "DXGI_ERROR_DEVICE_REMOVED",
        DXGI_ERROR_DEVICE_RESET => "DXGI_ERROR_DEVICE_RESET",
        DXGI_ERROR_DEVICE_HUNG => "DXGI_ERROR_DEVICE_HUNG",
        DXGI_ERROR_DRIVER_INTERNAL_ERROR => "DXGI_ERROR_DRIVER_INTERNAL_ERROR",
        _ => "DXGI_DEVICE_ERROR",
    }
}

pub fn classify_dx_error(op: &'static str, err: windows::core::Error) -> ViewportError {
    let hr = err.code();
    if is_device_lost_hr(hr) {
        ViewportError::DeviceLost {
            op,
            hresult: hr.0,
            reason: device_lost_reason(hr),
        }
    } else {
        ViewportError::Dx {
            op,
            hresult: hr.0,
            message: err.message().to_string(),
        }
    }
}

/// Owned D3D11 device, immediate context, and sanitized adapter metadata.
pub struct D3D11Device {
    #[allow(dead_code)]
    preference: AdapterPreference,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    adapter_info: AdapterInfo,
}

#[allow(dead_code)]
impl D3D11Device {
    pub fn create(preference: AdapterPreference) -> Result<Self, ViewportError> {
        let (device, context, adapter_info) = match preference {
            AdapterPreference::HardwareThenWarp => create_hardware_or_warp()?,
            AdapterPreference::Warp => create_warp_device()?,
        };
        Ok(Self {
            preference,
            device,
            context,
            adapter_info,
        })
    }

    pub fn preference(&self) -> AdapterPreference {
        self.preference
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub fn adapter_info(&self) -> &AdapterInfo {
        &self.adapter_info
    }

    /// Checks `ID3D11Device::GetDeviceRemovedReason` for removed/reset/hung states.
    pub fn check_device_status(&self) -> Result<(), ViewportError> {
        if let Err(err) = unsafe { self.device.GetDeviceRemovedReason() } {
            let hr = err.code();
            if is_device_lost_hr(hr) {
                return Err(ViewportError::DeviceLost {
                    op: "GetDeviceRemovedReason",
                    hresult: hr.0,
                    reason: device_lost_reason(hr),
                });
            }
            return Err(classify_dx_error("GetDeviceRemovedReason", err));
        }
        Ok(())
    }

    /// Releases the current device/context and recreates them with the same preference.
    pub fn reset(&mut self) -> Result<(), ViewportError> {
        let recreated = Self::create(self.preference)?;
        *self = recreated;
        Ok(())
    }
}

fn create_hardware_or_warp()
-> Result<(ID3D11Device, ID3D11DeviceContext, AdapterInfo), ViewportError> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| classify_dx_error("CreateDXGIFactory1", e))?;

    let mut index = 0u32;
    while let Ok(adapter1) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        let Ok(desc) = (unsafe { adapter1.GetDesc1() }) else {
            continue;
        };
        let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        if is_software {
            continue;
        }
        let Ok(adapter) = adapter1.cast::<IDXGIAdapter>() else {
            continue;
        };
        if let Ok((device, context, feature_level)) =
            create_device_for_adapter(Some(&adapter), D3D_DRIVER_TYPE_UNKNOWN)
        {
            let info = adapter_info_from_desc(&desc, is_software, feature_level);
            return Ok((device, context, info));
        }
    }

    create_warp_device()
}

fn create_warp_device() -> Result<(ID3D11Device, ID3D11DeviceContext, AdapterInfo), ViewportError> {
    let (device, context, feature_level) = create_device_for_adapter(None, D3D_DRIVER_TYPE_WARP)?;
    let info = query_device_adapter_info(&device, feature_level)?;
    Ok((device, context, info))
}

fn create_device_for_adapter(
    adapter: Option<&IDXGIAdapter>,
    driver_type: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext, D3D_FEATURE_LEVEL), ViewportError> {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut feature_level = D3D_FEATURE_LEVEL_10_0;

    unsafe {
        D3D11CreateDevice(
            adapter,
            driver_type,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&FEATURE_LEVELS),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut feature_level),
            Some(&mut context),
        )
    }
    .map_err(|e| classify_dx_error("D3D11CreateDevice", e))?;

    let device = device.ok_or(ViewportError::Dx {
        op: "D3D11CreateDevice",
        hresult: -1,
        message: "returned null ID3D11Device".to_string(),
    })?;
    let context = context.ok_or(ViewportError::Dx {
        op: "D3D11CreateDevice",
        hresult: -1,
        message: "returned null ID3D11DeviceContext".to_string(),
    })?;
    Ok((device, context, feature_level))
}

fn query_device_adapter_info(
    device: &ID3D11Device,
    feature_level: D3D_FEATURE_LEVEL,
) -> Result<AdapterInfo, ViewportError> {
    let dxgi_device: IDXGIDevice = device
        .cast()
        .map_err(|e| classify_dx_error("cast IDXGIDevice", e))?;
    let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter() }
        .map_err(|e| classify_dx_error("IDXGIDevice::GetAdapter", e))?;
    let adapter1: IDXGIAdapter1 = adapter
        .cast()
        .map_err(|e| classify_dx_error("cast IDXGIAdapter1", e))?;
    let desc = unsafe { adapter1.GetDesc1() }
        .map_err(|e| classify_dx_error("IDXGIAdapter1::GetDesc1", e))?;
    let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
    Ok(adapter_info_from_desc(&desc, is_software, feature_level))
}

fn adapter_info_from_desc(
    desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
    is_software: bool,
    feature_level: D3D_FEATURE_LEVEL,
) -> AdapterInfo {
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let description: String = String::from_utf16_lossy(&desc.Description[..end])
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    AdapterInfo {
        description,
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        is_software,
        dedicated_video_memory_bytes: desc.DedicatedVideoMemory as u64,
        feature_level,
    }
}
