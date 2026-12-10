//! Standalone encrypted SQLite storage engine (`sqlite3mc 2.7.1` on SQLite `3.54.1`) for AiFina 2.0.
//!
//! Provides:
//! - [`storage_safety_gate`]: 4-step OS-level network/cloud FS & `.aifina.lock` guard executed
//!   strictly before opening SQLite (`ADR-005`, `Premortem К6`).
//! - [`os_secret_store`]: 5-OS [`aifina_ports::OsSecretStorePort`] backends (`SLOT_1_OS_VAULT`).
//! - [`three_slot_keystore`]: 3-slot canonical RFC 8785 JCS `<db>.aifina.keystore`
//!   (`XChaCha20-Poly1305` + AAD + `Argon2id` + 24-word BIP-39) and `ExternalRetentionKeyringPort`.
//! - [`standalone_db_opener`]: `sqlite3_key_v2` opener (closing `rusqlite #1923/#1924`) with 3
//!   fail-closed barriers, `BEGIN IMMEDIATE` writer transactions, `shutdown_graceful` and
//!   Mobile `suspend_storage` (`0xdead10cc` guard).
//! - [`local_authority_anchor`]: External Ed25519-signed `seal.jcs` anti-clone & DR reconciliation.
//! - [`local_vault_cas_adapter`]: Local encrypted `FileCustodyPort` with `HKDF-SHA256`,
//!   `XChaCha20-Poly1305`, `org_id` isolation, and HTTP `423 Locked` WORM/legal-hold enforcement.
//! - [`encrypted_vacuum_backup`]: Self-contained `.aifina-backup` (`VACUUM INTO`, 0 `retention-keyring`,
//!   Zip-Slip guard, and `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT` verification).

#![deny(unsafe_code)]

pub mod authority_keychain;
pub mod encrypted_vacuum_backup;
pub mod licensing;
pub mod local_authority_anchor;
pub mod local_vault_cas_adapter;
pub mod migration_cdc;
pub mod os_secret_store;
pub mod pii_vault_sqlite;
pub mod standalone_db_opener;
pub mod storage_safety_gate;
pub mod three_slot_keystore;

/// SQLite 3.54 `STRICT` DDL for P2.3 local epoch, CDC, runtime lineage, offline sync, and
/// generated full-schema write-admission + CDC triggers across 100% of tenant tables.
pub const SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL: &str = concat!(
    include_str!(concat!(
        env!("OUT_DIR"),
        "/sqlite_before_attendance_cdc.sql"
    )),
    include_str!(concat!(env!("OUT_DIR"), "/attendance_cdc.sql")),
    include_str!(concat!(env!("OUT_DIR"), "/resto_cdc.sql")),
    include_str!(concat!(env!("OUT_DIR"), "/procurement_cdc.sql")),
);

#[cfg(test)]
const PRE_ATTENDANCE_CDC_SQL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/sqlite_before_attendance_cdc.sql"
));

/// Paired SQLite 3.54 `STRICT` DDL for P2.7 partner TX2 tables (`agt_autonomy_grants`,
/// `partner_confirmation_tokens`, `partner_handover_step_log`).
pub const SQLITE_P27_PARTNER_TX2_DDL_SQL: &str = include_str!("../sql/0005_partner_tx2.sql");

/// Applies paired P2.7 SQLite 3.54 `STRICT` partner TX2 tables idempotently.
pub fn apply_sqlite_p27_partner_tx2_migrations(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<()> {
    conn.execute_batch(SQLITE_P27_PARTNER_TX2_DDL_SQL)
}

/// Re-exported `rusqlite` crate linked against patched `sqlite3mc 2.7.1`.
pub use rusqlite;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-store-sqlite";

pub mod adapters;
pub mod edo_repo;
pub use adapters::journal::apply_journal_migration;
pub use adapters::month_close::apply_month_close_migration;
pub use adapters::ru_regimes::migrate as apply_ru_regimes_migration;
pub use adapters::ru_vat::migrate as apply_ru_vat_migration;
pub use adapters::settlement::apply_settlement_migration;

/// Bank connector transactions and writer fencing.
pub mod treasury;
