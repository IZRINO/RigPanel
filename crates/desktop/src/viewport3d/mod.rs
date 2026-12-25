//! Offscreen Direct3D 11 Metallic-Roughness PBR + Procedural Studio IBL + AgX -> GPUI
//! `RenderImage` Straight-BGRA bridge (`Issue #47` / ADR 0014).
//!
//! Zero D3D11 resources are created unless a caller explicitly initializes a device or
//! marks a [`ViewportBridge`] dirty.

#[cfg(windows)]
pub mod bridge;
#[cfg(windows)]
pub mod camera;
#[cfg(windows)]
pub mod device;
#[cfg(windows)]
pub mod metrics;
#[cfg(windows)]
pub mod picking;
#[cfg(windows)]
pub mod pipeline;
#[cfg(windows)]
pub mod scene;

#[cfg(all(test, windows))]
mod tests;

#[cfg(windows)]
#[allow(unused_imports)]
pub use bridge::{TickMode, ViewportBridge};
#[cfg(windows)]
#[allow(unused_imports)]
pub use camera::{CameraPose, CameraPreset, OrbitCamera};
#[cfg(windows)]
#[allow(unused_imports)]
pub use device::{
    AdapterInfo, AdapterPreference, D3D11Device, DEFAULT_STAGE_HEIGHT, DEFAULT_STAGE_WIDTH,
    HW_RING_DEPTH, MAX_HW_HEIGHT, MAX_HW_WIDTH, MAX_WARP_HEIGHT, MAX_WARP_WIDTH, ViewportError,
    WARP_RING_DEPTH, recommended_viewport_params,
};
#[cfg(windows)]
#[allow(unused_imports)]
pub use metrics::{FrameTimings, StatSummary, TimingsSummary, current_private_usage_bytes};
#[cfg(windows)]
#[allow(unused_imports)]
pub use picking::{HotspotVolume, Ray, pick_hotspot, ray_sphere_distance, screen_uv_to_ray};
#[cfg(windows)]
#[allow(unused_imports)]
pub use pipeline::{RenderedFrame, SceneMode, ViewportPipeline, srgb_u8_to_linear};
#[cfg(windows)]
#[allow(unused_imports)]
pub use scene::{
    DecodedTexture, LoadedScene, ResolvedHotspot, SceneError, SceneMaterial, ScenePrimitive,
    load_glb_bytes,
};
