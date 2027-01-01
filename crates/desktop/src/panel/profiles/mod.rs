//! Global Profile CRUD, JSON import/export, manual pin precedence,
//! non-atomic 3-state multi-device apply diagnostics, and foreground
//! application linkage & auto-pause rules UI.

pub(super) mod state;
mod view;

pub(super) use view::{MacroSetsAssignedChanged, ProfilesPage};
