use std::sync::Arc;

use gpui_kit::RenderImage;

use crate::viewport3d::device::{AdapterInfo, AdapterPreference, D3D11Device, ViewportError};
use crate::viewport3d::metrics::FrameTimings;
use crate::viewport3d::pipeline::{SceneMode, ViewportPipeline};

/// Readback scheduling strategy for [`ViewportBridge::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickMode {
    /// Reads back the oldest completed staging slot once the ring is primed.
    Pipelined,
    /// Maps the slot written on the current frame immediately (zero-lag discrete updates/tests).
    Synchronous,
}

struct GpuRuntime {
    device: D3D11Device,
    pipeline: ViewportPipeline,
}

/// Lifecycle controller wrapping offscreen D3D11 rendering and GPUI `RenderImage` swapping.
///
/// Guarantees:
/// - No D3D11 resources are allocated on construction.
/// - When `!dirty`, [`Self::tick`] submits **0** draw calls (`frames_rendered` unchanged).
/// - Every replaced or released `Arc<RenderImage>` is passed to caller `on_drop` so GPUI
///   can invoke `window.drop_image` / `cx.drop_image`.
pub struct ViewportBridge {
    preference: AdapterPreference,
    width: u32,
    height: u32,
    ring_depth: usize,
    dirty: bool,
    gpu_active: bool,
    frames_rendered: u64,
    current_frame: Option<Arc<RenderImage>>,
    runtime: Option<GpuRuntime>,
}

impl ViewportBridge {
    pub fn new(preference: AdapterPreference, width: u32, height: u32, ring_depth: usize) -> Self {
        Self {
            preference,
            width,
            height,
            ring_depth,
            dirty: false,
            gpu_active: false,
            frames_rendered: 0,
            current_frame: None,
            runtime: None,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn is_gpu_active(&self) -> bool {
        self.gpu_active
    }

    pub fn frames_rendered(&self) -> u64 {
        self.frames_rendered
    }

    pub fn current_frame(&self) -> Option<&Arc<RenderImage>> {
        self.current_frame.as_ref()
    }

    pub fn adapter_info(&self) -> Option<&AdapterInfo> {
        self.runtime.as_ref().map(|rt| rt.device.adapter_info())
    }

    pub fn sample_count(&self) -> Option<u32> {
        self.runtime.as_ref().map(|rt| rt.pipeline.sample_count())
    }

    /// Lazily creates the D3D11 device and two-pass pipeline if not currently active.
    pub fn ensure_gpu(&mut self) -> Result<(), ViewportError> {
        if self.runtime.is_some() {
            return Ok(());
        }
        let device = D3D11Device::create(self.preference)?;
        let pipeline = ViewportPipeline::new(&device, self.width, self.height, self.ring_depth)?;
        self.runtime = Some(GpuRuntime { device, pipeline });
        self.gpu_active = true;
        Ok(())
    }

    /// Renders a single frame if `dirty`. Returns `Ok(None)` without touching D3D11 when idle.
    pub fn tick(
        &mut self,
        scene: SceneMode,
        mode: TickMode,
        on_drop: impl FnOnce(Arc<RenderImage>),
    ) -> Result<Option<FrameTimings>, ViewportError> {
        if !self.dirty {
            return Ok(None);
        }

        self.ensure_gpu()?;
        let sync_readback = mode == TickMode::Synchronous;

        let outcome = {
            let rt = self.runtime.as_mut().expect("ensure_gpu populated runtime");
            rt.pipeline.render_frame(&rt.device, scene, sync_readback)
        };

        let rendered = match outcome {
            Ok(rendered) => rendered,
            Err(ViewportError::DeviceLost { .. }) => {
                self.runtime = None;
                self.gpu_active = false;
                self.ensure_gpu()?;
                let rt = self.runtime.as_mut().expect("ensure_gpu rebuilt runtime");
                rt.pipeline.render_frame(&rt.device, scene, sync_readback)?
            }
            Err(err) => return Err(err),
        };

        self.dirty = false;
        self.frames_rendered += 1;

        if let Some(new_image) = rendered.image
            && let Some(old_image) = self.current_frame.replace(new_image)
        {
            on_drop(old_image);
        }
        Ok(Some(rendered.timings))
    }

    /// Drops all D3D11 resources and releases `current_frame` via `on_drop`.
    /// The next [`Self::mark_dirty`] + [`Self::tick`] lazily recreates the runtime.
    pub fn release_gpu_resources(&mut self, on_drop: impl FnOnce(Arc<RenderImage>)) {
        self.runtime = None;
        self.gpu_active = false;
        self.dirty = false;
        if let Some(old_image) = self.current_frame.take() {
            on_drop(old_image);
        }
    }

    /// Tears down and recreates the underlying D3D11 device and pipeline, dropping any old frame.
    pub fn reset_device(
        &mut self,
        on_drop: impl FnOnce(Arc<RenderImage>),
    ) -> Result<(), ViewportError> {
        if let Some(old_image) = self.current_frame.take() {
            on_drop(old_image);
        }
        match self.runtime.as_mut() {
            Some(rt) => {
                rt.device.reset()?;
                rt.pipeline =
                    ViewportPipeline::new(&rt.device, self.width, self.height, self.ring_depth)?;
                self.gpu_active = true;
            }
            None => {
                self.ensure_gpu()?;
            }
        }
        Ok(())
    }
}
