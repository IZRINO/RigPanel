//! Versioned global Profile JSON schema (`schema_version = 1`) and strict
//! validation rejecting unknown/corrupt/oversized payloads as well as raw
//! protocol frames, grants, and session identifiers.

use rigpanel_plugin_api::{LogicalDeviceId, Setting, SettingKey, SettingValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

pub const PROFILE_SCHEMA_VERSION: u16 = 1;
pub const MAX_PROFILE_BYTES: usize = 256 * 1024;
pub const MAX_PROFILES: usize = 128;
pub const MAX_PROFILE_TARGETS: usize = 32;
pub const MAX_PROFILE_ENTRIES: usize = 128;
pub const MAX_PROFILE_NAME_CHARS: usize = 64;
pub const MAX_PROFILE_DESC_CHARS: usize = 240;
const MAX_SAFE_ID_BYTES: usize = 48;

const FORBIDDEN_PROFILE_KEYS: &[&str] = &[
    "protocol_frame",
    "protocol_frames",
    "hid_frame",
    "hid_frames",
    "raw_frame",
    "raw_frames",
    "raw_report",
    "raw_reports",
    "planned_reports",
    "report_bytes",
    "grant",
    "grants",
    "grant_id",
    "grant_record",
    "grant_token",
    "authorization",
    "direct_authorization",
    "session_id",
    "session_binding",
    "attachment",
    "attachment_proof",
    "connection_epoch",
    "worker_fence",
    "device_path",
    "hid_path",
    "instance_id",
    "serial_number",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProfileError {
    InvalidId(String),
    InvalidSchemaVersion(u16),
    Oversized { bytes: usize, max: usize },
    ForbiddenField(String),
    InvalidProfile(String),
    Corrupt(String),
    NotFound(String),
    LimitExceeded(usize),
    IdMismatch { expected: String, actual: String },
    Storage(String),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "invalid profile id: {id}"),
            Self::InvalidSchemaVersion(version) => {
                write!(f, "unsupported profile schema version: {version}")
            }
            Self::Oversized { bytes, max } => {
                write!(f, "profile payload exceeds limit ({bytes} > {max} bytes)")
            }
            Self::ForbiddenField(field) => {
                write!(f, "profile contains forbidden field: {field}")
            }
            Self::InvalidProfile(reason) => write!(f, "invalid profile: {reason}"),
            Self::Corrupt(reason) => write!(f, "corrupt profile data: {reason}"),
            Self::NotFound(id) => write!(f, "profile not found: {id}"),
            Self::LimitExceeded(max) => write!(f, "profile count exceeds limit ({max})"),
            Self::IdMismatch { expected, actual } => {
                write!(
                    f,
                    "profile id mismatch (file '{expected}', json '{actual}')"
                )
            }
            Self::Storage(reason) => write!(f, "profile storage error: {reason}"),
        }
    }
}

impl std::error::Error for ProfileError {}

/// Validate a filename-safe lowercase ASCII identifier (`[a-z0-9][a-z0-9_-]*`)
/// rejecting Windows reserved device names and path separators.
pub fn valid_safe_entry_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_SAFE_ID_BYTES {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    if matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            lower.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
    {
        return false;
    }
    let mut bytes = id.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

/// Validate trimmed single-line human-readable text without control or bidi
/// formatting characters.
pub fn valid_single_line_label(text: &str, max_chars: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= max_chars
        && text == text.trim()
        && !text.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileTarget {
    pub logical_device: LogicalDeviceId,
    pub settings: Vec<SettingValue>,
}

impl ProfileTarget {
    pub fn validate(&self) -> Result<(), ProfileError> {
        self.logical_device
            .validate()
            .map_err(|_| ProfileError::InvalidProfile("invalid logical_device".into()))?;
        if self.settings.len() > MAX_PROFILE_ENTRIES {
            return Err(ProfileError::InvalidProfile(
                "too many settings in target".into(),
            ));
        }
        let mut seen_keys = BTreeSet::new();
        for entry in &self.settings {
            let key = entry.key();
            if !seen_keys.insert(key.clone()) {
                return Err(ProfileError::InvalidProfile(format!(
                    "duplicate setting key: {}",
                    key.display_name()
                )));
            }
            validate_setting_value(&self.logical_device, entry)?;
        }
        Ok(())
    }
}

fn validate_setting_value(
    target: &LogicalDeviceId,
    entry: &SettingValue,
) -> Result<(), ProfileError> {
    match entry {
        SettingValue::Standard(setting) => {
            let value = setting.to_value();
            Setting::from_value(setting.capability(), &value).map_err(|err| {
                ProfileError::InvalidProfile(format!(
                    "invalid setting '{}': {err}",
                    setting.capability().as_str()
                ))
            })?;
        }
        SettingValue::Indexed { selector, setting } => {
            selector.validate().map_err(|_| {
                ProfileError::InvalidProfile("invalid selector in indexed setting".into())
            })?;
            let value = setting.to_value();
            Setting::from_value(setting.capability(), &value).map_err(|err| {
                ProfileError::InvalidProfile(format!(
                    "invalid indexed setting '{}': {err}",
                    setting.capability().as_str()
                ))
            })?;
        }
        SettingValue::Custom { key, .. } => {
            key.validate().map_err(|_| {
                ProfileError::InvalidProfile(format!("invalid custom setting key: {}", key.id))
            })?;
            if key.plugin_id != target.plugin_id {
                return Err(ProfileError::InvalidProfile(format!(
                    "custom setting plugin_id '{}' does not match target '{}'",
                    key.plugin_id, target.plugin_id
                )));
            }
        }
    }
    Ok(())
}

/// Versioned global Profile binding canonical settings across one or more
/// `LogicalDeviceId` targets. Never carries protocol frames, grants, or
/// session bindings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalProfile {
    pub schema_version: u16,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_set_id: Option<String>,
    #[serde(default)]
    pub targets: Vec<ProfileTarget>,
}

impl GlobalProfile {
    pub fn validate(&self) -> Result<(), ProfileError> {
        if self.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(ProfileError::InvalidSchemaVersion(self.schema_version));
        }
        if !valid_safe_entry_id(&self.id) {
            return Err(ProfileError::InvalidId(self.id.clone()));
        }
        if !valid_single_line_label(&self.name, MAX_PROFILE_NAME_CHARS) {
            return Err(ProfileError::InvalidProfile("invalid profile name".into()));
        }
        if self
            .description
            .as_deref()
            .is_some_and(|text| !valid_single_line_label(text, MAX_PROFILE_DESC_CHARS))
        {
            return Err(ProfileError::InvalidProfile(
                "invalid profile description".into(),
            ));
        }
        if let Some(macro_set_id) = self.macro_set_id.as_deref()
            && !valid_safe_entry_id(macro_set_id)
        {
            return Err(ProfileError::InvalidProfile(format!(
                "invalid macro_set_id: {macro_set_id}"
            )));
        }
        if self.targets.len() > MAX_PROFILE_TARGETS {
            return Err(ProfileError::InvalidProfile(
                "too many targets in profile".into(),
            ));
        }
        let mut seen_targets = BTreeSet::new();
        for target in &self.targets {
            target.validate()?;
            if !seen_targets.insert(&target.logical_device) {
                return Err(ProfileError::InvalidProfile(format!(
                    "duplicate target logical_device: {}",
                    target.logical_device.plugin_id
                )));
            }
        }
        Ok(())
    }

    pub fn target(&self, device: &LogicalDeviceId) -> Option<&ProfileTarget> {
        self.targets
            .iter()
            .find(|target| &target.logical_device == device)
    }

    pub fn setting_for(&self, device: &LogicalDeviceId, key: &SettingKey) -> Option<&SettingValue> {
        self.target(device)?
            .settings
            .iter()
            .find(|entry| &entry.key() == key)
    }
}

fn find_forbidden_key(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, nested) in map {
                let lower = key.to_ascii_lowercase();
                if FORBIDDEN_PROFILE_KEYS.contains(&lower.as_str()) {
                    return Some(key.clone());
                }
                if let Some(found) = find_forbidden_key(nested) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(find_forbidden_key),
        _ => None,
    }
}

/// Strictly parse and validate a profile JSON document, enforcing byte bounds,
/// forbidden-field rejection, schema version, and all structural invariants.
pub fn validate_profile_json(raw: &[u8]) -> Result<GlobalProfile, ProfileError> {
    if raw.len() > MAX_PROFILE_BYTES {
        return Err(ProfileError::Oversized {
            bytes: raw.len(),
            max: MAX_PROFILE_BYTES,
        });
    }
    let json_value: serde_json::Value =
        serde_json::from_slice(raw).map_err(|err| ProfileError::Corrupt(err.to_string()))?;
    if !json_value.is_object() {
        return Err(ProfileError::Corrupt(
            "profile JSON must be an object".into(),
        ));
    }
    if let Some(forbidden) = find_forbidden_key(&json_value) {
        return Err(ProfileError::ForbiddenField(forbidden));
    }
    if let Some(version) = json_value.get("schema_version") {
        let Some(version_num) = version.as_u64() else {
            return Err(ProfileError::Corrupt(
                "schema_version must be an unsigned integer".into(),
            ));
        };
        if version_num != u64::from(PROFILE_SCHEMA_VERSION) {
            return Err(ProfileError::InvalidSchemaVersion(
                u16::try_from(version_num).unwrap_or(u16::MAX),
            ));
        }
    }
    let profile: GlobalProfile =
        serde_json::from_value(json_value).map_err(|err| ProfileError::Corrupt(err.to_string()))?;
    profile.validate()?;
    Ok(profile)
}
