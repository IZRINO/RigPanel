//! Atomic JSON persistence for global Profiles under `DataDir::profiles()`.

use super::schema::{
    GlobalProfile, MAX_PROFILE_BYTES, MAX_PROFILES, ProfileError, valid_safe_entry_id,
    validate_profile_json,
};
use crate::DataDir;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn from_data_dir(data_dir: &DataDir) -> Self {
        Self {
            dir: data_dir.profiles(),
        }
    }

    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, id: &str) -> Result<PathBuf, ProfileError> {
        if !valid_safe_entry_id(id)
            || id == super::linkage_store::LINKAGE_RULES_FILENAME.trim_end_matches(".json")
        {
            return Err(ProfileError::InvalidId(id.to_owned()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn list(&self) -> Result<Vec<GlobalProfile>, ProfileError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut profiles = Vec::new();
        let entries =
            fs::read_dir(&self.dir).map_err(|err| ProfileError::Storage(err.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|err| ProfileError::Storage(err.to_string()))?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str())
                == Some(super::linkage_store::LINKAGE_RULES_FILENAME)
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                return Err(ProfileError::Corrupt("non-UTF-8 profile filename".into()));
            };
            let profile = self.load_path(stem, &path)?;
            profiles.push(profile);
        }
        profiles.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(profiles)
    }

    pub fn load(&self, id: &str) -> Result<GlobalProfile, ProfileError> {
        let path = self.path_for(id)?;
        self.load_path(id, &path)
    }

    pub fn save(&self, profile: &GlobalProfile) -> Result<(), ProfileError> {
        profile.validate()?;
        let path = self.path_for(&profile.id)?;
        if !path.exists() {
            let existing = self.list()?;
            if existing.len() >= MAX_PROFILES {
                return Err(ProfileError::LimitExceeded(MAX_PROFILES));
            }
        }
        let bytes = serde_json::to_vec_pretty(profile)
            .map_err(|err| ProfileError::Storage(err.to_string()))?;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err(ProfileError::Oversized {
                bytes: bytes.len(),
                max: MAX_PROFILE_BYTES,
            });
        }
        atomic_write_file(&self.dir, &path, &bytes)
    }

    pub fn delete(&self, id: &str) -> Result<(), ProfileError> {
        let path = self.path_for(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                Err(ProfileError::NotFound(id.to_owned()))
            }
            Err(err) => Err(ProfileError::Storage(err.to_string())),
        }
    }

    pub fn export_json(&self, id: &str) -> Result<String, ProfileError> {
        let profile = self.load(id)?;
        serde_json::to_string_pretty(&profile).map_err(|err| ProfileError::Storage(err.to_string()))
    }

    pub fn validate_import_json(&self, raw: &[u8]) -> Result<GlobalProfile, ProfileError> {
        validate_profile_json(raw)
    }

    pub fn import_json(&self, raw: &[u8]) -> Result<GlobalProfile, ProfileError> {
        let profile = validate_profile_json(raw)?;
        self.save(&profile)?;
        Ok(profile)
    }

    fn load_path(&self, expected_id: &str, path: &Path) -> Result<GlobalProfile, ProfileError> {
        if !valid_safe_entry_id(expected_id) {
            return Err(ProfileError::InvalidId(expected_id.to_owned()));
        }
        let bytes = read_bounded_regular_file(path, MAX_PROFILE_BYTES, expected_id)?;
        let profile = validate_profile_json(&bytes)?;
        if profile.id != expected_id {
            return Err(ProfileError::IdMismatch {
                expected: expected_id.to_owned(),
                actual: profile.id,
            });
        }
        Ok(profile)
    }
}

pub(crate) fn read_bounded_regular_file(
    path: &Path,
    max_bytes: usize,
    id: &str,
) -> Result<Vec<u8>, ProfileError> {
    let is_regular = |metadata: &fs::Metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            metadata.is_file() && metadata.file_attributes() & 0x0400 == 0
        }
        #[cfg(not(windows))]
        metadata.is_file()
    };
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_regular(&metadata) => {}
        Ok(_) => {
            return Err(ProfileError::Corrupt(
                "profile path is not a regular file".into(),
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ProfileError::NotFound(id.to_owned()));
        }
        Err(err) => return Err(ProfileError::Storage(err.to_string())),
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options
        .open(path)
        .map_err(|err| ProfileError::Storage(err.to_string()))?;
    if !file.metadata().is_ok_and(|metadata| is_regular(&metadata)) {
        return Err(ProfileError::Corrupt(
            "profile path is not a regular file".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| ProfileError::Storage(err.to_string()))?;
    if bytes.len() > max_bytes {
        return Err(ProfileError::Oversized {
            bytes: bytes.len(),
            max: max_bytes,
        });
    }
    Ok(bytes)
}

pub(crate) fn atomic_write_file(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), ProfileError> {
    fs::create_dir_all(dir).map_err(|err| ProfileError::Storage(err.to_string()))?;
    let mut temp =
        NamedTempFile::new_in(dir).map_err(|err| ProfileError::Storage(err.to_string()))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|err| ProfileError::Storage(err.to_string()))?;
    temp.persist(path)
        .map_err(|err| ProfileError::Storage(err.error.to_string()))?;
    Ok(())
}
