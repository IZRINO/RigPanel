#![allow(dead_code)]

use std::ffi::c_void;
use std::time::Instant;

/// Per-frame segmented timings for the Stage 1 offscreen D3D11 -> GPUI bridge.
///
/// CPU timings measure wall-clock submission/readback overhead on the calling thread.
/// GPU timings (when present) come from completed `ID3D11Query` timestamp disjoint pairs
/// polled with `D3D11_ASYNC_GETDATA_DONOTFLUSH`.
#[derive(Debug, Clone, Default)]
pub struct FrameTimings {
    pub pass1_draw_ms: f64,
    pub pass2_resolve_ms: f64,
    pub copy_to_staging_ms: f64,
    pub map_and_cpu_copy_ms: f64,
    pub render_image_wrap_ms: f64,
    pub total_bridge_ms: f64,
    pub gpu_pass1_ms: Option<f64>,
    pub gpu_pass2_ms: Option<f64>,
    pub gpu_copy_ms: Option<f64>,
    pub gpu_total_ms: Option<f64>,
    pub readback_produced_frame: bool,
}

/// Elapsed millisecond helper.
pub struct Stopwatch(Instant);

impl Stopwatch {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    pub fn elapsed_ms(&self) -> f64 {
        self.0.elapsed().as_secs_f64() * 1000.0
    }
}

/// Summary percentiles for a single timing series (milliseconds).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StatSummary {
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
}

impl StatSummary {
    pub fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let idx = |q: f64| -> usize { ((sorted.len() - 1) as f64 * q).round() as usize };
        Self {
            p50: sorted[idx(0.50)],
            p95: sorted[idx(0.95)],
            max: sorted[sorted.len() - 1],
        }
    }
}

/// Aggregated p50 / p95 / max metrics across a benchmark run.
#[derive(Debug, Clone, Default)]
pub struct TimingsSummary {
    pub frames: usize,
    pub gpu_sample_count: usize,
    pub pass1_draw: StatSummary,
    pub pass2_resolve: StatSummary,
    pub copy_to_staging: StatSummary,
    pub map_and_cpu_copy: StatSummary,
    pub render_image_wrap: StatSummary,
    pub total_bridge: StatSummary,
    pub gpu_pass1: Option<StatSummary>,
    pub gpu_pass2: Option<StatSummary>,
    pub gpu_copy: Option<StatSummary>,
    pub gpu_total: Option<StatSummary>,
}

impl TimingsSummary {
    pub fn from_frames(frames: &[FrameTimings]) -> Self {
        let pass1: Vec<f64> = frames.iter().map(|f| f.pass1_draw_ms).collect();
        let pass2: Vec<f64> = frames.iter().map(|f| f.pass2_resolve_ms).collect();
        let copy: Vec<f64> = frames.iter().map(|f| f.copy_to_staging_ms).collect();
        let map: Vec<f64> = frames.iter().map(|f| f.map_and_cpu_copy_ms).collect();
        let wrap: Vec<f64> = frames.iter().map(|f| f.render_image_wrap_ms).collect();
        let total: Vec<f64> = frames.iter().map(|f| f.total_bridge_ms).collect();

        let gpu_p1: Vec<f64> = frames.iter().filter_map(|f| f.gpu_pass1_ms).collect();
        let gpu_p2: Vec<f64> = frames.iter().filter_map(|f| f.gpu_pass2_ms).collect();
        let gpu_cp: Vec<f64> = frames.iter().filter_map(|f| f.gpu_copy_ms).collect();
        let gpu_tot: Vec<f64> = frames.iter().filter_map(|f| f.gpu_total_ms).collect();
        let gpu_sample_count = gpu_tot.len();

        let opt = |v: Vec<f64>| {
            if v.is_empty() {
                None
            } else {
                Some(StatSummary::from_samples(&v))
            }
        };

        Self {
            frames: frames.len(),
            gpu_sample_count,
            pass1_draw: StatSummary::from_samples(&pass1),
            pass2_resolve: StatSummary::from_samples(&pass2),
            copy_to_staging: StatSummary::from_samples(&copy),
            map_and_cpu_copy: StatSummary::from_samples(&map),
            render_image_wrap: StatSummary::from_samples(&wrap),
            total_bridge: StatSummary::from_samples(&total),
            gpu_pass1: opt(gpu_p1),
            gpu_pass2: opt(gpu_p2),
            gpu_copy: opt(gpu_cp),
            gpu_total: opt(gpu_tot),
        }
    }
}

/// Queries the current process's committed private bytes via `K32GetProcessMemoryInfo`.
pub fn current_private_usage_bytes() -> Result<usize, crate::viewport3d::ViewportError> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };

    let raw_handle: *mut c_void =
        unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            HANDLE(raw_handle),
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if !ok.as_bool() {
        return Err(crate::viewport3d::ViewportError::Dx {
            op: "K32GetProcessMemoryInfo",
            hresult: -1,
            message: "returned FALSE".to_string(),
        });
    }
    Ok(counters.PrivateUsage)
}
