//! Studio metadata services (thin product facade over [`axioma_studio`]).
#![forbid(unsafe_code)]

pub mod adapters;
pub mod axf_compiler;
pub mod product_shells;

pub use axioma_studio::{application, copilot, domain, hooks, ports, promote, sync};
pub use personas::{chief_workbench_schema, owner_cockpit_schema};
/// Re-exported product-level persona shells moved out of generic `axioma-studio` core.
pub use product_shells::personas;
