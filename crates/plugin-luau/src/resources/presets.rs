//! Validate the preset resource independently of the package and grant versions.

use rigpanel_plugin_api::{CapabilityId, EqBand, EqCurve, ExternalManifest, Value, ValueSpecView};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    marker::PhantomData,
};
use unicase::UniCase;

const MAX_PRESET_BYTES: usize = 128 * 1024;
const MAX_PRESETS: usize = 64;
const MAX_NAME_CHARS: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_GROUPS: usize = 4;
const MAX_GROUP_ID_BYTES: usize = 24;
const MAX_GROUP_LABEL_CHARS: usize = 32;
pub const HOST_MUSIC_PRESET_LABEL: &str = "音乐";
pub const HOST_GAME_PRESET_LABEL: &str = "游戏";
pub const HOST_CUSTOM_PRESET_LABEL: &str = "自定义";
pub const HOST_PLUGIN_PRESET_LABEL: &str = "插件附带";
const RESERVED_GROUP_LABELS: &[&str] = &[
    "custom",
    "plugin",
    "music",
    "game",
    HOST_CUSTOM_PRESET_LABEL,
    HOST_PLUGIN_PRESET_LABEL,
    HOST_MUSIC_PRESET_LABEL,
    HOST_GAME_PRESET_LABEL,
];

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundledEqPreset {
    pub name: String,
    #[serde(default)]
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
struct LegacyLibrary {
    version: u16,
    sample_rate_hz: u32,
    presets: Vec<BundledEqPreset>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupedLibrary {
    version: u16,
    sample_rate_hz: u32,
    groups: Vec<Object<GroupEntry>>,
    presets: Vec<Object<GroupedPreset>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupedPreset {
    name: String,
    #[serde(default)]
    description: String,
    group: String,
    curve: Object<GroupedCurve>,
}

impl GroupedPreset {
    fn into_parts(self) -> (String, BundledEqPreset) {
        let Object(GroupedCurve { bands, preamp_db }) = self.curve;
        (
            self.group,
            BundledEqPreset {
                name: self.name,
                description: self.description,
                curve: EqCurve {
                    bands: bands.map(|Object(band)| band),
                    preamp_db,
                },
            },
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupedCurve {
    bands: [Object<EqBand>; 10],
    preamp_db: i8,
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

// Derived structs also admit positional arrays. Keep that v1 behavior,
// but require objects at every record position in the v2 wire format.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(ObjectVisitor(PhantomData))
    }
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
    // The legacy decoder is unchanged. V2 contains new keys, so it is decoded
    // separately without opting old libraries into the stricter object rules.
    if let Ok(legacy) = serde_json::from_slice::<LegacyLibrary>(bytes)
        && legacy.version == 1
    {
        validate_presets(
            manifest,
            legacy.sample_rate_hz,
            legacy.presets.iter(),
            str::to_lowercase,
        )?;
        return Ok(vec![BundledPresetGroup {
            kind: BundledPresetGroupKind::Ungrouped,
            presets: legacy.presets,
        }]);
    }

    let Object(grouped): Object<GroupedLibrary> =
        serde_json::from_slice(bytes).map_err(|_| InvalidPresetFile)?;
    if grouped.version != 2 {
        return Err(InvalidPresetFile);
    }
    let presets: Vec<_> = grouped
        .presets
        .into_iter()
        .map(|Object(preset)| preset.into_parts())
        .collect();
    validate_presets(
        manifest,
        grouped.sample_rate_hz,
        presets.iter().map(|(_, preset)| preset),
        folded,
    )?;
    group_presets(grouped.groups, presets)
}

fn validate_presets<'a>(
    manifest: &ExternalManifest,
    sample_rate_hz: u32,
    presets: impl ExactSizeIterator<Item = &'a BundledEqPreset>,
    comparison_key: fn(&str) -> String,
) -> Result<(), ResourceError> {
    use ResourceError::*;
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
    for preset in presets {
        if preset.name.is_empty()
            || !valid_preset_text(&preset.name, MAX_NAME_CHARS)
            || !valid_preset_text(&preset.description, MAX_DESCRIPTION_CHARS)
        {
            return Err(InvalidPresetText);
        }
        if !names.insert(comparison_key(&preset.name)) {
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
    Ok(())
}

fn group_presets(
    declarations: Vec<Object<GroupEntry>>,
    presets: Vec<(String, BundledEqPreset)>,
) -> Result<Vec<BundledPresetGroup>, ResourceError> {
    use ResourceError::*;
    if !(1..=MAX_GROUPS).contains(&declarations.len()) {
        return Err(InvalidPresetGroupCount);
    }
    let mut indices = HashMap::new();
    let mut labels = HashSet::new();
    let mut groups = Vec::with_capacity(declarations.len());
    for Object(GroupEntry { id, label }) in declarations {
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
    for (id, preset) in presets {
        let index = indices.get(&id).ok_or(UndeclaredPresetGroup)?;
        groups[*index].presets.push(preset);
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
