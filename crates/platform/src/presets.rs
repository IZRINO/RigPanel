use super::{CapabilityError, EqBand, EqCurve};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    collections::HashSet,
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const PLUGIN_ID: &str = "nicehck.pureaural";
const OFFICIAL_URL: &str = "https://nicehck.cn/api/app/v1/device/config-sync/17186?platform=web&buildType=official&appBuild=1";
const MAX_OFFICIAL_BYTES: usize = 64 * 1024;
const MAX_STORE_BYTES: usize = 128 * 1024;
const MAX_CUSTOM_PRESETS: usize = 64;
const MAX_NAME_CHARS: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 240;
const PRESET_COUNT: usize = 8;
const STORE_VERSION: u8 = 1;
const READ_LOCK_WAIT: Duration = Duration::from_secs(1);
const READ_LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetGroup {
    Music,
    Game,
    Custom,
    Plugin,
    Named { id: String, label: String },
}

impl PresetGroup {
    pub fn display_label(&self) -> &str {
        // Reserve exactly the labels rendered for host-owned group names.
        use rigpanel_plugin_luau::loader::{
            HOST_CUSTOM_PRESET_LABEL, HOST_GAME_PRESET_LABEL, HOST_MUSIC_PRESET_LABEL,
            HOST_PLUGIN_PRESET_LABEL,
        };
        match self {
            Self::Music => HOST_MUSIC_PRESET_LABEL,
            Self::Game => HOST_GAME_PRESET_LABEL,
            Self::Custom => HOST_CUSTOM_PRESET_LABEL,
            Self::Plugin => HOST_PLUGIN_PRESET_LABEL,
            Self::Named { label, .. } => label,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetSource {
    VendorOfficial,
    LocalCustom,
    Plugin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EqPreset {
    pub name: String,
    pub description: String,
    pub group: PresetGroup,
    pub curve: EqCurve,
    pub source: PresetSource,
}

/// Match a validated curve against the currently available presets under an
/// optional Nyquist limit, returning the preset only when it matches uniquely.
pub fn unique_matching_preset<'a>(
    curve: &EqCurve,
    presets: &'a [EqPreset],
    sample_rate_hz: Option<u32>,
) -> Option<&'a EqPreset> {
    if curve.validate().is_err()
        || !sample_rate_hz.is_none_or(|rate| {
            curve
                .bands
                .iter()
                .all(|band| 2 * u32::from(band.frequency_hz) < rate)
        })
    {
        return None;
    }
    let mut matches = presets.iter().filter(|preset| &preset.curve == curve);
    let preset = matches.next()?;
    matches.next().is_none().then_some(preset)
}

pub fn load_presets(plugin_id: &str) -> Result<Vec<EqPreset>, CapabilityError> {
    PresetStore::for_plugin(plugin_id)?.load()
}

pub fn refresh_official_presets(plugin_id: &str) -> Result<(), CapabilityError> {
    if plugin_id != PLUGIN_ID {
        return Err(CapabilityError::UnsupportedCapability);
    }
    PresetStore::for_plugin(plugin_id)?.refresh_with(fetch_official)
}

pub fn save_user_preset(
    plugin_id: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    PresetStore::for_plugin(plugin_id)?.save(replacing, name, description, curve)
}

pub fn delete_user_preset(plugin_id: &str, name: &str) -> Result<(), CapabilityError> {
    PresetStore::for_plugin(plugin_id)?.delete(name)
}

pub(super) fn load_custom_presets(
    root: &Path,
    plugin_id: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    PresetStore::for_root(root, plugin_id)?.load_custom()
}

pub(super) fn save_custom_preset(
    root: &Path,
    plugin_id: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    PresetStore::for_root(root, plugin_id)?.save(replacing, name, description, curve)
}

pub(super) fn delete_custom_preset(
    root: &Path,
    plugin_id: &str,
    name: &str,
) -> Result<(), CapabilityError> {
    PresetStore::for_root(root, plugin_id)?.delete(name)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    version: u8,
    source_revision: Option<u32>,
    presets: Vec<StoredPreset>,
}

// Keep the existing cache and custom files on their original schema.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPreset {
    name: String,
    description: String,
    group: PresetGroup,
    curve: EqCurve,
    source_index: Option<u8>,
}

impl StoredPreset {
    fn with_source(self, source: PresetSource) -> EqPreset {
        EqPreset {
            name: self.name,
            description: self.description,
            group: self.group,
            curve: self.curve,
            source,
        }
    }
}

#[derive(Deserialize)]
struct OfficialResponse {
    code: u16,
    data: OfficialData,
}

#[derive(Deserialize)]
struct OfficialData {
    revision: u32,
    device: OfficialDevice,
    equalizer: OfficialEq,
}

#[derive(Deserialize)]
struct OfficialDevice {
    id: u32,
    runtime: OfficialRuntime,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialRuntime {
    transport: String,
    controller_kind: String,
    protocol_variant: String,
    identity: OfficialIdentity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialIdentity {
    vendor_id: u16,
    product_id: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialEq {
    frequency_number: u8,
    sample_rate: Box<RawValue>,
    presets: Vec<OfficialPreset>,
}

#[derive(Deserialize)]
enum OfficialMode {
    GameMode,
}

#[derive(Default, Deserialize)]
struct LocalizedText {
    zh: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialPreset {
    preset_key: String,
    preset_index: u8,
    offset: Box<RawValue>,
    #[serde(deserialize_with = "Option::deserialize")]
    mode_type: Option<OfficialMode>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    description_i18n: LocalizedText,
    name_i18n: LocalizedText,
    bands: Vec<OfficialBand>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialBand {
    band_index: usize,
    frequency: Box<RawValue>,
    gain: Box<RawValue>,
    q_value: Box<RawValue>,
}

fn official_presets(bytes: &[u8]) -> Result<PresetFile, CapabilityError> {
    let bad = CapabilityError::PresetSource;
    if bytes.len() > MAX_OFFICIAL_BYTES {
        return Err(bad);
    }
    let response: OfficialResponse = serde_json::from_slice(bytes).map_err(|_| bad)?;
    let OfficialData {
        revision,
        device,
        equalizer,
    } = response.data;
    let runtime = device.runtime;
    if response.code != 200
        || revision == 0
        || device.id != 17186
        || (runtime.identity.vendor_id, runtime.identity.product_id) != (0x3302, 0x4322)
        || (
            runtime.transport.as_str(),
            runtime.controller_kind.as_str(),
            runtime.protocol_variant.as_str(),
        ) != ("usb", "control", "ttgk_v1")
        || equalizer.frequency_number != 10
        || decimal_units(&equalizer.sample_rate, 0) != Some(96_000)
        || equalizer.presets.len() != PRESET_COUNT
    {
        return Err(bad);
    }

    let mut ordered: [Option<StoredPreset>; PRESET_COUNT] = Default::default();
    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    for preset in equalizer.presets {
        let index = preset.preset_index;
        let group = match preset.mode_type {
            None => PresetGroup::Music,
            Some(OfficialMode::GameMode) => PresetGroup::Game,
        };
        let slot = index
            .checked_sub(1)
            .and_then(|index| ordered.get_mut(usize::from(index)))
            .filter(|slot| slot.is_none())
            .ok_or(bad)?;
        if group != official_group(index)
            || preset.preset_key.is_empty()
            || !keys.insert(preset.preset_key)
        {
            return Err(bad);
        }
        let name = preset.name_i18n.zh.ok_or(bad)?.trim().to_owned();
        let description = preset
            .description_i18n
            .zh
            .unwrap_or(preset.description)
            .trim()
            .to_owned();
        if !valid_text(&name, &description) || !names.insert(name.clone()) {
            return Err(bad);
        }
        *slot = Some(StoredPreset {
            group,
            name,
            description,
            curve: official_curve(&preset.offset, preset.bands).ok_or(bad)?,
            source_index: Some(index),
        });
    }
    Ok(PresetFile {
        version: STORE_VERSION,
        source_revision: Some(revision),
        presets: ordered.into_iter().collect::<Option<Vec<_>>>().ok_or(bad)?,
    })
}

fn official_group(index: u8) -> PresetGroup {
    if index <= 4 {
        PresetGroup::Music
    } else {
        PresetGroup::Game
    }
}

fn official_curve(offset: &RawValue, bands: Vec<OfficialBand>) -> Option<EqCurve> {
    if bands.len() != 10 {
        return None;
    }
    let mut by_index = [None; 10];
    for band in bands {
        let slot = by_index.get_mut(band.band_index)?;
        if slot.is_some() {
            return None;
        }
        *slot = Some(EqBand {
            frequency_hz: decimal_units(&band.frequency, 0)?.try_into().ok()?,
            gain_cdb: decimal_units(&band.gain, 2)?.try_into().ok()?,
            q_centi: decimal_units(&band.q_value, 2)?.try_into().ok()?,
        });
    }
    let curve = EqCurve {
        bands: by_index
            .into_iter()
            .collect::<Option<Vec<_>>>()?
            .try_into()
            .ok()?,
        preamp_db: decimal_units(offset, 0)?.try_into().ok()?,
    };
    curve.validate().ok()?;
    Some(curve)
}

// Convert the JSON numeric token itself, rejecting values between canonical steps.
fn decimal_units(value: &RawValue, places: u8) -> Option<i64> {
    let input = value.get();
    if input.len() > 64 {
        return None;
    }
    let (negative, unsigned) = input
        .strip_prefix('-')
        .map_or((false, input), |value| (true, value));
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{whole}{fraction}");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    let significant = digits.trim_end_matches('0');
    let trailing_zeroes = i32::try_from(digits.len() - significant.len()).ok()?;
    let power = exponent
        .checked_add(i32::from(places))?
        .checked_sub(i32::try_from(fraction.len()).ok()?)?
        .checked_add(trailing_zeroes)?;
    let factor = 10_i64.checked_pow(power.try_into().ok()?)?;
    let units = significant.parse::<i64>().ok()?.checked_mul(factor)?;
    Some(if negative { -units } else { units })
}

fn valid_text(name: &str, description: &str) -> bool {
    fn allowed(text: &str, limit: usize) -> bool {
        text.trim() == text && text.chars().count() <= limit && !text.chars().any(char::is_control)
    }
    !name.is_empty() && allowed(name, MAX_NAME_CHARS) && allowed(description, MAX_DESCRIPTION_CHARS)
}

fn fetch_official() -> Result<Vec<u8>, CapabilityError> {
    let bad = CapabilityError::PresetSource;
    let response = ureq::AgentBuilder::new()
        .https_only(true)
        .redirects(0)
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()
        .get(OFFICIAL_URL)
        .set("Accept", "application/json")
        .call()
        .map_err(|_| bad)?;
    if response.status() != 200 || response.get_url() != OFFICIAL_URL {
        return Err(bad);
    }
    bounded_read(response.into_reader(), MAX_OFFICIAL_BYTES).map_err(|_| bad)
}

struct PresetStore {
    plugin_id: String,
    dir: PathBuf,
}

#[derive(Clone, Copy)]
enum StoreKind {
    Official,
    Custom,
}

impl StoreKind {
    fn file_name(self) -> &'static str {
        match self {
            Self::Official => "official.json",
            Self::Custom => "custom.json",
        }
    }

    fn validate(self, file: &PresetFile) -> Result<(), CapabilityError> {
        let shape = match self {
            Self::Official => {
                file.source_revision.is_some_and(|revision| revision > 0)
                    && file.presets.len() == PRESET_COUNT
            }
            Self::Custom => {
                file.source_revision.is_none() && file.presets.len() <= MAX_CUSTOM_PRESETS
            }
        };
        if file.version != STORE_VERSION || !shape {
            return Err(CapabilityError::SettingsStorage);
        }
        let mut names = HashSet::new();
        for (position, preset) in file.presets.iter().enumerate() {
            let (group, index) = match self {
                Self::Official => {
                    let index = position as u8 + 1;
                    (official_group(index), Some(index))
                }
                Self::Custom => (PresetGroup::Custom, None),
            };
            if preset.group != group
                || preset.source_index != index
                || !valid_text(&preset.name, &preset.description)
                || !names.insert(&preset.name)
                || preset.curve.validate().is_err()
            {
                return Err(CapabilityError::SettingsStorage);
            }
        }
        Ok(())
    }
}

impl PresetStore {
    fn for_plugin(plugin_id: &str) -> Result<Self, CapabilityError> {
        let grants = super::grant_root().map_err(|_| CapabilityError::SettingsStorage)?;
        let root = grants.parent().ok_or(CapabilityError::SettingsStorage)?;
        Self::for_root(root, plugin_id)
    }

    fn for_root(root: &Path, plugin_id: &str) -> Result<Self, CapabilityError> {
        if !rigpanel_plugin_api::valid_plugin_id(plugin_id) {
            return Err(CapabilityError::UnsupportedCapability);
        }
        Ok(Self {
            plugin_id: plugin_id.to_owned(),
            dir: root.join("presets").join(plugin_id),
        })
    }

    #[cfg(test)]
    fn new(root: &Path) -> Self {
        Self::for_root(root, PLUGIN_ID).expect("bundled plugin ID is valid")
    }

    fn load(&self) -> Result<Vec<EqPreset>, CapabilityError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let _lock = self.read_lock()?;
        let official = if self.plugin_id == PLUGIN_ID {
            self.read(StoreKind::Official)?
                .map_or_else(Vec::new, |file| file.presets)
        } else {
            Vec::new()
        };
        let custom = self.custom()?;
        Ok(official
            .into_iter()
            .map(|preset| preset.with_source(PresetSource::VendorOfficial))
            .chain(
                custom
                    .presets
                    .into_iter()
                    .map(|preset| preset.with_source(PresetSource::LocalCustom)),
            )
            .collect())
    }

    fn load_custom(&self) -> Result<Vec<EqPreset>, CapabilityError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let _lock = self.read_lock()?;
        Ok(self
            .custom()?
            .presets
            .into_iter()
            .map(|preset| preset.with_source(PresetSource::LocalCustom))
            .collect())
    }

    fn refresh_with(
        &self,
        fetch: impl FnOnce() -> Result<Vec<u8>, CapabilityError>,
    ) -> Result<(), CapabilityError> {
        let updated = official_presets(&fetch()?)?;
        let _lock = self.write_lock()?;
        // Compare after taking the lock, since two refreshes can finish out of order.
        if let Ok(Some(existing)) = self.read(StoreKind::Official)
            && existing.source_revision > updated.source_revision
        {
            return Err(CapabilityError::PresetSource);
        }
        self.write(StoreKind::Official, &updated)
    }

    fn save(
        &self,
        replacing: Option<&str>,
        name: &str,
        description: &str,
        curve: EqCurve,
    ) -> Result<(), CapabilityError> {
        let name = name.trim();
        let description = description.trim();
        if !valid_text(name, description) || curve.validate().is_err() {
            return Err(CapabilityError::InvalidPreset);
        }

        let _lock = self.write_lock()?;
        let mut custom = self.custom()?;
        let replacement = replacing
            .map(|prior| {
                custom
                    .presets
                    .iter()
                    .position(|preset| preset.name == prior)
                    .ok_or(CapabilityError::PresetNotFound)
            })
            .transpose()?;
        if custom
            .presets
            .iter()
            .enumerate()
            .any(|(index, preset)| preset.name == name && Some(index) != replacement)
        {
            return Err(CapabilityError::DuplicatePreset);
        }
        let preset = StoredPreset {
            name: name.into(),
            description: description.into(),
            group: PresetGroup::Custom,
            curve,
            source_index: None,
        };
        if let Some(index) = replacement {
            custom.presets[index] = preset;
        } else {
            if custom.presets.len() == MAX_CUSTOM_PRESETS {
                return Err(CapabilityError::InvalidPreset);
            }
            custom.presets.push(preset);
        }
        self.write(StoreKind::Custom, &custom)
    }

    fn delete(&self, name: &str) -> Result<(), CapabilityError> {
        let _lock = self.write_lock()?;
        let mut custom = self.custom()?;
        let index = custom
            .presets
            .iter()
            .position(|preset| preset.name == name)
            .ok_or(CapabilityError::PresetNotFound)?;
        custom.presets.remove(index);
        self.write(StoreKind::Custom, &custom)
    }

    fn custom(&self) -> Result<PresetFile, CapabilityError> {
        Ok(self.read(StoreKind::Custom)?.unwrap_or_else(|| PresetFile {
            version: STORE_VERSION,
            source_revision: None,
            presets: Vec::new(),
        }))
    }

    fn read(&self, kind: StoreKind) -> Result<Option<PresetFile>, CapabilityError> {
        let bad = CapabilityError::SettingsStorage;
        let file = match File::open(self.dir.join(kind.file_name())) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(bad),
        };
        if !file.metadata().map_err(|_| bad)?.is_file() {
            return Err(bad);
        }
        let bytes = bounded_read(file, MAX_STORE_BYTES).map_err(|_| bad)?;
        let file: PresetFile = serde_json::from_slice(&bytes).map_err(|_| bad)?;
        kind.validate(&file)?;
        Ok(Some(file))
    }

    fn write(&self, kind: StoreKind, value: &PresetFile) -> Result<(), CapabilityError> {
        let bad = CapabilityError::SettingsStorage;
        let bytes = serde_json::to_vec(value).map_err(|_| bad)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(bad);
        }
        let mut pending = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| bad)?;
        pending.write_all(&bytes).map_err(|_| bad)?;
        pending.as_file().sync_all().map_err(|_| bad)?;
        pending
            .persist(self.dir.join(kind.file_name()))
            .map_err(|_| bad)?;
        Ok(())
    }

    fn open_lock(&self) -> Result<File, CapabilityError> {
        let bad = CapabilityError::SettingsStorage;
        fs::create_dir_all(&self.dir).map_err(|_| bad)?;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join("write.lock"))
            .map_err(|_| bad)
    }

    fn read_lock(&self) -> Result<File, CapabilityError> {
        let file = self.open_lock()?;
        let deadline = Instant::now() + READ_LOCK_WAIT;
        // Let an in-flight atomic replacement finish before opening either JSON file.
        loop {
            match file.try_lock_shared() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(CapabilityError::Busy);
                    }
                    thread::sleep(remaining.min(READ_LOCK_POLL));
                }
                Err(TryLockError::Error(_)) => return Err(CapabilityError::SettingsStorage),
            }
        }
    }

    fn write_lock(&self) -> Result<File, CapabilityError> {
        let file = self.open_lock()?;
        file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => CapabilityError::Busy,
            TryLockError::Error(_) => CapabilityError::SettingsStorage,
        })?;
        Ok(file)
    }
}

fn bounded_read(reader: impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, RecvTimeoutError};

    fn configuration() -> String {
        let bands: Vec<_> = (0..10)
            .rev()
            .map(|index| {
                format!(
                    r#"{{"bandIndex":{index},"frequency":{},"gain":-1.15,"qValue":2.05}}"#,
                    400 + index * 100,
                )
            })
            .collect();
        let presets: Vec<_> = (1..=8)
            .rev()
            .map(|index| {
                let mode = if index <= 4 { "null" } else { r#""GameMode""# };
                format!(
                    r#"{{"presetKey":"test_{index}","presetIndex":{index},"offset":-2.0,"modeType":{mode},"description":"","descriptionI18n":{{"zh":"全合成描述"}},"nameI18n":{{"zh":"曲线 {index}","en":"Fixture {index}"}},"bands":[{}]}}"#,
                    bands.join(",")
                )
            })
            .collect();
        format!(
            r#"{{"code":200,"data":{{"revision":1,"device":{{"id":17186,"runtime":{{"transport":"usb","controllerKind":"control","protocolVariant":"ttgk_v1","identity":{{"vendorId":13058,"productId":17186}}}}}},"equalizer":{{"frequencyNumber":10,"sampleRate":96000.0,"presets":[{}]}}}}}}"#,
            presets.join(",")
        )
    }

    #[test]
    fn converts_official_presets_to_indexed_curves_with_exact_decimal_units() {
        let parsed = official_presets(configuration().as_bytes()).unwrap();
        assert_eq!(parsed.source_revision, Some(1));
        let presets = parsed.presets;
        assert_eq!(presets.len(), 8);
        let first = &presets[0];
        assert_eq!(first.group, PresetGroup::Music);
        assert_eq!(first.source_index, Some(1));
        assert_eq!(first.name, "曲线 1");
        assert_eq!(first.description, "全合成描述");
        assert_eq!(first.curve.preamp_db, -2);
        assert_eq!(first.curve.bands[0].frequency_hz, 400);
        assert_eq!(first.curve.bands[9].frequency_hz, 1300);
        assert_eq!(first.curve.bands[0].gain_cdb, -115);
        assert_eq!(first.curve.bands[0].q_centi, 205);
        assert_eq!(presets[7].group, PresetGroup::Game);
        assert_eq!(presets[7].source_index, Some(8));
    }

    #[test]
    fn custom_presets_survive_reopening_and_only_an_explicit_edit_replaces_them() {
        let root = tempfile::tempdir().unwrap();
        let store = PresetStore::new(root.path());
        let curve = official_presets(configuration().as_bytes())
            .unwrap()
            .presets[0]
            .curve
            .clone();
        assert_eq!(store.load(), Ok(Vec::new()));
        store.save(None, "本地一", "", curve.clone()).unwrap();
        assert_eq!(
            store.save(None, "本地一", "", curve.clone()),
            Err(CapabilityError::DuplicatePreset)
        );
        store.save(None, "本地二", "", curve.clone()).unwrap();
        assert_eq!(
            store.save(Some("本地一"), "本地二", "", curve.clone()),
            Err(CapabilityError::DuplicatePreset)
        );

        let reopened = PresetStore::new(root.path());
        reopened
            .save(Some("本地一"), "已改名", "描述", curve.clone())
            .unwrap();
        reopened.delete("本地二").unwrap();
        assert_eq!(
            reopened.delete("本地二"),
            Err(CapabilityError::PresetNotFound)
        );
        assert_eq!(
            reopened.load().unwrap(),
            vec![EqPreset {
                name: "已改名".into(),
                description: "描述".into(),
                group: PresetGroup::Custom,
                curve,
                source: PresetSource::LocalCustom,
            }]
        );
    }

    #[test]
    fn an_invalid_or_failed_refresh_preserves_the_last_valid_cache_and_custom_presets() {
        let root = tempfile::tempdir().unwrap();
        let store = PresetStore::new(root.path());
        let config = configuration();
        store
            .refresh_with(|| Ok(config.clone().into_bytes()))
            .unwrap();
        let mut curve = store.load().unwrap()[0].curve.clone();
        curve.preamp_db = 1;
        store.save(None, "独立自定义", "", curve).unwrap();
        let initial = store.load().unwrap();
        assert_eq!(initial.len(), 9);
        assert_eq!(initial.last().unwrap().group, PresetGroup::Custom);
        assert_eq!(initial.last().unwrap().source, PresetSource::LocalCustom);
        assert!(
            initial[..8]
                .iter()
                .all(|preset| preset.source == PresetSource::VendorOfficial)
        );
        assert_eq!(
            store.refresh_with(|| Err(CapabilityError::PresetSource)),
            Err(CapabilityError::PresetSource)
        );
        for invalid in [
            config.replace("\"vendorId\":13058", "\"vendorId\":13059"),
            config.replace("\"productId\":17186", "\"productId\":17187"),
            config.replace("\"id\":17186", "\"id\":14787"),
            config.replace("\"transport\":\"usb\"", "\"transport\":\"bluetooth\""),
            config.replace(
                "\"controllerKind\":\"control\"",
                "\"controllerKind\":\"eq\"",
            ),
            config.replace(
                "\"protocolVariant\":\"ttgk_v1\"",
                "\"protocolVariant\":\"unknown\"",
            ),
            config.replace("\"code\":200", "\"code\":503"),
            config.replace("\"sampleRate\":96000.0", "\"sampleRate\":48000"),
            config.replace("\"presetIndex\":8,", "\"presetIndex\":1,"),
            config.replacen("\"modeType\":\"GameMode\"", "\"modeType\":null", 1),
            config.replace("\"bandIndex\":9,", "\"bandIndex\":0,"),
            config.replace("\"gain\":-1.15", "\"gain\":-1.155"),
            config.replace("\"gain\":-1.15", "\"gain\":12.01"),
            config.replace("\"frequency\":400", "\"frequency\":19"),
            config.replace("\"qValue\":2.05", "\"qValue\":0.19"),
            config.replace("\"offset\":-2.0", "\"offset\":-2.25"),
            config.replace("\"zh\":\"曲线 1\",", ""),
            "x".repeat(MAX_OFFICIAL_BYTES + 1),
        ] {
            assert_eq!(
                store.refresh_with(|| Ok(invalid.into_bytes())),
                Err(CapabilityError::PresetSource)
            );
        }
        assert_eq!(store.load(), Ok(initial.clone()));
        let update = config
            .replace("\"revision\":1", "\"revision\":2")
            .replace("曲线 1", "新版曲线");
        store.refresh_with(|| Ok(update.into_bytes())).unwrap();
        assert_eq!(
            store.refresh_with(|| Ok(config.into_bytes())),
            Err(CapabilityError::PresetSource)
        );
        let updated = store.load().unwrap();
        assert_eq!(updated[0].name, "新版曲线");
        assert_eq!(updated.last(), initial.last());
    }

    #[test]
    fn loading_presets_reports_busy_while_a_writer_keeps_the_store_locked() {
        let root = tempfile::tempdir().unwrap();
        let writer = PresetStore::new(root.path());
        let reader = PresetStore::new(root.path());

        let lock = writer.write_lock().unwrap();
        assert_eq!(reader.load(), Err(CapabilityError::Busy));
        drop(lock);

        assert_eq!(reader.load(), Ok(Vec::new()));
    }

    #[test]
    fn a_concurrent_writer_cannot_discard_existing_custom_presets() {
        let root = tempfile::tempdir().unwrap();
        let first = PresetStore::new(root.path());
        let second = PresetStore::new(root.path());
        let curve = official_presets(configuration().as_bytes())
            .unwrap()
            .presets[0]
            .curve
            .clone();
        first.save(None, "仍应保留", "", curve.clone()).unwrap();

        let lock = first.write_lock().unwrap();
        assert_eq!(second.delete("仍应保留"), Err(CapabilityError::Busy));
        assert_eq!(
            second.save(None, "随后新增", "", curve.clone()),
            Err(CapabilityError::Busy)
        );
        thread::scope(|scope| {
            let (started, waiting) = mpsc::sync_channel(0);
            let (send, receive) = mpsc::channel();
            let reader = &second;
            scope.spawn(move || {
                started.send(()).unwrap();
                let _ = send.send(reader.load());
            });
            let timeout = Duration::from_secs(5);
            waiting.recv_timeout(timeout).unwrap();
            let result_while_locked = receive.recv_timeout(Duration::from_millis(50));
            drop(lock);
            assert_eq!(result_while_locked, Err(RecvTimeoutError::Timeout));
            assert_eq!(receive.recv_timeout(timeout).unwrap().unwrap().len(), 1);
        });

        second.save(None, "随后新增", "", curve).unwrap();
        assert_eq!(first.load().unwrap().len(), 2);
    }

    #[test]
    fn custom_presets_are_generalized_and_isolated_per_valid_plugin_id() {
        let root = tempfile::tempdir().unwrap();
        let curve_a = official_presets(configuration().as_bytes())
            .unwrap()
            .presets[0]
            .curve
            .clone();
        let mut curve_b = curve_a.clone();
        curve_b.preamp_db = 2;

        for invalid in ["", "../escape", "CON", "Upper.Case", "bad/id"] {
            assert_eq!(
                PresetStore::for_root(root.path(), invalid).err(),
                Some(CapabilityError::UnsupportedCapability)
            );
        }

        let alpha = PresetStore::for_root(root.path(), "example.alpha-eq").unwrap();
        let beta = PresetStore::for_root(root.path(), "example.beta-eq").unwrap();
        assert_eq!(alpha.load_custom(), Ok(Vec::new()));
        assert!(
            !root
                .path()
                .join("presets")
                .join("example.alpha-eq")
                .exists()
        );

        alpha
            .save(None, "甲曲线", "第一台", curve_a.clone())
            .unwrap();
        beta.save(None, "乙曲线", "第二台", curve_b.clone())
            .unwrap();
        assert_eq!(
            alpha.load_custom().unwrap(),
            vec![EqPreset {
                name: "甲曲线".into(),
                description: "第一台".into(),
                group: PresetGroup::Custom,
                curve: curve_a.clone(),
                source: PresetSource::LocalCustom,
            }]
        );
        assert_eq!(
            beta.load_custom().unwrap(),
            vec![EqPreset {
                name: "乙曲线".into(),
                description: "第二台".into(),
                group: PresetGroup::Custom,
                curve: curve_b.clone(),
                source: PresetSource::LocalCustom,
            }]
        );

        alpha
            .save(Some("甲曲线"), "甲已改名", "更新说明", curve_a.clone())
            .unwrap();
        assert_eq!(alpha.load_custom().unwrap()[0].name, "甲已改名");
        alpha.delete("甲已改名").unwrap();
        assert_eq!(alpha.load_custom(), Ok(Vec::new()));
        assert_eq!(beta.load_custom().unwrap().len(), 1);
    }

    #[test]
    fn custom_only_loading_ignores_and_preserves_legacy_official_cache() {
        let root = tempfile::tempdir().unwrap();
        let store = PresetStore::new(root.path());
        store
            .refresh_with(|| Ok(configuration().into_bytes()))
            .unwrap();
        let official_path = root
            .path()
            .join("presets")
            .join(PLUGIN_ID)
            .join("official.json");
        let original_official = fs::read(&official_path).unwrap();
        let curve = store.load().unwrap()[0].curve.clone();
        store.save(None, "自建曲线", "", curve.clone()).unwrap();

        let custom = load_custom_presets(root.path(), PLUGIN_ID).unwrap();
        assert_eq!(
            custom,
            vec![EqPreset {
                name: "自建曲线".into(),
                description: String::new(),
                group: PresetGroup::Custom,
                curve,
                source: PresetSource::LocalCustom,
            }]
        );
        assert_eq!(fs::read(&official_path).unwrap(), original_official);
        assert_eq!(
            refresh_official_presets("example.other-plugin"),
            Err(CapabilityError::UnsupportedCapability)
        );
    }

    #[test]
    fn unique_matching_preset_compares_all_fields_and_requires_exact_uniqueness() {
        let base_curve = EqCurve {
            bands: std::array::from_fn(|index| EqBand {
                frequency_hz: 100 * (index as u16 + 1),
                gain_cdb: (index as i16 - 4) * 50,
                q_centi: 100 + index as u16 * 10,
            }),
            preamp_db: -2,
        };
        let plugin_preset = EqPreset {
            name: "包内曲线".into(),
            description: String::new(),
            group: PresetGroup::Music,
            curve: base_curve.clone(),
            source: PresetSource::Plugin,
        };
        let custom_curve = EqCurve {
            bands: std::array::from_fn(|index| EqBand {
                frequency_hz: 150 * (index as u16 + 1),
                gain_cdb: 100,
                q_centi: 120,
            }),
            preamp_db: 1,
        };
        let custom_preset = EqPreset {
            name: "本机曲线".into(),
            description: String::new(),
            group: PresetGroup::Custom,
            curve: custom_curve.clone(),
            source: PresetSource::LocalCustom,
        };
        let library = vec![plugin_preset.clone(), custom_preset.clone()];

        // Unique matches on either bundled or local custom curve.
        assert_eq!(
            unique_matching_preset(&base_curve, &library, Some(96_000)),
            Some(&plugin_preset)
        );
        assert_eq!(
            unique_matching_preset(&custom_curve, &library, Some(96_000)),
            Some(&custom_preset)
        );

        // Any single-field difference (preamp_db or one band's freq / gain / q) returns None.
        let mut diff_preamp = base_curve.clone();
        diff_preamp.preamp_db = -1;
        let mut diff_freq = base_curve.clone();
        diff_freq.bands[9].frequency_hz += 1;
        let mut diff_gain = base_curve.clone();
        diff_gain.bands[4].gain_cdb += 1;
        let mut diff_q = base_curve.clone();
        diff_q.bands[0].q_centi += 1;
        for variant in [&diff_preamp, &diff_freq, &diff_gain, &diff_q] {
            assert_eq!(
                unique_matching_preset(variant, &library, Some(96_000)),
                None
            );
        }

        // Duplicate across bundled + local custom returns None.
        let cross_duplicate = vec![
            plugin_preset.clone(),
            EqPreset {
                name: "同曲线副本".into(),
                description: String::new(),
                group: PresetGroup::Custom,
                curve: base_curve.clone(),
                source: PresetSource::LocalCustom,
            },
        ];
        assert_eq!(
            unique_matching_preset(&base_curve, &cross_duplicate, Some(96_000)),
            None
        );

        // Duplicate within the same source returns None.
        let bundled_duplicate = vec![
            plugin_preset.clone(),
            EqPreset {
                name: "同源重复".into(),
                group: PresetGroup::Game,
                ..plugin_preset.clone()
            },
        ];
        assert_eq!(
            unique_matching_preset(&base_curve, &bundled_duplicate, Some(96_000)),
            None
        );
        let custom_duplicate = vec![
            custom_preset.clone(),
            EqPreset {
                name: "另一本机".into(),
                ..custom_preset.clone()
            },
        ];
        assert_eq!(
            unique_matching_preset(&custom_curve, &custom_duplicate, Some(96_000)),
            None
        );

        // Invalid curve or band violating Nyquist limit never matches.
        let mut high_band = base_curve.clone();
        high_band.bands[9].frequency_hz = 12_000;
        let high_library = vec![EqPreset {
            name: "12k".into(),
            description: String::new(),
            group: PresetGroup::Plugin,
            curve: high_band.clone(),
            source: PresetSource::Plugin,
        }];
        assert_eq!(
            unique_matching_preset(&high_band, &high_library, Some(24_000)),
            None
        );
        assert_eq!(
            unique_matching_preset(&high_band, &high_library, Some(48_000)),
            Some(&high_library[0])
        );

        let mut invalid_curve = base_curve;
        invalid_curve.preamp_db = 9;
        let invalid_library = vec![EqPreset {
            name: "超界".into(),
            description: String::new(),
            group: PresetGroup::Custom,
            curve: invalid_curve.clone(),
            source: PresetSource::LocalCustom,
        }];
        assert_eq!(
            unique_matching_preset(&invalid_curve, &invalid_library, None),
            None
        );
    }

    #[test]
    #[ignore = "requires the NICEHCK HTTPS configuration service"]
    fn official_server_supplies_pureaural_curves() {
        let root = tempfile::tempdir().unwrap();
        let store = PresetStore::new(root.path());
        store.refresh_with(fetch_official).unwrap();
        assert_eq!(store.load().unwrap().len(), 8);
    }
}
