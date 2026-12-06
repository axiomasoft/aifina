//! End-to-end Online `ModeMigration` orchestrator across all 5 directions:
//! `SEEDING -> CDC_CATCHUP -> (revoke effect admission + drain DISPATCHING) -> WRITE_FENCED_CUTOVER -> SUCCEEDED | ABORTED_ROLLED_BACK`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use aifina_core::PrefixedUlid;
use sqlx::PgPool;

use crate::authority::ExternalEffectGatewayPort;
pub use crate::migration::cutover_and_recovery::CUTOVER_SOFT_ABORT_MS;
use crate::migration::cutover_and_recovery::{
    CUTOVER_LOCK_WAIT_MS, CUTOVER_MAX_TAIL_LAG, CUTOVER_STATEMENT_CAP_MS, CUTOVER_WATCHDOG_MS,
    CutoverOutcome, FaultInjectionHooks, execute_4s_cutover,
};
use crate::migration::digest_verifier::TableMerkleVerifier;
use crate::migration::snapshot_and_cdc::{
    MAX_MIGRATION_BATCH_ROWS, MigrationEndpoint, SnapshotPackage, ack_covered_boundary_on_source,
    count_cdc_lag, enable_cdc_capture_drained, export_consistent_snapshot_with_boundary,
    import_snapshot_scoped, poll_and_apply_cdc_batch,
};
use crate::migration::snapshot_and_cdc_pg::migrator_ctx;
use crate::migration::snapshot_and_cdc_sqlite::open_sqlite_migrator;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantTx, TenantTxPrologue};

/// Maximum tail lag rows allowed before entering the 4 s fence (`< 500`).
pub const CATCHUP_TAIL_MAX_ROWS: i64 = CUTOVER_MAX_TAIL_LAG;
/// `1500 ms` advisory lock wait timeout inside freeze.
pub const CUTOVER_LOCK_TIMEOUT_MS: i64 = CUTOVER_LOCK_WAIT_MS;
/// `3500 ms` per-statement cap inside freeze.
pub const CUTOVER_STATEMENT_TIMEOUT_MS: i64 = CUTOVER_STATEMENT_CAP_MS;
/// `5000 ms` independent watchdog deadline.
pub const CUTOVER_HARD_WATCHDOG_MS: u64 = CUTOVER_WATCHDOG_MS;

/// All five online migration directions (`P2.3`, `Material #23`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationDirection {
    /// Shared pod -> dedicated PG 19 pod.
    SharedToDedicated,
    /// Dedicated PG 19 pod -> shared pod.
    DedicatedToShared,
    /// PG 19 cloud pod -> On-Prem SQLite WAL appliance.
    CloudToOnprem,
    /// On-Prem SQLite WAL appliance -> PG 19 cloud pod.
    OnpremToCloud,
    /// Standalone desktop SQLite WAL -> PG 19 cloud pod.
    StandaloneToCloud,
}

impl MigrationDirection {
    /// Canonical `cp_mode_migration_job.migration_kind` string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SharedToDedicated => "SHARED_TO_DEDICATED",
            Self::DedicatedToShared => "DEDICATED_TO_SHARED",
            Self::CloudToOnprem => "CLOUD_TO_ONPREM",
            Self::OnpremToCloud => "ONPREM_TO_CLOUD",
            Self::StandaloneToCloud => "STANDALONE_TO_CLOUD",
        }
    }
}

/// Summary report emitted after `OnlineModeMigrationOrchestrator::run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// Prefixed ULID job ID (`job_...`) in `aifina_cp.cp_mode_migration_job`.
    pub job_id: String,
    /// Organization ID.
    pub org_id: String,
    /// Direction executed.
    pub direction: MigrationDirection,
    /// Final cutover decision.
    pub outcome: CutoverOutcome,
    /// Snapshot boundary `cdc_seq` count deduplicated before catchup.
    pub boundary_cdc_seqs: usize,
    /// Total CDC rows applied across catchup + cutover.
    pub cdc_rows_replayed: usize,
    /// Whether effect admission was revoked & zero `DISPATCHING` intents remained pre-cutover.
    pub effects_drained: bool,
}

/// Checks whether the monotonic cutover clock reached `soft_abort_ms`.
pub fn check_cutover_deadline(started_at: Instant, soft_abort_ms: u64) -> Result<(), PgStoreError> {
    let elapsed = started_at.elapsed().as_millis() as u64;
    if elapsed >= soft_abort_ms {
        return Err(PgStoreError::CutoverAborted(format!(
            "cutover deadline reached: elapsed={elapsed}ms >= {soft_abort_ms}ms"
        )));
    }
    Ok(())
}

/// Stateful online migration runner coordinating source, target, CP CAS, and effect drain.
pub struct OnlineModeMigrationOrchestrator<'a> {
    /// Control Plane pool (`aifina_cp_runtime`).
    pub cp_pool: &'a PgPool,
    /// Source database endpoint.
    pub source: &'a MigrationEndpoint,
    /// Target database endpoint.
    pub target: &'a MigrationEndpoint,
}

impl<'a> OnlineModeMigrationOrchestrator<'a> {
    /// Creates an orchestrator bound to CP, source, and target endpoints.
    #[must_use]
    pub const fn new(
        cp_pool: &'a PgPool,
        source: &'a MigrationEndpoint,
        target: &'a MigrationEndpoint,
    ) -> Self {
        Self {
            cp_pool,
            source,
            target,
        }
    }

    /// Runs the full online migration pipeline (`SEEDING -> CDC_CATCHUP -> CUTOVER`).
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        &self,
        tenant_id: &str,
        org_id: &str,
        direction: MigrationDirection,
        source_pod_id: &str,
        target_pod_id: &str,
        target_db_name: &str,
        source_epoch: i64,
        now_ms: i64,
        effect_gateway: Option<&dyn ExternalEffectGatewayPort>,
        hooks: &FaultInjectionHooks,
    ) -> Result<MigrationReport, PgStoreError> {
        let job_id = PrefixedUlid::generate("job")
            .map_err(|e| PgStoreError::Backend(format!("job id gen failed: {e}")))?
            .as_str()
            .to_owned();
        let insert_res = sqlx::query(
            "INSERT INTO aifina_cp.cp_mode_migration_job (
                 id, org_id, migration_kind, source_pod_id, target_pod_id,
                 source_epoch, target_epoch, state
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'SEEDING')",
        )
        .bind(&job_id)
        .bind(org_id)
        .bind(direction.as_str())
        .bind(source_pod_id)
        .bind(target_pod_id)
        .bind(source_epoch)
        .bind(source_epoch + 1)
        .execute(self.cp_pool)
        .await;

        if let Err(e) = insert_res {
            return Err(PgStoreError::CutoverAborted(format!(
                "single-job guard rejected concurrent migration for `{org_id}`: {e}"
            )));
        }

        struct PrepState {
            snap: SnapshotPackage,
            source_verifiers: BTreeMap<String, TableMerkleVerifier>,
            target_verifiers: BTreeMap<String, TableMerkleVerifier>,
            dirty_buckets: BTreeSet<(String, String)>,
            cdc_rows_replayed: usize,
            effects_drained: bool,
        }

        // Phase 1: Drain pre-capture writers, enable CDC, capture boundary snapshot & seed target.
        let prep_res: Result<PrepState, PgStoreError> = async {
            enable_cdc_capture_drained(self.source, tenant_id, org_id, source_epoch, now_ms).await?;
            let snap: SnapshotPackage =
                export_consistent_snapshot_with_boundary(self.source, tenant_id, org_id, source_epoch)
                    .await?;
            import_snapshot_scoped(self.target, &job_id, &snap, now_ms).await?;
            ack_covered_boundary_on_source(
                self.source,
                tenant_id,
                org_id,
                source_epoch,
                &snap.covered_cdc_seqs,
                now_ms,
            )
            .await?;

            let mut source_verifiers: BTreeMap<String, TableMerkleVerifier> = snap.verifiers.clone();
            let mut target_verifiers: BTreeMap<String, TableMerkleVerifier> = snap.verifiers.clone();
            let mut dirty_buckets: BTreeSet<(String, String)> = BTreeSet::new();

            // Phase 2: CDC Catchup (batches <= 500) until lag < 500.
            sqlx::query("UPDATE aifina_cp.cp_mode_migration_job SET state = 'CDC_CATCHUP' WHERE id = $1")
                .bind(&job_id)
                .execute(self.cp_pool)
                .await
                .map_err(|e| PgStoreError::Backend(format!("transition to CDC_CATCHUP: {e}")))?;

            let mut cdc_rows_replayed = 0usize;
            for _round in 0..64 {
                let applied = poll_and_apply_cdc_batch(
                    self.source,
                    self.target,
                    tenant_id,
                    org_id,
                    &job_id,
                    source_epoch,
                    MAX_MIGRATION_BATCH_ROWS,
                    &mut source_verifiers,
                    &mut target_verifiers,
                    &mut dirty_buckets,
                    now_ms,
                    false,
                )
                .await?;
                cdc_rows_replayed += applied;
                let lag = count_cdc_lag(self.source, tenant_id, org_id, source_epoch).await?;
                if lag < CATCHUP_TAIL_MAX_ROWS && applied == 0 {
                    break;
                }
            }

            let remaining_lag = count_cdc_lag(self.source, tenant_id, org_id, source_epoch).await?;
            if remaining_lag >= CATCHUP_TAIL_MAX_ROWS {
                return Err(PgStoreError::CutoverAborted(format!(
                    "catchup lag={remaining_lag} >= {CATCHUP_TAIL_MAX_ROWS}; refusing cutover"
                )));
            }

            // Phase 2b: Revoke effect admission & drain/reconcile DISPATCHING work before entering cutover.
            let effects_drained = drain_or_reconcile_dispatching(
                self.source,
                tenant_id,
                org_id,
                source_epoch,
                effect_gateway,
                now_ms,
            )
            .await?;

            sqlx::query(
                "UPDATE aifina_cp.cp_mode_migration_job SET state = 'WRITE_FENCED_CUTOVER' WHERE id = $1",
            )
            .bind(&job_id)
            .execute(self.cp_pool)
            .await
            .map_err(|e| PgStoreError::Backend(format!("transition to WRITE_FENCED_CUTOVER: {e}")))?;

            Ok(PrepState {
                snap,
                source_verifiers,
                target_verifiers,
                dirty_buckets,
                cdc_rows_replayed,
                effects_drained,
            })
        }
        .await;

        let PrepState {
            snap,
            mut source_verifiers,
            mut target_verifiers,
            mut dirty_buckets,
            cdc_rows_replayed,
            effects_drained,
        } = match prep_res {
            Ok(v) => v,
            Err(e) => {
                let _ = sqlx::query(
                    "UPDATE aifina_cp.cp_mode_migration_job
                     SET state = 'ABORTED_ROLLED_BACK', error_detail = $2, completed_at = now()
                     WHERE id = $1 AND state IN ('SEEDING', 'CDC_CATCHUP')",
                )
                .bind(&job_id)
                .bind(e.to_string())
                .execute(self.cp_pool)
                .await;
                return Err(e);
            }
        };

        // Phase 3: Atomic <= 4s cutover & CAS/abort serialization.
        let outcome = execute_4s_cutover(
            self.cp_pool,
            self.source,
            self.target,
            tenant_id,
            org_id,
            &job_id,
            source_epoch,
            target_pod_id,
            target_db_name,
            &mut source_verifiers,
            &mut target_verifiers,
            &mut dirty_buckets,
            now_ms,
            hooks,
        )
        .await?;

        Ok(MigrationReport {
            job_id,
            org_id: org_id.to_owned(),
            direction,
            outcome,
            boundary_cdc_seqs: snap.covered_cdc_seqs.len(),
            cdc_rows_replayed,
            effects_drained,
        })
    }
}

async fn drain_or_reconcile_dispatching(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    gateway: Option<&dyn ExternalEffectGatewayPort>,
    now_ms: i64,
) -> Result<bool, PgStoreError> {
    match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, source_epoch)),
            )
            .await?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT cmd_id, idempotency_key
                 FROM public.sys_external_effect_intent
                 WHERE org_id = $1 AND state = 'DISPATCHING'",
            )
            .bind(org_id)
            .fetch_all(ttx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(format!("query DISPATCHING intents: {e}")))?;

            for (cmd_id, idem_key) in rows {
                let Some(gw) = gateway else {
                    return Err(PgStoreError::CutoverAborted(format!(
                        "cannot enter cutover: unresolved DISPATCHING intent `{cmd_id}`"
                    )));
                };
                match gw.query_receipt(&idem_key).await {
                    Ok(Some(receipt)) => {
                        sqlx::query(
                            "UPDATE public.sys_external_effect_intent
                             SET state = 'SENT_EXTERNAL_RECONCILED', external_receipt_ref = $3, updated_at_ms = $4
                             WHERE org_id = $1 AND cmd_id = $2",
                        )
                        .bind(org_id)
                        .bind(&cmd_id)
                        .bind(receipt)
                        .bind(now_ms)
                        .execute(ttx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    }
                    Ok(None) | Err(_) => {
                        sqlx::query(
                            "UPDATE public.sys_external_effect_intent
                             SET state = 'QUARANTINED_AMBIGUOUS', updated_at_ms = $3
                             WHERE org_id = $1 AND cmd_id = $2",
                        )
                        .bind(org_id)
                        .bind(&cmd_id)
                        .bind(now_ms)
                        .execute(ttx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    }
                }
            }
            ttx.commit().await?;
            Ok(true)
        }
        MigrationEndpoint::Sqlite { db_path } => {
            let path = db_path.clone();
            let org = org_id.to_owned();
            let dispatching_count: i64 = tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator(&path)?;
                conn.query_row(
                    "SELECT COUNT(*) FROM sys_external_effect_intent WHERE org_id = ?1 AND state = 'DISPATCHING'",
                    rusqlite::params![&org],
                    |r| r.get(0),
                )
                .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))??;
            if dispatching_count > 0 {
                return Err(PgStoreError::CutoverAborted(format!(
                    "cannot enter cutover: {dispatching_count} SQLite DISPATCHING intents active"
                )));
            }
            Ok(true)
        }
    }
}
