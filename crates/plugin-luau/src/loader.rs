//! Static package discovery. Nothing in this module invokes a Luau VM.

use rigpanel_plugin_api::ExternalManifest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{Cursor, ErrorKind, Read},
    path::{Path, PathBuf},
    time::Instant,
};

pub use crate::resources::{
    BundledEqPreset, BundledPresetGroup, BundledPresetGroupKind, DeviceImage,
    HOST_CUSTOM_PRESET_LABEL, HOST_GAME_PRESET_LABEL, HOST_MUSIC_PRESET_LABEL,
    HOST_PLUGIN_PRESET_LABEL, ImageFormat, ResourceError, ResourcePreflightError,
};

pub const MAX_PACKAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_ZIP_ENTRIES: usize = 128;
const MAX_DIRECTORY_PACKAGES: usize = 64;
const MAX_DIRECTORY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageFormat {
    SingleFile,
    Zip,
}

impl PackageFormat {
    pub fn from_path(path: &Path) -> Result<Self, LoadError> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(LoadError::UnsupportedFormat)?;
        if name.ends_with(".rgp.luau") {
            Ok(Self::SingleFile)
        } else if name.ends_with(".rgp") {
            Ok(Self::Zip)
        } else {
            Err(LoadError::UnsupportedFormat)
        }
    }

    pub const fn suffix(self) -> &'static str {
        match self {
            Self::SingleFile => ".rgp.luau",
            Self::Zip => ".rgp",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadError {
    Io,
    UnsupportedFormat,
    UnsafeFile,
    PackageTooLarge,
    InvalidManifest,
    InvalidSource,
    InvalidZip,
    UnsafeEntry,
    DuplicateEntry,
    MissingManifest,
    MissingSource,
    InvalidResourcePath,
    MissingResource,
    DuplicatePluginId,
    ReservedPluginId,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Io => "could not read the plugin file or directory",
            Self::UnsupportedFormat => "expected a .rgp.luau or .rgp package",
            Self::UnsafeFile => "plugin files and directory must be regular and not redirected",
            Self::PackageTooLarge => "plugin package exceeds its size or entry limit",
            Self::InvalidManifest => "invalid or unsupported plugin manifest",
            Self::InvalidSource => "plugin source is not UTF-8",
            Self::InvalidZip => "invalid or unsupported ZIP layout",
            Self::UnsafeEntry => "unsafe or unrecognized ZIP entry",
            Self::DuplicateEntry => "duplicate ZIP entry",
            Self::MissingManifest => "plugin manifest is missing",
            Self::MissingSource => "plugin source is missing",
            Self::InvalidResourcePath => {
                "declared resources must use supported paths in a .rgp archive"
            }
            Self::MissingResource => {
                "a resource declared in the manifest is missing from the archive"
            }
            Self::DuplicatePluginId => "more than one plugin declares this ID",
            Self::ReservedPluginId => "this plugin ID belongs to a bundled plugin",
        })
    }
}

impl std::error::Error for LoadError {}

pub struct Package {
    path: Option<PathBuf>,
    manifest: ExternalManifest,
    source: String,
    source_line_offset: u32,
    content_sha256: String,
    assets: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn manifest(&self) -> &ExternalManifest {
        &self.manifest
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub(crate) fn source_layout(&self) -> (&'static str, u32) {
        if self.source_line_offset == 0 {
            ("plugin.luau", 0)
        } else {
            ("plugin.rgp.luau", self.source_line_offset)
        }
    }

    pub fn content_sha256(&self) -> &str {
        &self.content_sha256
    }

    pub fn image_asset(&self) -> Option<&str> {
        if self.manifest.schema_version == 1 {
            ["assets/device.webp", "assets/device.png"]
                .into_iter()
                .find(|name| self.assets.contains_key(*name))
        } else {
            self.manifest.device_image.as_deref()
        }
    }

    /// Return decoder input only after checking the explicitly declared image.
    pub fn device_image(&self) -> Option<DeviceImage<'_>> {
        let path = self.manifest.device_image.as_deref()?;
        DeviceImage::prepare(path, self.asset(path)?)
    }

    /// Read only the preset library declared by this exact package, in display
    /// order. A v1 library is returned as one ungrouped list.
    pub fn eq_presets(&self) -> Result<Vec<BundledPresetGroup>, ResourceError> {
        let Some(path) = self.manifest.eq_presets.as_deref() else {
            return Ok(Vec::new());
        };
        let bytes = self.asset(path).ok_or(ResourceError::InvalidPresetFile)?;
        crate::resources::parse_eq_presets(&self.manifest, bytes)
    }

    /// Verify only explicit resource declarations in this loaded package.
    /// The offline check calls this before creating its Lua VM.
    pub fn preflight_resources(&self, deadline: Instant) -> Result<(), ResourcePreflightError> {
        use ResourcePreflightError as Error;
        Error::check_deadline(deadline)?;
        let image = if self.manifest.device_image.is_some() {
            self.device_image()
                .ok_or(Error::InvalidImage)
                .and_then(|image| {
                    Error::check_deadline(deadline)?;
                    image.verify_pixels(deadline)
                })
        } else {
            Ok(())
        };
        Error::check_deadline(deadline)?;
        image?;
        let presets = self.eq_presets();
        Error::check_deadline(deadline)?;
        presets.map(|_| ()).map_err(Error::EqPresets)
    }

    /// Packaged, inert bytes. Paths are logical archive keys.
    pub fn asset(&self, path: &str) -> Option<&[u8]> {
        self.assets.get(path).map(Vec::as_slice)
    }

    fn decoded_bytes(&self) -> usize {
        self.source.len() + self.assets.values().map(Vec::len).sum::<usize>()
    }
}

impl std::fmt::Debug for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Package")
            .field("plugin_id", &self.manifest.plugin_id)
            .field("content_sha256", &self.content_sha256)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct RejectedPackage {
    pub path: PathBuf,
    pub error: LoadError,
    /// Conflicting packages can still have a valid static manifest and canonical fingerprint.
    pub manifest: Option<ExternalManifest>,
    pub fingerprint: Option<String>,
    /// Raw file hash for bounded, readable candidates, including invalid packages.
    pub raw_sha256: Option<String>,
}

impl RejectedPackage {
    fn conflicting(path: PathBuf, package: Package, raw_sha256: String, error: LoadError) -> Self {
        Self {
            path,
            error,
            manifest: Some(package.manifest),
            fingerprint: Some(package.content_sha256),
            raw_sha256: Some(raw_sha256),
        }
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub packages: Vec<Package>,
    pub rejected: Vec<RejectedPackage>,
    decoded_bytes: usize,
}

impl Scan {
    /// Check the same limits as a future scan before publishing an addition
    /// or replacing an accepted package from this scan.
    pub fn allows_change(&self, previous: Option<&Package>, incoming: &Package) -> bool {
        let candidate_count =
            self.packages.len() + self.rejected.len() + usize::from(previous.is_none());
        let previous_bytes = previous.map_or(0, Package::decoded_bytes);
        candidate_count <= MAX_DIRECTORY_PACKAGES
            && self
                .decoded_bytes
                .checked_sub(previous_bytes)
                .is_some_and(|remaining| {
                    remaining + incoming.decoded_bytes() <= MAX_DIRECTORY_BYTES
                })
    }
}

/// Read the actual package bytes with the same limit enforced by `parse`.
pub fn read_package(path: &Path) -> Result<(PackageFormat, Vec<u8>), LoadError> {
    let format = PackageFormat::from_path(path)?;
    let declared = fs::symlink_metadata(path).map_err(|_| LoadError::Io)?;
    if !declared.is_file() || is_redirected(&declared) {
        return Err(LoadError::UnsafeFile);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| LoadError::Io)?;
    let opened = file.metadata().map_err(|_| LoadError::Io)?;
    if !opened.is_file() || is_redirected(&opened) {
        return Err(LoadError::UnsafeFile);
    }
    if opened.len() > MAX_PACKAGE_BYTES as u64 {
        return Err(LoadError::PackageTooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_PACKAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| LoadError::Io)?;
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(LoadError::PackageTooLarge);
    }
    Ok((format, bytes))
}

/// Installed replacements retain the previous filename so one atomic file
/// operation can switch versions, even when the distribution format changes.
pub fn read_installed_package(path: &Path) -> Result<(PackageFormat, Vec<u8>), LoadError> {
    let (suffix_format, bytes) = read_package(path)?;
    let format = if bytes.starts_with(b"--[[rigpanel\n") || bytes.starts_with(b"--[[rigpanel\r\n") {
        PackageFormat::SingleFile
    } else if bytes.starts_with(b"PK\x03\x04") {
        PackageFormat::Zip
    } else {
        suffix_format
    };
    Ok((format, bytes))
}

fn is_redirected(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub fn load(path: &Path) -> Result<Package, LoadError> {
    let (format, bytes) = read_package(path)?;
    let mut package = parse(format, &bytes)?;
    package.path = Some(path.to_owned());
    Ok(package)
}

/// Scan direct children of a fixed directory and reject all copies of a
/// repeated ID. Broken individual packages do not hide independent ones.
pub fn scan(dir: &Path, reserved_ids: &[&str]) -> Result<Scan, LoadError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !is_redirected(&meta) => {}
        Ok(_) => return Err(LoadError::UnsafeFile),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Scan::default()),
        Err(_) => return Err(LoadError::Io),
    }
    let mut scan = Scan::default();
    let mut accepted = BTreeMap::<String, (PathBuf, Package, String)>::new();
    let mut duplicates = BTreeSet::new();
    let mut candidate_count = 0;
    for entry in fs::read_dir(dir).map_err(|_| LoadError::Io)? {
        let path = entry.map_err(|_| LoadError::Io)?.path();
        if PackageFormat::from_path(&path).is_err() {
            continue;
        }
        candidate_count += 1;
        if candidate_count > MAX_DIRECTORY_PACKAGES {
            return Err(LoadError::PackageTooLarge);
        }
        let (format, bytes) = match read_installed_package(&path) {
            Ok(file) => file,
            Err(error) => {
                scan.rejected.push(RejectedPackage {
                    path,
                    error,
                    manifest: None,
                    fingerprint: None,
                    raw_sha256: None,
                });
                continue;
            }
        };
        let raw_sha256 = raw_sha256(&bytes);
        let mut package = match parse(format, &bytes) {
            Ok(package) => package,
            Err(error) => {
                scan.rejected.push(RejectedPackage {
                    path,
                    error,
                    manifest: None,
                    fingerprint: None,
                    raw_sha256: Some(raw_sha256),
                });
                continue;
            }
        };
        scan.decoded_bytes += package.decoded_bytes();
        if scan.decoded_bytes > MAX_DIRECTORY_BYTES {
            return Err(LoadError::PackageTooLarge);
        }
        let id = &package.manifest.plugin_id;
        let error = if reserved_ids.contains(&id.as_str()) {
            LoadError::ReservedPluginId
        } else if duplicates.contains(id) {
            LoadError::DuplicatePluginId
        } else if let Some((previous, other, other_sha256)) = accepted.remove(id) {
            scan.rejected.push(RejectedPackage::conflicting(
                previous,
                other,
                other_sha256,
                LoadError::DuplicatePluginId,
            ));
            duplicates.insert(id.clone());
            LoadError::DuplicatePluginId
        } else {
            package.path = Some(path.clone());
            accepted.insert(id.clone(), (path, package, raw_sha256));
            continue;
        };
        scan.rejected.push(RejectedPackage::conflicting(
            path, package, raw_sha256, error,
        ));
    }
    scan.packages = accepted
        .into_values()
        .map(|(_, package, _)| package)
        .collect();
    scan.rejected.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(scan)
}

pub fn parse(format: PackageFormat, bytes: &[u8]) -> Result<Package, LoadError> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(LoadError::PackageTooLarge);
    }
    match format {
        PackageFormat::SingleFile => {
            let source = std::str::from_utf8(bytes).map_err(|_| LoadError::InvalidSource)?;
            let payload = source
                .strip_prefix("--[[rigpanel\n")
                .or_else(|| source.strip_prefix("--[[rigpanel\r\n"))
                .ok_or(LoadError::MissingManifest)?;
            // The manifest envelope is removed before Luau sees any source.
            // Only an entire `]]` line terminates it, since TOML itself uses
            // `[[capabilities]]`.
            let mut manifest_end = 0;
            for (index, line) in payload.split_inclusive('\n').enumerate() {
                let without_eol = line
                    .strip_suffix("\r\n")
                    .or_else(|| line.strip_suffix('\n'))
                    .unwrap_or(line);
                if without_eol == "]]" {
                    let (manifest, script) = payload.split_at(manifest_end);
                    let mut package = build_package(
                        format,
                        bytes,
                        manifest.as_bytes(),
                        &script.as_bytes()[line.len()..],
                        BTreeMap::new(),
                    )?;
                    // Count the envelope's opening and closing lines as well
                    // as the intervening TOML, for either LF or CRLF.
                    package.source_line_offset = index as u32 + 2;
                    return Ok(package);
                }
                manifest_end += line.len();
                if manifest_end > MAX_MANIFEST_BYTES {
                    return Err(LoadError::PackageTooLarge);
                }
            }
            Err(LoadError::MissingManifest)
        }
        PackageFormat::Zip => {
            let mut entries = load_zip_files(bytes)?;
            let manifest = entries
                .remove("manifest.toml")
                .ok_or(LoadError::MissingManifest)?;
            let source = entries
                .remove("plugin.luau")
                .ok_or(LoadError::MissingSource)?;
            build_package(format, bytes, &manifest, &source, entries)
        }
    }
}

fn build_package(
    format: PackageFormat,
    package: &[u8],
    manifest: &[u8],
    source: &[u8],
    assets: BTreeMap<String, Vec<u8>>,
) -> Result<Package, LoadError> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(LoadError::PackageTooLarge);
    }
    let manifest = std::str::from_utf8(manifest)
        .map_err(|_| LoadError::InvalidManifest)?
        .replace("\r\n", "\n");
    let source = std::str::from_utf8(source).map_err(|_| LoadError::InvalidSource)?;
    let parsed: ExternalManifest =
        toml::from_str(&manifest).map_err(|_| LoadError::InvalidManifest)?;
    parsed.validate().map_err(|_| LoadError::InvalidManifest)?;
    validate_resource_path(
        format,
        &assets,
        parsed.device_image.as_deref(),
        safe_image_path,
    )?;
    validate_resource_path(
        format,
        &assets,
        parsed.eq_presets.as_deref(),
        safe_presets_path,
    )?;

    // Length-framed fields establish unambiguous boundaries. Include both
    // normalized contents and the exact distribution bytes, even metadata.
    let mut hash = Sha256::new();
    hash.update(b"RigPanel package fingerprint v1\0");
    hash_field(&mut hash, b"manifest.toml");
    hash_field(&mut hash, manifest.as_bytes());
    hash_field(&mut hash, b"plugin.luau");
    hash_field(&mut hash, source.as_bytes());
    hash.update((assets.len() as u64).to_le_bytes());
    for (path, contents) in &assets {
        hash_field(&mut hash, path.as_bytes());
        hash_field(&mut hash, contents);
    }
    hash.update([match format {
        PackageFormat::SingleFile => 1,
        PackageFormat::Zip => 2,
    }]);
    hash_field(&mut hash, package);
    Ok(Package {
        path: None,
        manifest: parsed,
        source: source.into(),
        source_line_offset: 0,
        content_sha256: lower_hex(&hash.finalize()),
        assets,
    })
}

pub fn raw_sha256(bytes: &[u8]) -> String {
    lower_hex(&Sha256::digest(bytes))
}

fn lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    result
}

fn validate_resource_path(
    format: PackageFormat,
    assets: &BTreeMap<String, Vec<u8>>,
    path: Option<&str>,
    valid: fn(&str) -> bool,
) -> Result<(), LoadError> {
    if let Some(path) = path {
        if format != PackageFormat::Zip || !valid(path) {
            return Err(LoadError::InvalidResourcePath);
        }
        if !assets.contains_key(path) {
            return Err(LoadError::MissingResource);
        }
    }
    Ok(())
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn load_zip_files(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, LoadError> {
    let (central_start, central_end, entry_count) = zip_layout(bytes)?;
    // The ZIP reader indexes entries by name, which can discard duplicate
    // metadata. Check the original central directory before opening entries.
    let entries = zip_entries(bytes, central_start, central_end, entry_count)?;
    // A binary comment can itself contain an end-of-central-directory record.
    // Exclude the inert comment from the decompressor's directory search.
    let archive_data;
    let archive_bytes = if central_end + ZIP_END_BYTES == bytes.len() {
        bytes
    } else {
        let mut without_comment = bytes[..central_end + ZIP_END_BYTES].to_vec();
        without_comment[central_end + 20..].fill(0);
        archive_data = without_comment;
        &archive_data
    };
    let mut archive =
        zip::ZipArchive::new(Cursor::new(archive_bytes)).map_err(|_| LoadError::InvalidZip)?;
    if archive.len() != entries.len()
        || archive.offset() != 0
        || archive.central_directory_start() != central_start as u64
    {
        return Err(LoadError::InvalidZip);
    }
    let mut files = BTreeMap::new();
    let mut decoded_total = 0;
    for (index, (central_offset, name)) in entries.into_iter().enumerate() {
        let mut file = archive.by_index(index).map_err(|_| LoadError::InvalidZip)?;
        let mode = file.unix_mode().unwrap_or(0) & 0o170000;
        if file.name_raw() != name.as_bytes()
            || file.name() != name
            || file.central_header_start() != central_offset as u64
            || file.is_symlink()
            || !regular_entry_mode(name, mode)
        {
            return Err(LoadError::UnsafeEntry);
        }
        let reported_size = usize::try_from(file.size()).map_err(|_| LoadError::PackageTooLarge)?;
        let remaining = MAX_PACKAGE_BYTES - decoded_total;
        if reported_size > remaining
            || name == "manifest.toml" && reported_size > MAX_MANIFEST_BYTES
        {
            return Err(LoadError::PackageTooLarge);
        }
        let mut data = Vec::new();
        (&mut file)
            .take(reported_size as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| LoadError::InvalidZip)?;
        if data.len() > remaining || name == "manifest.toml" && data.len() > MAX_MANIFEST_BYTES {
            return Err(LoadError::PackageTooLarge);
        }
        if data.len() != reported_size {
            return Err(LoadError::InvalidZip);
        }
        decoded_total += data.len();
        if file.is_dir() {
            if !data.is_empty() {
                return Err(LoadError::UnsafeEntry);
            }
        } else {
            files.insert(name.to_owned(), data);
        }
    }
    Ok(files)
}

/// An `.rgp` is a single-disk ZIP32 archive. Its 4 MiB and 128-entry
/// limits do not require ZIP64, spanning, or an executable prefix.
const ZIP_END_BYTES: usize = 22;

fn zip_layout(bytes: &[u8]) -> Result<(usize, usize, usize), LoadError> {
    let latest = bytes
        .len()
        .checked_sub(ZIP_END_BYTES)
        .ok_or(LoadError::InvalidZip)?;
    let first = latest.saturating_sub(usize::from(u16::MAX));
    let end = (first..=latest)
        .rev()
        .find(|&index| {
            bytes[index..].starts_with(b"PK\x05\x06")
                && usize::from(le16(bytes, index + 20)) == latest - index
                && (le32(bytes, index + 12) as usize).checked_add(le32(bytes, index + 16) as usize)
                    == Some(index)
        })
        .ok_or(LoadError::InvalidZip)?;
    let entries = usize::from(le16(bytes, end + 10));
    let central_start = le32(bytes, end + 16) as usize;
    if le16(bytes, end + 4) != 0
        || le16(bytes, end + 6) != 0
        || usize::from(le16(bytes, end + 8)) != entries
    {
        return Err(LoadError::InvalidZip);
    }
    if entries > MAX_ZIP_ENTRIES {
        return Err(LoadError::PackageTooLarge);
    }
    Ok((central_start, end, entries))
}

fn zip_entries(
    bytes: &[u8],
    central_start: usize,
    central_end: usize,
    entries: usize,
) -> Result<Vec<(usize, &str)>, LoadError> {
    const CENTRAL_HEADER_BYTES: usize = 46;
    const LOCAL_HEADER_BYTES: usize = 30;
    let mut cursor = central_start;
    let mut result = Vec::with_capacity(entries);
    let mut seen = BTreeSet::new();
    let mut ranges = Vec::with_capacity(entries);
    let mut decoded_size = 0;
    for _ in 0..entries {
        let fixed_end = cursor
            .checked_add(CENTRAL_HEADER_BYTES)
            .ok_or(LoadError::InvalidZip)?;
        if fixed_end > central_end || !bytes[cursor..].starts_with(b"PK\x01\x02") {
            return Err(LoadError::InvalidZip);
        }
        let name_end = fixed_end + usize::from(le16(bytes, cursor + 28));
        let entry_end = name_end
            + usize::from(le16(bytes, cursor + 30))
            + usize::from(le16(bytes, cursor + 32));
        if entry_end > central_end || le16(bytes, cursor + 34) != 0 {
            return Err(LoadError::InvalidZip);
        }
        validate_zip_extra_fields(
            &bytes[name_end..name_end + usize::from(le16(bytes, cursor + 30))],
        )?;
        let name =
            std::str::from_utf8(&bytes[fixed_end..name_end]).map_err(|_| LoadError::UnsafeEntry)?;
        if !safe_entry_name(name) {
            return Err(LoadError::UnsafeEntry);
        }
        // Some archives report a different creating system yet still supply
        // Unix mode bits. Apply the same check before the reader normalizes them.
        let attributes = le32(bytes, cursor + 38);
        if !regular_entry_mode(name, (attributes >> 16) & 0o170000)
            || attributes & 0x0400 != 0
            || attributes & 0x10 != 0 && !name.ends_with('/')
        {
            return Err(LoadError::UnsafeEntry);
        }
        if !seen.insert(name) {
            return Err(LoadError::DuplicateEntry);
        }
        let size = le32(bytes, cursor + 24) as usize;
        if size > MAX_PACKAGE_BYTES - decoded_size
            || name == "manifest.toml" && size > MAX_MANIFEST_BYTES
        {
            return Err(LoadError::PackageTooLarge);
        }
        decoded_size += size;
        let flags = le16(bytes, cursor + 8);
        let method = le16(bytes, cursor + 10);
        // Deflate compression options, data descriptor and UTF-8 flag only.
        if flags & !(0b110 | 1 << 3 | 1 << 11) != 0 || !matches!(method, 0 | 8) {
            return Err(LoadError::InvalidZip);
        }
        // Validate local header names too. Central and local names must match
        // byte for byte and offset ranges must reference this same archive.
        let local = le32(bytes, cursor + 42) as usize;
        let local_fixed_end = local
            .checked_add(LOCAL_HEADER_BYTES)
            .ok_or(LoadError::InvalidZip)?;
        if local_fixed_end > central_start || !bytes[local..].starts_with(b"PK\x03\x04") {
            return Err(LoadError::InvalidZip);
        }
        let local_name_end = local_fixed_end + usize::from(le16(bytes, local + 26));
        let data_start = local_name_end + usize::from(le16(bytes, local + 28));
        let compressed_size = le32(bytes, cursor + 20) as usize;
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or(LoadError::InvalidZip)?;
        if data_end > central_start
            || le16(bytes, local + 6) != flags
            || le16(bytes, local + 8) != method
        {
            return Err(LoadError::InvalidZip);
        }
        if &bytes[local_fixed_end..local_name_end] != name.as_bytes() {
            return Err(LoadError::UnsafeEntry);
        }
        validate_zip_extra_fields(&bytes[local_name_end..data_start])?;
        ranges.push((local, data_end));
        result.push((cursor, name));
        cursor = entry_end;
    }
    ranges.sort_unstable();
    if cursor != central_end
        || ranges.first().is_some_and(|&(start, _)| start != 0)
        || ranges.windows(2).any(|pair| pair[0].1 > pair[1].0)
    {
        return Err(LoadError::InvalidZip);
    }
    Ok(result)
}

fn validate_zip_extra_fields(mut fields: &[u8]) -> Result<(), LoadError> {
    while !fields.is_empty() {
        if fields.len() < 4 {
            return Err(LoadError::InvalidZip);
        }
        let kind = le16(fields, 0);
        let size = usize::from(le16(fields, 2));
        // ZIP64 and AES records can replace layout fields during parsing.
        if matches!(kind, 0x0001 | 0x9901) || size > fields.len() - 4 {
            return Err(LoadError::InvalidZip);
        }
        fields = &fields[4 + size..];
    }
    Ok(())
}

fn safe_entry_name(name: &str) -> bool {
    matches!(
        name,
        "manifest.toml" | "plugin.luau" | "assets/" | "presets/"
    ) || safe_image_path(name)
        || safe_presets_path(name)
        || name
            .strip_prefix("assets/")
            .or_else(|| name.strip_prefix("presets/"))
            .and_then(|path| path.strip_suffix('/'))
            .is_some_and(safe_resource_stem)
}

fn safe_image_path(name: &str) -> bool {
    safe_resource_path(name, "assets/", &["png", "webp"])
}

fn safe_presets_path(name: &str) -> bool {
    safe_resource_path(name, "presets/", &["json"])
}

fn safe_resource_path(name: &str, directory: &str, extensions: &[&str]) -> bool {
    name.strip_prefix(directory)
        .and_then(|path| path.rsplit_once('.'))
        .is_some_and(|(stem, extension)| {
            extensions.contains(&extension) && safe_resource_stem(stem)
        })
}

fn safe_resource_stem(stem: &str) -> bool {
    stem.len() <= 192 && stem.split('/').all(safe_component)
}

fn safe_component(stem: &str) -> bool {
    let first = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !stem.is_empty()
        && stem == stem.trim()
        && !stem.starts_with('.')
        && !stem.ends_with('.')
        && !stem.contains("..")
        && !stem.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && !matches!(first.as_str(), "con" | "prn" | "aux" | "nul")
        && !matches!(
            first.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

fn regular_entry_mode(name: &str, mode: u32) -> bool {
    mode == 0
        || mode
            == if name.ends_with('/') {
                0o040000
            } else {
                0o100000
            }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
