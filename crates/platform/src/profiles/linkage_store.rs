//! Versioned atomic JSON persistence for [`LinkageRule`] lists stored at
//! `DataDir::profiles().join("linkage-rules.json")`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::schema::{
    MAX_PROFILE_NAME_CHARS, ProfileError, valid_safe_entry_id, valid_single_line_label,
};
use super::store::{atomic_write_file, read_bounded_regular_file};
use crate::DataDir;
use crate::foreground::LinkageRule;

pub const LINKAGE_RULES_SCHEMA_VERSION: u16 = 1;
pub const LINKAGE_RULES_FILENAME: &str = "linkage-rules.json";
pub const MAX_LINKAGE_RULES_BYTES: usize = 256 * 1024;
pub const MAX_LINKAGE_RULES: usize = 256;
const MAX_PROCESS_NAMES_PER_RULE: usize = 32;
const MAX_PROCESS_NAME_CHARS: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkageRuleFile {
    schema_version: u16,
    rules: Vec<LinkageRule>,
}

/// Atomic, bounded, schema-versioned persistence store for foreground linkage rules.
pub struct LinkageRuleStore {
    dir: PathBuf,
}

impl LinkageRuleStore {
    pub fn from_data_dir(data_dir: &DataDir) -> Self {
        Self {
            dir: data_dir.profiles(),
        }
    }

    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(LINKAGE_RULES_FILENAME)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Load linkage rules from `linkage-rules.json`.
    /// Returns an empty vector when the file has not yet been created.
    pub fn load(&self) -> Result<Vec<LinkageRule>, ProfileError> {
        let path = self.path();
        let bytes =
            match read_bounded_regular_file(&path, MAX_LINKAGE_RULES_BYTES, LINKAGE_RULES_FILENAME)
            {
                Ok(bytes) => bytes,
                Err(ProfileError::NotFound(_)) => return Ok(Vec::new()),
                Err(err) => return Err(err),
            };
        let raw_value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|err| ProfileError::Corrupt(err.to_string()))?;
        let Some(version) = raw_value.get("schema_version") else {
            return Err(ProfileError::Corrupt(
                "missing schema_version in linkage-rules.json".into(),
            ));
        };
        let Some(version_num) = version.as_u64() else {
            return Err(ProfileError::Corrupt(
                "schema_version must be an unsigned integer".into(),
            ));
        };
        if version_num != u64::from(LINKAGE_RULES_SCHEMA_VERSION) {
            return Err(ProfileError::InvalidSchemaVersion(
                u16::try_from(version_num).unwrap_or(u16::MAX),
            ));
        }
        let file: LinkageRuleFile = serde_json::from_value(raw_value)
            .map_err(|err| ProfileError::Corrupt(err.to_string()))?;
        validate_linkage_rules(&file.rules)?;
        Ok(file.rules)
    }

    /// Atomically persist linkage rules via `NamedTempFile` + `sync_all` + `persist`.
    pub fn save(&self, rules: &[LinkageRule]) -> Result<(), ProfileError> {
        validate_linkage_rules(rules)?;
        let file = LinkageRuleFile {
            schema_version: LINKAGE_RULES_SCHEMA_VERSION,
            rules: rules.to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|err| ProfileError::Storage(err.to_string()))?;
        if bytes.len() > MAX_LINKAGE_RULES_BYTES {
            return Err(ProfileError::Oversized {
                bytes: bytes.len(),
                max: MAX_LINKAGE_RULES_BYTES,
            });
        }
        atomic_write_file(&self.dir, &self.path(), &bytes)
    }
}

fn validate_linkage_rules(rules: &[LinkageRule]) -> Result<(), ProfileError> {
    if rules.len() > MAX_LINKAGE_RULES {
        return Err(ProfileError::LimitExceeded(MAX_LINKAGE_RULES));
    }
    let mut seen_ids = BTreeSet::new();
    for rule in rules {
        if !valid_safe_entry_id(&rule.id) {
            return Err(ProfileError::InvalidId(rule.id.clone()));
        }
        if !seen_ids.insert(&rule.id) {
            return Err(ProfileError::InvalidProfile(format!(
                "duplicate linkage rule id: {}",
                rule.id
            )));
        }
        if !valid_single_line_label(&rule.name, MAX_PROFILE_NAME_CHARS) {
            return Err(ProfileError::InvalidProfile(format!(
                "invalid linkage rule name: {}",
                rule.id
            )));
        }
        if rule.process_names.is_empty() || rule.process_names.len() > MAX_PROCESS_NAMES_PER_RULE {
            return Err(ProfileError::InvalidProfile(format!(
                "invalid process_names count in linkage rule: {}",
                rule.id
            )));
        }
        for name in &rule.process_names {
            if !valid_single_line_label(name, MAX_PROCESS_NAME_CHARS) {
                return Err(ProfileError::InvalidProfile(format!(
                    "invalid process name in linkage rule: {}",
                    rule.id
                )));
            }
        }
        if let Some(profile_id) = rule.profile_id.as_deref()
            && !valid_safe_entry_id(profile_id)
        {
            return Err(ProfileError::InvalidId(profile_id.to_owned()));
        }
        if let Some(macro_set_id) = rule.macro_set_id.as_deref()
            && !valid_safe_entry_id(macro_set_id)
        {
            return Err(ProfileError::InvalidId(macro_set_id.to_owned()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{GlobalProfile, PROFILE_SCHEMA_VERSION, ProfileStore};
    use std::fs;

    fn sample_rule(id: &str, exe: &str, priority: i32, pause: bool) -> LinkageRule {
        LinkageRule {
            id: id.into(),
            name: format!("Rule {id}"),
            process_names: vec![exe.into()],
            priority,
            profile_id: Some("work-desk".into()),
            macro_set_id: Some("desk-macros".into()),
            pause_host_macros: pause,
            enabled: true,
        }
    }

    #[test]
    fn round_trips_and_coexists_with_profile_store() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = DataDir::from_root(dir.path().join("RigPanel")).unwrap();
        let store = LinkageRuleStore::from_data_dir(&data_dir);
        assert_eq!(store.path(), data_dir.profiles().join("linkage-rules.json"));
        assert!(store.load().unwrap().is_empty());

        let rules = vec![
            sample_rule("game-a", "game.exe", 20, true),
            sample_rule("editor-b", "code.exe", 5, false),
        ];
        store.save(&rules).unwrap();
        assert_eq!(store.load().unwrap(), rules);

        let profiles = ProfileStore::from_data_dir(&data_dir);
        let profile = GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: "work-desk".into(),
            name: "Work Desk".into(),
            description: None,
            macro_set_id: None,
            targets: Vec::new(),
        };
        profiles.save(&profile).unwrap();
        let listed = profiles.list().unwrap();
        assert_eq!(listed, vec![profile]);

        let reserved = GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: "linkage-rules".into(),
            name: "Reserved".into(),
            description: None,
            macro_set_id: None,
            targets: Vec::new(),
        };
        assert!(matches!(
            profiles.save(&reserved),
            Err(ProfileError::InvalidId(_))
        ));
    }

    #[test]
    fn rejects_corrupt_unknown_fields_bad_version_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = LinkageRuleStore::new(dir.path());
        fs::create_dir_all(store.dir()).unwrap();

        fs::write(store.path(), b"{not json").unwrap();
        assert!(matches!(store.load(), Err(ProfileError::Corrupt(_))));

        fs::write(
            store.path(),
            br#"{"schema_version":1,"rules":[],"extra_field":true}"#,
        )
        .unwrap();
        assert!(matches!(store.load(), Err(ProfileError::Corrupt(_))));

        fs::write(
            store.path(),
            br#"{"schema_version":1,"rules":[{"id":"r1","name":"R1","process_names":["a.exe"],"priority":1,"unknown":1}]}"#,
        )
        .unwrap();
        assert!(matches!(store.load(), Err(ProfileError::Corrupt(_))));

        fs::write(store.path(), br#"{"schema_version":2,"rules":[]}"#).unwrap();
        assert_eq!(store.load(), Err(ProfileError::InvalidSchemaVersion(2)));

        let oversized = vec![b' '; MAX_LINKAGE_RULES_BYTES + 1];
        fs::write(store.path(), oversized).unwrap();
        assert!(matches!(store.load(), Err(ProfileError::Oversized { .. })));

        assert!(matches!(
            store.save(&[
                sample_rule("dup", "a.exe", 1, false),
                sample_rule("dup", "b.exe", 2, false),
            ]),
            Err(ProfileError::InvalidProfile(_))
        ));
    }
}
