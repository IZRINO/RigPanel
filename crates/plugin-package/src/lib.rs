//! Static plugin package parsing, validation, fingerprinting, and resources.
//!
//! Contains no Luau VM dependencies so hosts and slim workers can inspect
//! packages and verify fingerprints without pulling `mlua` or `luau0-src`.

pub mod loader;
mod resources;
