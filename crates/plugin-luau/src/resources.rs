//! Preflight for inert resources before they reach the desktop.

use rigpanel_plugin_api::{CapabilityId, EqCurve, ExternalManifest, Value, ValueSpecView};
use serde::Deserialize;
use std::{borrow::Cow, collections::HashSet, fmt};

const MAX_IMAGE_SIDE: u32 = 2048;
const MAX_IMAGE_PIXELS: u32 = 2 * 1024 * 1024;
const MAX_PRESET_BYTES: usize = 128 * 1024;
const MAX_PRESETS: usize = 64;
const MAX_NAME_CHARS: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 240;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageFormat {
    Png,
    Webp,
}

#[derive(Debug)]
pub struct DeviceImage<'a> {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    /// Decode still images from this input. Presentation-inert PNG metadata
    /// is removed before passing the image to a decoder.
    pub bytes: Cow<'a, [u8]>,
}

impl<'a> DeviceImage<'a> {
    pub(crate) fn prepare(path: &str, bytes: &'a [u8]) -> Option<Self> {
        let (_, extension) = path.rsplit_once('.')?;
        let (format, (width, height), bytes) = match extension {
            "png" => {
                let dimensions = png_dimensions(bytes)?;
                (ImageFormat::Png, dimensions, still_png_data(bytes)?)
            }
            "webp" => (
                ImageFormat::Webp,
                webp_dimensions(bytes)?,
                Cow::Borrowed(bytes),
            ),
            _ => return None,
        };
        Some(Self {
            format,
            width,
            height,
            bytes,
        })
    }
}

fn bounded_dimensions(width: u32, height: u32) -> Option<(u32, u32)> {
    ((1..=MAX_IMAGE_SIDE).contains(&width)
        && (1..=MAX_IMAGE_SIDE).contains(&height)
        && width * height <= MAX_IMAGE_PIXELS)
        .then_some((width, height))
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR") {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    let [depth, colour, compression, filter, interlace] = *bytes.get(24..29)? else {
        return None;
    };
    let valid_colour_depth = match colour {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !valid_colour_depth || compression != 0 || filter != 0 || interlace > 1 {
        return None;
    }
    bounded_dimensions(width, height)
}

fn still_png_data(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    const SIGNATURE_LEN: usize = 8;
    let mut position = SIGNATURE_LEN;
    let mut output = None;
    let mut image_data = false;
    while position < bytes.len() {
        let header = bytes.get(position..position.checked_add(8)?)?;
        let len = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let kind = &header[4..];
        let end = position.checked_add(12)?.checked_add(len)?;
        let chunk = bytes.get(position..end)?;
        match kind {
            b"IHDR" if position != SIGNATURE_LEN => return None,
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IDAT" => image_data = true,
            b"IEND" if len != 0 || !image_data || end != bytes.len() => return None,
            _ => {}
        }
        // GPUI needs just the pixels, whereas its decoder can eagerly
        // inflate an embedded ICC profile with a much larger byte limit.
        if matches!(kind, b"iCCP" | b"iTXt" | b"tEXt" | b"zTXt") {
            output.get_or_insert_with(|| bytes[..position].to_vec());
        } else if let Some(output) = &mut output {
            output.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(output.map_or(Cow::Borrowed(bytes), Cow::Owned));
        }
        position = end;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"RIFF")
        || bytes.get(8..12)? != b"WEBP"
        || (le32(bytes.get(4..8)?)? as usize).checked_add(8)? != bytes.len()
    {
        return None;
    }
    let mut chunks = bytes.get(12..)?;
    let mut first = true;
    let mut canvas = None;
    let mut frame = None;
    while !chunks.is_empty() {
        let kind = chunks.get(..4)?;
        let len = le32(chunks.get(4..8)?)? as usize;
        let end = 8_usize.checked_add(len)?;
        let data = chunks.get(8..end)?;
        chunks = chunks.get(end.checked_add(len % 2)?..)?;
        match kind {
            b"VP8X" if first => {
                // VP8X bits 7, 6 and 0 are reserved. Bit 1 enables animation.
                if data.len() != 10 || data[0] & 0xc3 != 0 || data[1..4] != [0; 3] {
                    return None;
                }
                let width = le32(&[data[4], data[5], data[6], 0])? + 1;
                let height = le32(&[data[7], data[8], data[9], 0])? + 1;
                canvas = Some(bounded_dimensions(width, height)?);
            }
            b"VP8 " | b"VP8L" => {
                let size = if kind == b"VP8 " {
                    vp8_dimensions(data)?
                } else {
                    vp8l_dimensions(data)?
                };
                if frame.is_some() || canvas.is_some_and(|canvas| canvas != size) {
                    return None;
                }
                frame = Some(size);
            }
            b"VP8X" | b"ANIM" | b"ANMF" => return None,
            _ if first => return None,
            _ => {}
        }
        first = false;
    }
    frame
}

fn le32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn vp8_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.first()? & 1 != 0 || data.get(3..6)? != b"\x9d\x01\x2a" {
        return None;
    }
    let width = u16::from_le_bytes(data.get(6..8)?.try_into().ok()?) & 0x3fff;
    let height = u16::from_le_bytes(data.get(8..10)?.try_into().ok()?) & 0x3fff;
    bounded_dimensions(u32::from(width), u32::from(height))
}

fn vp8l_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.first()? != &0x2f {
        return None;
    }
    let header = le32(data.get(1..5)?)?;
    if header >> 29 != 0 {
        return None;
    }
    bounded_dimensions((header & 0x3fff) + 1, ((header >> 14) & 0x3fff) + 1)
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundledEqPreset {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub curve: EqCurve,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetLibrary {
    version: u16,
    sample_rate_hz: u32,
    presets: Vec<BundledEqPreset>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceError {
    PresetFileTooLarge,
    InvalidPresetFile,
    InvalidPresetCount,
    UnsupportedPeq,
    SampleRateMismatch,
    InvalidPresetText,
    DuplicatePresetName,
    InvalidCurve,
}

impl fmt::Display for ResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PresetFileTooLarge => "plugin preset library exceeds the size limit",
            Self::InvalidPresetFile => "invalid or unsupported plugin preset library",
            Self::InvalidPresetCount => "plugin preset library must contain 1 to 64 presets",
            Self::UnsupportedPeq => "plugin does not declare the parametric equalizer capability",
            Self::SampleRateMismatch => "plugin presets must use the declared EQ sample rate",
            Self::InvalidPresetText => "plugin preset name or description is invalid",
            Self::DuplicatePresetName => "plugin preset names must be unique",
            Self::InvalidCurve => "plugin preset curve exceeds the parametric equalizer limits",
        })
    }
}

impl std::error::Error for ResourceError {}

pub(crate) fn parse_eq_presets(
    manifest: &ExternalManifest,
    bytes: &[u8],
) -> Result<Vec<BundledEqPreset>, ResourceError> {
    if bytes.len() > MAX_PRESET_BYTES {
        return Err(ResourceError::PresetFileTooLarge);
    }
    let library: PresetLibrary =
        serde_json::from_slice(bytes).map_err(|_| ResourceError::InvalidPresetFile)?;
    if library.version != 1 {
        return Err(ResourceError::InvalidPresetFile);
    }
    if !(1..=MAX_PRESETS).contains(&library.presets.len()) {
        return Err(ResourceError::InvalidPresetCount);
    }
    let descriptor = manifest
        .view()
        .descriptor(CapabilityId::AudioPeq)
        .map_err(|_| ResourceError::UnsupportedPeq)?;
    if !matches!(descriptor.value, ValueSpecView::Peq) {
        return Err(ResourceError::UnsupportedPeq);
    }
    if manifest.eq_sample_rate_hz != Some(library.sample_rate_hz) {
        return Err(ResourceError::SampleRateMismatch);
    }
    let mut names = HashSet::new();
    for preset in &library.presets {
        if preset.name.is_empty()
            || !valid_preset_text(&preset.name, MAX_NAME_CHARS)
            || !valid_preset_text(&preset.description, MAX_DESCRIPTION_CHARS)
        {
            return Err(ResourceError::InvalidPresetText);
        }
        if !names.insert(preset.name.to_lowercase()) {
            return Err(ResourceError::DuplicatePresetName);
        }
        if descriptor
            .value
            .validate(&Value::Peq(preset.curve.clone()))
            .is_err()
            || preset
                .curve
                .bands
                .iter()
                .any(|band| 2 * u32::from(band.frequency_hz) >= library.sample_rate_hz)
        {
            return Err(ResourceError::InvalidCurve);
        }
    }
    Ok(library.presets)
}

fn valid_preset_text(text: &str, max_chars: usize) -> bool {
    text.trim() == text && text.chars().count() <= max_chars && !text.chars().any(char::is_control)
}
