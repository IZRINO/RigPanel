//! Offline GLB v2 validation without filesystem, URI, or Draco support.

#[cfg(feature = "model-preflight")]
use gltf::accessor::{DataType, Dimensions};
#[cfg(feature = "model-preflight")]
use gltf::buffer::Source as BufferSource;
#[cfg(feature = "model-preflight")]
use gltf::image::Source as ImageSource;
#[cfg(feature = "model-preflight")]
use gltf::mesh::Mode;
#[cfg(feature = "model-preflight")]
use rigpanel_plugin_api::{
    ALLOWED_GLTF_EXTENSIONS, MAX_MODEL_BYTES, MAX_MODEL_TRIANGLES, MAX_MODEL_VERTICES, ModelHotspot,
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "model-preflight")]
use std::collections::HashSet;
use std::fmt;
#[cfg(feature = "model-preflight")]
use std::time::Instant;

#[cfg(feature = "model-preflight")]
const GLB_MAGIC: &[u8; 4] = b"glTF";
#[cfg(feature = "model-preflight")]
const GLB_VERSION: u32 = 2;
#[cfg(feature = "model-preflight")]
const GLB_HEADER_BYTES: usize = 12;
#[cfg(feature = "model-preflight")]
const GLB_CHUNK_HEADER_BYTES: usize = 8;
#[cfg(feature = "model-preflight")]
const GLB_CHUNK_TYPE_JSON: u32 = 0x4E4F_534A;
#[cfg(feature = "model-preflight")]
const GLB_CHUNK_TYPE_BIN: u32 = 0x004E_4942;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelError {
    MissingModel,
    InvalidModelPath,
    ModelTooLarge,
    InvalidGlb,
    ExternalUri,
    DisallowedExtension,
    GeometryBudgetExceeded,
    EmptyMesh,
    InvalidPosition,
    MissingHotspotNode,
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingModel => "declared plugin device model is missing from the archive",
            Self::InvalidModelPath => "invalid plugin device model path",
            Self::ModelTooLarge => "plugin device model exceeds the 2 MiB size limit",
            Self::InvalidGlb => "invalid or corrupted GLB v2 device model",
            Self::ExternalUri => "plugin device model must not reference external or URI resources",
            Self::DisallowedExtension => "plugin device model uses a disallowed glTF extension",
            Self::GeometryBudgetExceeded => {
                "plugin device model exceeds the triangle or vertex budget"
            }
            Self::EmptyMesh => "plugin device model contains no valid mesh primitives",
            Self::InvalidPosition => "plugin device model contains invalid or non-finite positions",
            Self::MissingHotspotNode => "a declared model hotspot references a missing GLB node",
        })
    }
}

impl std::error::Error for ModelError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelSummary {
    pub byte_len: usize,
    pub triangles: usize,
    pub vertices: usize,
    pub primitives: usize,
}

/// Strictly validate an embedded GLB v2 payload in memory with zero external
/// I/O, URI resolution, or Draco decompression.
#[cfg(feature = "model-preflight")]
pub fn validate_glb_bytes(
    bytes: &[u8],
    hotspots: &[ModelHotspot],
) -> Result<ModelSummary, ModelError> {
    match validate_glb_bytes_with_deadline(bytes, hotspots, None) {
        Ok(summary) => Ok(summary),
        Err(crate::resources::ResourcePreflightError::Model(error)) => Err(error),
        Err(_) => Err(ModelError::InvalidGlb),
    }
}

#[cfg(feature = "model-preflight")]
pub(crate) fn validate_glb_bytes_with_deadline(
    bytes: &[u8],
    hotspots: &[ModelHotspot],
    deadline: Option<Instant>,
) -> Result<ModelSummary, crate::resources::ResourcePreflightError> {
    use crate::resources::ResourcePreflightError as PreflightError;

    let check_deadline = || {
        if let Some(limit) = deadline {
            PreflightError::check_deadline(limit)
        } else {
            Ok(())
        }
    };

    check_deadline()?;
    let (json_chunk, bin_chunk) = parse_glb_chunks(bytes).map_err(PreflightError::Model)?;
    let raw_json: serde_json::Value = serde_json::from_slice(json_chunk)
        .map_err(|_| PreflightError::Model(ModelError::InvalidGlb))?;
    let root = raw_json
        .as_object()
        .ok_or(PreflightError::Model(ModelError::InvalidGlb))?;

    // Check raw JSON extensions and URIs before handing bytes to `gltf` so
    // `data:` URIs, Draco entries, or unexpected fields cannot slip past.
    check_raw_extensions(root).map_err(PreflightError::Model)?;
    check_raw_no_uris(root).map_err(PreflightError::Model)?;
    check_deadline()?;

    let _glb =
        gltf::Glb::from_slice(bytes).map_err(|_| PreflightError::Model(ModelError::InvalidGlb))?;
    // `gltf-json` has no Cargo feature for `KHR_mesh_quantization` and reports
    // `Error::Unsupported` for it in `extensionsRequired`. Validate manually so
    // every other glTF 2.0 validation error remains strictly rejected.
    let gltf = gltf::Gltf::from_slice_without_validation(bytes)
        .map_err(|_| PreflightError::Model(ModelError::InvalidGlb))?;
    let mut validation_error = false;
    {
        use gltf::json::validation::Validate;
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
    }
    if validation_error {
        return Err(PreflightError::Model(ModelError::InvalidGlb));
    }

    for ext in gltf
        .document
        .extensions_used()
        .chain(gltf.document.extensions_required())
    {
        if !ALLOWED_GLTF_EXTENSIONS.contains(&ext) {
            return Err(PreflightError::Model(ModelError::DisallowedExtension));
        }
    }

    let bin_bytes = bin_chunk.unwrap_or(&[]);
    for buffer in gltf.buffers() {
        match buffer.source() {
            BufferSource::Bin => {
                if buffer.length() > bin_bytes.len() {
                    return Err(PreflightError::Model(ModelError::InvalidGlb));
                }
            }
            BufferSource::Uri(_) => return Err(PreflightError::Model(ModelError::ExternalUri)),
        }
    }
    for image in gltf.images() {
        match image.source() {
            ImageSource::View { view, .. } => {
                validate_buffer_view_bounds(&view, bin_bytes.len())
                    .map_err(PreflightError::Model)?;
            }
            ImageSource::Uri { .. } => return Err(PreflightError::Model(ModelError::ExternalUri)),
        }
    }
    for view in gltf.views() {
        validate_buffer_view_bounds(&view, bin_bytes.len()).map_err(PreflightError::Model)?;
    }

    let mut total_vertices: usize = 0;
    let mut total_triangles: usize = 0;
    let mut primitive_count: usize = 0;

    for mesh in gltf.meshes() {
        for primitive in mesh.primitives() {
            check_deadline()?;
            let positions = primitive
                .get(&gltf::Semantic::Positions)
                .ok_or(PreflightError::Model(ModelError::EmptyMesh))?;
            if positions.count() == 0 {
                return Err(PreflightError::Model(ModelError::EmptyMesh));
            }
            let vertex_count = positions.count();
            total_vertices = total_vertices
                .checked_add(vertex_count)
                .filter(|&count| count <= MAX_MODEL_VERTICES)
                .ok_or(PreflightError::Model(ModelError::GeometryBudgetExceeded))?;

            validate_positions(&positions, bin_bytes, deadline)?;

            let tri_count = match primitive.indices() {
                Some(indices) => {
                    validate_indices(&indices, vertex_count, bin_bytes, deadline)?;
                    primitive_triangles(primitive.mode(), indices.count())
                        .map_err(PreflightError::Model)?
                }
                None => primitive_triangles(primitive.mode(), vertex_count)
                    .map_err(PreflightError::Model)?,
            };
            total_triangles = total_triangles
                .checked_add(tri_count)
                .filter(|&count| count <= MAX_MODEL_TRIANGLES)
                .ok_or(PreflightError::Model(ModelError::GeometryBudgetExceeded))?;
            primitive_count += 1;
        }
    }

    if primitive_count == 0 || total_vertices == 0 {
        return Err(PreflightError::Model(ModelError::EmptyMesh));
    }

    if hotspots.iter().any(|h| h.node.is_some()) {
        let node_names: HashSet<&str> = gltf.nodes().filter_map(|node| node.name()).collect();
        for hotspot in hotspots {
            if let Some(name) = hotspot.node.as_deref()
                && !node_names.contains(name)
            {
                return Err(PreflightError::Model(ModelError::MissingHotspotNode));
            }
        }
    }

    Ok(ModelSummary {
        byte_len: bytes.len(),
        triangles: total_triangles,
        vertices: total_vertices,
        primitives: primitive_count,
    })
}

#[cfg(feature = "model-preflight")]
fn parse_glb_chunks(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), ModelError> {
    if bytes.len() > MAX_MODEL_BYTES {
        return Err(ModelError::ModelTooLarge);
    }
    if bytes.len() < GLB_HEADER_BYTES || &bytes[0..4] != GLB_MAGIC {
        return Err(ModelError::InvalidGlb);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let declared_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if version != GLB_VERSION || declared_len != bytes.len() {
        return Err(ModelError::InvalidGlb);
    }

    let (json_type, json_chunk, next) = read_glb_chunk(bytes, GLB_HEADER_BYTES)?;
    if json_type != GLB_CHUNK_TYPE_JSON || json_chunk.is_empty() {
        return Err(ModelError::InvalidGlb);
    }

    let bin_chunk = if next < bytes.len() {
        let (bin_type, chunk, end) = read_glb_chunk(bytes, next)?;
        if bin_type != GLB_CHUNK_TYPE_BIN || end != bytes.len() {
            return Err(ModelError::InvalidGlb);
        }
        Some(chunk)
    } else {
        None
    };
    Ok((json_chunk, bin_chunk))
}

#[cfg(feature = "model-preflight")]
fn read_glb_chunk(bytes: &[u8], offset: usize) -> Result<(u32, &[u8], usize), ModelError> {
    let header_end = offset
        .checked_add(GLB_CHUNK_HEADER_BYTES)
        .filter(|&end| end <= bytes.len())
        .ok_or(ModelError::InvalidGlb)?;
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
        return Err(ModelError::InvalidGlb);
    }
    let chunk_end = header_end
        .checked_add(chunk_len)
        .filter(|&end| end <= bytes.len())
        .ok_or(ModelError::InvalidGlb)?;
    Ok((chunk_type, &bytes[header_end..chunk_end], chunk_end))
}

#[cfg(feature = "model-preflight")]
fn check_raw_extensions(
    root: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), ModelError> {
    for key in ["extensionsUsed", "extensionsRequired"] {
        let Some(value) = root.get(key) else {
            continue;
        };
        let list = value.as_array().ok_or(ModelError::InvalidGlb)?;
        for item in list {
            let name = item.as_str().ok_or(ModelError::InvalidGlb)?;
            if !ALLOWED_GLTF_EXTENSIONS.contains(&name) {
                return Err(ModelError::DisallowedExtension);
            }
        }
    }
    if let Some(meshes) = root.get("meshes").and_then(serde_json::Value::as_array) {
        for mesh in meshes {
            let Some(primitives) = mesh.get("primitives").and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            for primitive in primitives {
                if let Some(exts) = primitive
                    .get("extensions")
                    .and_then(serde_json::Value::as_object)
                {
                    for name in exts.keys() {
                        if !ALLOWED_GLTF_EXTENSIONS.contains(&name.as_str()) {
                            return Err(ModelError::DisallowedExtension);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(feature = "model-preflight")]
fn check_raw_no_uris(root: &serde_json::Map<String, serde_json::Value>) -> Result<(), ModelError> {
    for section in ["buffers", "images"] {
        let Some(value) = root.get(section) else {
            continue;
        };
        let list = value.as_array().ok_or(ModelError::InvalidGlb)?;
        for entry in list {
            let obj = entry.as_object().ok_or(ModelError::InvalidGlb)?;
            if obj.contains_key("uri") {
                return Err(ModelError::ExternalUri);
            }
        }
    }
    Ok(())
}

#[cfg(feature = "model-preflight")]
fn validate_buffer_view_bounds(
    view: &gltf::buffer::View<'_>,
    bin_len: usize,
) -> Result<(), ModelError> {
    if !matches!(view.buffer().source(), BufferSource::Bin) {
        return Err(ModelError::ExternalUri);
    }
    let end = view
        .offset()
        .checked_add(view.length())
        .ok_or(ModelError::InvalidGlb)?;
    if end > view.buffer().length() || end > bin_len {
        return Err(ModelError::InvalidGlb);
    }
    Ok(())
}

#[cfg(feature = "model-preflight")]
fn accessor_slice<'a>(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &'a [u8],
    comp_size: usize,
    comp_count: usize,
) -> Result<(&'a [u8], usize, usize), ModelError> {
    if accessor.sparse().is_some() {
        return Err(ModelError::InvalidGlb);
    }
    let view = accessor.view().ok_or(ModelError::InvalidGlb)?;
    validate_buffer_view_bounds(&view, bin_bytes.len())?;
    let elem_size = comp_size
        .checked_mul(comp_count)
        .ok_or(ModelError::InvalidGlb)?;
    let stride = view.stride().unwrap_or(elem_size);
    if stride < elem_size || !stride.is_multiple_of(comp_size) {
        return Err(ModelError::InvalidGlb);
    }
    let abs_start = view
        .offset()
        .checked_add(accessor.offset())
        .ok_or(ModelError::InvalidGlb)?;
    if !abs_start.is_multiple_of(comp_size) {
        return Err(ModelError::InvalidGlb);
    }
    let count = accessor.count();
    let view_end = view
        .offset()
        .checked_add(view.length())
        .ok_or(ModelError::InvalidGlb)?;
    if count > 0 {
        let span = (count - 1)
            .checked_mul(stride)
            .and_then(|s| s.checked_add(elem_size))
            .ok_or(ModelError::InvalidGlb)?;
        let abs_end = abs_start.checked_add(span).ok_or(ModelError::InvalidGlb)?;
        if abs_end > view_end || abs_end > bin_bytes.len() {
            return Err(ModelError::InvalidGlb);
        }
    }
    Ok((&bin_bytes[abs_start..view_end], stride, elem_size))
}

#[cfg(feature = "model-preflight")]
fn validate_positions(
    accessor: &gltf::Accessor<'_>,
    bin_bytes: &[u8],
    deadline: Option<Instant>,
) -> Result<(), crate::resources::ResourcePreflightError> {
    use crate::resources::ResourcePreflightError as PreflightError;

    if accessor.dimensions() != Dimensions::Vec3 {
        return Err(PreflightError::Model(ModelError::InvalidPosition));
    }
    let (data_type, comp_size) = match accessor.data_type() {
        DataType::F32 => (DataType::F32, 4),
        // Support KHR_mesh_quantization integer POSITION accessors cleanly.
        DataType::I8 => (DataType::I8, 1),
        DataType::U8 => (DataType::U8, 1),
        DataType::I16 => (DataType::I16, 2),
        DataType::U16 => (DataType::U16, 2),
        _ => return Err(PreflightError::Model(ModelError::InvalidPosition)),
    };
    let (slice, stride, _) =
        accessor_slice(accessor, bin_bytes, comp_size, 3).map_err(PreflightError::Model)?;

    if data_type == DataType::F32 {
        for index in 0..accessor.count() {
            if index & 1023 == 0
                && let Some(limit) = deadline
            {
                PreflightError::check_deadline(limit)?;
            }
            let base = index * stride;
            for axis in 0..3 {
                let offset = base + axis * 4;
                let value = f32::from_le_bytes([
                    slice[offset],
                    slice[offset + 1],
                    slice[offset + 2],
                    slice[offset + 3],
                ]);
                if !value.is_finite() {
                    return Err(PreflightError::Model(ModelError::InvalidPosition));
                }
            }
        }
    }
    Ok(())
}

#[cfg(feature = "model-preflight")]
fn validate_indices(
    accessor: &gltf::Accessor<'_>,
    vertex_count: usize,
    bin_bytes: &[u8],
    deadline: Option<Instant>,
) -> Result<(), crate::resources::ResourcePreflightError> {
    use crate::resources::ResourcePreflightError as PreflightError;

    if accessor.dimensions() != Dimensions::Scalar || accessor.count() == 0 {
        return Err(PreflightError::Model(ModelError::InvalidGlb));
    }
    let comp_size = match accessor.data_type() {
        DataType::U8 => 1,
        DataType::U16 => 2,
        DataType::U32 => 4,
        _ => return Err(PreflightError::Model(ModelError::InvalidGlb)),
    };
    let (slice, stride, _) =
        accessor_slice(accessor, bin_bytes, comp_size, 1).map_err(PreflightError::Model)?;
    for index in 0..accessor.count() {
        if index & 4095 == 0
            && let Some(limit) = deadline
        {
            PreflightError::check_deadline(limit)?;
        }
        let base = index * stride;
        let vertex_index = match comp_size {
            1 => usize::from(slice[base]),
            2 => usize::from(u16::from_le_bytes([slice[base], slice[base + 1]])),
            4 => u32::from_le_bytes([
                slice[base],
                slice[base + 1],
                slice[base + 2],
                slice[base + 3],
            ]) as usize,
            _ => unreachable!(),
        };
        if vertex_index >= vertex_count {
            return Err(PreflightError::Model(ModelError::InvalidGlb));
        }
    }
    Ok(())
}

#[cfg(feature = "model-preflight")]
fn primitive_triangles(mode: Mode, count: usize) -> Result<usize, ModelError> {
    match mode {
        Mode::Triangles => {
            if count == 0 || !count.is_multiple_of(3) {
                return Err(ModelError::InvalidGlb);
            }
            Ok(count / 3)
        }
        Mode::TriangleStrip | Mode::TriangleFan => Ok(count.saturating_sub(2)),
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => Ok(0),
    }
}
