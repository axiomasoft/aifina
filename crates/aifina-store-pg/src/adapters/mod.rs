//! Data Plane metadata, CoA/dimensions, and temporal repositories.
pub(crate) mod agent_events;
pub(crate) mod assistant_metering;
pub mod catering;
pub mod coa;
pub mod construction;
pub mod finbridge;
/// Holding consolidation `TenantTx` elimination writer and PG 19 `ROLLUP`/`CUBE` reads.
pub mod holding;
/// Snapshot-pinned multi-currency consolidation detail reader over PG 19 `FORCE RLS`.
pub mod holding_snapshot;
pub mod journal;
mod lease;
pub mod metadata;
pub(crate) mod migration_ingest;
pub mod month_close;
pub(crate) mod onec_import;
pub mod payroll;
pub mod periods;
pub mod primary_docs;
pub mod procurement;
/// `RegHub` `plg_module_epoch` monotonic fencing and `work_step_log` parking inside `TenantTx`.
pub mod reghub;
/// Server-side `CLOUD_REPLICA` command admissibility & idempotent confirmation adapter.
pub mod replica_command_queue;
/// RU OSNO 25%, AUSN 8%/20%, PSN, tourist & corporate property CQRS adapters, Stage 8 WASM, and migrations.
pub mod ru_regimes;
pub mod ru_tks;
/// RU VAT 2026 operational books, `76.AV` coordinator, Stage 6V WASM, and migrations.
pub mod ru_vat;
pub(crate) mod scenario;
pub(crate) mod schema_upgrade;
pub mod settlement;
pub mod sibling;
pub mod sibling_basis;
pub mod sibling_draft_tx;
/// Signed tax pack storage and upgrades.
pub mod tax;
mod temporal;
pub mod tenant_changelog;

/// Report plans evaluated on routed tenant transactions.
pub mod reports;
/// Developer SDK verification and inspection.
pub mod sdk;
pub(crate) mod ukep_mchd;

pub mod legal_evidence;
