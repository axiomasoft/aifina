//! Online `ModeMigration` (`<= 4 s` cutover, `0 ms` read pause, two-phase ULID-bucket
//! Merkle `BLAKE3` + RFC 8785 JCS verification, crash-safe CDC recovery, and linear CP CAS).

pub mod cutover_and_recovery;
pub(crate) mod cutover_and_recovery_ops;
pub mod digest_verifier;
pub mod mode_migration_orchestrator;
pub mod snapshot_and_cdc;
pub(crate) mod snapshot_and_cdc_pg;
pub(crate) mod snapshot_and_cdc_sqlite;
pub mod table_io;
pub mod table_io_sqlite;

pub use cutover_and_recovery::{
    CutoverOutcome, FaultInjectionHooks, execute_4s_cutover, initiate_durable_abort,
    recover_abandoned_cutover, remaining_budget_ms, spawn_cutover_watchdog, statement_cap_ms,
};
pub use digest_verifier::{
    TableMerkleVerifier, hash_canonical_row_blake3, precompute_table_buckets, row_bucket_key,
    stringify_row_numbers, ulid_bucket_key, verify_ledger_balance_and_seals_pg,
    verify_ledger_balance_and_seals_sqlite, verify_pg_referential_integrity,
};
pub use mode_migration_orchestrator::{
    CATCHUP_TAIL_MAX_ROWS, CUTOVER_HARD_WATCHDOG_MS, CUTOVER_LOCK_TIMEOUT_MS,
    CUTOVER_SOFT_ABORT_MS, CUTOVER_STATEMENT_TIMEOUT_MS, MigrationDirection, MigrationReport,
    OnlineModeMigrationOrchestrator, check_cutover_deadline,
};
pub use snapshot_and_cdc::{
    MigrationEndpoint, SnapshotPackage, ack_covered_boundary_on_source,
    build_verifiers_from_endpoint, enable_cdc_capture_drained,
    export_consistent_snapshot_with_boundary, import_snapshot_scoped, poll_and_apply_cdc_batch,
    sync_target_verifiers_from_durable_state,
};
pub use snapshot_and_cdc_pg::assert_zero_sdk_domain_rows_pg;
pub use table_io::MIGRATION_TABLE_DAG;
