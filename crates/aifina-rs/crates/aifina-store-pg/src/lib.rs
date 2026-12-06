//! PostgreSQL 19.0 + `sqlx 0.9.1` + `Yandex Odyssey 1.3+` Control Plane (`aifina_cp`)
//! and Tiered Data Plane (`TenantTx`, `PlacementRouter`, `PerOrgTokenBucket`, `OutboxPort`,
//! `cmd_receipt` T14) adapter (`#![forbid(unsafe_code)]`, 0 `chrono`).

#![forbid(unsafe_code)]

pub mod control_plane;
pub mod cqrs_adapters;
pub mod custody;
pub mod outbox;
pub mod placement_router;
pub mod pool_factory;
pub mod tenant_tx;
pub mod token_bucket;

pub use control_plane::{
    AffinityAllocator, CpPartnerClientGrantRow, CpPartnerEpochs, EvacuationTrigger, OrgMetrics,
    Pg19PodMaintenanceCoordinator, PlacementAllocationRequest, PlacementDecision, PodCatalogEntry,
    PodTierKind, TenantAccountRecord, TenantPodRepo, allocate_and_persist_placement,
    apply_control_plane_migrations,
};
pub use cqrs_adapters::{
    HttpTx2Bridge, PgCommandBus, PgSemanticQuery, PgTx2Hook, current_pg_sandbox_mode,
    with_http_tx2_bridge, with_pg_sandbox_mode,
};
pub use custody::{PgFileCustody, with_pg_custody_context};
pub use outbox::{
    ClaimReceiptPg19Outcome, IdempotentClaimOutcome, OutboxCursor, PgBoundOutbox,
    PgCommandUnitOfWork, PgOutboxStore, batch_insert_outbox_chunked,
    batch_insert_outbox_chunked_on_worker, begin_commit_cmd_receipt_pg19, claim_cmd_receipt_pg19,
    claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19, enqueue_outbox_event_on_conn,
    list_pending_outbox_dynamic, list_pending_outbox_with_cursor, mark_cmd_receipt_ambiguous_pg19,
    probe_cmd_receipt_pg19, record_cmd_receipt_wal_lsn_pg19, release_cmd_receipt_lease_pg19,
    t07_safe_chunk_rows,
};
pub use placement_router::{
    PlacementFreezeState, PlacementRouter, PodRoute, ReadRouteTarget,
    acquire_consistent_ro_or_primary, normalize_pg19_wal_lsn, parse_valid_pg_lsn,
};
pub use pool_factory::{
    DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile, WorkerPool,
};
pub use tenant_tx::{
    MAX_OLTP_STATEMENT_TIMEOUT_MS, MIN_OLTP_STATEMENT_TIMEOUT_MS, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, begin_read_tx, begin_read_tx_on_conn, begin_read_tx_with_timeout,
    begin_write_tx, begin_write_tx_with_timeout, canonicalize_active_persona,
    capture_post_commit_wal_lsn, map_sqlx_error,
};
pub use token_bucket::{
    HARD_MAX_CONCURRENT_OLTP_PER_ORG, HARD_MAX_WAIT_MS_PER_ORG, PerOrgTokenBucket,
};

/// Control Plane `aifina_cp` 11-table + 2-view + CAS functions DDL.
pub const CONTROL_PLANE_DDL_SQL: &str =
    include_str!("../sql/0001_aifina_cp_roles_and_11_tables.sql");

/// Data Plane `cmd_receipt` + `sys_outbox` + `assert_write_admission` DDL.
pub const DATA_PLANE_IDEMPOTENCY_DDL_SQL: &str =
    include_str!("../sql/0002_data_plane_cmd_receipt_and_outbox.sql");

/// PG 19 8-GUC InitPlan helpers, WORM/temporal triggers, and 8-parameter Paired `FORCE RLS` installer.
pub const PG19_8GUC_AND_PAIRED_RLS_DDL_SQL: &str = include_str!(
    "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
);

/// PG 19 generated SDK baseline tables and Paired `FORCE RLS` migration (`aifina-schema-gen`).
pub const PG19_SDK_BASELINE_TABLES_RLS_SQL: &str = include_str!(
    "../../../../../infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"
);

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-store-pg";
