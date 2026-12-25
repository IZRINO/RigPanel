use std::sync::Arc;

use gpui_kit::RenderImage;

use crate::viewport3d::device::{
    AdapterInfo, AdapterPreference, D3D11Device, ViewportError, recommended_viewport_params,
};
use crate::viewport3d::metrics::FrameTimings;
use crate::viewport3d::pipeline::{SceneMode, ViewportPipeline};
use crate::viewport3d::scene::LoadedScene;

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
/// - Uploaded [`LoadedScene`] data is retained on CPU so `DEVICE_REMOVED` / `DEVICE_RESET`
///   recovery automatically re-uploads geometry and textures.
pub struct ViewportBridge {
    preference: AdapterPreference,
    requested_width: u32,
    requested_height: u32,
    ring_depth: usize,
    enforce_adapter_caps: bool,
    active_width: u32,
    active_height: u32,
    active_ring_depth: usize,
    dirty: bool,
    gpu_active: bool,
    frames_rendered: u64,
    current_frame: Option<Arc<RenderImage>>,
    scene: Option<Arc<LoadedScene>>,
    runtime: Option<GpuRuntime>,
}

#[allow(dead_code)]
impl ViewportBridge {
    /// Creates a bridge using explicit dimensions and ring depth (used by benchmarks and tests).
    pub fn new(preference: AdapterPreference, width: u32, height: u32, ring_depth: usize) -> Self {
        Self {
            preference,
            requested_width: width,
            requested_height: height,
            ring_depth,
            enforce_adapter_caps: false,
            active_width: width,
            active_height: height,
            active_ring_depth: ring_depth,
            dirty: false,
            gpu_active: false,
            frames_rendered: 0,
            current_frame: None,
            scene: None,
            runtime: None,
        }
    }

    /// Creates a production UI bridge that enforces the locked Stage 1 adapter caps
    /// (`HW <= 1280x720 ring=3`, `WARP <= 640x360 ring=2`) upon device initialization.
    pub fn new_capped(preference: AdapterPreference, width: u32, height: u32) -> Self {
        Self {
            preference,
            requested_width: width,
            requested_height: height,
            ring_depth: 0,
            enforce_adapter_caps: true,
            active_width: width,
            active_height: height,
            active_ring_depth: 0,
            dirty: false,
            gpu_active: false,
            frames_rendered: 0,
            current_frame: None,
            scene: None,
            runtime: None,
        }
    }

    /// Attaches a decoded GLB scene to be uploaded lazily and re-uploaded on device reset.
    pub fn set_scene(&mut self, scene: Option<Arc<LoadedScene>>) -> Result<(), ViewportError> {
        self.scene = scene;
        if let Some(rt) = self.runtime.as_mut() {
            match &self.scene {
                Some(loaded) => rt.pipeline.upload_scene(&rt.device, loaded)?,
                None => rt.pipeline.clear_scene(),
            }
        }
        self.dirty = self.scene.is_some();
        Ok(())
    }

    pub fn scene(&self) -> Option<&Arc<LoadedScene>> {
        self.scene.as_ref()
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

    pub fn active_dimensions(&self) -> (u32, u32) {
        (self.active_width, self.active_height)
    }

    pub fn active_ring_depth(&self) -> usize {
        self.active_ring_depth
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
        let (width, height, ring_depth) = if self.enforce_adapter_caps {
            recommended_viewport_params(
                device.adapter_info().is_software,
                self.requested_width,
                self.requested_height,
            )
        } else {
            (self.requested_width, self.requested_height, self.ring_depth)
        };
        let mut pipeline = ViewportPipeline::new(&device, width, height, ring_depth)?;
        if let Some(scene) = &self.scene {
            pipeline.upload_scene(&device, scene)?;
        }
        self.active_width = width;
        self.active_height = height;
        self.active_ring_depth = ring_depth;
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

        let (rendered, recovered_device_lost) = match outcome {
            Ok(rendered) => (rendered, false),
            Err(ViewportError::DeviceLost { .. }) => {
                self.runtime = None;
                self.gpu_active = false;
                self.ensure_gpu()?;
                let rt = self.runtime.as_mut().expect("ensure_gpu rebuilt runtime");
                (
                    rt.pipeline.render_frame(&rt.device, scene, sync_readback)?,
                    true,
                )
            }
            Err(err) => return Err(err),
        };

        // Keep dirty if DeviceLost recovery primed a pipelined ring without yielding a frame.
        self.dirty = recovered_device_lost && rendered.image.is_none();
        self.frames_rendered += 1;

        if let Some(new_image) = rendered.image
            && let Some(old_image) = self.current_frame.replace(new_image)
        {
            on_drop(old_image);
        }
        Ok(Some(rendered.timings))
    }

    /// Drops all D3D11 resources and releases `current_frame` via `on_drop`.
    /// Retains CPU `scene` so the next [`Self::mark_dirty`] + [`Self::tick`] lazily restores it.
    pub fn release_gpu_resources(&mut self, on_drop: impl FnOnce(Arc<RenderImage>)) {
        self.runtime = None;
        self.gpu_active = false;
        self.dirty = false;
        if let Some(old_image) = self.current_frame.take() {
            on_drop(old_image);
        }
    }

    /// Tears down the existing runtime BEFORE rebuilding so a failed rebuild never retains
    /// a stale pipeline bound to a replaced device.
    pub fn reset_device(
        &mut self,
        on_drop: impl FnOnce(Arc<RenderImage>),
    ) -> Result<(), ViewportError> {
        if let Some(old_image) = self.current_frame.take() {
            on_drop(old_image);
        }
        self.runtime = None;
        self.gpu_active = false;
        self.ensure_gpu()
    }
}
