//! Global Profiles, Decoupled Macros (`MacroProgram` IR editor, `*.macro.luau`
//! Compile-Once manager), honest backend badges, non-anti-cheat disclosure,
//! and runtime held-input safety hooks.

pub(super) mod ir_dto;
pub(super) mod state;
mod view;

pub(super) use view::MacrosPage;
