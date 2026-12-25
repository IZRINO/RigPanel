use super::{CapabilityError, EqCurve};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const MAX_STORE_BYTES: usize = 128 * 1024;
const MAX_CUSTOM_PRESETS: usize = 64;
const MAX_NAME_CHARS: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 240;
const STORE_VERSION: u8 = 1;
const CUSTOM_FILE: &str = "custom.json";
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
        use rigpanel_plugin_package::loader::{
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

pub fn load_presets_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    PresetStore::for_root(ctx.data_dir().root(), plugin_id)?.load()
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

pub fn save_user_preset_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    replacing: Option<&str>,
    name: &str,
    description: &str,
    curve: EqCurve,
) -> Result<(), CapabilityError> {
    PresetStore::for_root(ctx.data_dir().root(), plugin_id)?.save(
        replacing,
        name,
        description,
        curve,
    )
}

pub fn delete_user_preset(plugin_id: &str, name: &str) -> Result<(), CapabilityError> {
    PresetStore::for_plugin(plugin_id)?.delete(name)
}

pub fn delete_user_preset_with(
    ctx: &super::PlatformContext,
    plugin_id: &str,
    name: &str,
) -> Result<(), CapabilityError> {
    PresetStore::for_root(ctx.data_dir().root(), plugin_id)?.delete(name)
}

pub(super) fn load_custom_presets(
    root: &Path,
    plugin_id: &str,
) -> Result<Vec<EqPreset>, CapabilityError> {
    PresetStore::for_root(root, plugin_id)?.load()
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

// Keep custom preset files on their original schema.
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

fn valid_text(name: &str, description: &str) -> bool {
    fn allowed(text: &str, limit: usize) -> bool {
        text.trim() == text && text.chars().count() <= limit && !text.chars().any(char::is_control)
    }
    !name.is_empty() && allowed(name, MAX_NAME_CHARS) && allowed(description, MAX_DESCRIPTION_CHARS)
}

struct PresetStore {
    dir: PathBuf,
}

fn validate_custom(file: &PresetFile) -> Result<(), CapabilityError> {
    if file.version != STORE_VERSION
        || file.source_revision.is_some()
        || file.presets.len() > MAX_CUSTOM_PRESETS
    {
        return Err(CapabilityError::SettingsStorage);
    }
    let mut names = HashSet::new();
    for preset in &file.presets {
        if preset.group != PresetGroup::Custom
            || preset.source_index.is_some()
            || !valid_text(&preset.name, &preset.description)
            || !names.insert(&preset.name)
            || preset.curve.validate().is_err()
        {
            return Err(CapabilityError::SettingsStorage);
        }
    }
    Ok(())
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
            dir: root.join("presets").join(plugin_id),
        })
    }

    #[cfg(test)]
    fn new(root: &Path) -> Self {
        Self::for_root(root, tests::TEST_PLUGIN_ID).expect("test plugin ID is valid")
    }

    fn load(&self) -> Result<Vec<EqPreset>, CapabilityError> {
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
        self.write_custom(&custom)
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
        self.write_custom(&custom)
    }

    fn custom(&self) -> Result<PresetFile, CapabilityError> {
        Ok(self.read_custom()?.unwrap_or_else(|| PresetFile {
            version: STORE_VERSION,
            source_revision: None,
            presets: Vec::new(),
        }))
    }

    fn read_custom(&self) -> Result<Option<PresetFile>, CapabilityError> {
        let bad = CapabilityError::SettingsStorage;
        let file = match File::open(self.dir.join(CUSTOM_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(bad),
        };
        if !file.metadata().map_err(|_| bad)?.is_file() {
            return Err(bad);
        }
        let bytes = bounded_read(file, MAX_STORE_BYTES).map_err(|_| bad)?;
        let file: PresetFile = serde_json::from_slice(&bytes).map_err(|_| bad)?;
        validate_custom(&file)?;
        Ok(Some(file))
    }

    fn write_custom(&self, value: &PresetFile) -> Result<(), CapabilityError> {
        let bad = CapabilityError::SettingsStorage;
        let bytes = serde_json::to_vec(value).map_err(|_| bad)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(bad);
        }
        let mut pending = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| bad)?;
        pending.write_all(&bytes).map_err(|_| bad)?;
        pending.as_file().sync_all().map_err(|_| bad)?;
        pending
            .persist(self.dir.join(CUSTOM_FILE))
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
    use super::super::EqBand;
    use super::*;
    use std::sync::mpsc::{self, RecvTimeoutError};

    pub(super) const TEST_PLUGIN_ID: &str = "nicehck.pureaural";

    fn sample_curve(preamp_db: i8) -> EqCurve {
        EqCurve {
            bands: std::array::from_fn(|index| EqBand {
                frequency_hz: 400 + index as u16 * 100,
                gain_cdb: -115,
                q_centi: 205,
            }),
            preamp_db,
        }
    }

    #[test]
    fn legacy_official_cache_is_ignored_and_preserved_byte_for_byte_across_all_local_preset_operations()
     {
        let legacy_json = serde_json::to_vec(&PresetFile {
            version: STORE_VERSION,
            source_revision: Some(1),
            presets: (1..=8)
                .map(|index| StoredPreset {
                    name: format!("旧厂商曲线 {index}"),
                    description: "历史在线预设".into(),
                    group: if index <= 4 {
                        PresetGroup::Music
                    } else {
                        PresetGroup::Game
                    },
                    curve: sample_curve(-2),
                    source_index: Some(index),
                })
                .collect(),
        })
        .unwrap();
        let mut legacy_with_trailing = legacy_json;
        legacy_with_trailing.extend_from_slice(b"  \r\n");

        let sentinel_bytes = b"\x00legacy-official-sentinel\xff\r\n{not-json".to_vec();

        for original_bytes in [legacy_with_trailing, sentinel_bytes] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("presets").join(TEST_PLUGIN_ID);
            fs::create_dir_all(&dir).unwrap();
            let official_path = dir.join("official.json");
            fs::write(&official_path, &original_bytes).unwrap();

            let store = PresetStore::new(root.path());
            let curve_one = sample_curve(-2);
            let curve_two = sample_curve(1);

            assert_eq!(store.load(), Ok(Vec::new()));
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);

            assert_eq!(
                load_custom_presets(root.path(), TEST_PLUGIN_ID),
                Ok(Vec::new())
            );
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);

            store
                .save(None, "本机曲线一", "离线保存", curve_one.clone())
                .unwrap();
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);
            assert_eq!(
                store.load().unwrap(),
                vec![EqPreset {
                    name: "本机曲线一".into(),
                    description: "离线保存".into(),
                    group: PresetGroup::Custom,
                    curve: curve_one,
                    source: PresetSource::LocalCustom,
                }]
            );
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);

            store
                .save(
                    Some("本机曲线一"),
                    "本机曲线改名",
                    "已更新",
                    curve_two.clone(),
                )
                .unwrap();
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);
            assert_eq!(
                store.load().unwrap(),
                vec![EqPreset {
                    name: "本机曲线改名".into(),
                    description: "已更新".into(),
                    group: PresetGroup::Custom,
                    curve: curve_two,
                    source: PresetSource::LocalCustom,
                }]
            );
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);

            store.delete("本机曲线改名").unwrap();
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);
            assert_eq!(store.load(), Ok(Vec::new()));
            assert_eq!(fs::read(&official_path).unwrap(), original_bytes);
        }
    }

    #[test]
    fn custom_presets_survive_reopening_and_only_an_explicit_edit_replaces_them() {
        let root = tempfile::tempdir().unwrap();
        let store = PresetStore::new(root.path());
        let curve = sample_curve(-2);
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
        let curve = sample_curve(-2);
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
        let curve_a = sample_curve(-2);
        let curve_b = sample_curve(2);

        for invalid in ["", "../escape", "CON", "Upper.Case", "bad/id"] {
            assert_eq!(
                PresetStore::for_root(root.path(), invalid).err(),
                Some(CapabilityError::UnsupportedCapability)
            );
        }

        let alpha = PresetStore::for_root(root.path(), "example.alpha-eq").unwrap();
        let beta = PresetStore::for_root(root.path(), "example.beta-eq").unwrap();
        assert_eq!(alpha.load(), Ok(Vec::new()));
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
            alpha.load().unwrap(),
            vec![EqPreset {
                name: "甲曲线".into(),
                description: "第一台".into(),
                group: PresetGroup::Custom,
                curve: curve_a.clone(),
                source: PresetSource::LocalCustom,
            }]
        );
        assert_eq!(
            beta.load().unwrap(),
            vec![EqPreset {
                name: "乙曲线".into(),
                description: "第二台".into(),
                group: PresetGroup::Custom,
                curve: curve_b.clone(),
                source: PresetSource::LocalCustom,
            }]
        );

        alpha
            .save(Some("甲曲线"), "甲已改名", "更新说明", curve_a)
            .unwrap();
        assert_eq!(alpha.load().unwrap()[0].name, "甲已改名");
        alpha.delete("甲已改名").unwrap();
        assert_eq!(alpha.load(), Ok(Vec::new()));
        assert_eq!(beta.load().unwrap().len(), 1);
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
}
