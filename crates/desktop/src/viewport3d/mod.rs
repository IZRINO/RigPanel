//! Stage 1 prototype: offscreen Direct3D 11 -> GPUI `RenderImage` Straight-BGRA bridge.
//!
//! Strictly isolated from production UI flows until Stage 1 benchmark and memory gates
//! are reviewed (`Issue #47` / ADR 0014). Zero D3D11 resources are created unless a caller
//! explicitly initializes a device or marks a [`ViewportBridge`] dirty.

#[cfg(windows)]
pub mod bridge;
#[cfg(windows)]
pub mod device;
#[cfg(windows)]
pub mod metrics;
#[cfg(windows)]
pub mod pipeline;

#[cfg(all(test, windows))]
mod tests;

#[cfg(windows)]
pub use bridge::{TickMode, ViewportBridge};
#[cfg(windows)]
pub use device::{AdapterInfo, AdapterPreference, D3D11Device, ViewportError};
#[cfg(windows)]
pub use metrics::{FrameTimings, StatSummary, TimingsSummary, current_private_usage_bytes};
#[cfg(windows)]
pub use pipeline::{RenderedFrame, SceneMode, ViewportPipeline, srgb_u8_to_linear};
