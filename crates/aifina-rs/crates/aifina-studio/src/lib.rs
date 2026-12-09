//! Studio metadata services.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod axf_compiler;
pub mod domain;
pub mod personas;
pub mod ports;

pub use personas::{chief_workbench_schema, owner_cockpit_schema};

#[cfg(test)]
mod studio_authoring_tests;
