//! Seam 2: Offscreen premultiplied BGRA rasterizer using DirectWrite grayscale glyph analysis
//! (`DWRITE_TEXTURE_ALIASED_1x1`) + CPU anti-aliased vector silhouettes and haloed charging bolt.
//!
//! Strict Alpha Contract: every pixel in [`PremultipliedSurface`] is `[B, G, R, A]` with
//! `b <= a && g <= a && r <= a`. This buffer is strictly isolated from GPUI `RenderImage`
//! straight (non-premultiplied) BGRA buffers. Transparent padding uses `[0, 0, 0, 1]`
//! (`1/255` alpha floor) so the entire strip rectangle receives pointer hit-testing.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, RECT, S_OK};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION,
    DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_RENDERING_MODE_ALIASED,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_STRIKETHROUGH, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWRITE_TEXTURE_ALIASED_1x1, DWRITE_UNDERLINE, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFontCollection,
    IDWritePixelSnapping, IDWritePixelSnapping_Vtbl, IDWriteTextFormat, IDWriteTextLayout,
    IDWriteTextRenderer, IDWriteTextRenderer_Vtbl,
};
use windows::core::{
    BOOL, GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, Interface, Result as WinResult,
};

use super::controller::{
    CollapseMode, ProjectedEntry, StripProjection, format_age, format_voltage,
};
use super::layout::{Fonts, STRIP_FONT_LOGICAL_PX};
use super::model::{DeviceIconKind, Rect, Rgb, WidgetPalette, scale_f32, scale_px};

/// Minimum alpha written to transparent background padding for full-rectangle pointer hit-testing.
pub const HIT_TEST_ALPHA_FLOOR: u8 = 1;
/// Maximum number of cached grayscale text masks kept in memory.
pub const MAX_GLYPH_CACHE_ENTRIES: usize = 64;
/// Preferred monospace/telemetry font order (with graceful fallback on Win10).
const TELEMETRY_FONT_CANDIDATES: &[&str] = &["Martian Mono", "Segoe UI Variable Text", "Segoe UI"];
/// Preferred UI text font order for device names and badges in flyout cards.
const UI_FONT_CANDIDATES: &[&str] = &["Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI"];

/// Strict **premultiplied BGRA** (`[B, G, R, A]`, `b <= a && g <= a && r <= a`) pixel surface.
#[derive(Clone, Debug, Default)]
pub struct PremultipliedSurface {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl PremultipliedSurface {
    /// Allocates or resizes and fills with the `[0, 0, 0, 1]` hit-test alpha floor.
    pub fn clear_with_floor(&mut self, width: u32, height: u32, alpha_floor: u8) {
        self.width = width;
        self.height = height;
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        self.pixels.resize(len, 0);
        for px in self.pixels.as_chunks_mut::<4>().0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = alpha_floor;
        }
    }

    /// Returns true iff buffer length matches dimensions and every pixel satisfies `B, G, R <= A`.
    #[cfg(test)]
    pub fn is_premultiplied(&self) -> bool {
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        if self.pixels.len() != expected {
            return false;
        }
        self.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3])
    }

    /// Computes a fast FNV-1a 64-bit digest over the pixel buffer for dirty-frame detection.
    pub fn digest(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in &self.pixels {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    /// Drops pixel backing memory completely (`capacity() == 0`).
    pub fn release(&mut self) {
        self.width = 0;
        self.height = 0;
        self.pixels = Vec::new();
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, coverage: u8) {
        if coverage == 0 || x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        premultiply_over(
            (&mut self.pixels[idx..idx + 4]).try_into().unwrap(),
            color.r,
            color.g,
            color.b,
            coverage,
        );
    }

    #[inline]
    fn set_opaque_pixel(&mut self, x: i32, y: i32, color: Rgb) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[idx] = color.b;
        self.pixels[idx + 1] = color.g;
        self.pixels[idx + 2] = color.r;
        self.pixels[idx + 3] = 255;
    }

    #[inline]
    fn clear_pixel(&mut self, x: i32, y: i32, alpha: u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[idx] = 0;
        self.pixels[idx + 1] = 0;
        self.pixels[idx + 2] = 0;
        self.pixels[idx + 3] = alpha;
    }
}

/// Premultiplied Porter-Duff `source-over` preserving `b <= a && g <= a && r <= a` strictly.
#[inline]
pub fn premultiply_over(dst: &mut [u8; 4], sr: u8, sg: u8, sb: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst[0] = sb;
        dst[1] = sg;
        dst[2] = sr;
        dst[3] = 255;
        return;
    }
    let a_s = u32::from(sa);
    let inv_a = 255 - a_s;
    let p_r = (u32::from(sr) * a_s + 127) / 255;
    let p_g = (u32::from(sg) * a_s + 127) / 255;
    let p_b = (u32::from(sb) * a_s + 127) / 255;
    let d_b = u32::from(dst[0]);
    let d_g = u32::from(dst[1]);
    let d_r = u32::from(dst[2]);
    let d_a = u32::from(dst[3]);

    let out_a = (a_s + (d_a * inv_a + 127) / 255).min(255);
    let out_b = (p_b + (d_b * inv_a + 127) / 255).min(out_a);
    let out_g = (p_g + (d_g * inv_a + 127) / 255).min(out_a);
    let out_r = (p_r + (d_r * inv_a + 127) / 255).min(out_a);

    dst[0] = out_b as u8;
    dst[1] = out_g as u8;
    dst[2] = out_r as u8;
    dst[3] = out_a as u8;
}

/// Applies gamma/contrast enhancement to raw DirectWrite grayscale coverage.
#[inline]
fn enhance_alpha(raw: u8, light_on_dark: bool) -> u8 {
    if raw == 0 || raw == 255 {
        return raw;
    }
    let v = f32::from(raw) / 255.0;
    let adjusted = if light_on_dark {
        // Gentle boost prevents thin strokes on dark taskbars from looking fragile.
        v.powf(0.86)
    } else {
        // Slight contrast tightening keeps dark ink crisp on light taskbars.
        (v.powf(1.06) * 1.04).min(1.0)
    };
    (adjusted * 255.0).round().clamp(0.0, 255.0) as u8
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GlyphMaskKey {
    text: String,
    px_size_milli: u32,
    weight: i32,
    mono: bool,
    light_on_dark: bool,
}

#[derive(Clone, Debug)]
struct GlyphMask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

struct MaskCanvas {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
    scratch: Vec<u8>,
    light_on_dark: bool,
}

impl MaskCanvas {
    fn new(width: u32, height: u32, light_on_dark: bool) -> Self {
        let len = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            alpha: vec![0u8; len],
            scratch: Vec::new(),
            light_on_dark,
        }
    }

    fn composite_alpha_texture(&mut self, bounds: &RECT, values: &[u8]) {
        let tw = bounds.right.saturating_sub(bounds.left);
        let th = bounds.bottom.saturating_sub(bounds.top);
        if tw <= 0 || th <= 0 {
            return;
        }
        let tw_u = tw as usize;
        for row in 0..th {
            let dy = bounds.top + row;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for col in 0..tw {
                let dx = bounds.left + col;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let src_idx = (row as usize) * tw_u + (col as usize);
                if src_idx >= values.len() {
                    continue;
                }
                let sa = enhance_alpha(values[src_idx], self.light_on_dark);
                if sa == 0 {
                    continue;
                }
                let dst_idx = (dy as usize) * (self.width as usize) + (dx as usize);
                let prev = u32::from(self.alpha[dst_idx]);
                let next = u32::from(sa);
                // Screen-style alpha accumulation for overlapping glyph bounds.
                self.alpha[dst_idx] = (prev + next - (prev * next + 127) / 255).min(255) as u8;
            }
        }
    }
}

#[repr(C)]
struct AlphaGlyphRenderer {
    vtbl: *const IDWriteTextRenderer_Vtbl,
    refs: AtomicU32,
    factory: IDWriteFactory,
    factory2: Option<IDWriteFactory2>,
}

static ALPHA_GLYPH_RENDERER_VTBL: IDWriteTextRenderer_Vtbl = IDWriteTextRenderer_Vtbl {
    base__: IDWritePixelSnapping_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: renderer_query_interface,
            AddRef: renderer_add_ref,
            Release: renderer_release,
        },
        IsPixelSnappingDisabled: renderer_is_pixel_snapping_disabled,
        GetCurrentTransform: renderer_get_current_transform,
        GetPixelsPerDip: renderer_get_pixels_per_dip,
    },
    DrawGlyphRun: renderer_draw_glyph_run,
    DrawUnderline: renderer_draw_underline,
    DrawStrikethrough: renderer_draw_strikethrough,
    DrawInlineObject: renderer_draw_inline_object,
};

impl AlphaGlyphRenderer {
    fn into_interface(
        factory: IDWriteFactory,
        factory2: Option<IDWriteFactory2>,
    ) -> IDWriteTextRenderer {
        let raw = Box::into_raw(Box::new(Self {
            vtbl: &ALPHA_GLYPH_RENDERER_VTBL,
            refs: AtomicU32::new(1),
            factory,
            factory2,
        }));
        unsafe { IDWriteTextRenderer::from_raw(raw.cast()) }
    }
}

unsafe extern "system" fn renderer_query_interface(
    this: *mut core::ffi::c_void,
    iid: *const GUID,
    interface: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let riid = unsafe { *iid };
    if riid == IUnknown::IID
        || riid == IDWritePixelSnapping::IID
        || riid == IDWriteTextRenderer::IID
    {
        unsafe {
            *interface = this;
            renderer_add_ref(this);
        }
        S_OK
    } else {
        unsafe { *interface = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn renderer_add_ref(this: *mut core::ffi::c_void) -> u32 {
    let me = unsafe { &*(this.cast::<AlphaGlyphRenderer>()) };
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn renderer_release(this: *mut core::ffi::c_void) -> u32 {
    let me = unsafe { &*(this.cast::<AlphaGlyphRenderer>()) };
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this.cast::<AlphaGlyphRenderer>())) };
    }
    prev - 1
}

unsafe extern "system" fn renderer_is_pixel_snapping_disabled(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    is_disabled: *mut BOOL,
) -> HRESULT {
    if is_disabled.is_null() {
        return E_POINTER;
    }
    unsafe { *is_disabled = BOOL(0) };
    S_OK
}

unsafe extern "system" fn renderer_get_current_transform(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    transform: *mut DWRITE_MATRIX,
) -> HRESULT {
    if transform.is_null() {
        return E_POINTER;
    }
    unsafe {
        *transform = DWRITE_MATRIX {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            dx: 0.0,
            dy: 0.0,
        };
    }
    S_OK
}

unsafe extern "system" fn renderer_get_pixels_per_dip(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    pixels_per_dip: *mut f32,
) -> HRESULT {
    if pixels_per_dip.is_null() {
        return E_POINTER;
    }
    unsafe { *pixels_per_dip = 1.0 };
    S_OK
}

unsafe extern "system" fn renderer_draw_glyph_run(
    this: *mut core::ffi::c_void,
    client_drawing_context: *const core::ffi::c_void,
    baseline_origin_x: f32,
    baseline_origin_y: f32,
    measuring_mode: DWRITE_MEASURING_MODE,
    glyph_run: *const DWRITE_GLYPH_RUN,
    _glyph_run_description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
    _client_drawing_effect: *mut core::ffi::c_void,
) -> HRESULT {
    if glyph_run.is_null() || client_drawing_context.is_null() {
        return S_OK;
    }
    let me = unsafe { &*(this.cast::<AlphaGlyphRenderer>()) };
    let canvas = unsafe { &mut *(client_drawing_context as *mut MaskCanvas) };
    // Prefer IDWriteFactory2 grayscale anti-aliased analysis for crisp 8-bit coverage.
    let analysis = unsafe {
        if let Some(f2) = &me.factory2 {
            f2.CreateGlyphRunAnalysis(
                glyph_run,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                measuring_mode,
                DWRITE_GRID_FIT_MODE_DEFAULT,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                baseline_origin_x,
                baseline_origin_y,
            )
        } else {
            me.factory.CreateGlyphRunAnalysis(
                glyph_run,
                1.0,
                None,
                DWRITE_RENDERING_MODE_ALIASED,
                measuring_mode,
                baseline_origin_x,
                baseline_origin_y,
            )
        }
    };
    let analysis = match analysis {
        Ok(a) => a,
        Err(_) => match unsafe {
            me.factory.CreateGlyphRunAnalysis(
                glyph_run,
                1.0,
                None,
                DWRITE_RENDERING_MODE_ALIASED,
                measuring_mode,
                baseline_origin_x,
                baseline_origin_y,
            )
        } {
            Ok(a) => a,
            Err(e) => return e.code(),
        },
    };
    let bounds = match unsafe { analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1) } {
        Ok(b) => b,
        Err(e) => return e.code(),
    };
    let tw = bounds.right.saturating_sub(bounds.left);
    let th = bounds.bottom.saturating_sub(bounds.top);
    if tw <= 0 || th <= 0 {
        return S_OK;
    }
    let len = (tw as usize).saturating_mul(th as usize);
    canvas.scratch.resize(len, 0);
    if let Err(e) = unsafe {
        analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &bounds, &mut canvas.scratch)
    } {
        return e.code();
    }
    let scratch = std::mem::take(&mut canvas.scratch);
    canvas.composite_alpha_texture(&bounds, &scratch);
    canvas.scratch = scratch;
    S_OK
}

unsafe extern "system" fn renderer_draw_underline(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    _baseline_origin_x: f32,
    _baseline_origin_y: f32,
    _underline: *const DWRITE_UNDERLINE,
    _client_drawing_effect: *mut core::ffi::c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn renderer_draw_strikethrough(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    _baseline_origin_x: f32,
    _baseline_origin_y: f32,
    _strikethrough: *const DWRITE_STRIKETHROUGH,
    _client_drawing_effect: *mut core::ffi::c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn renderer_draw_inline_object(
    _this: *mut core::ffi::c_void,
    _client_drawing_context: *const core::ffi::c_void,
    _origin_x: f32,
    _origin_y: f32,
    _inline_object: *mut core::ffi::c_void,
    _is_sideways: BOOL,
    _is_right_to_left: BOOL,
    _client_drawing_effect: *mut core::ffi::c_void,
) -> HRESULT {
    S_OK
}

/// Lazy DirectWrite text engine with bounded glyph-mask cache.
pub struct DWriteEngine {
    factory: Option<IDWriteFactory>,
    factory2: Option<IDWriteFactory2>,
    mono_family: String,
    ui_family: String,
    mask_cache: HashMap<GlyphMaskKey, GlyphMask>,
    cache_order: VecDeque<GlyphMaskKey>,
}

impl Default for DWriteEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl DWriteEngine {
    /// Constructs a lazy engine; DirectWrite factory is initialized on first use.
    pub fn new() -> Self {
        Self {
            factory: None,
            factory2: None,
            mono_family: "Segoe UI".to_string(),
            ui_family: "Segoe UI".to_string(),
            mask_cache: HashMap::new(),
            cache_order: VecDeque::new(),
        }
    }

    /// Releases DirectWrite COM objects and cached glyph masks immediately.
    pub fn release(&mut self) {
        self.factory2 = None;
        self.factory = None;
        self.mask_cache = HashMap::new();
        self.cache_order = VecDeque::new();
    }

    /// Returns the currently cached glyph mask entry count.
    #[cfg(test)]
    pub fn cached_mask_count(&self) -> usize {
        self.mask_cache.len()
    }

    /// Returns the active resolved telemetry font family name.
    #[allow(dead_code)]
    pub fn mono_family(&self) -> &str {
        &self.mono_family
    }

    fn ensure_factory(&mut self) -> WinResult<(IDWriteFactory, Option<IDWriteFactory2>)> {
        if let Some(f) = &self.factory {
            return Ok((f.clone(), self.factory2.clone()));
        }
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let factory2 = factory.cast::<IDWriteFactory2>().ok();
        let mut collection: Option<IDWriteFontCollection> = None;
        unsafe {
            let _ = factory.GetSystemFontCollection(&mut collection, false);
        }
        if let Some(col) = collection {
            self.mono_family = pick_font_family(&col, TELEMETRY_FONT_CANDIDATES, "Segoe UI");
            self.ui_family = pick_font_family(&col, UI_FONT_CANDIDATES, "Segoe UI");
        }
        self.factory = Some(factory.clone());
        self.factory2 = factory2.clone();
        Ok((factory, factory2))
    }

    fn create_layout(
        &mut self,
        text: &str,
        px_size: f32,
        weight: DWRITE_FONT_WEIGHT,
        mono: bool,
    ) -> WinResult<(
        IDWriteFactory,
        Option<IDWriteFactory2>,
        IDWriteTextLayout,
        DWRITE_TEXT_METRICS,
    )> {
        let (factory, factory2) = self.ensure_factory()?;
        let family_name = if mono {
            HSTRING::from(self.mono_family.as_str())
        } else {
            HSTRING::from(self.ui_family.as_str())
        };
        let locale = HSTRING::from("zh-CN");
        let format: IDWriteTextFormat = unsafe {
            factory.CreateTextFormat(
                &family_name,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                px_size.max(8.0),
                &locale,
            )?
        };
        unsafe {
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let layout: IDWriteTextLayout =
            unsafe { factory.CreateTextLayout(&utf16, &format, 4096.0, px_size.max(8.0) * 2.0)? };
        if let Ok(typography) = unsafe { factory.CreateTypography() } {
            unsafe {
                let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
                let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES,
                    parameter: 0,
                });
                let _ = layout.SetTypography(
                    &typography,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: utf16.len() as u32,
                    },
                );
            }
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics)?;
        }
        Ok((factory, factory2, layout, metrics))
    }

    fn rasterize_mask(
        &mut self,
        text: &str,
        px_size: f32,
        weight: DWRITE_FONT_WEIGHT,
        mono: bool,
        light_on_dark: bool,
    ) -> WinResult<GlyphMask> {
        let key = GlyphMaskKey {
            text: text.to_string(),
            px_size_milli: (px_size * 1000.0).round() as u32,
            weight: weight.0,
            mono,
            light_on_dark,
        };
        if let Some(existing) = self.mask_cache.get(&key) {
            return Ok(existing.clone());
        }
        let (factory, factory2, layout, metrics) =
            self.create_layout(text, px_size, weight, mono)?;
        let pad = 2u32;
        let width = (metrics.widthIncludingTrailingWhitespace.ceil() as u32)
            .max(metrics.width.ceil() as u32)
            .saturating_add(pad * 2)
            .max(1);
        let height = (metrics.height.ceil() as u32)
            .saturating_add(pad * 2)
            .max(px_size.ceil() as u32);
        // Re-set layout box height to exact mask height so paragraph centering matches.
        unsafe {
            let _ = layout.SetMaxWidth(width as f32);
            let _ = layout.SetMaxHeight(height as f32);
        }

        let mut canvas = MaskCanvas::new(width, height, light_on_dark);
        let renderer = AlphaGlyphRenderer::into_interface(factory, factory2);
        unsafe {
            let _ = layout.Draw(
                Some((&mut canvas as *mut MaskCanvas).cast()),
                &renderer,
                pad as f32,
                0.0,
            );
        }
        drop(renderer);
        let mask = GlyphMask {
            width,
            height,
            alpha: canvas.alpha,
        };

        if self.mask_cache.len() >= MAX_GLYPH_CACHE_ENTRIES
            && let Some(oldest) = self.cache_order.pop_front()
        {
            self.mask_cache.remove(&oldest);
        }
        self.cache_order.push_back(key.clone());
        self.mask_cache.insert(key, mask.clone());
        Ok(mask)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        surface: &mut PremultipliedSurface,
        text: &str,
        x: i32,
        center_y: i32,
        px_size: f32,
        weight: DWRITE_FONT_WEIGHT,
        mono: bool,
        color: Rgb,
        light_on_dark: bool,
    ) -> u32 {
        if text.is_empty() {
            return 0;
        }
        let Ok(mask) = self.rasterize_mask(text, px_size, weight, mono, light_on_dark) else {
            return 0;
        };
        let top = center_y - (mask.height as i32) / 2;
        for row in 0..mask.height as i32 {
            for col in 0..mask.width as i32 {
                let a = mask.alpha[(row as usize) * (mask.width as usize) + (col as usize)];
                if a > 0 {
                    surface.blend_pixel(x + col - 2, top + row, color, a);
                }
            }
        }
        mask.width.saturating_sub(4)
    }

    /// Measures text using real DirectWrite metrics.
    pub fn measure_text_px(&mut self, text: &str, px_size: f32, mono: bool) -> (u32, u32) {
        if text.is_empty() {
            return (0, px_size.ceil() as u32);
        }
        let Ok((_, _, _, metrics)) =
            self.create_layout(text, px_size, DWRITE_FONT_WEIGHT_MEDIUM, mono)
        else {
            let approx_w = (text.chars().count() as f32 * px_size * 0.65).ceil() as u32;
            return (approx_w, px_size.ceil() as u32);
        };
        (
            metrics.widthIncludingTrailingWhitespace.ceil().max(1.0) as u32,
            metrics.height.ceil().max(px_size).max(1.0) as u32,
        )
    }
}

impl Fonts for RefCell<DWriteEngine> {
    fn measure_text(&self, text: &str, _dpi: u32, px_size: f32) -> (u32, u32) {
        self.borrow_mut().measure_text_px(text, px_size, true)
    }
}

impl Fonts for RefCell<&mut DWriteEngine> {
    fn measure_text(&self, text: &str, _dpi: u32, px_size: f32) -> (u32, u32) {
        self.borrow_mut().measure_text_px(text, px_size, true)
    }
}

fn pick_font_family(col: &IDWriteFontCollection, candidates: &[&str], fallback: &str) -> String {
    for candidate in candidates {
        let name = HSTRING::from(*candidate);
        let mut idx = 0u32;
        let mut exists = BOOL(0);
        if unsafe { col.FindFamilyName(&name, &mut idx, &mut exists) }.is_ok() && exists.as_bool() {
            return (*candidate).to_string();
        }
    }
    fallback.to_string()
}

/// Dirty-frame cache key avoiding unnecessary rasterization and `UpdateLayeredWindow` commits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StripRenderKey {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub light_taskbar: bool,
    pub vertical: bool,
    pub projection: StripProjection,
}

/// Outcome returned by [`StripRenderer::render`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderOutcome {
    Rendered,
    Skipped,
}

/// Stateful strip renderer owning the premultiplied surface, dirty-frame guard, and DirectWrite engine.
pub struct StripRenderer {
    pub surface: PremultipliedSurface,
    pub engine: DWriteEngine,
    last_key: Option<StripRenderKey>,
    last_digest: Option<u64>,
}

impl Default for StripRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl StripRenderer {
    pub fn new() -> Self {
        Self {
            surface: PremultipliedSurface::default(),
            engine: DWriteEngine::new(),
            last_key: None,
            last_digest: None,
        }
    }

    /// Renders `projection` onto the internal premultiplied BGRA surface unless unchanged.
    pub fn render(
        &mut self,
        width: u32,
        height: u32,
        dpi: u32,
        light_taskbar: bool,
        vertical: bool,
        projection: &StripProjection,
    ) -> RenderOutcome {
        let key = StripRenderKey {
            width,
            height,
            dpi,
            light_taskbar,
            vertical,
            projection: projection.clone(),
        };
        if self.last_key.as_ref() == Some(&key)
            && self.last_digest == Some(self.surface.digest())
            && self.surface.width == width
            && self.surface.height == height
        {
            return RenderOutcome::Skipped;
        }

        self.surface
            .clear_with_floor(width, height, HIT_TEST_ALPHA_FLOOR);
        let palette = WidgetPalette::for_taskbar(light_taskbar);
        let font_px = scale_f32(STRIP_FONT_LOGICAL_PX, dpi);
        let icon_sz = scale_px(14, dpi).max(10);
        let icon_gap = scale_px(4, dpi).max(2);
        let item_gap = scale_px(8, dpi).max(4);
        let pad_x = if matches!(projection.mode, CollapseMode::CompactPill) {
            scale_px(4, dpi).max(2)
        } else {
            scale_px(6, dpi).max(2)
        };
        let pad_y = scale_px(4, dpi).max(2);
        let light_on_dark = !light_taskbar;

        if vertical {
            let cx = width as i32 / 2;
            let mut y = pad_y;
            let row_gap = scale_px(4, dpi).max(2);
            for item in &projection.items {
                let mark = palette.severity_mark(item.severity);
                let ink = palette.severity_ink(item.severity);
                draw_device_icon(
                    &mut self.surface,
                    item.entry.icon,
                    cx - icon_sz / 2,
                    y,
                    icon_sz,
                    mark,
                );
                if item.entry.charging {
                    draw_charging_bolt(
                        &mut self.surface,
                        cx + icon_sz / 4,
                        y + icon_sz / 2,
                        (icon_sz / 2).max(6),
                        palette.bolt,
                        palette.bolt_halo,
                    );
                }
                y += icon_sz + scale_px(2, dpi).max(1);
                let (tw, th) = self
                    .engine
                    .measure_text_px(&item.percent_text, font_px, true);
                let tx = (width as i32 - tw as i32) / 2;
                let cy = y + (th as i32) / 2;
                self.engine.draw_text(
                    &mut self.surface,
                    &item.percent_text,
                    tx,
                    cy,
                    font_px,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    true,
                    ink,
                    light_on_dark,
                );
                y += th as i32 + row_gap;
            }
            if let Some(badge) = &projection.badge_text {
                let (bw, bh) = self.engine.measure_text_px(badge, font_px, true);
                let bx = (width as i32 - bw as i32) / 2;
                let badge_rect = Rect::new(
                    (bx - scale_px(3, dpi)).max(1),
                    y,
                    (bx + bw as i32 + scale_px(3, dpi)).min(width as i32 - 1),
                    (y + bh as i32 + scale_px(2, dpi)).min(height as i32 - 1),
                );
                draw_filled_rounded_rect(&mut self.surface, badge_rect, 2.0, palette.well);
                self.engine.draw_text(
                    &mut self.surface,
                    badge,
                    bx,
                    badge_rect.top + badge_rect.height() / 2,
                    font_px,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    true,
                    palette.secondary,
                    light_on_dark,
                );
            }
        } else {
            let cy = height as i32 / 2;
            let mut x = pad_x;
            for (idx, item) in projection.items.iter().enumerate() {
                if idx > 0 {
                    x += item_gap;
                }
                let mark = palette.severity_mark(item.severity);
                let ink = palette.severity_ink(item.severity);
                let iy = cy - icon_sz / 2;
                draw_device_icon(&mut self.surface, item.entry.icon, x, iy, icon_sz, mark);
                // Subtle battery fill bar underneath the icon silhouette.
                let bar_w = icon_sz;
                let bar_h = scale_px(2, dpi).max(2);
                let bar_y = (iy + icon_sz + scale_px(1, dpi)).min(height as i32 - bar_h - 1);
                draw_battery_bar(
                    &mut self.surface,
                    x,
                    bar_y,
                    bar_w,
                    bar_h,
                    item.entry.percent,
                    mark,
                    palette.border,
                );
                if item.entry.charging {
                    draw_charging_bolt(
                        &mut self.surface,
                        x + icon_sz - 1,
                        iy + icon_sz / 2,
                        (icon_sz / 2).max(6),
                        palette.bolt,
                        palette.bolt_halo,
                    );
                }
                x += icon_sz + icon_gap;
                let drawn_w = self.engine.draw_text(
                    &mut self.surface,
                    &item.percent_text,
                    x,
                    cy,
                    font_px,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    true,
                    ink,
                    light_on_dark,
                );
                let (tw, _) = self
                    .engine
                    .measure_text_px(&item.percent_text, font_px, true);
                x += drawn_w.max(tw) as i32;
            }
            if let Some(badge) = &projection.badge_text {
                let bpad = scale_px(4, dpi).max(2);
                x += scale_px(5, dpi).max(3);
                let (bw, bh) = self.engine.measure_text_px(badge, font_px, true);
                let pill_h = (bh as i32 + scale_px(2, dpi)).min(height as i32 - 2);
                let rect = Rect::new(
                    x,
                    cy - pill_h / 2,
                    (x + bw as i32 + bpad * 2).min(width as i32 - 1),
                    cy - pill_h / 2 + pill_h,
                );
                draw_filled_rounded_rect(&mut self.surface, rect, 2.0, palette.well);
                draw_rect_border(&mut self.surface, rect, palette.border);
                self.engine.draw_text(
                    &mut self.surface,
                    badge,
                    rect.left + bpad,
                    cy,
                    font_px,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    true,
                    palette.secondary,
                    light_on_dark,
                );
            }
        }

        self.last_digest = Some(self.surface.digest());
        self.last_key = Some(key);
        RenderOutcome::Rendered
    }

    /// Frees surface pixels, glyph masks, DirectWrite objects, and dirty-frame cache.
    pub fn release(&mut self) {
        self.surface.release();
        self.engine.release();
        self.last_key = None;
        self.last_digest = None;
    }
}

/// Output of rendering the `6px`-chamfered multi-device flyout card.
#[derive(Clone, Debug)]
pub struct FlyoutRenderOutput {
    pub width: u32,
    pub height: u32,
    /// Card-relative clickable bounds for each projected device row.
    pub row_rects: Vec<Rect>,
}

/// Measures and rasterizes the compact `6px`-chamfered multi-device flyout card onto `surface`.
pub fn render_flyout_card(
    surface: &mut PremultipliedSurface,
    engine: &mut DWriteEngine,
    entries: &[ProjectedEntry],
    hovered_row: Option<usize>,
    light_taskbar: bool,
    dpi: u32,
) -> FlyoutRenderOutput {
    let palette = WidgetPalette::for_taskbar(light_taskbar);
    let pad = scale_px(10, dpi).max(6);
    let row_h = scale_px(44, dpi).max(32);
    let row_gap = scale_px(4, dpi).max(2);
    let width = scale_px(292, dpi).max(220) as u32;
    let count = entries.len().max(1) as i32;
    let height = (pad * 2 + count * row_h + (count - 1) * row_gap).max(row_h) as u32;
    let chamfer = scale_px(6, dpi).max(4);

    surface.clear_with_floor(width, height, 0);
    // Draw 6px-chamfered card background + 1px structural border.
    draw_chamfer_card(
        surface,
        Rect::new(0, 0, width as i32, height as i32),
        chamfer,
        palette.surface,
        palette.border,
    );

    let name_px = scale_f32(12.5, dpi);
    let meta_px = scale_f32(11.0, dpi);
    let pct_px = scale_f32(13.0, dpi);
    let icon_sz = scale_px(16, dpi).max(12);
    let light_on_dark = !light_taskbar;

    let mut row_rects = Vec::with_capacity(entries.len());
    let mut y = pad;
    for (idx, item) in entries.iter().enumerate() {
        let row_rect = Rect::new(pad, y, width as i32 - pad, y + row_h);
        if hovered_row == Some(idx) {
            draw_filled_rounded_rect(surface, row_rect, 2.0, palette.surface_hover);
            draw_rect_border(surface, row_rect, palette.border_strong);
        }

        let mark = palette.severity_mark(item.severity);
        let ink = palette.severity_ink(item.severity);
        let icon_x = row_rect.left + scale_px(8, dpi);
        let icon_y = row_rect.top + (row_h - icon_sz) / 2;
        draw_device_icon(surface, item.entry.icon, icon_x, icon_y, icon_sz, mark);
        if item.entry.charging {
            draw_charging_bolt(
                surface,
                icon_x + icon_sz - 1,
                icon_y + icon_sz / 2,
                (icon_sz / 2).max(7),
                palette.bolt,
                palette.bolt_halo,
            );
        }

        let text_x = icon_x + icon_sz + scale_px(10, dpi);
        let top_cy = row_rect.top + (row_h * 34) / 100;
        let bot_cy = row_rect.top + (row_h * 72) / 100;

        // Device name (top-left).
        let display_name = if item.entry.name.is_empty() {
            item.entry.short_name.as_str()
        } else {
            item.entry.name.as_str()
        };
        engine.draw_text(
            surface,
            display_name,
            text_x,
            top_cy,
            name_px,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            false,
            palette.ink,
            light_on_dark,
        );

        // Right-aligned tabular percentage readout.
        let (pw, _) = engine.measure_text_px(&item.percent_text, pct_px, true);
        let px_x = row_rect.right - scale_px(8, dpi) - pw as i32;
        engine.draw_text(
            surface,
            &item.percent_text,
            px_x,
            top_cy,
            pct_px,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            true,
            ink,
            light_on_dark,
        );

        // Bottom meta line: [USB/2.4G/BLE] source · age [· voltage].
        let badge = item.entry.connection.label();
        let (bw, bh) = engine.measure_text_px(badge, meta_px, true);
        let bpad_x = scale_px(4, dpi).max(2);
        let badge_rect = Rect::new(
            text_x,
            bot_cy - (bh as i32) / 2 - 1,
            text_x + bw as i32 + bpad_x * 2,
            bot_cy + (bh as i32) / 2 + 1,
        );
        draw_filled_rounded_rect(surface, badge_rect, 2.0, palette.well);
        draw_rect_border(surface, badge_rect, palette.border);
        engine.draw_text(
            surface,
            badge,
            badge_rect.left + bpad_x,
            bot_cy,
            meta_px,
            DWRITE_FONT_WEIGHT_NORMAL,
            true,
            palette.secondary,
            light_on_dark,
        );

        let mut meta = format!(
            "{} · {}",
            item.entry.source.label(),
            format_age(item.entry.age_secs)
        );
        if item.entry.power_saving {
            meta.push_str(" · 省电");
        }
        engine.draw_text(
            surface,
            &meta,
            badge_rect.right + scale_px(6, dpi),
            bot_cy,
            meta_px,
            DWRITE_FONT_WEIGHT_NORMAL,
            false,
            palette.muted,
            light_on_dark,
        );

        if let Some(voltage) = format_voltage(item.entry.voltage_mv) {
            let (vw, _) = engine.measure_text_px(&voltage, meta_px, true);
            engine.draw_text(
                surface,
                &voltage,
                row_rect.right - scale_px(8, dpi) - vw as i32,
                bot_cy,
                meta_px,
                DWRITE_FONT_WEIGHT_NORMAL,
                true,
                palette.muted,
                light_on_dark,
            );
        }

        row_rects.push(row_rect);
        y += row_h + row_gap;
    }

    FlyoutRenderOutput {
        width,
        height,
        row_rects,
    }
}

/// Draws a filled chamfered rectangle with 45° corners and 1px structural border.
fn draw_chamfer_card(
    surface: &mut PremultipliedSurface,
    rect: Rect,
    chamfer: i32,
    fill: Rgb,
    border: Rgb,
) {
    let c = chamfer.max(0).min(rect.width() / 2).min(rect.height() / 2);
    for y in rect.top..rect.bottom {
        let dy_top = y - rect.top;
        let dy_bot = (rect.bottom - 1) - y;
        let cut = (c - dy_top).max(c - dy_bot).max(0);
        let x0 = rect.left + cut;
        let x1 = rect.right - cut;
        for x in rect.left..rect.right {
            if x < x0 || x >= x1 {
                surface.clear_pixel(x, y, 0);
                continue;
            }
            let on_edge = y == rect.top
                || y == rect.bottom - 1
                || x == x0
                || x == x1 - 1
                || (dy_top < c && (x == x0 || x == x1 - 1))
                || (dy_bot < c && (x == x0 || x == x1 - 1));
            surface.set_opaque_pixel(x, y, if on_edge { border } else { fill });
        }
    }
}

fn draw_filled_rounded_rect(
    surface: &mut PremultipliedSurface,
    rect: Rect,
    radius: f32,
    fill: Rgb,
) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let hx = (rect.width() as f32 * 0.5 - radius).max(0.0);
    let hy = (rect.height() as f32 * 0.5 - radius).max(0.0);
    for y in rect.top..rect.bottom {
        for x in rect.left..rect.right {
            let px = (x as f32 + 0.5 - cx).abs() - hx;
            let py = (y as f32 + 0.5 - cy).abs() - hy;
            let d = (px.max(0.0).hypot(py.max(0.0))) + px.max(py).min(0.0) - radius;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                surface.blend_pixel(x, y, fill, (cov * 255.0).round() as u8);
            }
        }
    }
}

fn draw_rect_border(surface: &mut PremultipliedSurface, rect: Rect, color: Rgb) {
    if !rect.is_valid() {
        return;
    }
    for x in rect.left..rect.right {
        surface.blend_pixel(x, rect.top, color, 255);
        surface.blend_pixel(x, rect.bottom - 1, color, 255);
    }
    for y in rect.top..rect.bottom {
        surface.blend_pixel(rect.left, y, color, 255);
        surface.blend_pixel(rect.right - 1, y, color, 255);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_battery_bar(
    surface: &mut PremultipliedSurface,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    percent: u8,
    fill: Rgb,
    track: Rgb,
) {
    let clamped = percent.min(100) as i32;
    let filled_w = ((w * clamped + 50) / 100).clamp(0, w);
    for row in y..y + h {
        for col in x..x + w {
            surface.blend_pixel(col, row, if col < x + filled_w { fill } else { track }, 230);
        }
    }
}

/// Anti-aliased line segment distance in normalized `[0, 1]` coordinates.
fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 1e-6 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    dx.hypot(dy)
}

fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r).max(0.0);
    let qy = (py - cy).abs() - (hy - r).max(0.0);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Evaluates normalized signed distance to a `1.5px`-stroke device silhouette inside `[0,1]x[0,1]`.
fn device_icon_distance(kind: DeviceIconKind, u: f32, v: f32) -> f32 {
    match kind {
        DeviceIconKind::Mouse => {
            let body = rounded_box_sdf(u, v, 0.5, 0.52, 0.27, 0.36, 0.22).abs();
            let split = seg_dist(u, v, 0.24, 0.42, 0.76, 0.42);
            let wheel = seg_dist(u, v, 0.5, 0.22, 0.5, 0.40);
            body.min(split).min(wheel)
        }
        DeviceIconKind::Keyboard => {
            let body = rounded_box_sdf(u, v, 0.5, 0.52, 0.42, 0.24, 0.06).abs();
            let r1 = seg_dist(u, v, 0.22, 0.44, 0.78, 0.44);
            let r2 = seg_dist(u, v, 0.22, 0.58, 0.36, 0.58)
                .min(seg_dist(u, v, 0.42, 0.58, 0.58, 0.58))
                .min(seg_dist(u, v, 0.64, 0.58, 0.78, 0.58));
            body.min(r1).min(r2)
        }
        DeviceIconKind::AudioBox => {
            let body = rounded_box_sdf(u, v, 0.5, 0.50, 0.40, 0.28, 0.05).abs();
            let knob = ((u - 0.34).hypot(v - 0.50) - 0.12).abs();
            let jack = ((u - 0.70).hypot(v - 0.50) - 0.06).abs();
            body.min(knob).min(jack)
        }
        DeviceIconKind::DacAmp => {
            let body = rounded_box_sdf(u, v, 0.5, 0.52, 0.36, 0.32, 0.06).abs();
            let dial = ((u - 0.50).hypot(v - 0.48) - 0.14).abs();
            let tick = seg_dist(u, v, 0.50, 0.48, 0.58, 0.39);
            body.min(dial).min(tick)
        }
        DeviceIconKind::Headset => {
            let arc =
                ((u - 0.5).hypot(v - 0.46) - 0.30)
                    .abs()
                    .max(if v > 0.54 { 0.5 } else { 0.0 });
            let left_cup = rounded_box_sdf(u, v, 0.22, 0.62, 0.09, 0.17, 0.05).abs();
            let right_cup = rounded_box_sdf(u, v, 0.78, 0.62, 0.09, 0.17, 0.05).abs();
            arc.min(left_cup).min(right_cup)
        }
        DeviceIconKind::Gamepad => {
            let body = rounded_box_sdf(u, v, 0.5, 0.52, 0.39, 0.24, 0.16).abs();
            let dpad_h = seg_dist(u, v, 0.28, 0.52, 0.42, 0.52);
            let dpad_v = seg_dist(u, v, 0.35, 0.45, 0.35, 0.59);
            let btn_a = (u - 0.66).hypot(v - 0.48);
            let btn_b = (u - 0.74).hypot(v - 0.56);
            body.min(dpad_h).min(dpad_v).min(btn_a).min(btn_b)
        }
        DeviceIconKind::Receiver => {
            let cap = rounded_box_sdf(u, v, 0.5, 0.60, 0.22, 0.26, 0.05).abs();
            let w1 = ((u - 0.5).hypot(v - 0.36) - 0.16)
                .abs()
                .max(if v > 0.36 { 0.5 } else { 0.0 });
            let w2 = ((u - 0.5).hypot(v - 0.36) - 0.28)
                .abs()
                .max(if v > 0.36 { 0.5 } else { 0.0 });
            cap.min(w1).min(w2)
        }
        DeviceIconKind::Generic => {
            let outer = rounded_box_sdf(u, v, 0.5, 0.50, 0.34, 0.34, 0.08).abs();
            let inner = (u - 0.5).hypot(v - 0.5);
            outer.min(inner - 0.04).abs()
        }
    }
}

/// Draws a crisp 1.5px anti-aliased vector silhouette for `kind` strictly inside `[x..x+size, y..y+size]`.
pub fn draw_device_icon(
    surface: &mut PremultipliedSurface,
    kind: DeviceIconKind,
    x: i32,
    y: i32,
    size: i32,
    color: Rgb,
) {
    if size <= 0 {
        return;
    }
    let inv = 1.0 / size as f32;
    let half_stroke = 0.75 * inv; // 1.5px physical-scale stroke width
    for row in 0..size {
        let v = (row as f32 + 0.5) * inv;
        for col in 0..size {
            let u = (col as f32 + 0.5) * inv;
            let dist = device_icon_distance(kind, u, v);
            let px_dist = (dist - half_stroke) * size as f32;
            let cov = (0.5 - px_dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                surface.blend_pixel(x + col, y + row, color, (cov * 255.0).round() as u8);
            }
        }
    }
}

/// Draws a haloed charging lightning bolt guaranteeing >= 12:1 contrast between bolt and halo.
pub fn draw_charging_bolt(
    surface: &mut PremultipliedSurface,
    center_x: i32,
    center_y: i32,
    size: i32,
    bolt_color: Rgb,
    halo_color: Rgb,
) {
    let half = (size / 2).max(3);
    let inv = 1.0 / (half as f32 * 2.0);
    // Two crisp diagonal strokes forming a legible lightning glyph.
    for dy in -half..=half {
        for dx in -half..=half {
            let u = (dx + half) as f32 * inv;
            let v = (dy + half) as f32 * inv;
            let d1 = seg_dist(u, v, 0.58, 0.12, 0.28, 0.54);
            let d2 = seg_dist(u, v, 0.28, 0.54, 0.68, 0.48);
            let d3 = seg_dist(u, v, 0.68, 0.48, 0.42, 0.88);
            let d = d1.min(d2).min(d3) * (half as f32 * 2.0);
            if d <= 1.85 {
                let cov = (1.85 - d).clamp(0.0, 1.0);
                surface.blend_pixel(
                    center_x + dx,
                    center_y + dy,
                    halo_color,
                    (cov * 255.0).round() as u8,
                );
            }
            if d <= 0.95 {
                let cov = (0.95 - d).clamp(0.0, 1.0);
                surface.blend_pixel(
                    center_x + dx,
                    center_y + dy,
                    bolt_color,
                    (cov * 255.0).round() as u8,
                );
            }
        }
    }
}
