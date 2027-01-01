//! Global Profiles, Decoupled Macros (visual rule editor, `*.macro.luau`
//! background sandbox compiler), honest backend badges, non-anti-cheat
//! disclosure, and runtime held-input safety hooks.

pub(super) mod state;
mod view;

pub(super) use state::{assigned_macro_set_ids, partition_library_entries};
pub(super) use view::MacrosPage;
