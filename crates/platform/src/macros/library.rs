//! Pure-Rust atomic persistence for visual ordinary macros and compiled
//! `*.macro.luau` entries in `DataDir::macros()` (strictly zero `mlua`).

use super::MacroCompileBackend;
use crate::DataDir;
use crate::profiles::{
    ProfileError, atomic_write_file, read_bounded_regular_file, valid_safe_entry_id,
    valid_single_line_label,
};
use rigpanel_plugin_api::MacroProgram;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MACRO_LIBRARY_SCHEMA_VERSION: u16 = 1;
pub const MAX_MACRO_FILE_BYTES: usize = 512 * 1024;
pub const MAX_MACRO_SOURCE_BYTES: usize = rigpanel_plugin_host::MAX_REQUEST_BYTES;
pub const MAX_MACRO_ENTRIES: usize = 128;
const MAX_MACRO_TITLE_CHARS: usize = 64;
const MAX_COMPILE_ERROR_CHARS: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroLibraryError {
    InvalidId(String),
    InvalidSchemaVersion(u16),
    Oversized { bytes: usize, max: usize },
    InvalidEntry(String),
    Corrupt(String),
    NotFound(String),
    LimitExceeded(usize),
    IdMismatch { expected: String, actual: String },
    Storage(String),
}

impl From<ProfileError> for MacroLibraryError {
    fn from(err: ProfileError) -> Self {
        match err {
            ProfileError::InvalidId(id) => Self::InvalidId(id),
            ProfileError::Oversized { bytes, max } => Self::Oversized { bytes, max },
            ProfileError::NotFound(id) => Self::NotFound(id),
            ProfileError::Corrupt(msg) => Self::Corrupt(msg),
            ProfileError::Storage(msg) => Self::Storage(msg),
            other => Self::InvalidEntry(other.to_string()),
        }
    }
}

impl fmt::Display for MacroLibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "invalid macro entry id: {id}"),
            Self::InvalidSchemaVersion(v) => write!(f, "unsupported macro schema version: {v}"),
            Self::Oversized { bytes, max } => {
                write!(f, "macro file exceeds limit ({bytes} > {max} bytes)")
            }
            Self::InvalidEntry(msg) => write!(f, "invalid macro entry: {msg}"),
            Self::Corrupt(msg) => write!(f, "corrupt macro entry: {msg}"),
            Self::NotFound(id) => write!(f, "macro entry not found: {id}"),
            Self::LimitExceeded(max) => write!(f, "macro library exceeds limit ({max})"),
            Self::IdMismatch { expected, actual } => {
                write!(f, "macro id mismatch (file '{expected}', json '{actual}')")
            }
            Self::Storage(msg) => write!(f, "macro storage error: {msg}"),
        }
    }
}

impl std::error::Error for MacroLibraryError {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroCompileStatus {
    Pending,
    Compiled,
    Failed { error: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroEntryKind {
    Visual {
        program: MacroProgram,
    },
    LuauScript {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compiled_ir: Option<MacroProgram>,
        compile_status: MacroCompileStatus,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroLibraryEntry {
    pub schema_version: u16,
    pub id: String,
    pub name: String,
    pub entry: MacroEntryKind,
}

impl MacroLibraryEntry {
    pub fn validate(&self) -> Result<(), MacroLibraryError> {
        if self.schema_version != MACRO_LIBRARY_SCHEMA_VERSION {
            return Err(MacroLibraryError::InvalidSchemaVersion(self.schema_version));
        }
        if !valid_safe_entry_id(&self.id) {
            return Err(MacroLibraryError::InvalidId(self.id.clone()));
        }
        if !valid_single_line_label(&self.name, MAX_MACRO_TITLE_CHARS) {
            return Err(MacroLibraryError::InvalidEntry("invalid macro name".into()));
        }
        match &self.entry {
            MacroEntryKind::Visual { program } => {
                program
                    .validate()
                    .map_err(|err| MacroLibraryError::InvalidEntry(format!("invalid IR: {err}")))?;
            }
            MacroEntryKind::LuauScript {
                source,
                compiled_ir,
                compile_status,
            } => {
                if source.is_empty() || source.len() > MAX_MACRO_SOURCE_BYTES {
                    return Err(MacroLibraryError::InvalidEntry(
                        "Luau source empty or exceeds byte limit".into(),
                    ));
                }
                if let Some(ir) = compiled_ir {
                    ir.validate().map_err(|err| {
                        MacroLibraryError::InvalidEntry(format!("invalid compiled IR: {err}"))
                    })?;
                }
                match compile_status {
                    MacroCompileStatus::Compiled if compiled_ir.is_none() => {
                        return Err(MacroLibraryError::InvalidEntry(
                            "compiled status requires compiled_ir".into(),
                        ));
                    }
                    MacroCompileStatus::Failed { error }
                        if error.is_empty() || error.chars().count() > MAX_COMPILE_ERROR_CHARS =>
                    {
                        return Err(MacroLibraryError::InvalidEntry(
                            "invalid compile error message".into(),
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub fn active_program(&self) -> Option<&MacroProgram> {
        match &self.entry {
            MacroEntryKind::Visual { program } => Some(program),
            MacroEntryKind::LuauScript {
                compiled_ir,
                compile_status: MacroCompileStatus::Compiled,
                ..
            } => compiled_ir.as_ref(),
            MacroEntryKind::LuauScript { .. } => None,
        }
    }
}

pub struct MacroLibrary {
    dir: PathBuf,
}

impl MacroLibrary {
    pub fn from_data_dir(data_dir: &DataDir) -> Self {
        Self {
            dir: data_dir.macros(),
        }
    }

    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, id: &str) -> Result<PathBuf, MacroLibraryError> {
        if !valid_safe_entry_id(id) {
            return Err(MacroLibraryError::InvalidId(id.to_owned()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn list(&self) -> Result<Vec<MacroLibraryEntry>, MacroLibraryError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries_out = Vec::new();
        let read_dir =
            fs::read_dir(&self.dir).map_err(|err| MacroLibraryError::Storage(err.to_string()))?;
        for item in read_dir {
            let item = item.map_err(|err| MacroLibraryError::Storage(err.to_string()))?;
            let path = item.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                return Err(MacroLibraryError::Corrupt(
                    "non-UTF-8 macro filename".into(),
                ));
            };
            entries_out.push(self.load_path(stem, &path)?);
        }
        entries_out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(entries_out)
    }

    pub fn load(&self, id: &str) -> Result<MacroLibraryEntry, MacroLibraryError> {
        let path = self.path_for(id)?;
        self.load_path(id, &path)
    }

    pub fn save(&self, entry: &MacroLibraryEntry) -> Result<(), MacroLibraryError> {
        entry.validate()?;
        let path = self.path_for(&entry.id)?;
        if !path.exists() && self.list()?.len() >= MAX_MACRO_ENTRIES {
            return Err(MacroLibraryError::LimitExceeded(MAX_MACRO_ENTRIES));
        }
        let bytes = serde_json::to_vec_pretty(entry)
            .map_err(|err| MacroLibraryError::Storage(err.to_string()))?;
        if bytes.len() > MAX_MACRO_FILE_BYTES {
            return Err(MacroLibraryError::Oversized {
                bytes: bytes.len(),
                max: MAX_MACRO_FILE_BYTES,
            });
        }
        atomic_write_file(&self.dir, &path, &bytes).map_err(MacroLibraryError::from)
    }

    pub fn delete(&self, id: &str) -> Result<(), MacroLibraryError> {
        let path = self.path_for(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                Err(MacroLibraryError::NotFound(id.to_owned()))
            }
            Err(err) => Err(MacroLibraryError::Storage(err.to_string())),
        }
    }

    /// Compile a `*.macro.luau` script through the injected worker backend,
    /// validate any returned IR, and persist source + IR + status atomically.
    pub fn compile_and_save_luau(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        source: impl Into<String>,
        backend: &dyn MacroCompileBackend,
        timeout: Duration,
    ) -> Result<MacroLibraryEntry, MacroLibraryError> {
        let id = id.into();
        let name = name.into();
        let source = source.into();
        if source.is_empty() || source.len() > MAX_MACRO_SOURCE_BYTES {
            return Err(MacroLibraryError::InvalidEntry(
                "Luau source empty or exceeds byte limit".into(),
            ));
        }
        let (compiled_ir, compile_status) = match backend.compile_luau(&source, timeout) {
            Ok(program) => match program.validate() {
                Ok(()) => (Some(program), MacroCompileStatus::Compiled),
                Err(err) => (
                    None,
                    MacroCompileStatus::Failed {
                        error: truncate_chars(
                            &format!("invalid compiled IR: {err}"),
                            MAX_COMPILE_ERROR_CHARS,
                        ),
                    },
                ),
            },
            Err(err) => (
                None,
                MacroCompileStatus::Failed {
                    error: truncate_chars(&err.message, MAX_COMPILE_ERROR_CHARS),
                },
            ),
        };
        let entry = MacroLibraryEntry {
            schema_version: MACRO_LIBRARY_SCHEMA_VERSION,
            id,
            name,
            entry: MacroEntryKind::LuauScript {
                source,
                compiled_ir,
                compile_status,
            },
        };
        self.save(&entry)?;
        Ok(entry)
    }

    fn load_path(
        &self,
        expected_id: &str,
        path: &Path,
    ) -> Result<MacroLibraryEntry, MacroLibraryError> {
        if !valid_safe_entry_id(expected_id) {
            return Err(MacroLibraryError::InvalidId(expected_id.to_owned()));
        }
        let bytes = read_bounded_regular_file(path, MAX_MACRO_FILE_BYTES, expected_id)?;
        let entry: MacroLibraryEntry = serde_json::from_slice(&bytes)
            .map_err(|err| MacroLibraryError::Corrupt(err.to_string()))?;
        entry.validate()?;
        if entry.id != expected_id {
            return Err(MacroLibraryError::IdMismatch {
                expected: expected_id.to_owned(),
                actual: entry.id,
            });
        }
        Ok(entry)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let fallback = if trimmed.is_empty() {
        "compile failed"
    } else {
        trimmed
    };
    fallback.chars().take(max_chars).collect()
}
