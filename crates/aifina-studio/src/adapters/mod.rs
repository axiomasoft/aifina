//! Studio CQRS registration and product-specific persona adapters.

pub use axioma_studio::adapters::{dispatch, form_edit, grid_window, yaml_loader};

/// Built-in direct-entry and journal schema used by native and web bootstrap.
pub const ACCOUNT_CARD_SCHEMA: &str = include_str!("account_card.json");

pub mod persona;
