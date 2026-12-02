//! Static package resources selected by the same fingerprint as the device row.

use super::{CapabilityError, EqPreset, PresetGroup, Registry, grant_root, host, plugin_dir};
use rigpanel_plugin_luau::loader::ImageFormat as PackageImageFormat;

#[derive(Clone, Copy)]
pub enum PluginImageFormat {
    Png,
    Webp,
}

pub struct PluginDeviceImage {
    pub plugin_id: String,
    pub content_sha256: String,
    pub format: PluginImageFormat,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Load declared images with validated headers for the requested device rows.
/// Missing, changed, conflicting or invalid packages have no returned image.
/// Decode each image with the indicated format on a background thread.
pub fn load_plugin_device_images(requests: &[(String, String)]) -> Vec<PluginDeviceImage> {
    let Ok(root) = grant_root() else {
        return Vec::new();
    };
    let registry = Registry::scan(&plugin_dir(&root));
    requests
        .iter()
        .filter_map(|(id, hash)| {
            let target = host::ExternalTarget::new(id, hash).ok()?;
            let image = registry.verify(target).ok()?.device_image()?;
            Some(PluginDeviceImage {
                plugin_id: id.clone(),
                content_sha256: hash.clone(),
                format: match image.format {
                    PackageImageFormat::Png => PluginImageFormat::Png,
                    PackageImageFormat::Webp => PluginImageFormat::Webp,
                },
                width: image.width,
                height: image.height,
                bytes: image.bytes.into_owned(),
            })
        })
        .collect()
}

/// Validate and load local draft curves without initializing a plugin or contacting a device.
pub fn load_plugin_presets(
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    let root = grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
    let target = host::ExternalTarget::new(plugin_id, expected_sha256)
        .map_err(|_| CapabilityError::PermissionDenied)?;
    Registry::scan(&plugin_dir(&root))
        .verify(target)?
        .eq_presets()
        .map_err(|_| CapabilityError::InvalidPreset)
        .map(|presets| {
            presets
                .into_iter()
                .map(|preset| EqPreset {
                    name: preset.name,
                    description: preset.description,
                    group: PresetGroup::Plugin,
                    curve: preset.curve,
                    source_index: None,
                })
                .collect()
        })
}
