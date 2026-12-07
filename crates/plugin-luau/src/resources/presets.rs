//! Validate the preset resource independently of the package and grant versions.

use rigpanel_plugin_api::{CapabilityId, EqCurve, ExternalManifest, Value, ValueSpecView};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value as Json;
use std::{
    collections::{HashMap, HashSet},
    fmt,
};
use unicase::UniCase;

const MAX_PRESET_BYTES: usize = 128 * 1024;
const MAX_PRESETS: usize = 64;
const MAX_NAME_CHARS: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_GROUPS: usize = 4;
const MAX_GROUP_ID_BYTES: usize = 24;
const MAX_GROUP_LABEL_CHARS: usize = 32;
const RESERVED_GROUP_LABELS: &[&str] = &[
    "custom",
    "plugin",
    "music",
    "game",
    "自定义",
    "插件附带",
    "音乐",
    "游戏",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundledEqPreset {
    pub name: String,
    pub description: String,
    pub curve: EqCurve,
}

#[derive(Debug, Eq, PartialEq)]
pub enum BundledPresetGroupKind {
    Ungrouped,
    Music,
    Game,
    Named { id: String, label: String },
}

#[derive(Debug, Eq, PartialEq)]
pub struct BundledPresetGroup {
    pub kind: BundledPresetGroupKind,
    pub presets: Vec<BundledEqPreset>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetLibrary {
    version: u16,
    sample_rate_hz: u32,
    presets: Vec<PresetEntry>,
    #[serde(default, deserialize_with = "present")]
    groups: Option<Vec<GroupEntry>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetEntry {
    name: String,
    #[serde(default)]
    description: String,
    curve: EqCurve,
    #[serde(default, deserialize_with = "present")]
    group: Option<String>,
}

impl From<PresetEntry> for BundledEqPreset {
    fn from(entry: PresetEntry) -> Self {
        Self {
            name: entry.name,
            description: entry.description,
            curve: entry.curve,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupEntry {
    id: String,
    #[serde(default, deserialize_with = "present")]
    label: Option<String>,
}

// Distinguish an omitted key from an explicit JSON null.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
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
    InvalidPresetGroupCount,
    InvalidPresetGroup,
    DuplicatePresetGroup,
    UndeclaredPresetGroup,
    EmptyPresetGroup,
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
            Self::InvalidPresetGroupCount => "plugin preset library must declare 1 to 4 groups",
            Self::InvalidPresetGroup => "plugin preset group ID or label is invalid or reserved",
            Self::DuplicatePresetGroup => "plugin preset group IDs and labels must be unique",
            Self::UndeclaredPresetGroup => "plugin preset references an undeclared group",
            Self::EmptyPresetGroup => "each plugin preset group must contain a preset",
        })
    }
}

impl std::error::Error for ResourceError {}

pub(crate) fn parse_eq_presets(
    manifest: &ExternalManifest,
    bytes: &[u8],
) -> Result<Vec<BundledPresetGroup>, ResourceError> {
    use ResourceError::*;
    if bytes.len() > MAX_PRESET_BYTES {
        return Err(PresetFileTooLarge);
    }
    let library: PresetLibrary = serde_json::from_slice(bytes).map_err(|_| InvalidPresetFile)?;
    let PresetLibrary {
        version,
        sample_rate_hz,
        presets,
        groups,
    } = library;
    match (version, &groups) {
        (1, None) if presets.iter().all(|preset| preset.group.is_none()) => {}
        (2, Some(_)) if grouped_records_are_objects(bytes) => {}
        _ => return Err(InvalidPresetFile),
    }
    if !(1..=MAX_PRESETS).contains(&presets.len()) {
        return Err(InvalidPresetCount);
    }
    let descriptor = manifest
        .view()
        .descriptor(CapabilityId::AudioPeq)
        .map_err(|_| UnsupportedPeq)?;
    if !matches!(descriptor.value, ValueSpecView::Peq) {
        return Err(UnsupportedPeq);
    }
    if manifest.eq_sample_rate_hz != Some(sample_rate_hz) {
        return Err(SampleRateMismatch);
    }
    let mut names = HashSet::new();
    for preset in &presets {
        if preset.name.is_empty()
            || !valid_preset_text(&preset.name, MAX_NAME_CHARS)
            || !valid_preset_text(&preset.description, MAX_DESCRIPTION_CHARS)
        {
            return Err(InvalidPresetText);
        }
        let key = if version == 1 {
            // Keep the original v1 name comparison, including non-ASCII names.
            preset.name.to_lowercase()
        } else {
            folded(&preset.name)
        };
        if !names.insert(key) {
            return Err(DuplicatePresetName);
        }
        if descriptor
            .value
            .validate(&Value::Peq(preset.curve.clone()))
            .is_err()
            || preset
                .curve
                .bands
                .iter()
                .any(|band| 2 * u32::from(band.frequency_hz) >= sample_rate_hz)
        {
            return Err(InvalidCurve);
        }
    }
    match groups {
        None => Ok(vec![BundledPresetGroup {
            kind: BundledPresetGroupKind::Ungrouped,
            presets: presets.into_iter().map(Into::into).collect(),
        }]),
        Some(groups) => group_presets(groups, presets),
    }
}

fn grouped_records_are_objects(bytes: &[u8]) -> bool {
    // Serde also accepts arrays as positional structs. V2 requires objects;
    // the typed parse above already checked duplicate and unknown keys.
    let Ok(json) = serde_json::from_slice::<Json>(bytes) else {
        return false;
    };
    json["groups"]
        .as_array()
        .is_some_and(|groups| groups.iter().all(Json::is_object))
        && json["presets"].as_array().is_some_and(|presets| {
            presets.iter().all(|preset| {
                preset["curve"]["bands"]
                    .as_array()
                    .is_some_and(|bands| bands.iter().all(Json::is_object))
            })
        })
}

fn group_presets(
    declarations: Vec<GroupEntry>,
    presets: Vec<PresetEntry>,
) -> Result<Vec<BundledPresetGroup>, ResourceError> {
    use ResourceError::*;
    if !(1..=MAX_GROUPS).contains(&declarations.len()) {
        return Err(InvalidPresetGroupCount);
    }
    let mut indices = HashMap::new();
    let mut labels = HashSet::new();
    let mut groups = Vec::with_capacity(declarations.len());
    for GroupEntry { id, label } in declarations {
        if !valid_group_id(&id) || matches!(id.as_str(), "custom" | "plugin") {
            return Err(InvalidPresetGroup);
        }
        if indices.insert(id.clone(), groups.len()).is_some() {
            return Err(DuplicatePresetGroup);
        }
        let kind = match (id.as_str(), label) {
            ("music", None) => BundledPresetGroupKind::Music,
            ("game", None) => BundledPresetGroupKind::Game,
            ("music" | "game", Some(_)) | (_, None) => return Err(InvalidPresetGroup),
            (_, Some(label)) => {
                if !valid_group_label(&label) {
                    return Err(InvalidPresetGroup);
                }
                let key = folded(&label);
                if RESERVED_GROUP_LABELS.contains(&key.as_str()) {
                    return Err(InvalidPresetGroup);
                }
                if !labels.insert(key) {
                    return Err(DuplicatePresetGroup);
                }
                BundledPresetGroupKind::Named { id, label }
            }
        };
        groups.push(BundledPresetGroup {
            kind,
            presets: Vec::new(),
        });
    }
    for preset in presets {
        let index = preset
            .group
            .as_ref()
            .and_then(|id| indices.get(id))
            .ok_or(UndeclaredPresetGroup)?;
        groups[*index].presets.push(preset.into());
    }
    if groups.iter().any(|group| group.presets.is_empty()) {
        return Err(EmptyPresetGroup);
    }
    Ok(groups)
}

fn valid_group_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    matches!(
        bytes.split_first(),
        Some((first, rest)) if first.is_ascii_lowercase()
            && bytes.len() <= MAX_GROUP_ID_BYTES
            && rest.iter().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    )
}

fn valid_group_label(label: &str) -> bool {
    !label.is_empty()
        && valid_preset_text(label, MAX_GROUP_LABEL_CHARS)
        && !label.chars().any(|ch| {
            matches!(
                ch,
                '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        })
}

fn folded(text: &str) -> String {
    UniCase::unicode(text).to_folded_case()
}

fn valid_preset_text(text: &str, max_chars: usize) -> bool {
    text.trim() == text && text.chars().count() <= max_chars && !text.chars().any(char::is_control)
}
