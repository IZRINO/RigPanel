//! In-memory GLB v2 scene loader supporting standard `F32` attributes and
//! `KHR_mesh_quantization` (`I8`/`U8`/`I16`/`U16` normalized/unnormalized).
//!
//! Enforces strict offline safety checks mirroring Stage 2A preflight:
//! - hard 2 MiB payload cap, 80k triangle cap, 240k vertex cap
//! - zero file I/O, zero network access, zero external or `data:` URIs
//! - extension allowlist (`KHR_materials_emissive_strength`, `KHR_mesh_quantization`)
//! - bounded in-memory texture decoding with clean fallback to `base_color_factor`

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Cursor;

use glam::{Mat3, Mat4, Vec3};
use gltf::accessor::{DataType, Dimensions};
use gltf::buffer::Source as BufferSource;
use gltf::image::Source as ImageSource;
use gltf::material::AlphaMode;
use gltf::mesh::Mode;
use rigpanel_platform::ModelHotspot;

use crate::viewport3d::picking::HotspotVolume;
use crate::viewport3d::pipeline::Vertex;

pub const MAX_MODEL_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MODEL_TRIANGLES: usize = 80_000;
pub const MAX_MODEL_VERTICES: usize = 240_000;
pub const ALLOWED_GLTF_EXTENSIONS: &[&str] =
    &["KHR_materials_emissive_strength", "KHR_mesh_quantization"];

const GLB_MAGIC: &[u8; 4] = b"glTF";
const GLB_VERSION: u32 = 2;
const GLB_HEADER_BYTES: usize = 12;
const GLB_CHUNK_HEADER_BYTES: usize = 8;
const GLB_CHUNK_TYPE_JSON: u32 = 0x4E4F_534A;
const GLB_CHUNK_TYPE_BIN: u32 = 0x004E_4942;
const MAX_NODE_DEPTH: usize = 64;
const MAX_TEXTURE_SIDE: u32 = 2048;
const MAX_TEXTURE_PIXELS: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneError {
    TooLarge,
    InvalidGlb(&'static str),
    ExternalUri,
    DisallowedExtension,
    GeometryBudgetExceeded,
    EmptyMesh,
    UnsupportedAttribute(&'static str),
    MissingHotspotNode(String),
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "GLB model exceeds 2 MiB limit"),
            Self::InvalidGlb(reason) => write!(f, "invalid GLB model: {reason}"),
            Self::ExternalUri => write!(f, "GLB model must not contain external or data URIs"),
            Self::DisallowedExtension => write!(f, "GLB model uses a disallowed glTF extension"),
            Self::GeometryBudgetExceeded => write!(f, "GLB model exceeds triangle/vertex budget"),
            Self::EmptyMesh => write!(f, "GLB model contains no triangle geometry"),
            Self::UnsupportedAttribute(attr) => write!(f, "unsupported GLB attribute: {attr}"),
            Self::MissingHotspotNode(name) => write!(f, "missing hotspot GLB node: {name}"),
        }
    }
}

impl std::error::Error for SceneError {}

/// Decoded RGBA8 image bytes sourced from an embedded GLB buffer view.
#[derive(Debug, Clone)]
pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// PBR metallic-roughness material extracted from a glTF material definition.
#[derive(Debug, Clone)]
pub struct SceneMaterial {
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub emissive_factor: [f32; 3],
    pub alpha_blend: bool,
    pub double_sided: bool,
    pub base_color_texture: Option<DecodedTexture>,
}

impl Default for SceneMaterial {
    fn default() -> Self {
        Self {
            base_color_factor: [0.8, 0.8, 0.8, 1.0],
            metallic_factor: 0.0,
            roughness_factor: 0.55,
            emissive_factor: [0.0; 3],
            alpha_blend: false,
            double_sided: false,
            base_color_texture: None,
        }
    }
}

/// Triangle mesh primitive already transformed into normalized unit-sphere scene space.
#[derive(Debug, Clone)]
pub struct ScenePrimitive {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub material_index: usize,
    pub double_sided: bool,
    pub alpha_blend: bool,
}

/// Hotspot resolved into normalized unit-sphere scene space.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedHotspot {
    pub id: String,
    pub label: String,
    pub position: Vec3,
    pub radius: f32,
    pub target: String,
}

impl ResolvedHotspot {
    pub fn volume(&self) -> HotspotVolume {
        HotspotVolume {
            position: self.position,
            radius: self.radius,
        }
    }
}

/// Complete normalized scene ready for GPU upload and raycast picking.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct LoadedScene {
    pub primitives: Vec<ScenePrimitive>,
    pub materials: Vec<SceneMaterial>,
    pub hotspots: Vec<ResolvedHotspot>,
    pub bounds_center: Vec3,
    pub bounds_scale: f32,
    pub min_y: f32,
    pub triangle_count: usize,
    pub vertex_count: usize,
}

impl LoadedScene {
    pub fn hotspot_volumes(&self) -> Vec<HotspotVolume> {
        self.hotspots.iter().map(ResolvedHotspot::volume).collect()
    }
}

/// Parses, validates, decodes, and normalizes an in-memory GLB v2 payload.
pub fn load_glb_bytes(bytes: &[u8], hotspots: &[ModelHotspot]) -> Result<LoadedScene, SceneError> {
    let (json_chunk, bin_chunk) = parse_glb_chunks(bytes)?;
    let raw_json: serde_json::Value =
        serde_json::from_slice(json_chunk).map_err(|_| SceneError::InvalidGlb("bad json chunk"))?;
    let root = raw_json
        .as_object()
        .ok_or(SceneError::InvalidGlb("json root not object"))?;
    check_raw_extensions(root)?;
    check_raw_no_uris(root)?;

    let gltf = gltf::Gltf::from_slice_without_validation(bytes)
        .map_err(|_| SceneError::InvalidGlb("gltf parse failed"))?;
    validate_gltf_json(&gltf)?;

    for ext in gltf
        .document
        .extensions_used()
        .chain(gltf.document.extensions_required())
    {
        if !ALLOWED_GLTF_EXTENSIONS.contains(&ext) {
            return Err(SceneError::DisallowedExtension);
        }
    }

    let bin_bytes = bin_chunk.unwrap_or(&[]);
    for buffer in gltf.buffers() {
        match buffer.source() {
            BufferSource::Bin => {
                if buffer.length() > bin_bytes.len() {
                    return Err(SceneError::InvalidGlb("buffer length exceeds bin chunk"));
                }
            }
            BufferSource::Uri(_) => return Err(SceneError::ExternalUri),
        }
    }
    for image in gltf.images() {
        match image.source() {
            ImageSource::View { view, .. } => validate_buffer_view_bounds(&view, bin_bytes.len())?,
            ImageSource::Uri { .. } => return Err(SceneError::ExternalUri),
        }
    }
    for view in gltf.views() {
        validate_buffer_view_bounds(&view, bin_bytes.len())?;
    }

    // Extract materials (index 0 = default material when a primitive has no material).
    let mut materials = vec![SceneMaterial::default()];
    for mat in gltf.materials() {
        materials.push(extract_material(&mat, bin_bytes));
    }

    let mut primitives = Vec::<ScenePrimitive>::new();
    let mut node_worlds = HashMap::<String, Mat4>::new();
    let mut visited_nodes = HashSet::<usize>::new();
    let mut total_vertices = 0usize;
    let mut total_triangles = 0usize;

    let mut visit_error: Option<SceneError> = None;
    let scene_iter: Box<dyn Iterator<Item = gltf::Node<'_>>> =
        if let Some(scene) = gltf.default_scene().or_else(|| gltf.scenes().next()) {
            Box::new(scene.nodes())
        } else {
            Box::new(gltf.nodes())
        };

    for node in scene_iter {
        visit_node(
            node,
            Mat4::IDENTITY,
            0,
            bin_bytes,
            &materials,
            &mut visited_nodes,
            &mut node_worlds,
            &mut primitives,
            &mut total_vertices,
            &mut total_triangles,
            &mut visit_error,
        );
        if let Some(err) = visit_error {
            return Err(err);
        }
    }

    // Also record named nodes outside the active scene tree if any exist.
    for node in gltf.nodes() {
        if let Some(name) = node.name() {
            node_worlds
                .entry(name.to_owned())
                .or_insert_with(|| Mat4::from_cols_array_2d(&node.transform().matrix()));
        }
    }

    if primitives.is_empty() || total_vertices == 0 || total_triangles == 0 {
        return Err(SceneError::EmptyMesh);
    }

    // Compute world-space AABB and normalize to a unit sphere centered at the origin.
    let mut aabb_min = Vec3::splat(f32::INFINITY);
    let mut aabb_max = Vec3::splat(f32::NEG_INFINITY);
    for prim in &primitives {
        for v in &prim.vertices {
            let p = Vec3::from_array(v.pos);
            if !p.is_finite() {
                return Err(SceneError::InvalidGlb("non-finite position"));
            }
            aabb_min = aabb_min.min(p);
            aabb_max = aabb_max.max(p);
        }
    }
    if !aabb_min.is_finite() || !aabb_max.is_finite() {
        return Err(SceneError::EmptyMesh);
    }

    let bounds_center = (aabb_min + aabb_max) * 0.5;
    let mut max_radius = 0.0_f32;
    for prim in &primitives {
        for v in &prim.vertices {
            let r = (Vec3::from_array(v.pos) - bounds_center).length();
            if r > max_radius {
                max_radius = r;
            }
        }
    }
    if !max_radius.is_finite() || max_radius <= 1e-6 {
        return Err(SceneError::InvalidGlb("degenerate bounding sphere"));
    }
    let bounds_scale = 1.0 / max_radius;

    for prim in &mut primitives {
        for v in &mut prim.vertices {
            let normalized = (Vec3::from_array(v.pos) - bounds_center) * bounds_scale;
            v.pos = normalized.to_array();
        }
    }
    let min_y = (aabb_min.y - bounds_center.y) * bounds_scale;

    // Resolve declared hotspots into normalized unit-sphere space.
    let mut resolved_hotspots = Vec::with_capacity(hotspots.len());
    for h in hotspots {
        let local_pos = Vec3::from_array(h.position);
        if !local_pos.is_finite() || !h.radius.is_finite() || h.radius <= 0.0 {
            return Err(SceneError::InvalidGlb("invalid hotspot coordinates"));
        }
        let world_pos = if let Some(node_name) = h.node.as_deref() {
            let Some(world_mat) = node_worlds.get(node_name) else {
                return Err(SceneError::MissingHotspotNode(node_name.to_owned()));
            };
            world_mat.transform_point3(local_pos)
        } else {
            local_pos
        };
        let position = (world_pos - bounds_center) * bounds_scale;
        let radius = (h.radius * bounds_scale).max(0.04);
        resolved_hotspots.push(ResolvedHotspot {
            id: h.id.clone(),
            label: h.label.clone(),
            position,
            radius,
            target: h.target.clone(),
        });
    }

    Ok(LoadedScene {
        primitives,
        materials,
        hotspots: resolved_hotspots,
        bounds_center,
        bounds_scale,
        min_y,
        triangle_count: total_triangles,
        vertex_count: total_vertices,
    })
}

#[allow(clippy::too_many_arguments)]
fn visit_node(
    node: gltf::Node<'_>,
    parent_world: Mat4,
    depth: usize,
    bin_bytes: &[u8],
    materials: &[SceneMaterial],
    visited_nodes: &mut HashSet<usize>,
    node_worlds: &mut HashMap<String, Mat4>,
    primitives: &mut Vec<ScenePrimitive>,
    total_vertices: &mut usize,
    total_triangles: &mut usize,
    visit_error: &mut Option<SceneError>,
) {
    if visit_error.is_some() {
        return;
    }
    if depth > MAX_NODE_DEPTH {
        *visit_error = Some(SceneError::InvalidGlb("node hierarchy exceeds depth limit"));
        return;
    }
    // glTF scene hierarchies are disjoint forests; rejecting revisited indices
    // blocks both cycles and exponential DAG traversal DoS.
    if !visited_nodes.insert(node.index()) {
        *visit_error = Some(SceneError::InvalidGlb(
            "node hierarchy contains cycle or shared node",
        ));
        return;
    }

    let local = Mat4::from_cols_array_2d(&node.transform().matrix());
    let world = parent_world * local;
    if !world.is_finite() {
        *visit_error = Some(SceneError::InvalidGlb("non-finite node transform"));
        return;
    }
    if let Some(name) = node.name() {
        node_worlds.insert(name.to_owned(), world);
    }

    if let Some(mesh) = node.mesh() {
        let linear = Mat3::from_mat4(world);
        let flip_winding = linear.determinant() < 0.0;
        let normal_mat = if linear.determinant().abs() > 1e-10 {
            linear.inverse().transpose()
        } else {
            Mat3::IDENTITY
        };

        for prim in mesh.primitives() {
            let remaining_vertices = MAX_MODEL_VERTICES.saturating_sub(*total_vertices);
            let remaining_triangles = MAX_MODEL_TRIANGLES.saturating_sub(*total_triangles);
            match decode_primitive(
                &prim,
                bin_bytes,
                world,
                normal_mat,
                flip_winding,
                materials,
                remaining_vertices,
                remaining_triangles,
            ) {
                Ok(Some(decoded)) => {
                    let v_count = decoded.vertices.len();
                    let t_count = decoded.indices.len() / 3;
                    match (
                        total_vertices
                            .checked_add(v_count)
                            .filter(|&c| c <= MAX_MODEL_VERTICES),
                        total_triangles
                            .checked_add(t_count)
                            .filter(|&c| c <= MAX_MODEL_TRIANGLES),
                    ) {
                        (Some(nv), Some(nt)) => {
                            *total_vertices = nv;
                            *total_triangles = nt;
                            primitives.push(decoded);
                        }
                        _ => {
                            *visit_error = Some(SceneError::GeometryBudgetExceeded);
                            return;
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    *visit_error = Some(err);
                    return;
                }
            }
        }
    }

    for child in node.children() {
        visit_node(
            child,
            world,
            depth + 1,
            bin_bytes,
            materials,
            visited_nodes,
            node_worlds,
            primitives,
            total_vertices,
            total_triangles,
            visit_error,
        );
        if visit_error.is_some() {
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_primitive(
    prim: &gltf::Primitive<'_>,
    bin_bytes: &[u8],
    world: Mat4,
    normal_mat: Mat3,
    flip_winding: bool,
    materials: &[SceneMaterial],
    remaining_vertices: usize,
    remaining_triangles: usize,
) -> Result<Option<ScenePrimitive>, SceneError> {
    let positions_acc = prim
        .get(&gltf::Semantic::Positions)
        .ok_or(SceneError::EmptyMesh)?;
    let positions = read_vec3_accessor(&positions_acc, bin_bytes, "POSITION", remaining_vertices)?;
    if positions.is_empty() {
        return Ok(None);
    }

    let max_raw_indices = match prim.mode() {
        Mode::Triangles => remaining_triangles.saturating_mul(3),
        Mode::TriangleStrip | Mode::TriangleFan => remaining_triangles.saturating_add(2),
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => return Ok(None),
    };

    let raw_indices = match prim.indices() {
        Some(acc) => read_indices_accessor(&acc, bin_bytes, positions.len(), max_raw_indices)?,
        None => {
            if positions.len() > max_raw_indices {
                return Err(SceneError::GeometryBudgetExceeded);
            }
            (0..positions.len() as u32).collect()
        }
    };
    let mut indices = triangulate(prim.mode(), &raw_indices, remaining_triangles)?;
    if indices.is_empty() {
        return Ok(None);
    }
    if flip_winding {
        for tri in indices.as_chunks_mut::<3>().0 {
            tri.swap(1, 2);
        }
    }

    let raw_normals = prim
        .get(&gltf::Semantic::Normals)
        .map(|acc| {
            if acc.count() != positions.len() {
                return Err(SceneError::InvalidGlb("NORMAL count mismatch"));
            }
            read_vec3_accessor(&acc, bin_bytes, "NORMAL", remaining_vertices)
        })
        .transpose()?;

    let raw_uvs = prim
        .get(&gltf::Semantic::TexCoords(0))
        .map(|acc| {
            if acc.count() != positions.len() {
                return Err(SceneError::InvalidGlb("TEXCOORD_0 count mismatch"));
            }
            read_vec2_accessor(&acc, bin_bytes, "TEXCOORD_0", remaining_vertices)
        })
        .transpose()?;

    let world_positions: Vec<Vec3> = positions
        .iter()
        .map(|&p| world.transform_point3(p))
        .collect();
    if world_positions.iter().any(|p| !p.is_finite()) {
        return Err(SceneError::InvalidGlb("non-finite transformed position"));
    }

    let normals: Vec<Vec3> = if let Some(norms) = raw_normals {
        norms
            .into_iter()
            .map(|n| {
                let tn = normal_mat * n;
                if tn.is_finite() && tn.length_squared() > 1e-10 {
                    tn.normalize()
                } else {
                    Vec3::Y
                }
            })
            .collect()
    } else {
        compute_smooth_normals(&world_positions, &indices)
    };

    let mut vertices = Vec::with_capacity(world_positions.len());
    for i in 0..world_positions.len() {
        let uv = raw_uvs
            .as_ref()
            .map_or([0.0, 0.0], |uvs| [uvs[i].x, uvs[i].y]);
        vertices.push(Vertex {
            pos: world_positions[i].to_array(),
            normal: normals[i].to_array(),
            uv,
        });
    }

    let material_index = prim
        .material()
        .index()
        .map(|idx| idx + 1)
        .filter(|&idx| idx < materials.len())
        .unwrap_or(0);
    let mat = &materials[material_index];

    Ok(Some(ScenePrimitive {
        vertices,
        indices,
        material_index,
        double_sided: mat.double_sided,
        alpha_blend: mat.alpha_blend,
    }))
}

fn compute_smooth_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let e1 = positions[i1] - positions[i0];
        let e2 = positions[i2] - positions[i0];
        let face = e1.cross(e2);
        if face.is_finite() {
            accum[i0] += face;
            accum[i1] += face;
            accum[i2] += face;
        }
    }
    accum
        .into_iter()
        .map(|n| {
            if n.is_finite() && n.length_squared() > 1e-12 {
                n.normalize()
            } else {
                Vec3::Y
            }
        })
        .collect()
}

fn extract_material(mat: &gltf::Material<'_>, bin_bytes: &[u8]) -> SceneMaterial {
    let pbr = mat.pbr_metallic_roughness();
    let base_color_texture = pbr
        .base_color_texture()
        .and_then(|info| decode_embedded_texture(info.texture().source(), bin_bytes));
    let emissive_strength = mat.emissive_strength().unwrap_or(1.0);
    let emissive_raw = mat.emissive_factor();
    let emissive_factor = if emissive_strength.is_finite() && emissive_strength >= 0.0 {
        [
            (emissive_raw[0] * emissive_strength).max(0.0),
            (emissive_raw[1] * emissive_strength).max(0.0),
            (emissive_raw[2] * emissive_strength).max(0.0),
        ]
    } else {
        [0.0; 3]
    };
    SceneMaterial {
        base_color_factor: pbr.base_color_factor(),
        metallic_factor: pbr.metallic_factor().clamp(0.0, 1.0),
        roughness_factor: pbr.roughness_factor().clamp(0.04, 1.0),
        emissive_factor,
        alpha_blend: matches!(mat.alpha_mode(), AlphaMode::Blend),
        double_sided: mat.double_sided(),
        base_color_texture,
    }
}

fn decode_embedded_texture(image: gltf::Image<'_>, bin_bytes: &[u8]) -> Option<DecodedTexture> {
    let ImageSource::View { view, .. } = image.source() else {
        return None;
    };
    validate_buffer_view_bounds(&view, bin_bytes.len()).ok()?;
    let start = view.offset();
    let end = start.checked_add(view.length())?;
    let bytes = bin_bytes.get(start..end)?;
    if bytes.is_empty() || bytes.len() > MAX_MODEL_BYTES {
        return None;
    }

    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || w > MAX_TEXTURE_SIDE || h > MAX_TEXTURE_SIDE {
        return None;
    }
    if u64::from(w) * u64::from(h) > MAX_TEXTURE_PIXELS {
        return None;
    }

    let decoded = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .into_rgba8();
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        return None;
    }
    Some(DecodedTexture {
        width,
        height,
        rgba: decoded.into_raw(),
    })
}

fn parse_glb_chunks(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), SceneError> {
    if bytes.len() > MAX_MODEL_BYTES {
        return Err(SceneError::TooLarge);
    }
    if bytes.len() < GLB_HEADER_BYTES || &bytes[0..4] != GLB_MAGIC {
        return Err(SceneError::InvalidGlb("bad header magic"));
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let declared_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if version != GLB_VERSION || declared_len != bytes.len() {
        return Err(SceneError::InvalidGlb("bad header version or length"));
    }

    let (json_type, json_chunk, next) = read_glb_chunk(bytes, GLB_HEADER_BYTES)?;
    if json_type != GLB_CHUNK_TYPE_JSON || json_chunk.is_empty() {
        return Err(SceneError::InvalidGlb("missing JSON chunk"));
    }
    let bin_chunk = if next < bytes.len() {
        let (bin_type, chunk, end) = read_glb_chunk(bytes, next)?;
        if bin_type != GLB_CHUNK_TYPE_BIN || end != bytes.len() {
            return Err(SceneError::InvalidGlb("invalid BIN chunk"));
        }
        Some(chunk)
    } else {
        None
    };
    Ok((json_chunk, bin_chunk))
}

fn read_glb_chunk(bytes: &[u8], offset: usize) -> Result<(u32, &[u8], usize), SceneError> {
    let header_end = offset
        .checked_add(GLB_CHUNK_HEADER_BYTES)
        .filter(|&end| end <= bytes.len())
        .ok_or(SceneError::InvalidGlb("truncated chunk header"))?;
    let chunk_len = u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]) as usize;
    let chunk_type = u32::from_le_bytes([
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ]);
    if !chunk_len.is_multiple_of(4) {
        return Err(SceneError::InvalidGlb("unaligned chunk length"));
    }
    let chunk_end = header_end
        .checked_add(chunk_len)
        .filter(|&end| end <= bytes.len())
        .ok_or(SceneError::InvalidGlb("truncated chunk body"))?;
    Ok((chunk_type, &bytes[header_end..chunk_end], chunk_end))
}

fn check_raw_extensions(
    root: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), SceneError> {
    for key in ["extensionsUsed", "extensionsRequired"] {
        let Some(value) = root.get(key) else {
            continue;
        };
        let list = value
            .as_array()
            .ok_or(SceneError::InvalidGlb("extensions field not array"))?;
        for item in list {
            let name = item
                .as_str()
                .ok_or(SceneError::InvalidGlb("extension name not string"))?;
            if !ALLOWED_GLTF_EXTENSIONS.contains(&name) {
                return Err(SceneError::DisallowedExtension);
            }
        }
    }
    check_object_extensions(root)
}

fn check_object_extensions(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), SceneError> {
    for (key, value) in map {
        if key == "extensions" {
            let exts = value
                .as_object()
                .ok_or(SceneError::InvalidGlb("extensions field not object"))?;
            for (name, ext_value) in exts {
                if !ALLOWED_GLTF_EXTENSIONS.contains(&name.as_str()) {
                    return Err(SceneError::DisallowedExtension);
                }
                check_value_no_uris(ext_value)?;
                check_value_extensions(ext_value)?;
            }
        } else {
            check_value_extensions(value)?;
        }
    }
    Ok(())
}

fn check_value_extensions(value: &serde_json::Value) -> Result<(), SceneError> {
    match value {
        serde_json::Value::Object(map) => check_object_extensions(map),
        serde_json::Value::Array(items) => {
            for item in items {
                check_value_extensions(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_raw_no_uris(root: &serde_json::Map<String, serde_json::Value>) -> Result<(), SceneError> {
    for section in ["buffers", "images"] {
        let Some(value) = root.get(section) else {
            continue;
        };
        let list = value
            .as_array()
            .ok_or(SceneError::InvalidGlb("resource section not array"))?;
        for entry in list {
            if !entry.is_object() {
                return Err(SceneError::InvalidGlb("resource entry not object"));
            }
            check_value_no_uris(entry)?;
        }
    }
    Ok(())
}

fn check_value_no_uris(value: &serde_json::Value) -> Result<(), SceneError> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key == "uri" {
                    return Err(SceneError::ExternalUri);
                }
                check_value_no_uris(child)?;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                check_value_no_uris(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_gltf_json(gltf: &gltf::Gltf) -> Result<(), SceneError> {
    use gltf::json::validation::Validate;
    let mut validation_error = false;
    let json_root = gltf.document.as_json();
    json_root.validate(json_root, gltf::json::Path::new, &mut |path, error| {
        let path_text = path();
        let is_allowed_quantization = error == gltf::json::validation::Error::Unsupported
            && path_text
                .as_str()
                .strip_prefix("extensionsRequired[")
                .and_then(|s| s.strip_suffix("] = \"KHR_mesh_quantization\""))
                .is_some_and(|idx| !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()));
        if !is_allowed_quantization {
            validation_error = true;
        }
    });
    if validation_error {
        Err(SceneError::InvalidGlb("gltf json validation failed"))
    } else {
        Ok(())
    }
}

fn validate_buffer_view_bounds(
    view: &gltf::buffer::View<'_>,
    bin_len: usize,
) -> Result<(), SceneError> {
    if !matches!(view.buffer().source(), BufferSource::Bin) {
        return Err(SceneError::ExternalUri);
    }
    let end = view
        .offset()
        .checked_add(view.length())
        .ok_or(SceneError::InvalidGlb("bufferView overflow"))?;
    if end > view.buffer().length() || end > bin_len {
        return Err(SceneError::InvalidGlb("bufferView out of bounds"));
    }
    Ok(())
}

fn accessor_slice<'a>(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &'a [u8],
    comp_size: usize,
    comp_count: usize,
) -> Result<(&'a [u8], usize), SceneError> {
    if accessor.sparse().is_some() {
        return Err(SceneError::UnsupportedAttribute("sparse accessor"));
    }
    let view = accessor
        .view()
        .ok_or(SceneError::InvalidGlb("accessor missing bufferView"))?;
    validate_buffer_view_bounds(&view, bin_bytes.len())?;
    let elem_size = comp_size
        .checked_mul(comp_count)
        .ok_or(SceneError::InvalidGlb("element size overflow"))?;
    let stride = view.stride().unwrap_or(elem_size);
    if stride < elem_size || !stride.is_multiple_of(comp_size) {
        return Err(SceneError::InvalidGlb("invalid bufferView stride"));
    }
    let abs_start = view
        .offset()
        .checked_add(accessor.offset())
        .ok_or(SceneError::InvalidGlb("accessor offset overflow"))?;
    if !abs_start.is_multiple_of(comp_size) {
        return Err(SceneError::InvalidGlb("unaligned accessor offset"));
    }
    let view_end = view
        .offset()
        .checked_add(view.length())
        .ok_or(SceneError::InvalidGlb("bufferView end overflow"))?;
    let count = accessor.count();
    if count > 0 {
        let span = (count - 1)
            .checked_mul(stride)
            .and_then(|s| s.checked_add(elem_size))
            .ok_or(SceneError::InvalidGlb("accessor span overflow"))?;
        let abs_end = abs_start
            .checked_add(span)
            .ok_or(SceneError::InvalidGlb("accessor end overflow"))?;
        if abs_end > view_end || abs_end > bin_bytes.len() {
            return Err(SceneError::InvalidGlb("accessor out of bounds"));
        }
    }
    Ok((&bin_bytes[abs_start..view_end], stride))
}

fn dequantize_component(
    bytes: &[u8],
    data_type: DataType,
    normalized: bool,
) -> Result<f32, SceneError> {
    let val = match data_type {
        DataType::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        DataType::I8 => {
            let v = bytes[0] as i8;
            if normalized {
                (f32::from(v) / 127.0).max(-1.0)
            } else {
                f32::from(v)
            }
        }
        DataType::U8 => {
            let v = bytes[0];
            if normalized {
                f32::from(v) / 255.0
            } else {
                f32::from(v)
            }
        }
        DataType::I16 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]);
            if normalized {
                (f32::from(v) / 32767.0).max(-1.0)
            } else {
                f32::from(v)
            }
        }
        DataType::U16 => {
            let v = u16::from_le_bytes([bytes[0], bytes[1]]);
            if normalized {
                f32::from(v) / 65535.0
            } else {
                f32::from(v)
            }
        }
        DataType::U32 => {
            return Err(SceneError::UnsupportedAttribute("U32 vertex component"));
        }
    };
    if val.is_finite() {
        Ok(val)
    } else {
        Err(SceneError::InvalidGlb("non-finite vertex component"))
    }
}

fn component_byte_size(data_type: DataType) -> Result<usize, SceneError> {
    match data_type {
        DataType::I8 | DataType::U8 => Ok(1),
        DataType::I16 | DataType::U16 => Ok(2),
        DataType::F32 => Ok(4),
        DataType::U32 => Err(SceneError::UnsupportedAttribute("U32 vertex component")),
    }
}

fn read_vec3_accessor(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &[u8],
    name: &'static str,
    max_count: usize,
) -> Result<Vec<Vec3>, SceneError> {
    if accessor.dimensions() != Dimensions::Vec3 {
        return Err(SceneError::UnsupportedAttribute(name));
    }
    if accessor.count() > max_count {
        return Err(SceneError::GeometryBudgetExceeded);
    }
    let dt = accessor.data_type();
    let comp_size = component_byte_size(dt)?;
    let normalized = accessor.normalized();
    let (slice, stride) = accessor_slice(accessor, bin_bytes, comp_size, 3)?;
    let mut out = Vec::with_capacity(accessor.count());
    for i in 0..accessor.count() {
        let base = i * stride;
        let x = dequantize_component(&slice[base..], dt, normalized)?;
        let y = dequantize_component(&slice[base + comp_size..], dt, normalized)?;
        let z = dequantize_component(&slice[base + comp_size * 2..], dt, normalized)?;
        out.push(Vec3::new(x, y, z));
    }
    Ok(out)
}

fn read_vec2_accessor(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &[u8],
    name: &'static str,
    max_count: usize,
) -> Result<Vec<glam::Vec2>, SceneError> {
    if accessor.dimensions() != Dimensions::Vec2 {
        return Err(SceneError::UnsupportedAttribute(name));
    }
    if accessor.count() > max_count {
        return Err(SceneError::GeometryBudgetExceeded);
    }
    let dt = accessor.data_type();
    let comp_size = component_byte_size(dt)?;
    let normalized = accessor.normalized();
    let (slice, stride) = accessor_slice(accessor, bin_bytes, comp_size, 2)?;
    let mut out = Vec::with_capacity(accessor.count());
    for i in 0..accessor.count() {
        let base = i * stride;
        let x = dequantize_component(&slice[base..], dt, normalized)?;
        let y = dequantize_component(&slice[base + comp_size..], dt, normalized)?;
        out.push(glam::Vec2::new(x, y));
    }
    Ok(out)
}

fn read_indices_accessor(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &[u8],
    vertex_count: usize,
    max_count: usize,
) -> Result<Vec<u32>, SceneError> {
    if accessor.dimensions() != Dimensions::Scalar || accessor.count() == 0 {
        return Err(SceneError::InvalidGlb("invalid indices accessor"));
    }
    if accessor.count() > max_count {
        return Err(SceneError::GeometryBudgetExceeded);
    }
    let comp_size = match accessor.data_type() {
        DataType::U8 => 1,
        DataType::U16 => 2,
        DataType::U32 => 4,
        _ => return Err(SceneError::UnsupportedAttribute("index data type")),
    };
    let (slice, stride) = accessor_slice(accessor, bin_bytes, comp_size, 1)?;
    let mut out = Vec::with_capacity(accessor.count());
    for i in 0..accessor.count() {
        let base = i * stride;
        let idx = match comp_size {
            1 => u32::from(slice[base]),
            2 => u32::from(u16::from_le_bytes([slice[base], slice[base + 1]])),
            4 => u32::from_le_bytes([
                slice[base],
                slice[base + 1],
                slice[base + 2],
                slice[base + 3],
            ]),
            _ => unreachable!(),
        };
        if idx as usize >= vertex_count {
            return Err(SceneError::InvalidGlb("vertex index out of bounds"));
        }
        out.push(idx);
    }
    Ok(out)
}

fn triangulate(
    mode: Mode,
    raw: &[u32],
    remaining_triangles: usize,
) -> Result<Vec<u32>, SceneError> {
    match mode {
        Mode::Triangles => {
            if raw.is_empty() || !raw.len().is_multiple_of(3) {
                return Err(SceneError::InvalidGlb("triangle count not multiple of 3"));
            }
            if raw.len() / 3 > remaining_triangles {
                return Err(SceneError::GeometryBudgetExceeded);
            }
            Ok(raw.to_vec())
        }
        Mode::TriangleStrip => {
            if raw.len() < 3 {
                return Ok(Vec::new());
            }
            let tri_count = raw.len() - 2;
            if tri_count > remaining_triangles {
                return Err(SceneError::GeometryBudgetExceeded);
            }
            let mut out = Vec::with_capacity(tri_count * 3);
            for i in 0..tri_count {
                if i % 2 == 0 {
                    out.extend_from_slice(&[raw[i], raw[i + 1], raw[i + 2]]);
                } else {
                    out.extend_from_slice(&[raw[i + 1], raw[i], raw[i + 2]]);
                }
            }
            Ok(out)
        }
        Mode::TriangleFan => {
            if raw.len() < 3 {
                return Ok(Vec::new());
            }
            let tri_count = raw.len() - 2;
            if tri_count > remaining_triangles {
                return Err(SceneError::GeometryBudgetExceeded);
            }
            let mut out = Vec::with_capacity(tri_count * 3);
            for i in 1..(raw.len() - 1) {
                out.extend_from_slice(&[raw[0], raw[i], raw[i + 1]]);
            }
            Ok(out)
        }
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => Ok(Vec::new()),
    }
}
