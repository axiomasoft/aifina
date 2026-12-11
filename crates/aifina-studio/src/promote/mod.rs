//! 3-phase online `Promote to Code Module` engine (`Zero-DDL cst_* -> plg_<short>_<uid8>`).
pub mod cutover_verifier;
pub mod dual_write_router;
pub mod physical_package_emitter;
pub mod promote_service;

pub use cutover_verifier::{
    BACKFILL_MAX_BATCH_ROWS, CutoverSnapshot, PG_IDENT_MAX_BYTES, advisory_lock_key_fnv1a32,
    fnv1a32, promote_problem, verify_cutover_parity, xor_accumulate_canonical, xor_accumulate_row,
};
pub use dual_write_router::{
    DualWriteStorageRouter, PromotedRowPayload, PromotionDescriptor, PromotionPhase, ReadFrom,
    StorageTier,
};
pub use physical_package_emitter::{
    EmittedEntityTarget, EmittedPhysicalPackage, PluginPhysicalPackageEmitter,
};
pub use promote_service::{
    BackfillReport, CutoverOutcome, PromoteBackfillWorker, PromoteStartRequest,
    PromoteToModuleService,
};

use aifina_core::ProblemDetails;
use aifina_schema_gen::promote_ddl::CompiledPromoteDdl;

/// Narrow storage port implemented by `aifina-store-{sqlite,pg}` (`0` SQL drivers, `0` `tokio`).
pub trait PromoteStoragePort {
    /// Phase 1: executes expand-only `CREATE TABLE "plg_<short>_<uid8>"` DDL idempotently.
    fn expand_physical_table(
        &mut self,
        desc: &PromotionDescriptor,
        ddl: &CompiledPromoteDdl,
    ) -> Result<(), ProblemDetails>;
    /// Persists `studio_promote_run` and `ext_physical_name_map` state transitions.
    fn record_promote_state(
        &mut self,
        desc: &PromotionDescriptor,
        logical_key: &str,
        entity_kind: &str,
        tier: StorageTier,
    ) -> Result<(), ProblemDetails>;
    /// Phase 1/2 synchronous Dual-Write: writes `cst_record` and upserts `plg_*` in one tx.
    fn dual_write_record(
        &mut self,
        desc: &PromotionDescriptor,
        row: &PromotedRowPayload,
    ) -> Result<(), ProblemDetails>;
    /// Phase 2 cursor read: fetches `<= 500` rows ordered strictly by `id ASC COLLATE "C"`.
    fn fetch_cst_batch(
        &self,
        desc: &PromotionDescriptor,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PromotedRowPayload>, ProblemDetails>;
    /// Phase 2 idempotent backfill (`INSERT ... ON CONFLICT (org_id, id) DO NOTHING`).
    fn backfill_insert_do_nothing(
        &mut self,
        desc: &PromotionDescriptor,
        rows: &[PromotedRowPayload],
    ) -> Result<usize, ProblemDetails>;
    /// Phase 3 transaction-scoped advisory lock (`pg_advisory_xact_lock` on PG 19).
    fn acquire_entity_xact_lock(
        &mut self,
        org_id: &str,
        ir_uid: &str,
        lock_key: i64,
    ) -> Result<(), ProblemDetails>;
    /// Computes O(1) triple parity snapshots `(cst_snapshot, plg_snapshot)`.
    fn compute_snapshots(
        &self,
        desc: &PromotionDescriptor,
    ) -> Result<(CutoverSnapshot, CutoverSnapshot), ProblemDetails>;
    /// Phase 3 atomic cutover: switches `read_from -> plg` and `storage_tier -> plugin_physical`.
    fn commit_cutover(
        &mut self,
        desc: &PromotionDescriptor,
        cst: &CutoverSnapshot,
        plg: &CutoverSnapshot,
        cutover_at_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Instant `< 10 ms` rollback to `ROLLED_BACK` / `zero_ddl_cst` / `read_from = cst`.
    fn rollback_to_zero_ddl(
        &mut self,
        desc: &PromotionDescriptor,
        reason_code: &str,
    ) -> Result<(), ProblemDetails>;
}
