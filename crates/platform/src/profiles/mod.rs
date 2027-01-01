//! Versioned global Profile schema, atomic persistence, and non-atomic
//! multi-device apply orchestration.

mod apply;
mod schema;
mod store;
#[cfg(test)]
mod tests;

pub use apply::{
    ApplyOutcome, ApplyState, ProfileApplyItemReport, ProfileApplyReport, TargetAvailability,
    apply_profile,
};
pub use schema::{
    GlobalProfile, MAX_PROFILE_BYTES, MAX_PROFILE_DESC_CHARS, MAX_PROFILE_ENTRIES,
    MAX_PROFILE_NAME_CHARS, MAX_PROFILE_TARGETS, MAX_PROFILES, PROFILE_SCHEMA_VERSION,
    ProfileError, ProfileTarget, valid_safe_entry_id, valid_single_line_label,
    validate_profile_json,
};
pub use store::ProfileStore;
pub(crate) use store::{atomic_write_file, read_bounded_regular_file};
