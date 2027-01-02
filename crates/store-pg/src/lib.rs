//! PostgreSQL 19.0 + `sqlx 0.9.1` + `Yandex Odyssey 1.3+` Control Plane (`aifina_cp`)
//! and Tiered Data Plane (`TenantTx`, `PlacementRouter`, `PerOrgTokenBucket`, `OutboxPort`,
//! `cmd_receipt` T14) adapter (`#![forbid(unsafe_code)]`, 0 `chrono`).

#![forbid(unsafe_code)]

#[cfg(any(test, feature = "test-support"))]
extern crate self as aifina_store_pg;
#[cfg(any(test, feature = "test-support"))]
pub mod metadata_database;

// The shared license fixture resolves the command helper at the test crate root.
#[cfg(test)]
use metadata_database as database;
#[cfg(test)]
const DB: &str = "settle";
#[cfg(test)]
#[expect(
    dead_code,
    reason = "Settlement uses only placement and command helpers"
)]
#[path = "../../api/tests/support/journal_host.rs"]
mod journal_host;

pub mod authority;
pub mod authz_pg;
pub mod control_plane;
pub mod cqrs_adapters;
pub mod custody;
pub mod kernel;
pub mod licensing;
pub mod migration;
pub use erp_sdk_mode_migration::{
    AxiomaBaselineMigrationCatalog, MigrationTableCatalog, MigrationTableMeta,
    NoopPostCutoverVerifier, PostCutoverCheck, PostCutoverVerifier,
};
pub mod org_archive_pg;
pub mod outbox;
pub use erp_sdk_store_pg::{sync, token_bucket};
pub mod partners;
pub mod pii_vault_pg;
pub mod placement_router;
pub mod pool_factory;
pub mod sdk_adapters;
pub(crate) mod sqlite_pod_ops;
pub mod tenant_tx;

pub use authority::{
    AuthorityBootVerdict, ClaimDisasterRecoveryWriterCommand, CpAuthorityLedgerState,
    CpRuntimeAuthorityIssuer, DbRuntimeLineageRow, DispatchOutcome, DrPromotionReport,
    EffectDispatchGateway, ExternalAuthorityAnchor, ExternalEffectGatewayPort,
    ExternalEffectSendRequest, ExternalGatewayOutcome, OnPremSealAnchorAdapter,
    RuntimeAuthorityGuard, RuntimeAuthorityTokenPayloadV1, RuntimeAuthorityTokenV1,
    ServerSealAnchorError, ServerSealFileAnchor, SignedReconciliationClearance,
    VerifiedAuthorityClaims, external_effect_idempotency_key, generate_lineage_uuid_v4,
};
pub use authz_pg::{
    EXECUTIVE_PAYROLL_ABILITY_KEY, PersistedUserRoleRow, bump_authz_rules_version_in_tx,
    commit_audited_pg_read, insert_authz_read_audit_in_tx, insert_sys_audit_record_in_tx,
    persist_last_active_persona_in_tx, query_active_user_role_assignments_in_tx,
    query_journal_lines_fls_at_in_tx, query_journal_lines_fls_in_tx, read_current_8guc_context,
};
pub use migration::{
    CATCHUP_TAIL_MAX_ROWS, CUTOVER_HARD_WATCHDOG_MS, CUTOVER_LOCK_TIMEOUT_MS,
    CUTOVER_SOFT_ABORT_MS, CUTOVER_STATEMENT_TIMEOUT_MS, CutoverOutcome, FaultInjectionHooks,
    MIGRATION_TABLE_DAG, MigrationDirection, MigrationEndpoint, MigrationReport,
    OnlineModeMigrationOrchestrator, SnapshotPackage, TableMerkleVerifier,
    ack_covered_boundary_on_source, build_verifiers_from_endpoint, check_cutover_deadline,
    enable_cdc_capture_drained, execute_4s_cutover, export_consistent_snapshot_with_boundary,
    hash_canonical_row_blake3, import_snapshot_scoped, initiate_durable_abort,
    poll_and_apply_cdc_batch, precompute_table_buckets, recover_abandoned_cutover,
    remaining_budget_ms, row_bucket_key, spawn_cutover_watchdog, statement_cap_ms,
    stringify_row_numbers, sync_target_verifiers_from_durable_state, ulid_bucket_key,
    verify_ledger_balance_and_seals_pg, verify_ledger_balance_and_seals_sqlite,
    verify_pg_referential_integrity,
};
pub use pii_vault_pg::{PgPiiVaultStore, insert_person_party_and_subject_bundle_in_tx};
pub use sync::{
    CAS_CHUNK_BYTES, CasHeadState, CasUploadMeta, DELTA_PULL_MAX_LIMIT, DeltaItem, DeltaPage,
    OfflineOutboxPushItem, OfflinePushOutcome, OfflineSyncOperation, PullCursor, ResumableCasStore,
    SyncChangelogDraft, append_sync_changelog, assert_cloud_offline_allowed,
    assert_offline_push_command_admissible, bump_tenant_sync_seq, commit_tenant_tx_with_sync_seq,
    pull_tenant_deltas, push_outbox_t14_idempotent, validate_cas_blake3_hex, validate_cas_org_id,
    validate_cas_upload_id, verify_cas_chunk_blake3,
};

pub use control_plane::{
    AUTH_EPOCH_NOTIFY_CHANNEL, AffinityAllocator, CP_TABLE_OWNERSHIP_MATRIX,
    CpPartnerClientGrantRow, CpPartnerEpochs, CursorReconciler, EpochPair, EvacuationTrigger,
    OrgMetrics, OutboxReconciledRow, Pg19PodMaintenanceCoordinator, PlacementAllocationRequest,
    PlacementDecision, PodCatalogEntry, PodTierKind, TenantAccountRecord, TenantPodRepo,
    allocate_and_persist_placement, apply_control_plane_migrations,
    apply_data_plane_p23_migrations, apply_data_plane_p26_licensing_migrations, cp_bump_auth_epoch,
    cp_cas_org_placement, cp_consume_stepup_jti, cp_get_auth_epoch, cp_get_org_placement,
};
pub use cqrs_adapters::{
    HttpTx2Bridge, PgCommandBus, PgPreCommitGuard, PgSemanticQuery, PgTx2Hook,
    current_pg_pre_commit_guard, current_pg_sandbox_mode, with_http_tx2_bridge,
    with_pg_pre_commit_guard, with_pg_sandbox_mode, with_pg_tx_hook,
};
pub use custody::{PgFileCustody, with_pg_custody_context};
pub use kernel::{
    CAS_OID_HEX_LEN, KNOWN_POOLER_PORTS, PG_DIRECT_MIGRATOR_DEFAULT_PORT,
    PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS, PgDirectMigratorConfig, PgNotValidConstraintPlan,
    compute_tenant_cas_oid, derive_tenant_cas_salt, sanitize_sqlx_error,
    sanitize_sqlx_error_without_sql, tenant_cas_object_path, validate_safe_ddl_statement,
};
pub use licensing::{
    PgCreditLedgerState, PgEntitlementDiagnostics, PgEntitlementStore, PgLicensingConfig,
};
pub use outbox::{
    ClaimReceiptPg19Outcome, IdempotentClaimOutcome, OutboxCursor, PgBoundOutbox,
    PgCommandUnitOfWork, PgOutboxStore, batch_insert_outbox_chunked,
    batch_insert_outbox_chunked_on_worker, begin_commit_cmd_receipt_pg19, claim_cmd_receipt_pg19,
    claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19, enqueue_outbox_event_on_conn,
    list_pending_outbox_dynamic, list_pending_outbox_with_cursor, mark_cmd_receipt_ambiguous_pg19,
    probe_cmd_receipt_pg19, record_cmd_receipt_wal_lsn_pg19, release_cmd_receipt_lease_pg19,
    t07_safe_chunk_rows,
};
pub use partners::{
    ActiveCpDelegation, ActivePartnerEngagement, DirectAxlicCommitOutcome, DirectAxlicWorkerClaim,
    GRACE_BASIS_GRANTED, GRACE_BASIS_SUSPENDED_NO_BASIS, HandoverCommandReceiptSummary,
    HandoverInitiationOutcome, HandoverIntentBinding, HandoverOutboxStep, HandoverOutboxStepDetail,
    HandoverStatusSnapshot, LiveActorPartnerStatus, PgHandoverGraceEvidence,
    PgHandoverTarifflerSnapshotProvider, PgPartnerBrandRepository, PgPartnerEpochRepository,
    PgPartnerHandoverRepository, PgPartnerRadarRepository, PodRevokeOutcome,
    acquire_cp_partner_shared_lock, verify_and_consume_confirmation_token_in_tx,
    verify_autonomy_grant_in_tx, with_handover_binding,
};
pub use placement_router::{
    AuthorityDrContext, PlacementFreezeState, PlacementRouter, PodRoute, ReadRouteTarget,
    acquire_consistent_ro_or_primary, normalize_pg19_wal_lsn, parse_valid_pg_lsn,
};
pub use pool_factory::{
    DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile, WorkerPool,
};
pub use sqlx::PgPool;
pub use sqlx::postgres::PgListener;
pub use tenant_tx::{
    MAX_OLTP_STATEMENT_TIMEOUT_MS, MIN_OLTP_STATEMENT_TIMEOUT_MS, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, begin_read_tx, begin_read_tx_on_conn, begin_read_tx_with_timeout,
    begin_write_tx, begin_write_tx_with_timeout, canonicalize_active_persona,
    capture_post_commit_wal_lsn, current_authz_valid_until_ms, map_sqlx_error,
    with_authz_valid_until_ms,
};
pub use token_bucket::{
    HARD_MAX_CONCURRENT_OLTP_PER_ORG, HARD_MAX_WAIT_MS_PER_ORG, PerOrgTokenBucket,
};

/// Control Plane `aifina_cp` 11-table + 2-view + CAS functions DDL.
pub const CONTROL_PLANE_DDL_SQL: &str = concat!(
    include_str!("../sql/0001_aifina_cp_roles_and_11_tables.sql"),
    include_str!("../sql/control_plane_epoch_guards.sql")
);

/// Data Plane `cmd_receipt` + `sys_outbox` + `assert_write_admission` DDL.
pub const DATA_PLANE_IDEMPOTENCY_DDL_SQL: &str =
    include_str!("../sql/0002_data_plane_cmd_receipt_and_outbox.sql");

/// Control Plane `aifina_cp` P2.3 additive migration (cutover CAS/abort & runtime authority ledger).
pub const CONTROL_PLANE_P23_DDL_SQL: &str =
    include_str!("../sql/0003_cp_migration_cutover_cas_and_authority.sql");

/// Control Plane `aifina_cp` P2.6 additive migration (licensing, outbox, shared AI credits).
pub const CONTROL_PLANE_P26_LICENSING_DDL_SQL: &str = include_str!("../sql/0004_cp_licensing.sql");

/// Control Plane `aifina_cp` P2.6 credit transitions (`cp_reserve/settle/expire_release`).
pub const CONTROL_PLANE_P26_CREDITS_DDL_SQL: &str =
    include_str!("../sql/0004b_cp_licensing_credits.sql");

/// Control Plane `aifina_cp` P2.7 partner conveyor, instant revocation, radar & handover.
pub const CONTROL_PLANE_P27_PARTNERS_DDL_SQL: &str = include_str!("../sql/0005_cp_partners.sql");

/// Data Plane `pod` P2.7 partner TX2 cutover, autonomy grants, tokens & deferred authz guard.
pub const DATA_PLANE_P27_PARTNER_TX2_DDL_SQL: &str = include_str!("../sql/0005_partner_tx2.sql");

/// Data Plane P2.6 DDL Part 1/2 (licensing state, clock anchor, org bindings, close_run admission).
pub const DATA_PLANE_P26_LICENSING_DDL_SQL: &str = include_str!("../sql/0004_licensing.sql");

/// Data Plane P2.6 DDL Part 2/2 (crash-safe ControLLM AI credit budget & reservations).
// Submit both statements in one implicit transaction. The old unscoped
// function must never be visible between migration steps during an upgrade.
pub const DATA_PLANE_P26_CREDITS_DDL_SQL: &str = concat!(
    include_str!("../sql/0004b_licensing_credits.sql"),
    "\n",
    include_str!("../sql/0006_credit_expiry_scope.sql"),
);

/// Data Plane P2.3 DDL Part 1/3 (`sys_org_local_epoch`, CDC log/receipt/digest, runtime lineage, sync seq, effect admission).
pub const ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL: &str =
    include_str!("../sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql");

/// Data Plane P2.3 DDL Part 2/3 (`assert_write_admission` + dynamic full-schema CDC triggers).
pub const ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL: &str =
    include_str!("../sql/0002b_write_admission_and_cdc_triggers.sql");

/// Data Plane P2.3 DDL Part 3/3 (least-privilege SECURITY DEFINER coordinator & authority helpers).
pub const ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL: &str =
    include_str!("../sql/0002c_coordinator_and_authority_helpers.sql");

/// PG 19 8-GUC InitPlan helpers, WORM/temporal triggers, and 8-parameter Paired `FORCE RLS` installer.
pub const PG19_8GUC_AND_PAIRED_RLS_DDL_SQL: &str = include_str!(
    "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
);

/// PG 19 generated SDK baseline tables and Paired `FORCE RLS` migration (`aifina-schema-gen`).
pub const PG19_SDK_BASELINE_TABLES_RLS_SQL: &str =
    include_str!("../../../infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql");

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-store-pg";

pub mod adapters;
pub mod edo_repo;
pub use adapters::journal::apply_journal_migration;
pub use adapters::month_close::{apply_month_close_history_migration, apply_month_close_migration};
pub use adapters::ru_tks::apply_ru_tks_receipt_history_migration;
pub use adapters::settlement::apply_settlement_migration;

/// Bank connector transactions and writer fencing.
pub mod treasury;
