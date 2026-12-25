//! Precompiled Luau bytecode cache keyed by cryptographic `code_sha256`.
//!
//! Only immutable compiled bytecode is cached across transactions. Every
//! transaction constructs a fresh sandboxed `Lua` VM with a 16 MiB heap cap
//! and fresh per-transaction interrupt deadline so mutable globals, local
//! module upvalues (such as `batchCurveIndex`), and caches never leak.

use mlua::{ChunkMode, Compiler};
use rigpanel_plugin_api::CapabilityError;
use std::{collections::BTreeMap, sync::Arc};

const MAX_CACHED_ENTRIES: usize = 8;

/// Bounded per-worker cache of compiled Luau bytecode keyed by `code_sha256`.
#[derive(Default)]
pub struct BytecodeCache {
    entries: BTreeMap<String, Arc<[u8]>>,
}

impl BytecodeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return cached bytecode for `code_sha256`, or compile `source` once and cache it.
    pub fn get_or_compile(
        &mut self,
        code_sha256: &str,
        source: &str,
    ) -> Result<Arc<[u8]>, CapabilityError> {
        if let Some(bytecode) = self.entries.get(code_sha256) {
            return Ok(Arc::clone(bytecode));
        }
        let compiled = Compiler::new()
            .compile(source)
            .map_err(|_| CapabilityError::InvalidDescriptor)?;
        let bytecode: Arc<[u8]> = Arc::from(compiled);
        if self.entries.len() >= MAX_CACHED_ENTRIES {
            // Single-plugin workers hold one entry; drop stale entries on bound.
            self.entries.clear();
        }
        self.entries
            .insert(code_sha256.to_owned(), Arc::clone(&bytecode));
        Ok(bytecode)
    }

    pub(crate) fn chunk_mode() -> ChunkMode {
        ChunkMode::Binary
    }
}
