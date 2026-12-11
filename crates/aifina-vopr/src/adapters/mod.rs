//! Dual-dialect storage adapters for deterministic SQLite `STRICT` vs PG semantics parity.

pub mod dual_dialect;

pub use dual_dialect::{PgReferenceBackend, SqliteStrictBackend, VoprDualDialectHarness};
