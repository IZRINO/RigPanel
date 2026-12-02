//! Static package resources and offline pixel verification.

use flate2::{Decompress, FlushDecompress, Status};
use rigpanel_plugin_api::{CapabilityId, EqCurve, ExternalManifest, Value, ValueSpecView};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashSet,
    fmt,
    io::{self, BufRead, Cursor, Read, Seek, SeekFrom},
    time::Instant,
};

const MAX_IMAGE_SIDE: u32 = 2048;
const MAX_IMAGE_PIXELS: u32 = 2 * 1024 * 1024;
const MAX_RGBA8_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECODE_SCRATCH_BYTES: usize = 32 * 1024 * 1024;
// The PNG metadata budget and the maximum package size bound its raw chunk
// buffer and retained EXIF copy. The unfilter buffer keeps previous rows and
// a 32 KiB inflate window, compacting at 128 KiB. Even 16-bit RGBA has at most
// 16 KiB + 1 bytes per row. The metadata copy, row buffers and checksum pass
// together stay below MAX_DECODE_SCRATCH_BYTES.
const PNG_METADATA_LIMIT: usize = 8 * 1024 * 1024;
// Reader bookkeeping is fixed-size or bounded by the supported RIFF chunk
// kinds. Leave room for it outside the codec's accounted allocations.
const WEBP_DECODER_LIMIT: usize = MAX_DECODE_SCRATCH_BYTES - 64 * 1024;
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

    /// Decode exactly one bounded frame. All decoder and pixel storage is
    /// local to this call and is released before the Luau VM can be started.
    pub(crate) fn verify_pixels(&self, deadline: Instant) -> Result<(), ResourcePreflightError> {
        let dimensions = (self.width, self.height);
        let len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|len| *len <= MAX_RGBA8_BYTES)
            .ok_or(ResourcePreflightError::ImageDecode)?;
        let mut rgba8 = vec![0; len];
        match self.format {
            ImageFormat::Png => decode_png(&self.bytes, dimensions, &mut rgba8, deadline),
            ImageFormat::Webp => decode_webp(&self.bytes, dimensions, &mut rgba8, deadline),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourcePreflightError {
    InvalidImage,
    ImageDecode,
    EqPresets(ResourceError),
    TimedOut,
}

impl ResourcePreflightError {
    pub(crate) fn check_deadline(deadline: Instant) -> Result<(), Self> {
        if Instant::now() >= deadline {
            Err(Self::TimedOut)
        } else {
            Ok(())
        }
    }
}

impl fmt::Display for ResourcePreflightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage => f.write_str("invalid or unsupported static plugin device image"),
            Self::ImageDecode => {
                f.write_str("could not decode plugin device image within the limits")
            }
            Self::EqPresets(error) => error.fmt(f),
            Self::TimedOut => f.write_str("plugin resource preflight timed out"),
        }
    }
}

impl std::error::Error for ResourcePreflightError {}

// PNG/WebP do not expose interrupt callbacks. Check at input boundaries and
// let the worker reject a result that arrives after its shared deadline.
struct DecodeInput<'a> {
    cursor: Cursor<&'a [u8]>,
    deadline: Instant,
}

impl<'a> DecodeInput<'a> {
    fn new(bytes: &'a [u8], deadline: Instant) -> Self {
        Self {
            cursor: Cursor::new(bytes),
            deadline,
        }
    }

    fn check_deadline(&self) -> io::Result<()> {
        ResourcePreflightError::check_deadline(self.deadline)
            .map_err(|_| io::ErrorKind::TimedOut.into())
    }
}

impl Read for DecodeInput<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.check_deadline()?;
        self.cursor.read(output)
    }
}

impl BufRead for DecodeInput<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.check_deadline()?;
        self.cursor.fill_buf()
    }

    fn consume(&mut self, count: usize) {
        self.cursor.consume(count);
    }
}

impl Seek for DecodeInput<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check_deadline()?;
        self.cursor.seek(position)
    }
}

fn decode_png(
    bytes: &[u8],
    dimensions: (u32, u32),
    rgba8: &mut [u8],
    deadline: Instant,
) -> Result<(), ResourcePreflightError> {
    use ResourcePreflightError::ImageDecode;
    let mut options = png::DecodeOptions::default();
    options.set_ignore_checksums(false);
    let mut decoder = png::Decoder::new_with_options(DecodeInput::new(bytes, deadline), options);
    decoder.set_limits(png::Limits {
        bytes: PNG_METADATA_LIMIT,
    });
    let indexed = decoder
        .read_header_info()
        .map_err(|_| ImageDecode)?
        .color_type
        == png::ColorType::Indexed;
    if !indexed {
        // Strip 16-bit samples a row at a time, including in Adam7 images.
        // The inflater's raw-row workspace is bounded by the verified dimensions.
        decoder.set_transformations(png::Transformations::normalize_to_color8());
    }
    let mut reader = decoder.read_info().map_err(|_| ImageDecode)?;
    if reader.info().size() != dimensions || reader.info().animation_control.is_some() {
        return Err(ImageDecode);
    }
    verify_png_zlib(bytes, reader.info(), deadline)?;
    let packed_len = reader.output_buffer_size().ok_or(ImageDecode)?;
    let output = reader
        .next_frame(rgba8.get_mut(..packed_len).ok_or(ImageDecode)?)
        .map_err(|_| ImageDecode)?;
    if (output.width, output.height) != dimensions {
        return Err(ImageDecode);
    }
    if indexed {
        expand_png_palette(rgba8, &output, reader.info())?;
    } else if output.bit_depth == png::BitDepth::Eight {
        expand_to_rgba8(rgba8, output.color_type.samples());
    } else {
        return Err(ImageDecode);
    }
    reader.finish().map_err(|_| ImageDecode)
}

fn expand_png_palette(
    rgba8: &mut [u8],
    output: &png::OutputInfo,
    info: &png::Info<'_>,
) -> Result<(), ResourcePreflightError> {
    use ResourcePreflightError::ImageDecode;
    let palette = info.palette.as_deref().ok_or(ImageDecode)?;
    let alpha = info.trns.as_deref().unwrap_or_default();
    let bits = output.bit_depth as usize;
    let entries = palette.len() / 3;
    if !matches!(bits, 1 | 2 | 4 | 8)
        || entries == 0
        || !palette.len().is_multiple_of(3)
        || entries > 1 << bits
        || alpha.len() > entries
    {
        return Err(ImageDecode);
    }
    let pixels_per_byte = 8 / bits;
    let mask = u8::MAX >> (8 - bits);
    let width = output.width as usize;
    // The decoder has unfiltered and deinterlaced the packed indices. Expand
    // only active pixels from right to left to preserve unread input, checking
    // each index before looking up its color.
    for row in (0..output.height as usize).rev() {
        for column in (0..width).rev() {
            let input = rgba8[row * output.line_size + column / pixels_per_byte];
            let shift = 8 - bits * (column % pixels_per_byte + 1);
            let index = usize::from((input >> shift) & mask);
            let start = (row * width + column) * 4;
            let color = palette.get(index * 3..index * 3 + 3).ok_or(ImageDecode)?;
            rgba8[start..start + 3].copy_from_slice(color);
            rgba8[start + 3] = alpha.get(index).copied().unwrap_or(255);
        }
    }
    Ok(())
}

fn verify_png_zlib(
    bytes: &[u8],
    info: &png::Info<'_>,
    deadline: Instant,
) -> Result<(), ResourcePreflightError> {
    use ResourcePreflightError::ImageDecode;

    // The PNG decoder may stop when it has enough pixels, even if zlib is
    // missing its trailer. Consume the whole stream with a fixed buffer and
    // require exactly the expected raw scanlines and a valid checksum.
    let expected = png_scanline_bytes(info) as u64;
    let mut inflater = Decompress::new(true);
    let mut scratch = [0; 16 * 1024];
    let mut position = 8; // Skip the already verified signature.
    while let Some(chunk) = file_png_chunk(bytes, position) {
        ResourcePreflightError::check_deadline(deadline)?;
        position += chunk.bytes.len();
        if chunk.kind != b"IDAT" {
            continue;
        }
        let mut input = chunk.data;
        while !input.is_empty() {
            ResourcePreflightError::check_deadline(deadline)?;
            let previous_in = inflater.total_in();
            let previous_out = inflater.total_out();
            let status = inflater
                .decompress(input, &mut scratch, FlushDecompress::None)
                .map_err(|_| ImageDecode)?;
            if inflater.total_out() > expected {
                return Err(ImageDecode);
            }
            if status == Status::StreamEnd {
                // PNG 3 permits unused bytes after the zlib stream.
                return (inflater.total_out() == expected)
                    .then_some(())
                    .ok_or(ImageDecode);
            }
            let consumed = (inflater.total_in() - previous_in) as usize;
            if consumed == 0 && inflater.total_out() == previous_out {
                return Err(ImageDecode);
            }
            input = &input[consumed..];
        }
    }
    loop {
        ResourcePreflightError::check_deadline(deadline)?;
        let previous_out = inflater.total_out();
        let status = inflater
            .decompress(&[], &mut scratch, FlushDecompress::Finish)
            .map_err(|_| ImageDecode)?;
        let output = inflater.total_out();
        if status == Status::StreamEnd {
            return (output == expected).then_some(()).ok_or(ImageDecode);
        }
        if output > expected || output == previous_out {
            return Err(ImageDecode);
        }
    }
}

fn png_scanline_bytes(info: &png::Info<'_>) -> usize {
    if !info.interlaced {
        return info.raw_bytes();
    }
    // Adam7 offsets and strides in PNG pass order.
    [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ]
    .into_iter()
    .map(|(x, y, dx, dy)| {
        let width = info.width.saturating_sub(x).div_ceil(dx);
        let height = info.height.saturating_sub(y).div_ceil(dy);
        if width == 0 {
            0
        } else {
            info.raw_row_length_from_width(width) * height as usize
        }
    })
    .sum()
}

fn decode_webp(
    bytes: &[u8],
    dimensions: (u32, u32),
    rgba8: &mut [u8],
    deadline: Instant,
) -> Result<(), ResourcePreflightError> {
    use ResourcePreflightError::ImageDecode;
    let mut decoder =
        image_webp::WebPDecoder::new(DecodeInput::new(bytes, deadline)).map_err(|_| ImageDecode)?;
    if decoder.dimensions() != dimensions || decoder.is_animated() || decoder.num_frames() != 0 {
        return Err(ImageDecode);
    }
    // The pinned decoder accounts for VP8 partitions and the VP8L tables
    // against this shared budget, including lossless alpha in a lossy image.
    decoder.set_memory_limit(WEBP_DECODER_LIMIT);
    let packed_len = decoder.output_buffer_size().ok_or(ImageDecode)?;
    decoder
        .read_image(rgba8.get_mut(..packed_len).ok_or(ImageDecode)?)
        .map_err(|_| ImageDecode)?;
    expand_to_rgba8(rgba8, if decoder.has_alpha() { 4 } else { 3 });
    Ok(())
}

fn expand_to_rgba8(rgba8: &mut [u8], channels: usize) {
    if channels == 4 {
        return;
    }
    // Walk backwards so expanding packed pixels preserves the unread input.
    for index in (0..rgba8.len() / 4).rev() {
        let from = index * channels;
        let pixel = match channels {
            1 => [rgba8[from], rgba8[from], rgba8[from], 255],
            2 => [rgba8[from], rgba8[from], rgba8[from], rgba8[from + 1]],
            3 => [rgba8[from], rgba8[from + 1], rgba8[from + 2], 255],
            _ => unreachable!(),
        };
        rgba8[index * 4..index * 4 + 4].copy_from_slice(&pixel);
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
        let chunk = file_png_chunk(bytes, position)?;
        let end = position + chunk.bytes.len();
        match chunk.kind {
            b"IHDR" if position != SIGNATURE_LEN => return None,
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IDAT" => image_data = true,
            b"IEND" if !chunk.data.is_empty() || !image_data || end != bytes.len() => return None,
            _ => {}
        }
        // GPUI needs just the pixels, whereas its decoder can eagerly
        // inflate an embedded ICC profile with a much larger byte limit.
        if matches!(chunk.kind, b"iCCP" | b"iTXt" | b"tEXt" | b"zTXt") {
            output.get_or_insert_with(|| bytes[..position].to_vec());
        } else if let Some(output) = &mut output {
            output.extend_from_slice(chunk.bytes);
        }
        if chunk.kind == b"IEND" {
            return Some(output.map_or(Cow::Borrowed(bytes), Cow::Owned));
        }
        position = end;
    }
    None
}

struct PngChunk<'a> {
    kind: &'a [u8],
    data: &'a [u8],
    bytes: &'a [u8],
}

fn file_png_chunk(bytes: &[u8], position: usize) -> Option<PngChunk<'_>> {
    let header = bytes.get(position..position.checked_add(8)?)?;
    let len = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
    let end = position.checked_add(12)?.checked_add(len)?;
    let chunk = bytes.get(position..end)?;
    Some(PngChunk {
        kind: &header[4..],
        data: &chunk[8..8 + len],
        bytes: chunk,
    })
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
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
