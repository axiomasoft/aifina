//! Universal external integrations hub, canonical cross-product fact bus,
//! sibling session admission, cursor-based polling, and crash-safe fenced outbox delivery.
//!
//! Strictly Tier-2 ERP SDK (`#![forbid(unsafe_code)]`, zero floats, zero country tokens,
//! zero product names, zero direct database drivers or HTTP server dependencies).

#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod facts;
pub mod outbox;
pub mod polling;
pub mod sibling;
pub mod webhooks;

/// Crate identifier.
pub const CRATE_NAME: &str = "axioma-integrations";
