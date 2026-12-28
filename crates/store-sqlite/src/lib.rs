//! Standalone encrypted SQLite storage engine (`sqlite3mc 2.8.0` on SQLite `3.54.1`) for AiFina 2.0.
//!
//! Re-exports the universal Layer-0 storage kernel from [`erp_sdk_store_sqlite`]
//! (`branding`, `kernel`, `storage_safety_gate`, `os_secret_store`, `three_slot_keystore`,
//! `local_authority_anchor`, `authority_keychain`, `local_vault_cas_adapter`) and adds AiFina-only
//! accounting/statutory repository adapters, licensing guards, and Dual-DB SQL engines.

#![deny(unsafe_code)]

pub use erp_sdk_store_sqlite::{
    MIN_MIGRATOR_BUSY_TIMEOUT_MS, SqliteMigrationBackup, StorageBranding, authority_keychain,
    branding, create_vacuum_into_pre_backup, enforce_single_writer_immediate_sql,
    execute_12_step_table_rebuild, kernel, local_authority_anchor, local_vault_cas_adapter,
    os_secret_store, rusqlite, sanitize_rusqlite_error, three_slot_keystore,
};

mod desktop_storage;

/// Extended `StorageSafetyGate` kernel with legacy `AIFINA_RS_ERR_STORAGE_*` aliases.
pub mod storage_safety_gate {
    pub use crate::desktop_storage::{
        StorageSafetyGate, check_storage_safety, check_storage_safety_with_branding,
    };
    pub use erp_sdk_store_sqlite::storage_safety_gate::{
        AXIOMA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED as AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED,
        AXIOMA_RS_ERR_STORAGE_IO as AIFINA_RS_ERR_STORAGE_IO,
        AXIOMA_RS_ERR_STORAGE_LOCK_CONTENTION as AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION,
        AXIOMA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED as AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED, *,
    };
}

pub mod chat_vault;
pub mod encrypted_vacuum_backup;
pub mod licensing;
pub mod migration_cdc;
pub mod pii_vault_sqlite;
pub mod standalone_db_opener;
pub mod tenant_isolation;

/// SQLite 3.54 `STRICT` DDL for P2.3 local epoch, CDC, runtime lineage, offline sync, and
/// generated full-schema write-admission + CDC triggers across 100% of tenant tables.
pub const SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL: &str =
    include_str!(concat!(env!("OUT_DIR"), "/sqlite_cdc.sql"));

/// Paired SQLite 3.54 `STRICT` DDL for P2.7 partner TX2 tables (`agt_autonomy_grants`,
/// `partner_confirmation_tokens`, `partner_handover_step_log`).
pub const SQLITE_P27_PARTNER_TX2_DDL_SQL: &str = include_str!("../sql/0005_partner_tx2.sql");

/// Applies paired P2.7 SQLite 3.54 `STRICT` partner TX2 tables idempotently.
pub fn apply_sqlite_p27_partner_tx2_migrations(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<()> {
    conn.execute_batch(SQLITE_P27_PARTNER_TX2_DDL_SQL)
}

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-store-sqlite";

pub mod adapters;
pub mod edo_repo;
/// Dual-DB SQL orchestration engines decoupled from country packs.
pub mod engines;
pub use adapters::journal::apply_journal_migration;
pub use adapters::month_close::{apply_month_close_history_migration, apply_month_close_migration};
pub use adapters::ru_regimes::migrate as apply_ru_regimes_migration;
pub use adapters::ru_vat::migrate as apply_ru_vat_migration;
pub use adapters::settlement::apply_settlement_migration;

/// Bank connector transactions and writer fencing.
pub mod treasury;

/// Persistent SQLite 3.54 STRICT adapters for all `aifina-sdk-domain` and `erp-sdk-runtime` ports.
pub mod sdk_adapters;
