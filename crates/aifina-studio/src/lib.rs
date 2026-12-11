//! Studio metadata services.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod axf_compiler;
pub mod domain;
pub mod personas;
pub mod ports;
pub mod promote;

pub use personas::{chief_workbench_schema, owner_cockpit_schema};

#[cfg(test)]
mod studio_authoring_tests;

/// Deterministic posting lifecycle and savepoint ports.
pub mod hooks {
    pub mod lifecycle_runner;
    pub mod savepoint_hook_dispatcher;
}
/// Lossless synchronization of authored sources.
pub mod sync {
    pub mod ast_patcher;
}
/// Constrained Studio authoring.
pub mod copilot {
    pub mod studio_vibe_agent;
}
