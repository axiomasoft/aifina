//! Data Plane metadata, CoA/dimensions, and temporal repositories.
pub mod agent_events;
pub mod assistant_local;
pub mod assistant_metering;
pub mod catering;
pub mod coa;
pub mod construction;
#[cfg(test)]
mod construction_smoke;
pub mod finbridge;
pub mod hitl;
/// Holding consolidation perimeter, mirror drafts, ICMR, shadow URP, and `MGMT_ELIM` persistence.
pub mod holding;
#[cfg(test)]
mod holding_smoke;
/// Snapshot-pinned multi-currency consolidation detail reader over SQLite `STRICT`.
pub mod holding_snapshot;
pub mod journal;
#[cfg(test)]
#[macro_use]
#[path = "../../../client-bridge/tests/support/journal_host.rs"]
mod journal_host;
mod lease;
pub mod metadata;
pub mod migration_ingest;
pub mod month_close;
pub mod onboarding;
pub mod onec_import;
pub mod payroll;
pub mod periods;
pub mod primary_docs;
pub mod procurement;
#[cfg(test)]
mod procurement_smoke;
/// `RegHub` SQLite `STRICT` adapter (`plg_module_epoch`, `reghub_package_release`, `work_step_log`).
pub mod reghub;
/// Local `CLOUD_REPLICA` command queue & idempotent confirmation adapter.
pub mod replica_command_queue;
/// RU OSNO 25%, AUSN 8%/20%, PSN, tourist & corporate property CQRS adapters, Stage 8 WASM, and migrations.
pub mod ru_regimes;
pub mod ru_tks;
/// RU VAT 2026 operational books, `76.AV` coordinator, Stage 6V WASM, and migrations.
pub mod ru_vat;
pub mod scenario;
mod schema_upgrade;
pub mod seller_reports;
pub mod settlement;
pub mod sibling;
pub mod stock;
mod stock_reconciliation;
mod stock_reconciliation_audit;
mod stock_reconciliation_rows;
#[cfg(test)]
mod stock_reconciliation_tests;
pub mod stock_storage;
#[cfg(test)]
mod stock_tests;
mod stock_traceability;
mod stock_traceability_rows;
#[cfg(test)]
mod stock_traceability_tests;
pub mod stock_views;
/// 10-class sync conflict resolution matrix for cloud/desktop reconciliation.
pub mod sync_conflict_matrix;
/// Signed tax pack storage and upgrades.
pub mod tax;
mod temporal;

/// Installs or upgrades the portable data plane inside the caller's write transaction.
pub fn apply_data_plane_migrations(
    conn: &rusqlite::Connection,
) -> Result<(), crate::standalone_db_opener::SqliteOpenError> {
    metadata::apply_metadata_migration(conn)?;
    finbridge::install(conn)?;
    schema_upgrade::migration_ingest(conn)?;
    coa::apply_coa_dimensions_migration(conn)?;
    journal::apply_journal_migration(conn)?;
    settlement::apply_settlement_migration(conn)?;
    month_close::apply_month_close_migration(conn)?;
    tax::migrate(conn)?;
    ru_vat::migrate(conn)?;
    ru_regimes::migrate(conn)?;
    schema_upgrade::sdk::install(conn)
        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
}

pub mod archive;
/// Scoped statutory and management report projections.
pub mod reports;
/// Developer SDK verification and inspection.
pub mod sdk;
pub(crate) mod ukep_mchd;

pub mod legal_evidence;
