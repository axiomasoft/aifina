//! Generic SQLite3MC storage kernel separated from domain `src/adapters/`.
//!
//! Contains the reusable platform SQLite3MC primitives (`standalone_db_opener`,
//! `storage_safety_gate`, `three_slot_keystore`, `os_secret_store`, `encrypted_vacuum_backup`,
//! `local_authority_anchor`, PII-safe `SanitizedDbError` wrapping, and safe single-writer
//! `BEGIN IMMEDIATE` / `VACUUM INTO` / 12-step table rebuild migrator guards).

pub mod safe_migrator;
pub mod sanitized_error;

pub use crate::encrypted_vacuum_backup;
pub use crate::local_authority_anchor;
pub use crate::os_secret_store;
pub use crate::standalone_db_opener;
pub use crate::storage_safety_gate;
pub use crate::three_slot_keystore;

pub use safe_migrator::{
    MIN_MIGRATOR_BUSY_TIMEOUT_MS, SqliteMigrationBackup, create_vacuum_into_pre_backup,
    enforce_single_writer_immediate_sql, execute_12_step_table_rebuild,
};
pub use sanitized_error::sanitize_rusqlite_error;
