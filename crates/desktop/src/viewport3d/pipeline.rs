use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat4, Vec3};
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_ASYNC_GETDATA_DONOTFLUSH, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_DEPTH_STENCIL,
    D3D11_BIND_INDEX_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_COMPARISON_LESS_EQUAL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CULL_BACK, D3D11_CULL_NONE, D3D11_DEPTH_STENCIL_DESC,
    D3D11_DEPTH_WRITE_MASK_ALL, D3D11_DEPTH_WRITE_MASK_ZERO, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA,
    D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP,
    D3D11_QUERY_TIMESTAMP_DISJOINT, D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0,
    D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_SRV, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT, ID3D11Asynchronous, ID3D11BlendState, ID3D11Buffer, ID3D11DepthStencilState,
    ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout,
    ID3D11PixelShader, ID3D11Query, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32_UINT,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::core::{Interface, PCSTR, s};

use crate::viewport3d::camera::{CameraPose, mat4_look_at_rh, mat4_perspective_rh};
use crate::viewport3d::device::{D3D11Device, ViewportError, classify_dx_error};
use crate::viewport3d::metrics::{FrameTimings, Stopwatch};
use crate::viewport3d::scene::{DecodedTexture, LoadedScene, ResolvedHotspot};

const PREFERRED_MSAA_SAMPLES: u32 = 4;

const PASS1_HLSL: &str = r#"
Texture2D<float4> base_color_tex : register(t0);
SamplerState base_color_samp : register(s0);

cbuffer SceneConstants : register(b0) {
    row_major float4x4 mvp;
    row_major float4x4 model;
    row_major float4x4 normal_mat;
    float4 base_color_factor;      // linear RGBA
    float4 material_params;        // x=metallic, y=roughness, z=mode (0=pbr, 1=flat_unlit, 2=contact_shadow, 3=hotspot), w=has_tex
    float4 emissive_and_highlight; // rgb=linear emissive, w=highlight_strength
    float4 camera_pos_and_pad;     // xyz=world camera pos
};

struct VsIn {
    float3 pos : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
};

struct VsOut {
    float4 clip_pos : SV_Position;
    float3 world_normal : NORMAL;
    float3 world_pos : TEXCOORD0;
    float2 uv : TEXCOORD1;
};

static const float PI = 3.14159265359;

VsOut vs_main(VsIn input) {
    VsOut output;
    output.clip_pos = mul(float4(input.pos, 1.0), mvp);
    output.world_normal = mul(float4(input.normal, 0.0), normal_mat).xyz;
    output.world_pos = mul(float4(input.pos, 1.0), model).xyz;
    output.uv = input.uv;
    return output;
}

float3 eval_studio_light(
    float3 n,
    float3 v,
    float ndv,
    float3 l_dir,
    float3 radiance,
    float3 albedo,
    float metallic,
    float roughness,
    float a2,
    float3 f0
) {
    float ndl = saturate(dot(n, l_dir));
    if (ndl <= 0.0) {
        return float3(0.0, 0.0, 0.0);
    }
    float3 h = normalize(l_dir + v);
    float ndh = saturate(dot(n, h));
    float vdh = saturate(dot(v, h));

    float denom = ndh * ndh * (a2 - 1.0) + 1.0;
    float d = a2 / max(PI * denom * denom, 1e-5);

    float k = (roughness + 1.0);
    k = (k * k) * 0.125;
    float gv = ndv / max(ndv * (1.0 - k) + k, 1e-5);
    float gl = ndl / max(ndl * (1.0 - k) + k, 1e-5);
    float g = gv * gl;

    float fres = pow(max(1.0 - vdh, 0.0), 5.0);
    float3 f = f0 + (1.0 - f0) * fres;

    float3 spec = (d * g * f) / max(4.0 * ndv * ndl, 1e-4);
    float3 kd = (1.0 - f) * (1.0 - metallic);
    return (kd * (albedo / PI) + spec) * radiance * ndl;
}

float2 env_brdf_approx(float roughness, float ndv) {
    const float4 c0 = float4(-1.0, -0.0275, -0.572, 0.022);
    const float4 c1 = float4(1.0, 0.0425, 1.04, -0.04);
    float4 r = roughness * c0 + c1;
    float a004 = min(r.x * r.x, exp2(-9.28 * ndv)) * r.x + r.y;
    return float2(-1.04, 1.04) * a004 + r.zw;
}

float4 ps_main(VsOut input, bool is_front : SV_IsFrontFace) : SV_Target {
    float mode = material_params.z;

    if (mode > 2.5) {
        // Hotspot reticle billboard (crisp ring + center dot, minimal translucent fill).
        float2 p = input.uv * 2.0 - 1.0;
        float dist = length(p);
        float center_dot = 1.0 - smoothstep(0.16, 0.28, dist);
        float ring = 1.0 - smoothstep(0.05, 0.13, abs(dist - 0.68));
        float fill = saturate(1.0 - smoothstep(0.28, 0.72, dist)) * 0.10;
        float alpha = saturate(max(center_dot * 0.96, max(ring * 0.92, fill))) * base_color_factor.a;
        if (alpha <= 0.002) {
            discard;
        }
        return float4(base_color_factor.rgb + emissive_and_highlight.rgb, alpha);
    }

    if (mode > 1.5) {
        // Soft radial contact shadow in linear space (Porter-Duff Over via separate alpha blend).
        float2 p = input.uv * 2.0 - 1.0;
        float dist = length(p);
        float alpha = saturate(1.0 - smoothstep(0.18, 0.98, dist));
        alpha = alpha * alpha * 0.46;
        return float4(base_color_factor.rgb, alpha);
    }

    if (mode > 0.5) {
        // Exact unlit calibration mode for Stage 1 straight-alpha & BGRA channel-order checks.
        return float4(base_color_factor.rgb, 1.0);
    }

    // Cook-Torrance GGX Metallic-Roughness PBR + 3-point Procedural Studio IBL.
    float4 base = base_color_factor;
    if (material_params.w > 0.5) {
        base *= base_color_tex.Sample(base_color_samp, input.uv);
    }
    float3 albedo = max(base.rgb, 0.0);
    float alpha = saturate(base.a);

    float3 n = normalize(input.world_normal);
    if (!is_front) {
        n = -n;
    }
    float3 v = normalize(camera_pos_and_pad.xyz - input.world_pos);
    float ndv = max(dot(n, v), 1e-4);

    float metallic = saturate(material_params.x);
    float roughness = clamp(material_params.y, 0.045, 1.0);
    float a = roughness * roughness;
    float a2 = a * a;
    float3 f0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);

    float3 key_dir  = normalize(float3(0.55, 0.78, 0.62));
    float3 fill_dir = normalize(float3(-0.78, 0.28, 0.55));
    float3 rim_dir  = normalize(float3(-0.32, 0.54, -0.78));

    float3 direct = float3(0.0, 0.0, 0.0);
    direct += eval_studio_light(n, v, ndv, key_dir,  float3(1.00, 0.97, 0.93) * 3.1,  albedo, metallic, roughness, a2, f0);
    direct += eval_studio_light(n, v, ndv, fill_dir, float3(0.76, 0.85, 1.00) * 1.25, albedo, metallic, roughness, a2, f0);
    direct += eval_studio_light(n, v, ndv, rim_dir,  float3(0.72, 0.86, 1.00) * 1.9,  albedo, metallic, roughness, a2, f0);

    // Procedural Studio IBL diffuse hemisphere + 3 softbox reflection lobes.
    float hemi = n.y * 0.5 + 0.5;
    float3 irradiance = lerp(float3(0.11, 0.13, 0.17), float3(0.56, 0.60, 0.68), hemi);

    float3 r = reflect(-v, n);
    float3 env_base = lerp(float3(0.06, 0.08, 0.12), float3(0.30, 0.34, 0.40), r.y * 0.5 + 0.5);
    float soft_exp = lerp(42.0, 2.5, roughness);
    float soft_gain = lerp(1.45, 0.25, roughness);
    float s1 = pow(saturate(dot(r, normalize(float3(0.45, 0.82, 0.35)))), soft_exp);
    float s2 = pow(saturate(dot(r, normalize(float3(-0.82, 0.35, 0.45)))), soft_exp * 0.6);
    float s3 = pow(saturate(dot(r, normalize(float3(0.00, 0.45, -0.89)))), soft_exp * 0.7);
    float3 env_radiance = env_base + (
        s1 * float3(1.20, 1.17, 1.12) +
        s2 * float3(0.52, 0.60, 0.72) +
        s3 * float3(0.68, 0.76, 0.88)
    ) * soft_gain;

    float fres_ibl = pow(max(1.0 - ndv, 0.0), 5.0);
    float3 f_max = max(float3(1.0 - roughness, 1.0 - roughness, 1.0 - roughness), f0);
    float3 f_ibl = f0 + (f_max - f0) * fres_ibl;
    float3 kd_ibl = (1.0 - f_ibl) * (1.0 - metallic);
    float2 brdf = env_brdf_approx(roughness, ndv);
    float3 ibl = kd_ibl * albedo * irradiance + env_radiance * (f0 * brdf.x + brdf.y);

    float3 color = direct + ibl + emissive_and_highlight.rgb;
    if (emissive_and_highlight.w > 0.001) {
        float rim = pow(max(1.0 - ndv, 0.0), 2.8) * emissive_and_highlight.w;
        color += float3(0.85, 0.88, 0.92) * rim * 0.35;
    }

    return float4(max(color, 0.0), alpha);
}
"#;

const PASS2_COMMON_HLSL: &str = r#"
cbuffer ResolveParams : register(b0) {
    uint sample_count;
    uint apply_agx;
    uint2 _pad;
};

float4 vs_fullscreen(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float3 agx_tonemap(float3 color) {
    color = max(color, 0.0);
    static const float3x3 agx_inset = float3x3(
        0.842479062253, 0.078433600000, 0.079223745148,
        0.042328242261, 0.878468636470, 0.079166127461,
        0.042375654906, 0.078433600000, 0.879142973793
    );
    static const float3x3 agx_outset = float3x3(
         1.196879005120, -0.098020881140, -0.099029744080,
        -0.052896851757,  1.151903129904, -0.098961176845,
        -0.052971635514, -0.098043450117,  1.151073672641
    );
    const float min_ev = -12.47393;
    const float max_ev = 4.026069;

    color = mul(agx_inset, color);
    color = clamp(log2(max(color, 1e-10)), min_ev, max_ev);
    color = (color - min_ev) / (max_ev - min_ev);

    float3 x2 = color * color;
    float3 x4 = x2 * x2;
    color = 15.5 * x4 * x2
          - 40.14 * x4 * color
          + 31.96 * x4
          - 6.868 * x2 * color
          + 0.4298 * x2
          + 0.1191 * color
          - 0.00232;

    color = mul(agx_outset, max(color, 0.0));
    return pow(max(color, 1e-6), 2.2);
}

float3 linear_to_srgb(float3 c) {
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(max(c, 1e-6), 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, c));
}
"#;

const PASS2_RESOLVE_SINGLE_BODY: &str = r#"
Texture2D<float4> msaa_tex : register(t0);

float4 ps_resolve(float4 pos : SV_Position) : SV_Target {
    int2 coord = int2(pos.xy);
    float4 avg = msaa_tex.Load(int3(coord, 0));
    if (avg.a <= 1e-4) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float3 straight = avg.rgb / avg.a;
    if (apply_agx != 0) {
        straight = agx_tonemap(straight);
    }
    return float4(linear_to_srgb(straight), saturate(avg.a));
}
"#;

const PASS2_RESOLVE_MSAA_BODY: &str = r#"
Texture2DMS<float4> msaa_tex : register(t0);

float4 ps_resolve(float4 pos : SV_Position) : SV_Target {
    int2 coord = int2(pos.xy);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    [loop]
    for (uint i = 0; i < sample_count; ++i) {
        sum += msaa_tex.Load(coord, int(i));
    }
    float4 avg = sum / float(sample_count);
    if (avg.a <= 1e-4) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float3 straight = avg.rgb / avg.a;
    if (apply_agx != 0) {
        straight = agx_tonemap(straight);
    }
    return float4(linear_to_srgb(straight), saturate(avg.a));
}
"#;

/// Exact IEC 61966-2-1 sRGB byte (`0..=255`) to linear float conversion.
#[allow(dead_code)]
pub fn srgb_u8_to_linear(value: u8) -> f32 {
    let c = value as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Scene variant rendered by Pass 1.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub enum SceneMode {
    /// PBR + Procedural Studio IBL + AgX rotating beveled cube + soft contact shadow quad.
    Showcase { yaw_rad: f32, pitch_rad: f32 },
    /// Solid unlit slanted quad over transparent `(0,0,0,0)` for straight-alpha anti-halo tests.
    /// Bypasses AgX so channel-order and alpha-edge assertions remain exact.
    SolidQuad {
        linear_rgb: [f32; 3],
        angle_rad: f32,
        scale: f32,
    },
    /// Uploaded GLB model rendered with PBR + Studio IBL + AgX, contact shadow, and hotspot markers.
    LoadedModel {
        camera: CameraPose,
        highlighted_hotspot: Option<usize>,
        accent_rgb: [f32; 3],
    },
}

/// Output returned by [`ViewportPipeline::render_frame`].
pub struct RenderedFrame {
    pub image: Option<Arc<RenderImage>>,
    pub timings: FrameTimings,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub(crate) struct Vertex {
    pub(crate) pos: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SceneConstants {
    mvp: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    normal_mat: [[f32; 4]; 4],
    base_color_factor: [f32; 4],
    material_params: [f32; 4],
    emissive_and_highlight: [f32; 4],
    camera_pos_and_pad: [f32; 4],
}

const _: () = assert!(size_of::<SceneConstants>().is_multiple_of(16));

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ResolveConstants {
    sample_count: u32,
    apply_agx: u32,
    _pad: [u32; 2],
}

const _: () = assert!(size_of::<ResolveConstants>().is_multiple_of(16));

struct GpuMaterial {
    base_color_factor: [f32; 4],
    metallic_factor: f32,
    roughness_factor: f32,
    emissive_factor: [f32; 3],
    base_color_srv: Option<ID3D11ShaderResourceView>,
    _base_color_tex: Option<ID3D11Texture2D>,
}

struct GpuPrimitive {
    vb: ID3D11Buffer,
    ib: ID3D11Buffer,
    index_count: u32,
    material_index: usize,
    double_sided: bool,
    alpha_blend: bool,
}

struct GpuScene {
    primitives: Vec<GpuPrimitive>,
    materials: Vec<GpuMaterial>,
    hotspots: Vec<ResolvedHotspot>,
    min_y: f32,
}

struct TimestampSlot {
    disjoint: ID3D11Query,
    t_start: ID3D11Query,
    t_after_pass1: ID3D11Query,
    t_after_pass2: ID3D11Query,
    t_after_copy: ID3D11Query,
    in_flight: bool,
}

struct MappedTexture<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
    mapped: D3D11_MAPPED_SUBRESOURCE,
}

impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        unsafe {
            self.context.Unmap(self.texture, 0);
        }
    }
}

/// Two-pass MSAA HDR PBR+IBL -> AgX + Unpremultiply + Straight-BGRA sRGB resolve pipeline.
pub struct ViewportPipeline {
    width: u32,
    height: u32,
    ring_depth: usize,
    #[allow(dead_code)]
    sample_count: u32,
    frame_index: u64,
    slots_written: usize,

    msaa_rtv: ID3D11RenderTargetView,
    msaa_srv: ID3D11ShaderResourceView,
    msaa_dsv: ID3D11DepthStencilView,
    resolved_rtv: ID3D11RenderTargetView,
    _msaa_color: ID3D11Texture2D,
    _msaa_depth: ID3D11Texture2D,
    resolved_bgra: ID3D11Texture2D,
    staging_ring: Vec<ID3D11Texture2D>,
    timestamp_ring: Vec<TimestampSlot>,

    pass1_vs: ID3D11VertexShader,
    pass1_ps: ID3D11PixelShader,
    input_layout: ID3D11InputLayout,
    pass2_vs: ID3D11VertexShader,
    pass2_ps: ID3D11PixelShader,

    scene_cb: ID3D11Buffer,
    resolve_cb_agx: ID3D11Buffer,
    resolve_cb_linear: ID3D11Buffer,
    cube_vb: ID3D11Buffer,
    cube_ib: ID3D11Buffer,
    cube_index_count: u32,
    quad_vb: ID3D11Buffer,
    quad_ib: ID3D11Buffer,
    quad_index_count: u32,

    fallback_white_srv: ID3D11ShaderResourceView,
    _fallback_white_tex: ID3D11Texture2D,
    linear_sampler: ID3D11SamplerState,

    uploaded_scene: Option<GpuScene>,

    raster_cull_back_ccw: ID3D11RasterizerState,
    raster_no_cull: ID3D11RasterizerState,
    depth_write: ID3D11DepthStencilState,
    depth_no_write: ID3D11DepthStencilState,
    depth_disabled: ID3D11DepthStencilState,
    blend_opaque: ID3D11BlendState,
    blend_straight_over: ID3D11BlendState,
}

#[allow(dead_code)]
impl ViewportPipeline {
    pub fn new(
        d3d: &D3D11Device,
        width: u32,
        height: u32,
        ring_depth: usize,
    ) -> Result<Self, ViewportError> {
        if width == 0 || height == 0 {
            return Err(ViewportError::InvalidConfig("width and height must be > 0"));
        }
        if ring_depth == 0 {
            return Err(ViewportError::InvalidConfig("ring_depth must be >= 1"));
        }

        let dev = d3d.device();
        let sample_count = choose_msaa_sample_count(dev);
        let (vs_target, ps_target) = if d3d.adapter_info().feature_level == D3D_FEATURE_LEVEL_11_0 {
            (s!("vs_5_0"), s!("ps_5_0"))
        } else {
            (s!("vs_4_1"), s!("ps_4_1"))
        };

        let (msaa_color, msaa_rtv, msaa_srv) =
            create_msaa_color_target(dev, width, height, sample_count)?;
        let (msaa_depth, msaa_dsv) = create_msaa_depth_target(dev, width, height, sample_count)?;
        let (resolved_bgra, resolved_rtv) = create_resolved_target(dev, width, height)?;

        let mut staging_ring = Vec::with_capacity(ring_depth);
        for _ in 0..ring_depth {
            staging_ring.push(create_staging_texture(dev, width, height)?);
        }

        let timestamp_ring = create_timestamp_ring(dev, ring_depth);

        let pass1_vs_blob = compile_shader("pass1_vs", PASS1_HLSL, s!("vs_main"), vs_target)?;
        let pass1_ps_blob = compile_shader("pass1_ps", PASS1_HLSL, s!("ps_main"), ps_target)?;
        let pass2_src = if sample_count == 1 {
            format!("{PASS2_COMMON_HLSL}\n{PASS2_RESOLVE_SINGLE_BODY}")
        } else {
            format!("{PASS2_COMMON_HLSL}\n{PASS2_RESOLVE_MSAA_BODY}")
        };
        let pass2_vs_blob = compile_shader("pass2_vs", &pass2_src, s!("vs_fullscreen"), vs_target)?;
        let pass2_ps_blob = compile_shader("pass2_ps", &pass2_src, s!("ps_resolve"), ps_target)?;

        let pass1_vs = create_vertex_shader(dev, &pass1_vs_blob)?;
        let pass1_ps = create_pixel_shader(dev, &pass1_ps_blob)?;
        let input_layout = create_input_layout(dev, &pass1_vs_blob)?;
        let pass2_vs = create_vertex_shader(dev, &pass2_vs_blob)?;
        let pass2_ps = create_pixel_shader(dev, &pass2_ps_blob)?;

        let scene_cb = create_dynamic_cb(dev, size_of::<SceneConstants>() as u32)?;
        let resolve_cb_agx = create_immutable_cb(
            dev,
            bytemuck::bytes_of(&ResolveConstants {
                sample_count,
                apply_agx: 1,
                _pad: [0; 2],
            }),
        )?;
        let resolve_cb_linear = create_immutable_cb(
            dev,
            bytemuck::bytes_of(&ResolveConstants {
                sample_count,
                apply_agx: 0,
                _pad: [0; 2],
            }),
        )?;

        let (cube_verts, cube_indices) = build_beveled_cube(0.14);
        let cube_vb = create_immutable_buffer(
            dev,
            bytemuck::cast_slice(&cube_verts),
            D3D11_BIND_VERTEX_BUFFER.0 as u32,
        )?;
        let cube_ib = create_immutable_buffer(
            dev,
            bytemuck::cast_slice(&cube_indices),
            D3D11_BIND_INDEX_BUFFER.0 as u32,
        )?;
        let cube_index_count = cube_indices.len() as u32;

        let (quad_verts, quad_indices) = build_unit_quad();
        let quad_vb = create_immutable_buffer(
            dev,
            bytemuck::cast_slice(&quad_verts),
            D3D11_BIND_VERTEX_BUFFER.0 as u32,
        )?;
        let quad_ib = create_immutable_buffer(
            dev,
            bytemuck::cast_slice(&quad_indices),
            D3D11_BIND_INDEX_BUFFER.0 as u32,
        )?;
        let quad_index_count = quad_indices.len() as u32;

        let white_tex_data = DecodedTexture {
            width: 1,
            height: 1,
            rgba: vec![255, 255, 255, 255],
        };
        let (fallback_white_tex, fallback_white_srv) =
            create_srgb_texture_srv(dev, &white_tex_data)?;
        let linear_sampler = create_linear_sampler(dev)?;

        let raster_cull_back_ccw = create_rasterizer_state(dev, D3D11_CULL_BACK, true)?;
        let raster_no_cull = create_rasterizer_state(dev, D3D11_CULL_NONE, true)?;
        let depth_write = create_depth_state(dev, true, D3D11_DEPTH_WRITE_MASK_ALL)?;
        let depth_no_write = create_depth_state(dev, true, D3D11_DEPTH_WRITE_MASK_ZERO)?;
        let depth_disabled = create_depth_state(dev, false, D3D11_DEPTH_WRITE_MASK_ZERO)?;
        let blend_opaque = create_blend_state(dev, false)?;
        let blend_straight_over = create_blend_state(dev, true)?;

        Ok(Self {
            width,
            height,
            ring_depth,
            sample_count,
            frame_index: 0,
            slots_written: 0,
            msaa_rtv,
            msaa_srv,
            msaa_dsv,
            resolved_rtv,
            _msaa_color: msaa_color,
            _msaa_depth: msaa_depth,
            resolved_bgra,
            staging_ring,
            timestamp_ring,
            pass1_vs,
            pass1_ps,
            input_layout,
            pass2_vs,
            pass2_ps,
            scene_cb,
            resolve_cb_agx,
            resolve_cb_linear,
            cube_vb,
            cube_ib,
            cube_index_count,
            quad_vb,
            quad_ib,
            quad_index_count,
            fallback_white_srv,
            _fallback_white_tex: fallback_white_tex,
            linear_sampler,
            uploaded_scene: None,
            raster_cull_back_ccw,
            raster_no_cull,
            depth_write,
            depth_no_write,
            depth_disabled,
            blend_opaque,
            blend_straight_over,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn ring_depth(&self) -> usize {
        self.ring_depth
    }

    pub fn sample_count(&self) -> u32 {
        self.sample_count
    }

    /// Uploads normalized GLB geometry and PBR textures into immutable D3D11 buffers/SRVs.
    pub fn upload_scene(
        &mut self,
        d3d: &D3D11Device,
        scene: &LoadedScene,
    ) -> Result<(), ViewportError> {
        let dev = d3d.device();
        let mut materials = Vec::with_capacity(scene.materials.len());
        for mat in &scene.materials {
            let (tex, srv) = match &mat.base_color_texture {
                Some(img) => {
                    let (t, s) = create_srgb_texture_srv(dev, img)?;
                    (Some(t), Some(s))
                }
                None => (None, None),
            };
            materials.push(GpuMaterial {
                base_color_factor: mat.base_color_factor,
                metallic_factor: mat.metallic_factor,
                roughness_factor: mat.roughness_factor,
                emissive_factor: mat.emissive_factor,
                base_color_srv: srv,
                _base_color_tex: tex,
            });
        }

        let mut primitives = Vec::with_capacity(scene.primitives.len());
        for prim in &scene.primitives {
            if prim.vertices.is_empty() || prim.indices.is_empty() {
                continue;
            }
            let vb = create_immutable_buffer(
                dev,
                bytemuck::cast_slice(&prim.vertices),
                D3D11_BIND_VERTEX_BUFFER.0 as u32,
            )?;
            let ib = create_immutable_buffer(
                dev,
                bytemuck::cast_slice(&prim.indices),
                D3D11_BIND_INDEX_BUFFER.0 as u32,
            )?;
            primitives.push(GpuPrimitive {
                vb,
                ib,
                index_count: prim.indices.len() as u32,
                material_index: prim.material_index.min(materials.len().saturating_sub(1)),
                double_sided: prim.double_sided,
                alpha_blend: prim.alpha_blend,
            });
        }

        self.uploaded_scene = Some(GpuScene {
            primitives,
            materials,
            hotspots: scene.hotspots.clone(),
            min_y: scene.min_y,
        });
        Ok(())
    }

    pub fn clear_scene(&mut self) {
        self.uploaded_scene = None;
    }

    /// Executes Pass 1 (MSAA HDR PBR/IBL), Pass 2 (unpremultiply + optional AgX + sRGB resolve
    /// to Straight BGRA), copies into `staging_ring[frame % ring_depth]`, and maps either the
    /// current slot (`sync_readback = true` or `ring_depth == 1`) or the oldest completed slot.
    pub fn render_frame(
        &mut self,
        d3d: &D3D11Device,
        scene: SceneMode,
        sync_readback: bool,
    ) -> Result<RenderedFrame, ViewportError> {
        let total_sw = Stopwatch::start();
        let ctx = d3d.context();
        let write_slot = (self.frame_index as usize) % self.ring_depth;

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.width as f32,
            Height: self.height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        // Poll any completed GPU timestamp slot BEFORE overwriting; only Begin/End when !in_flight.
        let mut gpu_times = (None, None, None, None);
        let mut recording_ts = false;
        if let Some(ts) = self.timestamp_ring.get_mut(write_slot) {
            if ts.in_flight {
                gpu_times = poll_timestamp_slot(ctx, ts);
            }
            if !ts.in_flight {
                unsafe {
                    ctx.Begin(&ts.disjoint);
                    ctx.End(&ts.t_start);
                }
                recording_ts = true;
            }
        }

        // --- Pass 1: Geometry into MSAA R16G16B16A16_FLOAT + D32_FLOAT ---
        let p1_sw = Stopwatch::start();
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(self.msaa_rtv.clone())]), &self.msaa_dsv);
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.ClearRenderTargetView(&self.msaa_rtv, &[0.0, 0.0, 0.0, 0.0]);
            ctx.ClearDepthStencilView(&self.msaa_dsv, 1, 1.0, 0);

            ctx.IASetInputLayout(&self.input_layout);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.pass1_vs, None);
            ctx.PSSetShader(&self.pass1_ps, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.scene_cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.scene_cb.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.linear_sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(self.fallback_white_srv.clone())]));
        }

        let apply_agx = match scene {
            SceneMode::Showcase { yaw_rad, pitch_rad } => {
                self.draw_showcase(ctx, yaw_rad, pitch_rad)?;
                true
            }
            SceneMode::SolidQuad {
                linear_rgb,
                angle_rad,
                scale,
            } => {
                self.draw_solid_quad(ctx, linear_rgb, angle_rad, scale)?;
                false
            }
            SceneMode::LoadedModel {
                camera,
                highlighted_hotspot,
                accent_rgb,
            } => {
                self.draw_loaded_model(ctx, camera, highlighted_hotspot, accent_rgb)?;
                true
            }
        };
        let pass1_draw_ms = p1_sw.elapsed_ms();

        if recording_ts && let Some(ts) = self.timestamp_ring.get(write_slot) {
            unsafe { ctx.End(&ts.t_after_pass1) };
        }

        // --- Pass 2: Fullscreen Resolve + Unpremultiply + AgX + Linear->sRGB into B8G8R8A8_UNORM ---
        let p2_sw = Stopwatch::start();
        let resolve_cb = if apply_agx {
            &self.resolve_cb_agx
        } else {
            &self.resolve_cb_linear
        };
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(self.resolved_rtv.clone())]), None);
            ctx.RSSetState(&self.raster_no_cull);
            ctx.OMSetDepthStencilState(&self.depth_disabled, 0);
            ctx.OMSetBlendState(&self.blend_opaque, None, 0xFFFF_FFFF);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.pass2_vs, None);
            ctx.PSSetShader(&self.pass2_ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(resolve_cb.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(self.msaa_srv.clone())]));
            ctx.Draw(3, 0);
            // Unbind SRV slot 0 immediately to prevent RTV/SRV hazard on the next frame.
            ctx.PSSetShaderResources(0, Some(&[None]));
        }
        let pass2_resolve_ms = p2_sw.elapsed_ms();

        if recording_ts && let Some(ts) = self.timestamp_ring.get(write_slot) {
            unsafe { ctx.End(&ts.t_after_pass2) };
        }

        // --- Copy resolved BGRA to staging ring ---
        let copy_sw = Stopwatch::start();
        unsafe {
            ctx.CopyResource(&self.staging_ring[write_slot], &self.resolved_bgra);
        }
        let copy_to_staging_ms = copy_sw.elapsed_ms();

        if recording_ts && let Some(ts) = self.timestamp_ring.get_mut(write_slot) {
            unsafe {
                ctx.End(&ts.t_after_copy);
                ctx.End(&ts.disjoint);
            }
            ts.in_flight = true;
        }

        self.frame_index += 1;
        self.slots_written = (self.slots_written + 1).min(self.ring_depth);

        let read_slot = if sync_readback || self.ring_depth == 1 {
            Some(write_slot)
        } else if self.slots_written >= self.ring_depth {
            Some((write_slot + 1) % self.ring_depth)
        } else {
            None
        };

        let mut map_and_cpu_copy_ms = 0.0;
        let mut render_image_wrap_ms = 0.0;
        let mut image = None;

        if let Some(slot) = read_slot {
            let map_sw = Stopwatch::start();
            let bgra = self.read_staging_slot(ctx, slot)?;
            map_and_cpu_copy_ms = map_sw.elapsed_ms();

            let wrap_sw = Stopwatch::start();
            image = Some(wrap_straight_bgra_render_image(
                self.width,
                self.height,
                bgra,
            )?);
            render_image_wrap_ms = wrap_sw.elapsed_ms();
        }

        let total_bridge_ms = total_sw.elapsed_ms();
        d3d.check_device_status()?;

        Ok(RenderedFrame {
            image,
            timings: FrameTimings {
                pass1_draw_ms,
                pass2_resolve_ms,
                copy_to_staging_ms,
                map_and_cpu_copy_ms,
                render_image_wrap_ms,
                total_bridge_ms,
                gpu_pass1_ms: gpu_times.0,
                gpu_pass2_ms: gpu_times.1,
                gpu_copy_ms: gpu_times.2,
                gpu_total_ms: gpu_times.3,
                readback_produced_frame: read_slot.is_some(),
            },
        })
    }

    fn draw_showcase(
        &self,
        ctx: &ID3D11DeviceContext,
        yaw_rad: f32,
        pitch_rad: f32,
    ) -> Result<(), ViewportError> {
        let aspect = self.width as f32 / self.height as f32;
        let eye = Vec3::new(0.0, 1.45, 4.4);
        let target = Vec3::new(0.0, -0.08, 0.0);
        let proj = mat4_perspective_rh(42.0_f32.to_radians(), aspect, 0.1, 20.0);
        let view = mat4_look_at_rh(eye, target, Vec3::Y);
        let vp = proj * view;

        // 1. Opaque PBR beveled cube.
        let model = Mat4::from_rotation_x(pitch_rad) * Mat4::from_rotation_y(yaw_rad);
        let mvp = vp * model;
        let normal_mat = normal_matrix_for(model);
        upload_cb(
            ctx,
            &self.scene_cb,
            &SceneConstants {
                mvp: mvp.to_cols_array_2d(),
                model: model.to_cols_array_2d(),
                normal_mat: normal_mat.to_cols_array_2d(),
                base_color_factor: [0.34, 0.54, 0.86, 1.0],
                material_params: [0.65, 0.30, 0.0, 0.0],
                emissive_and_highlight: [0.0, 0.0, 0.0, 0.0],
                camera_pos_and_pad: [eye.x, eye.y, eye.z, 0.0],
            },
        )?;
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;
        unsafe {
            ctx.RSSetState(&self.raster_cull_back_ccw);
            ctx.OMSetDepthStencilState(&self.depth_write, 0);
            ctx.OMSetBlendState(&self.blend_opaque, None, 0xFFFF_FFFF);
            ctx.IASetVertexBuffers(
                0,
                1,
                Some(&Some(self.cube_vb.clone())),
                Some(&stride),
                Some(&offset),
            );
            ctx.IASetIndexBuffer(&self.cube_ib, DXGI_FORMAT_R16_UINT, 0);
            ctx.DrawIndexed(self.cube_index_count, 0, 0);
        }

        // 2. Soft translucent ground contact shadow quad.
        self.draw_contact_shadow(ctx, vp, -1.28, 1.85, eye)
    }

    fn draw_loaded_model(
        &self,
        ctx: &ID3D11DeviceContext,
        camera: CameraPose,
        highlighted_hotspot: Option<usize>,
        accent_rgb: [f32; 3],
    ) -> Result<(), ViewportError> {
        let Some(scene) = &self.uploaded_scene else {
            return Ok(());
        };
        let aspect = self.width as f32 / self.height as f32;
        let vp = camera.vp_matrix(aspect);
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;

        // 1. Contact shadow under the normalized model's lowest point.
        self.draw_contact_shadow(ctx, vp, scene.min_y - 0.02, 1.45, camera.eye)?;

        // 2. Opaque primitives first, then translucent alpha-blend primitives.
        for translucent_pass in [false, true] {
            unsafe {
                if translucent_pass {
                    ctx.OMSetDepthStencilState(&self.depth_no_write, 0);
                    ctx.OMSetBlendState(&self.blend_straight_over, None, 0xFFFF_FFFF);
                } else {
                    ctx.OMSetDepthStencilState(&self.depth_write, 0);
                    ctx.OMSetBlendState(&self.blend_opaque, None, 0xFFFF_FFFF);
                }
            }
            for prim in &scene.primitives {
                if prim.alpha_blend != translucent_pass {
                    continue;
                }
                let mat = &scene.materials[prim.material_index];
                let has_tex = mat.base_color_srv.is_some();
                let srv = mat
                    .base_color_srv
                    .as_ref()
                    .unwrap_or(&self.fallback_white_srv);

                upload_cb(
                    ctx,
                    &self.scene_cb,
                    &SceneConstants {
                        mvp: vp.to_cols_array_2d(),
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        normal_mat: Mat4::IDENTITY.to_cols_array_2d(),
                        base_color_factor: mat.base_color_factor,
                        material_params: [
                            mat.metallic_factor,
                            mat.roughness_factor,
                            0.0,
                            if has_tex { 1.0 } else { 0.0 },
                        ],
                        emissive_and_highlight: [
                            mat.emissive_factor[0],
                            mat.emissive_factor[1],
                            mat.emissive_factor[2],
                            0.0,
                        ],
                        camera_pos_and_pad: [camera.eye.x, camera.eye.y, camera.eye.z, 0.0],
                    },
                )?;
                unsafe {
                    ctx.RSSetState(if prim.double_sided {
                        &self.raster_no_cull
                    } else {
                        &self.raster_cull_back_ccw
                    });
                    ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
                    ctx.IASetVertexBuffers(
                        0,
                        1,
                        Some(&Some(prim.vb.clone())),
                        Some(&stride),
                        Some(&offset),
                    );
                    ctx.IASetIndexBuffer(&prim.ib, DXGI_FORMAT_R32_UINT, 0);
                    ctx.DrawIndexed(prim.index_count, 0, 0);
                }
            }
        }

        // 3. Billboarded hotspot reticle markers.
        if !scene.hotspots.is_empty() {
            let forward = (camera.target - camera.eye).normalize_or_zero();
            let right = if forward.length_squared() > 1e-6 {
                let r = forward.cross(Vec3::Y);
                if r.length_squared() > 1e-6 {
                    r.normalize()
                } else {
                    Vec3::X
                }
            } else {
                Vec3::X
            };
            let up = right.cross(forward).normalize_or_zero();

            unsafe {
                ctx.RSSetState(&self.raster_no_cull);
                ctx.OMSetDepthStencilState(&self.depth_disabled, 0);
                ctx.OMSetBlendState(&self.blend_straight_over, None, 0xFFFF_FFFF);
                ctx.PSSetShaderResources(0, Some(&[Some(self.fallback_white_srv.clone())]));
                ctx.IASetVertexBuffers(
                    0,
                    1,
                    Some(&Some(self.quad_vb.clone())),
                    Some(&stride),
                    Some(&offset),
                );
                ctx.IASetIndexBuffer(&self.quad_ib, DXGI_FORMAT_R16_UINT, 0);
            }

            for (idx, hotspot) in scene.hotspots.iter().enumerate() {
                let active = highlighted_hotspot == Some(idx);
                let size = if active {
                    hotspot.radius.clamp(0.085, 0.19) * 1.25
                } else {
                    hotspot.radius.clamp(0.065, 0.15)
                };
                let model = Mat4::from_cols(
                    (right * size).extend(0.0),
                    (up * size).extend(0.0),
                    ((-forward) * size).extend(0.0),
                    hotspot.position.extend(1.0),
                );
                let mvp = vp * model;
                let (color, emissive) = if active {
                    (
                        [accent_rgb[0], accent_rgb[1], accent_rgb[2], 0.96],
                        [0.0, 0.0, 0.0, 0.0],
                    )
                } else {
                    ([0.85, 0.88, 0.92, 0.55], [0.0, 0.0, 0.0, 0.0])
                };
                upload_cb(
                    ctx,
                    &self.scene_cb,
                    &SceneConstants {
                        mvp: mvp.to_cols_array_2d(),
                        model: model.to_cols_array_2d(),
                        normal_mat: Mat4::IDENTITY.to_cols_array_2d(),
                        base_color_factor: color,
                        material_params: [0.0, 1.0, 3.0, 0.0],
                        emissive_and_highlight: emissive,
                        camera_pos_and_pad: [camera.eye.x, camera.eye.y, camera.eye.z, 0.0],
                    },
                )?;
                unsafe {
                    ctx.DrawIndexed(self.quad_index_count, 0, 0);
                }
            }
        }

        Ok(())
    }

    fn draw_contact_shadow(
        &self,
        ctx: &ID3D11DeviceContext,
        vp: Mat4,
        y: f32,
        scale: f32,
        eye: Vec3,
    ) -> Result<(), ViewportError> {
        let model = Mat4::from_translation(Vec3::new(0.0, y, 0.0))
            * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2)
            * Mat4::from_scale(Vec3::new(scale, scale, 1.0));
        let mvp = vp * model;
        upload_cb(
            ctx,
            &self.scene_cb,
            &SceneConstants {
                mvp: mvp.to_cols_array_2d(),
                model: model.to_cols_array_2d(),
                normal_mat: Mat4::IDENTITY.to_cols_array_2d(),
                base_color_factor: [0.012, 0.016, 0.024, 1.0],
                material_params: [0.0, 1.0, 2.0, 0.0],
                emissive_and_highlight: [0.0; 4],
                camera_pos_and_pad: [eye.x, eye.y, eye.z, 0.0],
            },
        )?;
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;
        unsafe {
            ctx.RSSetState(&self.raster_no_cull);
            ctx.OMSetDepthStencilState(&self.depth_no_write, 0);
            ctx.OMSetBlendState(&self.blend_straight_over, None, 0xFFFF_FFFF);
            ctx.IASetVertexBuffers(
                0,
                1,
                Some(&Some(self.quad_vb.clone())),
                Some(&stride),
                Some(&offset),
            );
            ctx.IASetIndexBuffer(&self.quad_ib, DXGI_FORMAT_R16_UINT, 0);
            ctx.DrawIndexed(self.quad_index_count, 0, 0);
        }
        Ok(())
    }

    fn draw_solid_quad(
        &self,
        ctx: &ID3D11DeviceContext,
        linear_rgb: [f32; 3],
        angle_rad: f32,
        scale: f32,
    ) -> Result<(), ViewportError> {
        let aspect = self.width as f32 / self.height as f32;
        let model =
            Mat4::from_rotation_z(angle_rad) * Mat4::from_scale(Vec3::new(scale, scale, 1.0));
        let ortho = Mat4::from_scale(Vec3::new(1.0 / aspect.max(1e-4), 1.0, 1.0));
        let mvp = ortho * model;
        upload_cb(
            ctx,
            &self.scene_cb,
            &SceneConstants {
                mvp: mvp.to_cols_array_2d(),
                model: model.to_cols_array_2d(),
                normal_mat: Mat4::IDENTITY.to_cols_array_2d(),
                base_color_factor: [linear_rgb[0], linear_rgb[1], linear_rgb[2], 1.0],
                material_params: [0.0, 1.0, 1.0, 0.0],
                emissive_and_highlight: [0.0; 4],
                camera_pos_and_pad: [0.0, 0.0, 1.0, 0.0],
            },
        )?;
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;
        unsafe {
            ctx.RSSetState(&self.raster_no_cull);
            ctx.OMSetDepthStencilState(&self.depth_disabled, 0);
            ctx.OMSetBlendState(&self.blend_opaque, None, 0xFFFF_FFFF);
            ctx.IASetVertexBuffers(
                0,
                1,
                Some(&Some(self.quad_vb.clone())),
                Some(&stride),
                Some(&offset),
            );
            ctx.IASetIndexBuffer(&self.quad_ib, DXGI_FORMAT_R16_UINT, 0);
            ctx.DrawIndexed(self.quad_index_count, 0, 0);
        }
        Ok(())
    }

    fn read_staging_slot(
        &self,
        ctx: &ID3D11DeviceContext,
        slot: usize,
    ) -> Result<Vec<u8>, ViewportError> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            ctx.Map(
                &self.staging_ring[slot],
                0,
                D3D11_MAP_READ,
                0,
                Some(&mut mapped),
            )
        }
        .map_err(|e| classify_dx_error("ID3D11DeviceContext::Map", e))?;

        let guard = MappedTexture {
            context: ctx,
            texture: &self.staging_ring[slot],
            mapped,
        };

        let row_bytes = (self.width as usize) * 4;
        let height = self.height as usize;
        let pitch = guard.mapped.RowPitch as usize;
        let mut out = vec![0u8; row_bytes * height];

        if pitch < row_bytes {
            return Err(ViewportError::Dx {
                op: "staging RowPitch check",
                hresult: -1,
                message: format!("RowPitch {pitch} < row_bytes {row_bytes}"),
            });
        }

        let src_base = guard.mapped.pData.cast::<u8>();
        if pitch == row_bytes {
            unsafe {
                std::ptr::copy_nonoverlapping(src_base, out.as_mut_ptr(), row_bytes * height);
            }
        } else {
            for row in 0..height {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src_base.add(row * pitch),
                        out.as_mut_ptr().add(row * row_bytes),
                        row_bytes,
                    );
                }
            }
        }
        drop(guard);
        Ok(out)
    }
}

fn normal_matrix_for(model: Mat4) -> Mat4 {
    let linear = Mat3::from_mat4(model);
    if linear.determinant().abs() > 1e-10 {
        Mat4::from_mat3(linear.inverse().transpose())
    } else {
        Mat4::IDENTITY
    }
}

/// Wraps contiguous `[B, G, R, A]` straight-alpha sRGB bytes directly into GPUI `RenderImage`
/// without byte reordering or alpha premultiplication.
pub(crate) fn wrap_straight_bgra_render_image(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
) -> Result<Arc<RenderImage>, ViewportError> {
    let img = RgbaImage::from_raw(width, height, bgra).ok_or(ViewportError::InvalidConfig(
        "BGRA buffer length does not match width * height * 4",
    ))?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Ok(Arc::new(RenderImage::new(frames)))
}

fn choose_msaa_sample_count(dev: &ID3D11Device) -> u32 {
    let color_levels = unsafe {
        dev.CheckMultisampleQualityLevels(DXGI_FORMAT_R16G16B16A16_FLOAT, PREFERRED_MSAA_SAMPLES)
    }
    .unwrap_or(0);
    let depth_levels =
        unsafe { dev.CheckMultisampleQualityLevels(DXGI_FORMAT_D32_FLOAT, PREFERRED_MSAA_SAMPLES) }
            .unwrap_or(0);
    if color_levels > 0 && depth_levels > 0 {
        PREFERRED_MSAA_SAMPLES
    } else {
        1
    }
}

fn create_msaa_color_target(
    dev: &ID3D11Device,
    width: u32,
    height: u32,
    sample_count: u32,
) -> Result<
    (
        ID3D11Texture2D,
        ID3D11RenderTargetView,
        ID3D11ShaderResourceView,
    ),
    ViewportError,
> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: sample_count,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| classify_dx_error("CreateTexture2D(msaa_color)", e))?;
    let tex = tex.ok_or(ViewportError::Dx {
        op: "CreateTexture2D(msaa_color)",
        hresult: -1,
        message: "returned null texture".to_string(),
    })?;

    let mut rtv = None;
    unsafe { dev.CreateRenderTargetView(&tex, None, Some(&mut rtv)) }
        .map_err(|e| classify_dx_error("CreateRenderTargetView(msaa_color)", e))?;
    let rtv = rtv.ok_or(ViewportError::Dx {
        op: "CreateRenderTargetView(msaa_color)",
        hresult: -1,
        message: "returned null RTV".to_string(),
    })?;

    let srv_desc = if sample_count == 1 {
        D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        }
    } else {
        D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2DMS,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DMS: Default::default(),
            },
        }
    };
    let mut srv = None;
    unsafe { dev.CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv)) }
        .map_err(|e| classify_dx_error("CreateShaderResourceView(msaa_color)", e))?;
    let srv = srv.ok_or(ViewportError::Dx {
        op: "CreateShaderResourceView(msaa_color)",
        hresult: -1,
        message: "returned null SRV".to_string(),
    })?;
    Ok((tex, rtv, srv))
}

fn create_msaa_depth_target(
    dev: &ID3D11Device,
    width: u32,
    height: u32,
    sample_count: u32,
) -> Result<(ID3D11Texture2D, ID3D11DepthStencilView), ViewportError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_D32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: sample_count,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| classify_dx_error("CreateTexture2D(msaa_depth)", e))?;
    let tex = tex.ok_or(ViewportError::Dx {
        op: "CreateTexture2D(msaa_depth)",
        hresult: -1,
        message: "returned null depth texture".to_string(),
    })?;

    let mut dsv = None;
    unsafe { dev.CreateDepthStencilView(&tex, None, Some(&mut dsv)) }
        .map_err(|e| classify_dx_error("CreateDepthStencilView", e))?;
    let dsv = dsv.ok_or(ViewportError::Dx {
        op: "CreateDepthStencilView",
        hresult: -1,
        message: "returned null DSV".to_string(),
    })?;
    Ok((tex, dsv))
}

fn create_resolved_target(
    dev: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView), ViewportError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| classify_dx_error("CreateTexture2D(resolved_bgra)", e))?;
    let tex = tex.ok_or(ViewportError::Dx {
        op: "CreateTexture2D(resolved_bgra)",
        hresult: -1,
        message: "returned null resolved texture".to_string(),
    })?;

    let mut rtv = None;
    unsafe { dev.CreateRenderTargetView(&tex, None, Some(&mut rtv)) }
        .map_err(|e| classify_dx_error("CreateRenderTargetView(resolved_bgra)", e))?;
    let rtv = rtv.ok_or(ViewportError::Dx {
        op: "CreateRenderTargetView(resolved_bgra)",
        hresult: -1,
        message: "returned null resolved RTV".to_string(),
    })?;
    Ok((tex, rtv))
}

fn create_srgb_texture_srv(
    dev: &ID3D11Device,
    texture: &DecodedTexture,
) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView), ViewportError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: texture.width,
        Height: texture.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: texture.rgba.as_ptr().cast::<c_void>(),
        SysMemPitch: texture.width * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }
        .map_err(|e| classify_dx_error("CreateTexture2D(base_color_srgb)", e))?;
    let tex = tex.ok_or(ViewportError::Dx {
        op: "CreateTexture2D(base_color_srgb)",
        hresult: -1,
        message: "returned null base color texture".to_string(),
    })?;
    let mut srv = None;
    unsafe { dev.CreateShaderResourceView(&tex, None, Some(&mut srv)) }
        .map_err(|e| classify_dx_error("CreateShaderResourceView(base_color_srgb)", e))?;
    let srv = srv.ok_or(ViewportError::Dx {
        op: "CreateShaderResourceView(base_color_srgb)",
        hresult: -1,
        message: "returned null base color SRV".to_string(),
    })?;
    Ok((tex, srv))
}

fn create_linear_sampler(dev: &ID3D11Device) -> Result<ID3D11SamplerState, ViewportError> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_WRAP,
        AddressV: D3D11_TEXTURE_ADDRESS_WRAP,
        AddressW: D3D11_TEXTURE_ADDRESS_WRAP,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
        ..Default::default()
    };
    let mut sampler = None;
    unsafe { dev.CreateSamplerState(&desc, Some(&mut sampler)) }
        .map_err(|e| classify_dx_error("CreateSamplerState", e))?;
    sampler.ok_or(ViewportError::Dx {
        op: "CreateSamplerState",
        hresult: -1,
        message: "returned null sampler state".to_string(),
    })
}

fn create_staging_texture(
    dev: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, ViewportError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| classify_dx_error("CreateTexture2D(staging)", e))?;
    tex.ok_or(ViewportError::Dx {
        op: "CreateTexture2D(staging)",
        hresult: -1,
        message: "returned null staging texture".to_string(),
    })
}

fn create_timestamp_ring(dev: &ID3D11Device, ring_depth: usize) -> Vec<TimestampSlot> {
    let create = |query_type| -> Option<ID3D11Query> {
        let desc = D3D11_QUERY_DESC {
            Query: query_type,
            MiscFlags: 0,
        };
        let mut q = None;
        unsafe { dev.CreateQuery(&desc, Some(&mut q)) }.ok()?;
        q
    };

    let mut ring = Vec::with_capacity(ring_depth);
    for _ in 0..ring_depth {
        let (
            Some(disjoint),
            Some(t_start),
            Some(t_after_pass1),
            Some(t_after_pass2),
            Some(t_after_copy),
        ) = (
            create(D3D11_QUERY_TIMESTAMP_DISJOINT),
            create(D3D11_QUERY_TIMESTAMP),
            create(D3D11_QUERY_TIMESTAMP),
            create(D3D11_QUERY_TIMESTAMP),
            create(D3D11_QUERY_TIMESTAMP),
        )
        else {
            return Vec::new();
        };
        ring.push(TimestampSlot {
            disjoint,
            t_start,
            t_after_pass1,
            t_after_pass2,
            t_after_copy,
            in_flight: false,
        });
    }
    ring
}

fn query_get_data_exact(
    ctx: &ID3D11DeviceContext,
    query: &ID3D11Query,
    data: *mut c_void,
    size: u32,
    flags: u32,
) -> bool {
    let Ok(async_q) = query.cast::<ID3D11Asynchronous>() else {
        return false;
    };
    let hr = unsafe {
        (Interface::vtable(ctx).GetData)(
            Interface::as_raw(ctx),
            Interface::as_raw(&async_q),
            data,
            size,
            flags,
        )
    };
    hr == windows::Win32::Foundation::S_OK
}

fn poll_timestamp_slot(
    ctx: &ID3D11DeviceContext,
    slot: &mut TimestampSlot,
) -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>) {
    let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;
    let mut disjoint_data = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
    if !query_get_data_exact(
        ctx,
        &slot.disjoint,
        (&raw mut disjoint_data).cast::<c_void>(),
        size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
        flags,
    ) {
        return (None, None, None, None);
    }

    let read_u64 = |q: &ID3D11Query| -> Option<u64> {
        let mut val = 0u64;
        query_get_data_exact(
            ctx,
            q,
            (&raw mut val).cast::<c_void>(),
            size_of::<u64>() as u32,
            flags,
        )
        .then_some(val)
    };

    let (Some(t0), Some(t1), Some(t2), Some(t3)) = (
        read_u64(&slot.t_start),
        read_u64(&slot.t_after_pass1),
        read_u64(&slot.t_after_pass2),
        read_u64(&slot.t_after_copy),
    ) else {
        return (None, None, None, None);
    };
    slot.in_flight = false;

    if disjoint_data.Disjoint.as_bool() || disjoint_data.Frequency == 0 {
        return (None, None, None, None);
    }
    let freq = disjoint_data.Frequency as f64;
    let to_ms = |a: u64, b: u64| b.saturating_sub(a) as f64 * 1000.0 / freq;
    (
        Some(to_ms(t0, t1)),
        Some(to_ms(t1, t2)),
        Some(to_ms(t2, t3)),
        Some(to_ms(t0, t3)),
    )
}

fn compile_shader(
    stage: &'static str,
    source: &str,
    entry: PCSTR,
    target: PCSTR,
) -> Result<ID3DBlob, ViewportError> {
    let mut code = None;
    let mut errors = None;
    let res = unsafe {
        D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(err) = res {
        let msg = errors
            .map(|blob| unsafe {
                let slice = std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                );
                String::from_utf8_lossy(slice).trim().to_string()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| err.message().to_string());
        return Err(ViewportError::ShaderCompile {
            stage,
            message: msg,
        });
    }
    code.ok_or(ViewportError::ShaderCompile {
        stage,
        message: "D3DCompile succeeded with null bytecode blob".to_string(),
    })
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
}

fn create_vertex_shader(
    dev: &ID3D11Device,
    blob: &ID3DBlob,
) -> Result<ID3D11VertexShader, ViewportError> {
    let mut shader = None;
    unsafe { dev.CreateVertexShader(blob_bytes(blob), None, Some(&mut shader)) }
        .map_err(|e| classify_dx_error("CreateVertexShader", e))?;
    shader.ok_or(ViewportError::Dx {
        op: "CreateVertexShader",
        hresult: -1,
        message: "returned null VS".to_string(),
    })
}

fn create_pixel_shader(
    dev: &ID3D11Device,
    blob: &ID3DBlob,
) -> Result<ID3D11PixelShader, ViewportError> {
    let mut shader = None;
    unsafe { dev.CreatePixelShader(blob_bytes(blob), None, Some(&mut shader)) }
        .map_err(|e| classify_dx_error("CreatePixelShader", e))?;
    shader.ok_or(ViewportError::Dx {
        op: "CreatePixelShader",
        hresult: -1,
        message: "returned null PS".to_string(),
    })
}

fn create_input_layout(
    dev: &ID3D11Device,
    vs_blob: &ID3DBlob,
) -> Result<ID3D11InputLayout, ViewportError> {
    let elems = [
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: s!("POSITION"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: s!("NORMAL"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 12,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: s!("TEXCOORD"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 24,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];
    let mut layout = None;
    unsafe { dev.CreateInputLayout(&elems, blob_bytes(vs_blob), Some(&mut layout)) }
        .map_err(|e| classify_dx_error("CreateInputLayout", e))?;
    layout.ok_or(ViewportError::Dx {
        op: "CreateInputLayout",
        hresult: -1,
        message: "returned null input layout".to_string(),
    })
}

fn create_dynamic_cb(dev: &ID3D11Device, byte_width: u32) -> Result<ID3D11Buffer, ViewportError> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: byte_width,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buf = None;
    unsafe { dev.CreateBuffer(&desc, None, Some(&mut buf)) }
        .map_err(|e| classify_dx_error("CreateBuffer(dynamic_cb)", e))?;
    buf.ok_or(ViewportError::Dx {
        op: "CreateBuffer(dynamic_cb)",
        hresult: -1,
        message: "returned null CB".to_string(),
    })
}

fn create_immutable_cb(dev: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11Buffer, ViewportError> {
    create_immutable_buffer(dev, bytes, D3D11_BIND_CONSTANT_BUFFER.0 as u32)
}

fn create_immutable_buffer(
    dev: &ID3D11Device,
    bytes: &[u8],
    bind_flags: u32,
) -> Result<ID3D11Buffer, ViewportError> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes.len() as u32,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: bind_flags,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr().cast::<c_void>(),
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    };
    let mut buf = None;
    unsafe { dev.CreateBuffer(&desc, Some(&init), Some(&mut buf)) }
        .map_err(|e| classify_dx_error("CreateBuffer(immutable)", e))?;
    buf.ok_or(ViewportError::Dx {
        op: "CreateBuffer(immutable)",
        hresult: -1,
        message: "returned null buffer".to_string(),
    })
}

fn upload_cb<T: Pod>(
    ctx: &ID3D11DeviceContext,
    buf: &ID3D11Buffer,
    value: &T,
) -> Result<(), ViewportError> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)) }
        .map_err(|e| classify_dx_error("Map(constant_buffer)", e))?;
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytemuck::bytes_of(value).as_ptr(),
            mapped.pData.cast::<u8>(),
            size_of::<T>(),
        );
        ctx.Unmap(buf, 0);
    }
    Ok(())
}

fn create_rasterizer_state(
    dev: &ID3D11Device,
    cull_mode: windows::Win32::Graphics::Direct3D11::D3D11_CULL_MODE,
    front_ccw: bool,
) -> Result<ID3D11RasterizerState, ViewportError> {
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: cull_mode,
        FrontCounterClockwise: front_ccw.into(),
        DepthClipEnable: true.into(),
        ..Default::default()
    };
    let mut state = None;
    unsafe { dev.CreateRasterizerState(&desc, Some(&mut state)) }
        .map_err(|e| classify_dx_error("CreateRasterizerState", e))?;
    state.ok_or(ViewportError::Dx {
        op: "CreateRasterizerState",
        hresult: -1,
        message: "returned null rasterizer state".to_string(),
    })
}

fn create_depth_state(
    dev: &ID3D11Device,
    depth_enable: bool,
    write_mask: windows::Win32::Graphics::Direct3D11::D3D11_DEPTH_WRITE_MASK,
) -> Result<ID3D11DepthStencilState, ViewportError> {
    let desc = D3D11_DEPTH_STENCIL_DESC {
        DepthEnable: depth_enable.into(),
        DepthWriteMask: write_mask,
        DepthFunc: D3D11_COMPARISON_LESS_EQUAL,
        ..Default::default()
    };
    let mut state = None;
    unsafe { dev.CreateDepthStencilState(&desc, Some(&mut state)) }
        .map_err(|e| classify_dx_error("CreateDepthStencilState", e))?;
    state.ok_or(ViewportError::Dx {
        op: "CreateDepthStencilState",
        hresult: -1,
        message: "returned null depth state".to_string(),
    })
}

fn create_blend_state(
    dev: &ID3D11Device,
    enable_over: bool,
) -> Result<ID3D11BlendState, ViewportError> {
    let mut rt0 = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: enable_over.into(),
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        ..Default::default()
    };
    if enable_over {
        rt0.SrcBlend = D3D11_BLEND_SRC_ALPHA;
        rt0.DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
        rt0.BlendOp = D3D11_BLEND_OP_ADD;
        rt0.SrcBlendAlpha = D3D11_BLEND_ONE;
        rt0.DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
        rt0.BlendOpAlpha = D3D11_BLEND_OP_ADD;
    }
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = rt0;
    let mut state = None;
    unsafe { dev.CreateBlendState(&desc, Some(&mut state)) }
        .map_err(|e| classify_dx_error("CreateBlendState", e))?;
    state.ok_or(ViewportError::Dx {
        op: "CreateBlendState",
        hresult: -1,
        message: "returned null blend state".to_string(),
    })
}

/// Builds a unit quad in XY spanning `[-1, 1]` with normal `+Z` (CCW front-facing in RH) and UV `[0, 1]`.
pub(crate) fn build_unit_quad() -> (Vec<Vertex>, Vec<u16>) {
    let verts = vec![
        Vertex {
            pos: [-1.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 0.0],
        },
        Vertex {
            pos: [-1.0, -1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 1.0],
        },
        Vertex {
            pos: [1.0, -1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 1.0],
        },
        Vertex {
            pos: [1.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 0.0],
        },
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    (verts, indices)
}

/// Builds a chamfered cube (`half_extent = 1.0`, `bevel` inset) with outward winding
/// (`cross(e1, e2) . normal > 0`, CCW front-facing in right-handed coordinates).
pub(crate) fn build_beveled_cube(bevel: f32) -> (Vec<Vertex>, Vec<u16>) {
    let h = 1.0_f32;
    let i = h - bevel;
    let mut verts = Vec::<Vertex>::new();
    let mut indices = Vec::<u16>::new();

    let push_tri_outward = |verts: &mut Vec<Vertex>,
                            indices: &mut Vec<u16>,
                            p0: [f32; 3],
                            p1: [f32; 3],
                            p2: [f32; 3],
                            n0: [f32; 3],
                            n1: [f32; 3],
                            n2: [f32; 3],
                            outward: [f32; 3]| {
        let base = verts.len() as u16;
        let e1 = Vec3::from_array(p1) - Vec3::from_array(p0);
        let e2 = Vec3::from_array(p2) - Vec3::from_array(p0);
        if e1.cross(e2).dot(Vec3::from_array(outward)) >= 0.0 {
            verts.push(Vertex {
                pos: p0,
                normal: n0,
                uv: [0.0, 0.0],
            });
            verts.push(Vertex {
                pos: p1,
                normal: n1,
                uv: [1.0, 0.0],
            });
            verts.push(Vertex {
                pos: p2,
                normal: n2,
                uv: [1.0, 1.0],
            });
        } else {
            verts.push(Vertex {
                pos: p0,
                normal: n0,
                uv: [0.0, 0.0],
            });
            verts.push(Vertex {
                pos: p2,
                normal: n2,
                uv: [1.0, 1.0],
            });
            verts.push(Vertex {
                pos: p1,
                normal: n1,
                uv: [1.0, 0.0],
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    };

    let push_quad_outward = |verts: &mut Vec<Vertex>,
                             indices: &mut Vec<u16>,
                             c: [[f32; 3]; 4],
                             n: [[f32; 3]; 4],
                             outward: [f32; 3]| {
        push_tri_outward(verts, indices, c[0], c[1], c[2], n[0], n[1], n[2], outward);
        push_tri_outward(verts, indices, c[0], c[2], c[3], n[0], n[2], n[3], outward);
    };

    let face_corner = |axis: usize, s: f32, u: f32, v: f32| -> [f32; 3] {
        match axis {
            0 => [s * h, u, v],
            1 => [u, s * h, v],
            _ => [u, v, s * h],
        }
    };

    for axis in 0..3 {
        for &s in &[-1.0_f32, 1.0_f32] {
            let mut n = [0.0; 3];
            n[axis] = s;
            let corners = [
                face_corner(axis, s, -i, i),
                face_corner(axis, s, i, i),
                face_corner(axis, s, i, -i),
                face_corner(axis, s, -i, -i),
            ];
            push_quad_outward(&mut verts, &mut indices, corners, [n; 4], n);
        }
    }

    let pairs = [(0usize, 1usize, 2usize), (0, 2, 1), (1, 2, 0)];
    for (a, b, c) in pairs {
        for &sa in &[-1.0_f32, 1.0_f32] {
            for &sb in &[-1.0_f32, 1.0_f32] {
                let pt = |va: f32, vb: f32, vc: f32| -> [f32; 3] {
                    let mut p = [0.0; 3];
                    p[a] = va;
                    p[b] = vb;
                    p[c] = vc;
                    p
                };
                let mut outward = [0.0; 3];
                outward[a] = sa;
                outward[b] = sb;
                let outward = Vec3::from_array(outward).normalize_or_zero().to_array();
                let corners = [
                    pt(sa * h, sb * i, -i),
                    pt(sa * h, sb * i, i),
                    pt(sa * i, sb * h, i),
                    pt(sa * i, sb * h, -i),
                ];
                push_quad_outward(&mut verts, &mut indices, corners, [outward; 4], outward);
            }
        }
    }

    for &sx in &[-1.0_f32, 1.0_f32] {
        for &sy in &[-1.0_f32, 1.0_f32] {
            for &sz in &[-1.0_f32, 1.0_f32] {
                let p0 = [sx * h, sy * i, sz * i];
                let p1 = [sx * i, sy * h, sz * i];
                let p2 = [sx * i, sy * i, sz * h];
                let outward = Vec3::new(sx, sy, sz).normalize().to_array();
                push_tri_outward(
                    &mut verts,
                    &mut indices,
                    p0,
                    p1,
                    p2,
                    outward,
                    outward,
                    outward,
                    outward,
                );
            }
        }
    }

    (verts, indices)
}
