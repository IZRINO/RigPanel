//! Static 3D device model and hotspot contract for Manifest v3 packages.

use crate::CapabilityError;
use serde::{Deserialize, Serialize};

pub const MAX_MODEL_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MODEL_TRIANGLES: usize = 80_000;
pub const MAX_MODEL_VERTICES: usize = 240_000;
pub const MAX_MODEL_HOTSPOTS: usize = 32;
pub const MAX_CAMERA_PRESETS: usize = 8;
pub const ALLOWED_GLTF_EXTENSIONS: &[&str] =
    &["KHR_materials_emissive_strength", "KHR_mesh_quantization"];

const MAX_MODEL_ID_BYTES: usize = 32;
const MAX_MODEL_LABEL_CHARS: usize = 48;
const MAX_MODEL_NODE_BYTES: usize = 128;
const MAX_MODEL_STEM_BYTES: usize = 192;

/// Validate an embedded `.glb` resource path under `assets/` using POSIX
/// relative components and no traversal or Windows-unsafe names.
pub fn valid_model_asset_path(path: &str) -> bool {
    valid_asset_path_with_extensions(path, &["glb"], MAX_MODEL_STEM_BYTES)
}

pub(crate) fn valid_asset_path_with_extensions(
    path: &str,
    allowed_extensions: &[&str],
    max_stem_bytes: usize,
) -> bool {
    let Some(rest) = path.strip_prefix("assets/") else {
        return false;
    };
    let Some((stem, extension)) = rest.rsplit_once('.') else {
        return false;
    };
    allowed_extensions.contains(&extension)
        && stem.len() <= max_stem_bytes
        && stem.split('/').all(valid_path_component)
}

pub(crate) fn valid_path_component(component: &str) -> bool {
    let first = component
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !component.is_empty()
        && component == component.trim()
        && !component.starts_with('.')
        && !component.ends_with('.')
        && !component.contains("..")
        && !component.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && !matches!(first.as_str(), "con" | "prn" | "aux" | "nul")
        && !matches!(
            first.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

/// Validate a lowercase ASCII identifier for camera presets and hotspots.
pub fn valid_model_element_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_MODEL_ID_BYTES {
        return false;
    }
    let mut bytes = id.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

pub(crate) fn valid_single_line_text(text: &str, max_chars: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= max_chars
        && text == text.trim()
        && !text.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
}

fn valid_node_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_MODEL_NODE_BYTES
        && name == name.trim()
        && !name.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCameraPreset {
    pub id: String,
    pub label: String,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub distance: f32,
    pub target: [f32; 3],
    #[serde(default)]
    pub fov_deg: Option<f32>,
}

impl ModelCameraPreset {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_element_id(&self.id)
            || !valid_single_line_text(&self.label, MAX_MODEL_LABEL_CHARS)
            || !self.yaw_deg.is_finite()
            || !self.pitch_deg.is_finite()
            || !(-85.0..=85.0).contains(&self.pitch_deg)
            || !self.distance.is_finite()
            || !(0.5..=20.0).contains(&self.distance)
            || !self.target.iter().all(|v| v.is_finite())
            || self
                .fov_deg
                .is_some_and(|fov| !fov.is_finite() || !(20.0..=90.0).contains(&fov))
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceModelSpec {
    pub path: String,
    #[serde(default)]
    pub default_camera: Option<ModelCameraPreset>,
    #[serde(default)]
    pub presets: Vec<ModelCameraPreset>,
}

impl DeviceModelSpec {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_asset_path(&self.path) || self.presets.len() > MAX_CAMERA_PRESETS {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if let Some(default_camera) = &self.default_camera {
            default_camera.validate()?;
        }
        for (index, preset) in self.presets.iter().enumerate() {
            preset.validate()?;
            if self.presets[..index]
                .iter()
                .any(|previous| previous.id == preset.id)
            {
                return Err(CapabilityError::InvalidDescriptor);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelHotspot {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub node: Option<String>,
    pub position: [f32; 3],
    pub radius: f32,
    pub target: String,
}

impl ModelHotspot {
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if !valid_model_element_id(&self.id)
            || !valid_single_line_text(&self.label, MAX_MODEL_LABEL_CHARS)
            || self
                .node
                .as_deref()
                .is_some_and(|node| !valid_node_name(node))
            || !self.position.iter().all(|v| v.is_finite())
            || !self.radius.is_finite()
            || self.radius <= 0.0
            || self.radius > 5.0
            || self.target.is_empty()
        {
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }
}
