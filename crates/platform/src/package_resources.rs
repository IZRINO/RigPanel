//! Static package resources selected by the same fingerprint as the device row.

use std::path::Path;

use super::{
    CapabilityError, CapabilityId, EqCurve, EqPreset, PresetGroup, PresetSource, Registry,
    ValueSpecView, grant_root, host, plugin_dir, presets,
};
use rigpanel_plugin_api::{
    DeviceModelSpec, ExternalManifest, InputSurfaceSpec, ModelHotspot, OnboardMacroSpec, Value,
};
use rigpanel_plugin_package::loader::{BundledPresetGroupKind, ImageFormat as PackageImageFormat};

#[derive(Clone, Debug, PartialEq)]
pub struct PluginDeviceModel {
    pub plugin_id: String,
    pub content_sha256: String,
    pub spec: DeviceModelSpec,
    pub hotspots: Vec<ModelHotspot>,
    pub glb_bytes: Vec<u8>,
}

/// Load a declared GLB device model, camera spec, and hotspots on demand for
/// the requested exact package fingerprint. Never called during home scans.
/// Missing, changed, conflicting, or invalid packages return `None`.
pub fn load_plugin_device_model(
    plugin_id: &str,
    expected_sha256: &str,
) -> Option<PluginDeviceModel> {
    let ctx = super::PlatformContext::from_env().ok()?;
    load_plugin_device_model_with(&ctx, plugin_id, expected_sha256)
}

pub fn load_plugin_device_model_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
) -> Option<PluginDeviceModel> {
    let registry = ctx.plugin_cache().for_id_verified(plugin_id);
    let target = host::ExternalTarget::new(plugin_id, expected_sha256).ok()?;
    let cached = registry.verify(target).ok()?;
    cached.manifest().device_model.as_ref()?;
    let path = cached.path()?;
    // Control-plane cache omits asset payloads; load the full package on
    // demand and re-verify exact `content_sha256` and GLB bounds.
    let full = rigpanel_plugin_package::loader::load_installed_with_assets(path).ok()?;
    if full.manifest().plugin_id != plugin_id || full.content_sha256() != expected_sha256 {
        return None;
    }
    let spec = full.device_model_spec()?.clone();
    let hotspots = full.manifest().model_hotspots.clone();
    let glb_bytes = full.device_model_bytes()?.to_vec();
    rigpanel_plugin_package::loader::validate_glb_bytes(&glb_bytes, &hotspots).ok()?;
    Some(PluginDeviceModel {
        plugin_id: plugin_id.to_owned(),
        content_sha256: expected_sha256.to_owned(),
        spec,
        hotspots,
        glb_bytes,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginImageFormat {
    Png,
    Webp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSurfaceViewImage {
    pub view_id: String,
    pub format: PluginImageFormat,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PluginInputSurface {
    pub plugin_id: String,
    pub content_sha256: String,
    pub surface: InputSurfaceSpec,
    pub onboard_macro: Option<OnboardMacroSpec>,
    pub view_images: Vec<PluginSurfaceViewImage>,
}

/// Load declared `[input_surface]`, optional `[onboard_macro]`, and view image
/// payloads on demand for the requested exact package fingerprint. Never called
/// during home scans. Missing, changed, conflicting, or invalid packages return
/// `None`. Individual view images failing header checks are omitted so the UI
/// can fall back to category line art while keeping triggers accessible.
pub fn load_plugin_input_surface(
    plugin_id: &str,
    expected_sha256: &str,
) -> Option<PluginInputSurface> {
    let ctx = super::PlatformContext::from_env().ok()?;
    load_plugin_input_surface_with(&ctx, plugin_id, expected_sha256)
}

pub fn load_plugin_input_surface_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
) -> Option<PluginInputSurface> {
    let registry = ctx.plugin_cache().for_id_verified(plugin_id);
    let target = host::ExternalTarget::new(plugin_id, expected_sha256).ok()?;
    let cached = registry.verify(target).ok()?;
    cached.manifest().input_surface.as_ref()?;
    let path = cached.path()?;
    // Control-plane cache omits asset payloads; load the full package on
    // demand and re-verify exact `content_sha256`.
    let full = rigpanel_plugin_package::loader::load_installed_with_assets(path).ok()?;
    if full.manifest().plugin_id != plugin_id || full.content_sha256() != expected_sha256 {
        return None;
    }
    let surface = full.manifest().input_surface.clone()?;
    surface.validate().ok()?;
    let onboard_macro = full.manifest().onboard_macro.clone();
    let view_images = surface
        .views
        .iter()
        .filter_map(|view| {
            let image = full.input_surface_image(&view.image)?;
            Some(PluginSurfaceViewImage {
                view_id: view.id.clone(),
                format: match image.format {
                    PackageImageFormat::Png => PluginImageFormat::Png,
                    PackageImageFormat::Webp => PluginImageFormat::Webp,
                },
                width: image.width,
                height: image.height,
                bytes: image.bytes.into_owned(),
            })
        })
        .collect();
    Some(PluginInputSurface {
        plugin_id: plugin_id.to_owned(),
        content_sha256: expected_sha256.to_owned(),
        surface,
        onboard_macro,
        view_images,
    })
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
    let Ok(ctx) = super::PlatformContext::from_env() else {
        return Vec::new();
    };
    load_plugin_device_images_with(&ctx, requests)
}

pub fn load_plugin_device_images_with(
    ctx: &super::PlatformContext,
    requests: &[(String, String)],
) -> Vec<PluginDeviceImage> {
    let registry = ctx.plugin_cache().try_registry(true).unwrap_or_default();
    requests
        .iter()
        .filter_map(|(id, hash)| {
            let target = host::ExternalTarget::new(id, hash).ok()?;
            let cached = registry.verify(target).ok()?;
            cached.manifest().device_image.as_ref()?;
            let path = cached.path()?;
            // Control-plane cache intentionally omits asset payloads; load the
            // full package on demand and re-verify exact `content_sha256`.
            let full = rigpanel_plugin_package::loader::load_installed_with_assets(path).ok()?;
            if full.manifest().plugin_id != *id || full.content_sha256() != *hash {
                return None;
            }
            let image = full.device_image()?;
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

fn manifest_supports_peq(manifest: &ExternalManifest) -> bool {
    manifest
        .descriptor(CapabilityId::AudioPeq)
        .is_ok_and(|descriptor| matches!(descriptor.value, ValueSpecView::Peq))
}

fn manifest_accepts_curve(manifest: &ExternalManifest, curve: &EqCurve) -> bool {
    let Ok(descriptor) = manifest.descriptor(CapabilityId::AudioPeq) else {
        return false;
    };
    if !matches!(descriptor.value, ValueSpecView::Peq) {
        return false;
    }
    if descriptor
        .value
        .validate(&Value::Peq(curve.clone()))
        .is_err()
    {
        return false;
    }
    manifest.eq_sample_rate_hz.is_none_or(|sample_rate_hz| {
        curve
            .bands
            .iter()
            .all(|band| 2 * u32::from(band.frequency_hz) < sample_rate_hz)
    })
}

/// Bundled package curves merged with compatible local custom curves, plus any
/// storage failure that prevented loading `custom.json` without blocking bundled curves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedPluginPresets {
    pub presets: Vec<EqPreset>,
    pub custom_error: Option<CapabilityError>,
}

/// Load static package curves merged with compatible local custom curves for
/// this exact package without initializing a plugin or contacting a device.
/// Package groups are contiguous and in library display order. Local custom
/// curves are re-validated against the installed package's PEQ declaration
/// without modifying the on-disk `custom.json`.
pub fn load_plugin_presets(
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    let grants = grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
    load_plugin_presets_in(&grants, plugin_id, expected_sha256)
}

pub fn load_plugin_presets_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    load_plugin_presets_in(&ctx.data_dir().grants(), plugin_id, expected_sha256)
}

/// Load static package curves merged with compatible local custom curves while
/// tolerating an invalid or corrupted `custom.json` on disk (without touching it).
pub fn load_plugin_presets_with_status(
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<LoadedPluginPresets, CapabilityError> {
    let grants = grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
    load_plugin_presets_with_status_in(&grants, plugin_id, expected_sha256)
}

pub fn load_plugin_presets_with_status_for(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<LoadedPluginPresets, CapabilityError> {
    load_plugin_presets_with_status_cached(
        &ctx.data_dir().grants(),
        Some(ctx.plugin_cache()),
        plugin_id,
        expected_sha256,
    )
}

/// Save a local custom curve for this exact package after verifying it against
/// the installed package's PEQ declaration and sample-rate limits.
pub fn save_plugin_user_preset(
    plugin_id: &str,
    expected_sha256: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    let grants = grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
    save_plugin_user_preset_in(
        &grants,
        plugin_id,
        expected_sha256,
        replacing,
        name,
        description,
        curve,
    )
}

pub fn save_plugin_user_preset_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    save_plugin_user_preset_in(
        &ctx.data_dir().grants(),
        plugin_id,
        expected_sha256,
        replacing,
        name,
        description,
        curve,
    )
}

/// Delete a local custom curve for this exact package only after verifying
/// the installed package fingerprint and its PEQ declaration.
pub fn delete_plugin_user_preset(
    plugin_id: &str,
    expected_sha256: &str,
    name: &str,
) -> Result<(), CapabilityError> {
    let grants = grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
    delete_plugin_user_preset_in(&grants, plugin_id, expected_sha256, name)
}

pub fn delete_plugin_user_preset_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    expected_sha256: &str,
    name: &str,
) -> Result<(), CapabilityError> {
    delete_plugin_user_preset_in(&ctx.data_dir().grants(), plugin_id, expected_sha256, name)
}

fn load_plugin_presets_in(
    grants: &Path,
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    let loaded = load_plugin_presets_with_status_in(grants, plugin_id, expected_sha256)?;
    if let Some(error) = loaded.custom_error {
        return Err(error);
    }
    Ok(loaded.presets)
}

fn load_plugin_presets_with_status_in(
    grants: &Path,
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<LoadedPluginPresets, CapabilityError> {
    load_plugin_presets_with_status_cached(grants, None, plugin_id, expected_sha256)
}

fn load_plugin_presets_with_status_cached(
    grants: &Path,
    cache: Option<&super::registry::PluginIndexCache>,
    plugin_id: &str,
    expected_sha256: &str,
) -> Result<LoadedPluginPresets, CapabilityError> {
    let data_root = grants.parent().ok_or(CapabilityError::SettingsStorage)?;
    let target = host::ExternalTarget::new(plugin_id, expected_sha256)
        .map_err(|_| CapabilityError::PermissionDenied)?;
    let registry = match cache {
        Some(cache) => cache.for_id_verified(plugin_id),
        None => Registry::scan(&plugin_dir(grants)),
    };
    let cached = registry.verify(target)?;
    if !manifest_supports_peq(cached.manifest()) {
        return Ok(LoadedPluginPresets {
            presets: Vec::new(),
            custom_error: None,
        });
    }
    let bundled = if cached.manifest().eq_presets.is_some() {
        let path = cached.path().ok_or(CapabilityError::PermissionDenied)?;
        let full = rigpanel_plugin_package::loader::load_installed_with_assets(path)
            .map_err(|_| CapabilityError::PermissionDenied)?;
        if full.manifest().plugin_id != plugin_id || full.content_sha256() != expected_sha256 {
            return Err(CapabilityError::PermissionDenied);
        }
        full.eq_presets()
            .map_err(|_| CapabilityError::InvalidPreset)?
    } else {
        Vec::new()
    };
    let mut presets: Vec<EqPreset> = bundled
        .into_iter()
        .flat_map(|group| {
            let kind = match group.kind {
                BundledPresetGroupKind::Ungrouped => PresetGroup::Plugin,
                BundledPresetGroupKind::Music => PresetGroup::Music,
                BundledPresetGroupKind::Game => PresetGroup::Game,
                BundledPresetGroupKind::Named { id, label } => PresetGroup::Named { id, label },
            };
            group.presets.into_iter().map(move |preset| EqPreset {
                name: preset.name,
                description: preset.description,
                group: kind.clone(),
                curve: preset.curve,
                source: PresetSource::Plugin,
            })
        })
        .collect();
    let custom_error = match presets::load_custom_presets(data_root, plugin_id) {
        Ok(custom) => {
            presets.extend(
                custom
                    .into_iter()
                    .filter(|preset| manifest_accepts_curve(cached.manifest(), &preset.curve)),
            );
            None
        }
        Err(CapabilityError::SettingsStorage) => Some(CapabilityError::SettingsStorage),
        Err(error) => return Err(error),
    };
    Ok(LoadedPluginPresets {
        presets,
        custom_error,
    })
}

fn save_plugin_user_preset_in(
    grants: &Path,
    plugin_id: &str,
    expected_sha256: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    let data_root = grants.parent().ok_or(CapabilityError::SettingsStorage)?;
    let target = host::ExternalTarget::new(plugin_id, expected_sha256)
        .map_err(|_| CapabilityError::PermissionDenied)?;
    let registry = Registry::scan(&plugin_dir(grants));
    let package = registry.verify(target)?;
    if !manifest_accepts_curve(package.manifest(), &curve) {
        return Err(CapabilityError::InvalidPreset);
    }
    presets::save_custom_preset(data_root, plugin_id, replacing, name, description, curve)
}

fn delete_plugin_user_preset_in(
    grants: &Path,
    plugin_id: &str,
    expected_sha256: &str,
    name: &str,
) -> Result<(), CapabilityError> {
    let data_root = grants.parent().ok_or(CapabilityError::SettingsStorage)?;
    let target = host::ExternalTarget::new(plugin_id, expected_sha256)
        .map_err(|_| CapabilityError::PermissionDenied)?;
    let registry = Registry::scan(&plugin_dir(grants));
    let package = registry.verify(target)?;
    if !manifest_supports_peq(package.manifest()) {
        return Err(CapabilityError::UnsupportedCapability);
    }
    presets::delete_custom_preset(data_root, plugin_id, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EqBand;
    use rigpanel_plugin_package::loader::{self, PackageFormat};
    use std::fs;

    fn write_words(bytes: &mut Vec<u8>, words: &[u16]) {
        for &word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }

    fn write_dwords(bytes: &mut Vec<u8>, dwords: &[u32]) {
        for &word in dwords {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }

    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut files = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let crc = !data.iter().fold(u32::MAX, |mut crc, &byte| {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
                }
                crc
            });
            let size = data.len() as u32;
            let name_size = name.len() as u16;
            let offset = files.len() as u32;
            write_words(&mut files, &[0x4b50, 0x0403, 20, 0, 0, 0, 0]);
            write_dwords(&mut files, &[crc, size, size]);
            write_words(&mut files, &[name_size, 0]);
            files.extend_from_slice(name.as_bytes());
            files.extend_from_slice(data);

            write_words(&mut central, &[0x4b50, 0x0201, 20, 20, 0, 0, 0, 0]);
            write_dwords(&mut central, &[crc, size, size]);
            write_words(&mut central, &[name_size, 0, 0, 0, 0]);
            write_dwords(&mut central, &[0, offset]);
            central.extend_from_slice(name.as_bytes());
        }
        let offset = files.len() as u32;
        let count = entries.len() as u16;
        files.extend_from_slice(&central);
        write_words(&mut files, &[0x4b50, 0x0605, 0, 0, count, count]);
        write_dwords(&mut files, &[central.len() as u32, offset]);
        write_words(&mut files, &[0]);
        files
    }

    fn curve_with_top_frequency(top_hz: u16, preamp_db: i8) -> EqCurve {
        let freqs = [31, 62, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, top_hz];
        EqCurve {
            bands: freqs.map(|frequency_hz| EqBand {
                frequency_hz,
                gain_cdb: 0,
                q_centi: 100,
            }),
            preamp_db,
        }
    }

    fn presets_json_v2(sample_rate_hz: u32, name: &str) -> String {
        format!(
            r#"{{
  "version": 2,
  "sample_rate_hz": {sample_rate_hz},
  "groups": [
    {{ "id": "game" }},
    {{ "id": "music" }}
  ],
  "presets": [
    {{
      "name": "{name} 游戏",
      "group": "game",
      "curve": {{
        "preamp_db": 0,
        "bands": [
          {{ "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 9000, "gain_cdb": 150, "q_centi": 100 }}
        ]
      }}
    }},
    {{
      "name": "{name} 音乐",
      "group": "music",
      "curve": {{
        "preamp_db": -1,
        "bands": [
          {{ "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 }},
          {{ "frequency_hz": 9000, "gain_cdb": 0, "q_centi": 100 }}
        ]
      }}
    }}
  ]
}}"#
        )
    }

    fn build_package_bytes(
        plugin_id: &str,
        version: &str,
        peq_rate: Option<u32>,
        bundled_presets: Option<&str>,
    ) -> (Vec<u8>, String) {
        let mut manifest = format!(
            "schema_version = 3\nversion = \"{version}\"\ngrant_version = 1\nplugin_id = \"{plugin_id}\"\ndevice = \"Synthetic {plugin_id}\"\nshort_name = \"Synthetic\"\ncategory = \"dac_amp\"\npower_source = \"wired_only\"\n"
        );
        if let Some(rate) = peq_rate {
            manifest.push_str(&format!("eq_sample_rate_hz = {rate}\n"));
        }
        if bundled_presets.is_some() {
            manifest.push_str("eq_presets = \"presets/curves.json\"\n");
        }
        if peq_rate.is_some() {
            manifest.push_str(
                "capabilities = [\n  { id = \"audio.eq.peq\", type = \"peq\", access = \"onboard\", readback = \"exact\" },\n]\n",
            );
        } else {
            manifest.push_str(
                "capabilities = [\n  { id = \"audio.device.volume\", type = \"integer\", unit = \"percent\", min = 0, max = 100, step = 1, access = \"adjust\", readback = \"exact\" },\n]\n",
            );
        }
        manifest.push_str(
            "[match]\nvid = 0x1234\npid = 0x5678\nconnection = \"usb_type_c\"\n\n[hid]\ninterface = 0\nusage_page = 0x000c\nusage = 0x0001\ninput_bytes = 64\noutput_bytes = 64\ninput_report_id = 0x4b\noutput_report_id = 0x4b\n",
        );
        let source = "return { read = function() rigpanel.err(\"unsupported_capability\") end, encode = function() rigpanel.err(\"unsupported_capability\") end }\n";
        let mut entries: Vec<(&str, &[u8])> = vec![
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", source.as_bytes()),
        ];
        if let Some(json) = bundled_presets {
            entries.push(("presets/curves.json", json.as_bytes()));
        }
        let zip = stored_zip(&entries);
        let parsed = loader::parse(PackageFormat::Zip, &zip).unwrap();
        let hash = parsed.content_sha256().to_owned();
        (zip, hash)
    }

    #[test]
    fn merges_bundled_and_local_presets_and_revalidates_across_replacements_and_ids() {
        let scratch = tempfile::tempdir().unwrap();
        let grants = scratch.path().join("grants");
        let plugins = plugin_dir(&grants);
        fs::create_dir_all(&plugins).unwrap();

        let id_a = "example.alpha-peq";
        let id_b = "example.beta-peq";
        let presets_96k = presets_json_v2(96_000, "96k示例");
        let (pkg_a_v1, hash_a_v1) =
            build_package_bytes(id_a, "1.0.0", Some(96_000), Some(&presets_96k));
        let (pkg_b, hash_b) = build_package_bytes(id_b, "1.0.0", Some(96_000), None);
        fs::write(plugins.join("alpha.rgp"), &pkg_a_v1).unwrap();
        fs::write(plugins.join("beta.rgp"), &pkg_b).unwrap();

        let high_curve = curve_with_top_frequency(16_000, -2);
        let low_curve = curve_with_top_frequency(9_000, 1);
        let beta_curve = curve_with_top_frequency(8_000, 3);

        save_plugin_user_preset_in(
            &grants,
            id_a,
            &hash_a_v1,
            None,
            "高频自建",
            "需要 96k",
            high_curve.clone(),
        )
        .unwrap();
        save_plugin_user_preset_in(
            &grants,
            id_a,
            &hash_a_v1,
            None,
            "通用自建",
            "24k 也兼容",
            low_curve.clone(),
        )
        .unwrap();
        save_plugin_user_preset_in(
            &grants,
            id_b,
            &hash_b,
            None,
            "乙专属曲线",
            "",
            beta_curve.clone(),
        )
        .unwrap();

        // Both bundled and local presets merge in order; different IDs stay isolated.
        let loaded_a = load_plugin_presets_in(&grants, id_a, &hash_a_v1).unwrap();
        assert_eq!(
            loaded_a
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                ("96k示例 游戏", PresetSource::Plugin),
                ("96k示例 音乐", PresetSource::Plugin),
                ("高频自建", PresetSource::LocalCustom),
                ("通用自建", PresetSource::LocalCustom),
            ]
        );
        let loaded_b = load_plugin_presets_in(&grants, id_b, &hash_b).unwrap();
        assert_eq!(
            loaded_b
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [("乙专属曲线", PresetSource::LocalCustom)]
        );

        let custom_file_a = scratch
            .path()
            .join("presets")
            .join(id_a)
            .join("custom.json");
        let original_custom_bytes = fs::read(&custom_file_a).unwrap();

        // Replace with a stricter 24 kHz package (Nyquist 12 kHz): high_curve is excluded,
        // low_curve stays, and custom.json bytes on disk are untouched.
        let presets_24k = presets_json_v2(24_000, "24k示例");
        let (pkg_a_24k, hash_a_24k) =
            build_package_bytes(id_a, "1.1.0", Some(24_000), Some(&presets_24k));
        fs::write(plugins.join("alpha.rgp"), &pkg_a_24k).unwrap();
        let loaded_24k = load_plugin_presets_in(&grants, id_a, &hash_a_24k).unwrap();
        assert_eq!(
            loaded_24k
                .iter()
                .map(|p| (p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                ("24k示例 游戏", PresetSource::Plugin),
                ("24k示例 音乐", PresetSource::Plugin),
                ("通用自建", PresetSource::LocalCustom),
            ]
        );
        assert_eq!(fs::read(&custom_file_a).unwrap(), original_custom_bytes);
        assert_eq!(
            save_plugin_user_preset_in(
                &grants,
                id_a,
                &hash_a_24k,
                None,
                "越界新曲线",
                "",
                high_curve.clone(),
            ),
            Err(CapabilityError::InvalidPreset)
        );
        assert_eq!(fs::read(&custom_file_a).unwrap(), original_custom_bytes);

        // Replace with a non-PEQ package of the same ID: no presets loaded, disk bytes untouched.
        let (pkg_a_no_peq, hash_a_no_peq) = build_package_bytes(id_a, "2.0.0", None, None);
        fs::write(plugins.join("alpha.rgp"), &pkg_a_no_peq).unwrap();
        assert_eq!(
            load_plugin_presets_in(&grants, id_a, &hash_a_no_peq),
            Ok(Vec::new())
        );
        assert_eq!(fs::read(&custom_file_a).unwrap(), original_custom_bytes);
        assert_eq!(
            save_plugin_user_preset_in(
                &grants,
                id_a,
                &hash_a_no_peq,
                None,
                "无PEQ保存",
                "",
                low_curve.clone(),
            ),
            Err(CapabilityError::InvalidPreset)
        );
        assert_eq!(fs::read(&custom_file_a).unwrap(), original_custom_bytes);

        // Remove and re-import / roll back to compatible 96 kHz package: original curves return.
        fs::remove_file(plugins.join("alpha.rgp")).unwrap();
        assert_eq!(
            load_plugin_presets_in(&grants, id_a, &hash_a_v1),
            Err(CapabilityError::PermissionDenied)
        );
        fs::write(plugins.join("alpha.rgp"), &pkg_a_v1).unwrap();
        let recovered = load_plugin_presets_in(&grants, id_a, &hash_a_v1).unwrap();
        assert_eq!(recovered, loaded_a);
        assert_eq!(fs::read(&custom_file_a).unwrap(), original_custom_bytes);

        // V1 ungrouped presets also merge cleanly with same-ID local custom presets.
        let presets_v1 = r#"{
  "version": 1,
  "sample_rate_hz": 96000,
  "presets": [{
    "name": "旧版示例",
    "description": "v1",
    "curve": {
      "preamp_db": 0,
      "bands": [
        { "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 },
        { "frequency_hz": 16000, "gain_cdb": 100, "q_centi": 100 }
      ]
    }
  }]
}"#;
        let (pkg_a_legacy, hash_a_legacy) =
            build_package_bytes(id_a, "0.9.0", Some(96_000), Some(presets_v1));
        fs::write(plugins.join("alpha.rgp"), &pkg_a_legacy).unwrap();
        let loaded_v1 = load_plugin_presets_in(&grants, id_a, &hash_a_legacy).unwrap();
        assert_eq!(
            loaded_v1
                .iter()
                .map(|p| (&p.group, p.name.as_str(), p.source))
                .collect::<Vec<_>>(),
            [
                (&PresetGroup::Plugin, "旧版示例", PresetSource::Plugin),
                (&PresetGroup::Custom, "高频自建", PresetSource::LocalCustom),
                (&PresetGroup::Custom, "通用自建", PresetSource::LocalCustom),
            ]
        );
    }

    #[test]
    fn deleting_plugin_preset_verifies_fingerprint_and_peq_before_touching_custom_json() {
        let scratch = tempfile::tempdir().unwrap();
        let grants = scratch.path().join("grants");
        let plugins = plugin_dir(&grants);
        fs::create_dir_all(&plugins).unwrap();

        let id = "example.delete-guard";
        let (pkg_peq, hash_peq) = build_package_bytes(id, "1.0.0", Some(96_000), None);
        fs::write(plugins.join("guard.rgp"), &pkg_peq).unwrap();

        let curve = curve_with_top_frequency(8_000, -1);
        save_plugin_user_preset_in(&grants, id, &hash_peq, None, "待删曲线", "", curve).unwrap();
        let custom_file = scratch.path().join("presets").join(id).join("custom.json");
        let original_bytes = fs::read(&custom_file).unwrap();

        // Replace on disk with a different PEQ package: stale fingerprint must fail before modifying disk.
        let (pkg_peq_v2, hash_peq_v2) = build_package_bytes(id, "1.1.0", Some(96_000), None);
        assert_ne!(hash_peq, hash_peq_v2);
        fs::write(plugins.join("guard.rgp"), &pkg_peq_v2).unwrap();
        assert_eq!(
            delete_plugin_user_preset_in(&grants, id, &hash_peq, "待删曲线"),
            Err(CapabilityError::PermissionDenied)
        );
        assert_eq!(fs::read(&custom_file).unwrap(), original_bytes);

        // Replace on disk with a non-PEQ package: even with matching fingerprint, deletion is refused
        // and custom.json stays byte-for-byte intact.
        let (pkg_no_peq, hash_no_peq) = build_package_bytes(id, "2.0.0", None, None);
        fs::write(plugins.join("guard.rgp"), &pkg_no_peq).unwrap();
        assert_eq!(
            delete_plugin_user_preset_in(&grants, id, &hash_no_peq, "待删曲线"),
            Err(CapabilityError::UnsupportedCapability)
        );
        assert_eq!(fs::read(&custom_file).unwrap(), original_bytes);

        // Restoring a compatible PEQ package with the matching fingerprint allows deletion.
        fs::write(plugins.join("guard.rgp"), &pkg_peq).unwrap();
        delete_plugin_user_preset_in(&grants, id, &hash_peq, "待删曲线").unwrap();
        assert_eq!(
            load_plugin_presets_in(&grants, id, &hash_peq),
            Ok(Vec::new())
        );
    }

    #[test]
    fn corrupt_custom_json_keeps_bundled_presets_without_touching_disk_or_relaxing_strict_apis() {
        let scratch = tempfile::tempdir().unwrap();
        let grants = scratch.path().join("grants");
        let plugins = plugin_dir(&grants);
        fs::create_dir_all(&plugins).unwrap();

        let id = "example.corrupt-custom";
        let presets_96k = presets_json_v2(96_000, "包内示例");
        let (pkg, hash) = build_package_bytes(id, "1.0.0", Some(96_000), Some(&presets_96k));
        fs::write(plugins.join("corrupt.rgp"), &pkg).unwrap();

        let custom_dir = scratch.path().join("presets").join(id);
        fs::create_dir_all(&custom_dir).unwrap();
        let custom_file = custom_dir.join("custom.json");

        for bad_bytes in [
            b"{not valid json".as_slice(),
            br#"{"version":2,"source_revision":null,"presets":[]}"#.as_slice(),
            r#"{"version":1,"source_revision":null,"presets":[{"name":"坏","description":"","group":"custom","curve":{"preamp_db":99,"bands":[{"frequency_hz":31,"gain_cdb":0,"q_centi":100},{"frequency_hz":62,"gain_cdb":0,"q_centi":100},{"frequency_hz":125,"gain_cdb":0,"q_centi":100},{"frequency_hz":250,"gain_cdb":0,"q_centi":100},{"frequency_hz":500,"gain_cdb":0,"q_centi":100},{"frequency_hz":1000,"gain_cdb":0,"q_centi":100},{"frequency_hz":2000,"gain_cdb":0,"q_centi":100},{"frequency_hz":4000,"gain_cdb":0,"q_centi":100},{"frequency_hz":8000,"gain_cdb":0,"q_centi":100},{"frequency_hz":16000,"gain_cdb":0,"q_centi":100}]},"source_index":null}]}"#.as_bytes(),
        ] {
            fs::write(&custom_file, bad_bytes).unwrap();

            let loaded = load_plugin_presets_with_status_in(&grants, id, &hash).unwrap();
            assert_eq!(loaded.custom_error, Some(CapabilityError::SettingsStorage));
            assert_eq!(
                loaded
                    .presets
                    .iter()
                    .map(|p| (p.name.as_str(), p.source))
                    .collect::<Vec<_>>(),
                [
                    ("包内示例 游戏", PresetSource::Plugin),
                    ("包内示例 音乐", PresetSource::Plugin),
                ]
            );
            assert_eq!(
                presets::unique_matching_preset(&loaded.presets[0].curve, &loaded.presets, Some(96_000))
                    .map(|preset| preset.name.as_str()),
                Some("包内示例 游戏")
            );
            assert_eq!(fs::read(&custom_file).unwrap(), bad_bytes);

            // Strict editor APIs continue returning SettingsStorage and never rewrite custom.json.
            assert_eq!(
                load_plugin_presets_in(&grants, id, &hash),
                Err(CapabilityError::SettingsStorage)
            );
            assert_eq!(
                save_plugin_user_preset_in(
                    &grants,
                    id,
                    &hash,
                    None,
                    "新曲线",
                    "",
                    curve_with_top_frequency(8_000, 0),
                ),
                Err(CapabilityError::SettingsStorage)
            );
            assert_eq!(
                delete_plugin_user_preset_in(&grants, id, &hash, "不存在"),
                Err(CapabilityError::SettingsStorage)
            );
            assert_eq!(fs::read(&custom_file).unwrap(), bad_bytes);
        }

        // Write lock contention must surface Busy rather than matching bundled presets alone.
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(custom_dir.join("write.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert_eq!(
            load_plugin_presets_with_status_in(&grants, id, &hash),
            Err(CapabilityError::Busy)
        );
        drop(lock);

        // Non-PEQ replacement does not inspect custom.json at all.
        let (pkg_no_peq, hash_no_peq) = build_package_bytes(id, "2.0.0", None, None);
        fs::write(plugins.join("corrupt.rgp"), &pkg_no_peq).unwrap();
        let corrupt_bytes = fs::read(&custom_file).unwrap();
        assert_eq!(
            load_plugin_presets_with_status_in(&grants, id, &hash_no_peq),
            Ok(LoadedPluginPresets {
                presets: Vec::new(),
                custom_error: None,
            })
        );
        assert_eq!(fs::read(&custom_file).unwrap(), corrupt_bytes);
    }

    #[test]
    fn offline_package_and_custom_presets_ignore_and_preserve_legacy_official_cache() {
        let scratch = tempfile::tempdir().unwrap();
        let grants = scratch.path().join("grants");
        let plugins = plugin_dir(&grants);
        fs::create_dir_all(&plugins).unwrap();

        let id = "nicehck.pureaural";
        let presets_96k = presets_json_v2(96_000, "随包合成");
        let (pkg, hash) = build_package_bytes(id, "1.1.0", Some(96_000), Some(&presets_96k));
        fs::write(plugins.join("nicehck.pureaural.rgp"), &pkg).unwrap();

        let preset_dir = scratch.path().join("presets").join(id);
        fs::create_dir_all(&preset_dir).unwrap();
        let official_file = preset_dir.join("official.json");

        let legacy_official_json = r#"{
  "version": 1,
  "source_revision": 1,
  "presets": [
    {
      "name": "旧官方曲线一",
      "description": "遗留厂商缓存",
      "group": "music",
      "curve": {
        "preamp_db": 0,
        "bands": [
          { "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 1000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 9000, "gain_cdb": 0, "q_centi": 100 }
        ]
      },
      "source_index": 1
    }
  ]
}
"#
        .as_bytes()
        .to_vec();
        let corrupt_sentinel = b"\x00corrupt-official-sentinel\xff\r\n{invalid".to_vec();

        for original_bytes in [legacy_official_json, corrupt_sentinel] {
            fs::write(&official_file, &original_bytes).unwrap();
            let custom_curve = curve_with_top_frequency(9_000, -1);

            let initial = load_plugin_presets_with_status_in(&grants, id, &hash).unwrap();
            assert_eq!(initial.custom_error, None);
            assert_eq!(
                initial
                    .presets
                    .iter()
                    .map(|p| (p.name.as_str(), p.source))
                    .collect::<Vec<_>>(),
                [
                    ("随包合成 游戏", PresetSource::Plugin),
                    ("随包合成 音乐", PresetSource::Plugin),
                ]
            );
            assert_eq!(fs::read(&official_file).unwrap(), original_bytes);

            save_plugin_user_preset_in(
                &grants,
                id,
                &hash,
                None,
                "同ID自建",
                "断网新建",
                custom_curve.clone(),
            )
            .unwrap();
            assert_eq!(fs::read(&official_file).unwrap(), original_bytes);

            let with_custom = load_plugin_presets_in(&grants, id, &hash).unwrap();
            assert_eq!(
                with_custom
                    .iter()
                    .map(|p| (p.name.as_str(), p.source))
                    .collect::<Vec<_>>(),
                [
                    ("随包合成 游戏", PresetSource::Plugin),
                    ("随包合成 音乐", PresetSource::Plugin),
                    ("同ID自建", PresetSource::LocalCustom),
                ]
            );
            assert_eq!(fs::read(&official_file).unwrap(), original_bytes);

            save_plugin_user_preset_in(
                &grants,
                id,
                &hash,
                Some("同ID自建"),
                "同ID已改名",
                "离线重命名",
                custom_curve,
            )
            .unwrap();
            assert_eq!(
                load_plugin_presets_in(&grants, id, &hash)
                    .unwrap()
                    .iter()
                    .map(|p| (p.name.as_str(), p.source))
                    .collect::<Vec<_>>(),
                [
                    ("随包合成 游戏", PresetSource::Plugin),
                    ("随包合成 音乐", PresetSource::Plugin),
                    ("同ID已改名", PresetSource::LocalCustom),
                ]
            );
            assert_eq!(fs::read(&official_file).unwrap(), original_bytes);

            delete_plugin_user_preset_in(&grants, id, &hash, "同ID已改名").unwrap();
            assert_eq!(
                load_plugin_presets_in(&grants, id, &hash)
                    .unwrap()
                    .iter()
                    .map(|p| (p.name.as_str(), p.source))
                    .collect::<Vec<_>>(),
                [
                    ("随包合成 游戏", PresetSource::Plugin),
                    ("随包合成 音乐", PresetSource::Plugin),
                ]
            );
            assert_eq!(fs::read(&official_file).unwrap(), original_bytes);
        }
    }

    fn minimal_test_glb(node_name: &str) -> Vec<u8> {
        let mut bin = Vec::new();
        for axis in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&axis.to_le_bytes());
        }
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": node_name, "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "mode": 4 }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [1.0, 1.0, 0.0]
            }]
        }))
        .unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2_u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942_u32.to_le_bytes());
        out.extend_from_slice(&bin);
        out
    }

    #[test]
    fn loads_device_model_lazily_only_for_exact_matching_fingerprint_and_valid_glb() {
        let scratch = tempfile::tempdir().unwrap();
        let ctx = crate::PlatformContext::new(crate::DataDir::from_root(scratch.path()).unwrap());
        let plugins = ctx.data_dir().plugins();
        fs::create_dir_all(&plugins).unwrap();

        let id = "example.model-dac";
        let glb = minimal_test_glb("Knob_Volume");
        let manifest = format!(
            "schema_version = 3\nversion = \"1.0.0\"\ngrant_version = 1\nplugin_id = \"{id}\"\ndevice = \"Synthetic Model\"\nshort_name = \"Model\"\ncategory = \"dac_amp\"\npower_source = \"wired_only\"\n[match]\nvid = 0x1234\npid = 0x5678\nconnection = \"usb_type_c\"\n[hid]\ninterface = 0\nusage_page = 0x000c\nusage = 0x0001\ninput_bytes = 64\noutput_bytes = 64\ninput_report_id = 0x4b\noutput_report_id = 0x4b\n[[capabilities]]\nid = \"audio.device.volume\"\ntype = \"integer\"\nunit = \"percent\"\nmin = 0\nmax = 100\nstep = 1\naccess = \"adjust\"\nreadback = \"exact\"\n[device_model]\npath = \"assets/device.glb\"\n[[model_hotspots]]\nid = \"vol\"\nlabel = \"音量\"\nnode = \"Knob_Volume\"\nposition = [0.0, 0.0, 0.0]\nradius = 0.5\ntarget = \"audio.device.volume\"\n"
        );
        let source = "return { read = function() rigpanel.err(\"unsupported_capability\") end, encode = function() rigpanel.err(\"unsupported_capability\") end }\n";
        let zip = stored_zip(&[
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", source.as_bytes()),
            ("assets/device.glb", &glb),
        ]);
        let parsed = loader::parse_control_plane(PackageFormat::Zip, &zip).unwrap();
        assert_eq!(parsed.device_model_bytes(), None);
        let hash = parsed.content_sha256().to_owned();
        fs::write(plugins.join("model.rgp"), &zip).unwrap();

        let loaded = load_plugin_device_model_with(&ctx, id, &hash).unwrap();
        assert_eq!(loaded.plugin_id, id);
        assert_eq!(loaded.content_sha256, hash);
        assert_eq!(loaded.spec.path, "assets/device.glb");
        assert_eq!(loaded.hotspots.len(), 1);
        assert_eq!(loaded.glb_bytes, glb);

        // Wrong fingerprint returns None.
        let wrong_hash = "0".repeat(64);
        assert!(load_plugin_device_model_with(&ctx, id, &wrong_hash).is_none());

        // Package without [device_model] returns None.
        let (no_model, no_model_hash) =
            build_package_bytes("example.no-model", "1.0.0", None, None);
        fs::write(plugins.join("no-model.rgp"), &no_model).unwrap();
        assert!(load_plugin_device_model_with(&ctx, "example.no-model", &no_model_hash).is_none());

        // Package declaring an invalid GLB returns None from lazy loader.
        let bad_zip = stored_zip(&[
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", source.as_bytes()),
            ("assets/device.glb", b"corrupt-glb"),
        ]);
        let bad_hash = loader::parse_control_plane(PackageFormat::Zip, &bad_zip)
            .unwrap()
            .content_sha256()
            .to_owned();
        fs::write(plugins.join("model.rgp"), &bad_zip).unwrap();
        assert!(load_plugin_device_model_with(&ctx, id, &bad_hash).is_none());
    }

    #[test]
    fn loads_input_surface_from_real_v4_demo_packages_and_enforces_fingerprint() {
        let scratch = tempfile::tempdir().unwrap();
        let ctx = crate::PlatformContext::new(crate::DataDir::from_root(scratch.path()).unwrap());
        let plugins = ctx.data_dir().plugins();
        fs::create_dir_all(&plugins).unwrap();

        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/examples");
        let atk_bytes = fs::read(examples.join("atk-f1-extreme-demo.rgp")).unwrap();
        let asus_bytes = fs::read(examples.join("asus-tx75-analog-demo.rgp")).unwrap();

        let atk_parsed = loader::parse_control_plane(PackageFormat::Zip, &atk_bytes).unwrap();
        let atk_id = atk_parsed.manifest().plugin_id.clone();
        let atk_hash = atk_parsed.content_sha256().to_owned();
        let asus_parsed = loader::parse_control_plane(PackageFormat::Zip, &asus_bytes).unwrap();
        let asus_id = asus_parsed.manifest().plugin_id.clone();
        let asus_hash = asus_parsed.content_sha256().to_owned();

        fs::write(plugins.join("atk-f1-extreme-demo.rgp"), &atk_bytes).unwrap();
        fs::write(plugins.join("asus-tx75-analog-demo.rgp"), &asus_bytes).unwrap();

        let atk_surface = load_plugin_input_surface_with(&ctx, &atk_id, &atk_hash).unwrap();
        assert_eq!(atk_surface.plugin_id, "example.atk-f1-extreme-demo");
        assert_eq!(atk_surface.content_sha256, atk_hash);
        assert_eq!(atk_surface.surface.views.len(), 2);
        assert_eq!(atk_surface.surface.triggers.len(), 5);
        assert_eq!(atk_surface.view_images.len(), 2);
        assert!(
            atk_surface
                .view_images
                .iter()
                .all(|img| img.format == PluginImageFormat::Png && img.width > 0 && img.height > 0)
        );
        let atk_macro = atk_surface.onboard_macro.unwrap();
        assert_eq!(atk_macro.max_slots, 12);
        assert_eq!(atk_macro.max_events_per_slot, 70);
        assert_eq!(
            atk_macro.readback,
            rigpanel_plugin_api::ReadbackRule::Normalized
        );

        let asus_surface = load_plugin_input_surface_with(&ctx, &asus_id, &asus_hash).unwrap();
        assert_eq!(asus_surface.plugin_id, "example.asus-tx75-analog-demo");
        assert_eq!(asus_surface.content_sha256, asus_hash);
        assert_eq!(asus_surface.surface.views.len(), 2);
        assert_eq!(asus_surface.surface.triggers.len(), 6);
        assert_eq!(asus_surface.view_images.len(), 2);
        assert!(asus_surface.onboard_macro.is_none());

        // Wrong fingerprint is rejected.
        let wrong_hash = "0".repeat(64);
        assert!(load_plugin_input_surface_with(&ctx, &atk_id, &wrong_hash).is_none());

        // Package without [input_surface] returns None.
        let (no_surface, no_surface_hash) =
            build_package_bytes("example.no-surface", "1.0.0", None, None);
        fs::write(plugins.join("no-surface.rgp"), &no_surface).unwrap();
        assert!(
            load_plugin_input_surface_with(&ctx, "example.no-surface", &no_surface_hash).is_none()
        );

        // Package with corrupt view image header keeps triggers/surface and omits broken view image.
        let manifest = "schema_version = 4\nversion = \"1.0.0\"\ngrant_version = 1\nplugin_id = \"example.bad-view-img\"\ndevice = \"Bad View\"\nshort_name = \"Bad\"\ncategory = \"mouse\"\npower_source = \"wired_only\"\n[[matches]]\nvid = 0x1234\npid = 0x9999\nconnection = \"usb\"\n[[hid_collections]]\nalias = \"control\"\nrole = \"control\"\ninterface = 0\nusage_page = 0xff01\nusage = 1\ninput_bytes = 64\noutput_bytes = 64\n[input_surface]\nviews = [{ id = \"top\", image = \"assets/top.png\" }]\ntriggers = [{ input = \"mouse_left\", label = \"左键\", remappable = true, source = \"standard_hid\", view = \"top\", hotspot_polygon = [[0.1, 0.1], [0.5, 0.1], [0.5, 0.5], [0.1, 0.5]] }]\n[[capabilities]]\nid = \"mouse.motion_sync\"\ntype = \"bool\"\naccess = \"onboard\"\nreadback = \"exact\"\n";
        let source = "return { read = function() rigpanel.err(\"unsupported_capability\") end, encode = function() rigpanel.err(\"unsupported_capability\") end }\n";
        let bad_img_zip = stored_zip(&[
            ("manifest.toml", manifest.as_bytes()),
            ("plugin.luau", source.as_bytes()),
            ("assets/top.png", b"not-a-png"),
        ]);
        let bad_img_hash = loader::parse_control_plane(PackageFormat::Zip, &bad_img_zip)
            .unwrap()
            .content_sha256()
            .to_owned();
        fs::write(plugins.join("bad-view-img.rgp"), &bad_img_zip).unwrap();
        let degraded = load_plugin_input_surface_with(&ctx, "example.bad-view-img", &bad_img_hash)
            .expect("triggers stay available when view image header is invalid");
        assert_eq!(degraded.surface.triggers.len(), 1);
        assert!(degraded.view_images.is_empty());
    }
}
