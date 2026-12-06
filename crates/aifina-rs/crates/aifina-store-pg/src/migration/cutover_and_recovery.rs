//! Four-second atomic cutover (`<= 4000 ms`), `1500 ms` lock wait, `3800 ms` soft abort,
//! `5000 ms` watchdog, durable CP CAS/abort serialization, and `N+1` / fence-preserving recovery.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use aifina_core::canonicalize_jcs_bytes;
use serde::Serialize;
use sqlx::PgPool;

use crate::migration::cutover_and_recovery_ops::{
    fence_source_bounded, max_cdc_seq, promote_target_and_seal_source,
    verify_full_parity_and_integrity,
};
use crate::migration::digest_verifier::TableMerkleVerifier;
use crate::migration::snapshot_and_cdc::{
    MAX_MIGRATION_BATCH_ROWS, MigrationEndpoint, count_cdc_lag, poll_and_apply_cdc_batch,
    recompute_dirty_buckets,
};
use crate::migration::table_io::MIGRATION_TABLE_DAG;
use crate::pool_factory::PgStoreError;

/// Total wall-clock budget for source freeze -> target ready (`4000 ms`).
pub const CUTOVER_BUDGET_MS: u64 = 4_000;
/// Advisory lock wait timeout (`<= 1500 ms`).
pub const CUTOVER_LOCK_WAIT_MS: i64 = 1_500;
/// Hard per-statement timeout inside freeze (`min(3500, remaining)`).
pub const CUTOVER_STATEMENT_CAP_MS: i64 = 3_500;
/// Coordinator soft-abort threshold (`3800 ms` before CP CAS).
pub const CUTOVER_SOFT_ABORT_MS: u64 = 3_800;
/// Independent watchdog deadline (`5000 ms`).
pub const CUTOVER_WATCHDOG_MS: u64 = 5_000;
/// Catchup lag exit gate (`< 500` unapplied CDC rows).
pub const CUTOVER_MAX_TAIL_LAG: i64 = 500;

/// Fault injection hooks for deterministic CI testing of every failure mode.
#[derive(Debug, Default, Clone)]
pub struct FaultInjectionHooks {
    /// Artificial sleep injected right BEFORE calling `cp_commit_migration_cas`.
    pub delay_before_cas_ms: u64,
    /// Simulates coordinator crash immediately AFTER CP CAS commits `N+1`, BEFORE opening target.
    pub kill_after_cp_cas: bool,
    /// Simulates CP unreachability when initiating abort (source must stay fenced, no blind thaw).
    pub cp_unreachable_on_abort: bool,
}

/// Final outcome of cutover or durable abort decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutoverOutcome {
    /// Cutover committed at `new_epoch`, target is active, source is `MOVED_READ_ONLY`.
    Committed {
        /// New placement epoch (`N + 1`).
        new_epoch: i64,
        /// Observed cutover freeze duration (`ms`).
        fence_duration_ms: i32,
        /// Merkle manifest BLAKE3 digest hex.
        snapshot_digest_hex: String,
    },
    /// Durable abort succeeded before CAS; source `N` safely reopened `ACTIVE`.
    AbortedSourceReopened {
        /// Diagnostic abort reason.
        reason: String,
    },
    /// Delayed CAS outcome already committed `N+1`; target opened and source stayed fenced.
    RecoveredAtNextEpoch {
        /// Committed placement epoch (`N + 1`).
        new_epoch: i64,
    },
    /// CP was unreachable during abort; writes remain safely fenced (`0` split-brain writers).
    AbortedRemainsFenced {
        /// Diagnostic reason why writes stayed fenced.
        reason: String,
    },
}

/// Remaining cutover budget in milliseconds (`0` once exceeded).
#[must_use]
pub fn remaining_budget_ms(started_at: Instant, total_budget_ms: u64) -> i64 {
    let elapsed = started_at.elapsed().as_millis() as i64;
    (total_budget_ms as i64).saturating_sub(elapsed).max(0)
}

/// Per-statement timeout cap (`min(3500, remaining_ms)`).
#[must_use]
pub fn statement_cap_ms(remaining_ms: i64) -> i64 {
    remaining_ms.clamp(1, CUTOVER_STATEMENT_CAP_MS)
}

#[derive(Serialize)]
struct SnapshotRootManifest {
    org_id: String,
    tables: BTreeMap<String, String>,
    dr_cr_total_minor: String,
}

/// Executes the `<= 4.0 s` bounded cutover protocol from one monotonic clock `started_at`.
#[allow(clippy::too_many_arguments)]
pub async fn execute_4s_cutover(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    new_pod_id: &str,
    new_db_name: &str,
    source_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    target_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &mut BTreeSet<(String, String)>,
    now_ms: i64,
    hooks: &FaultInjectionHooks,
) -> Result<CutoverOutcome, PgStoreError> {
    let started_at = Instant::now();
    let lag_pre = count_cdc_lag(source, tenant_id, org_id, source_epoch).await?;
    if lag_pre >= CUTOVER_MAX_TAIL_LAG {
        return Err(PgStoreError::CutoverAborted(format!(
            "cannot enter cutover: CDC lag={lag_pre} >= {CUTOVER_MAX_TAIL_LAG}"
        )));
    }

    if let Err(e) = fence_source_bounded(
        source,
        tenant_id,
        org_id,
        source_epoch,
        "DRAINING_FREEZE",
        Some("MODE_MIGRATION_CUTOVER"),
        true,
        started_at,
        now_ms,
    )
    .await
    {
        return initiate_durable_abort(
            cp_pool,
            source,
            target,
            tenant_id,
            org_id,
            job_id,
            source_epoch,
            &format!("source fence failed: {e}"),
            now_ms,
            hooks.cp_unreachable_on_abort,
        )
        .await;
    }

    match run_fenced_tail_verify_and_cas(
        cp_pool,
        source,
        target,
        tenant_id,
        org_id,
        job_id,
        source_epoch,
        new_pod_id,
        new_db_name,
        source_verifiers,
        target_verifiers,
        dirty_buckets,
        started_at,
        now_ms,
        hooks,
    )
    .await
    {
        Ok(res) => Ok(res),
        Err(PgStoreError::CutoverAborted(reason)) if hooks.kill_after_cp_cas => {
            Err(PgStoreError::CutoverAborted(reason))
        }
        Err(e) => {
            initiate_durable_abort(
                cp_pool,
                source,
                target,
                tenant_id,
                org_id,
                job_id,
                source_epoch,
                &e.to_string(),
                now_ms,
                hooks.cp_unreachable_on_abort,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_fenced_tail_verify_and_cas(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    new_pod_id: &str,
    new_db_name: &str,
    source_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    target_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &mut BTreeSet<(String, String)>,
    started_at: Instant,
    now_ms: i64,
    hooks: &FaultInjectionHooks,
) -> Result<CutoverOutcome, PgStoreError> {
    let tail_lag = count_cdc_lag(source, tenant_id, org_id, source_epoch).await?;
    if tail_lag >= CUTOVER_MAX_TAIL_LAG {
        return Err(PgStoreError::CutoverAborted(format!(
            "fenced tail lag={tail_lag} >= {CUTOVER_MAX_TAIL_LAG}"
        )));
    }
    while poll_and_apply_cdc_batch(
        source,
        target,
        tenant_id,
        org_id,
        job_id,
        source_epoch,
        MAX_MIGRATION_BATCH_ROWS,
        source_verifiers,
        target_verifiers,
        dirty_buckets,
        now_ms,
        false,
    )
    .await?
        > 0
    {
        if started_at.elapsed().as_millis() as u64 >= CUTOVER_SOFT_ABORT_MS {
            return Err(PgStoreError::CutoverAborted(
                "budget exceeded during final CDC tail replay (>= 3800 ms)".to_owned(),
            ));
        }
    }

    recompute_dirty_buckets(
        source,
        tenant_id,
        org_id,
        source_epoch,
        source_verifiers,
        dirty_buckets,
    )
    .await?;
    recompute_dirty_buckets(
        target,
        tenant_id,
        org_id,
        source_epoch,
        target_verifiers,
        dirty_buckets,
    )
    .await?;

    let dr_cr = verify_full_parity_and_integrity(
        source,
        target,
        tenant_id,
        org_id,
        source_epoch,
        source_verifiers,
        target_verifiers,
    )
    .await?;

    let mut table_roots = BTreeMap::new();
    for &tbl in MIGRATION_TABLE_DAG {
        let root = target_verifiers
            .get(tbl)
            .map_or([0u8; 32], TableMerkleVerifier::root_blake3);
        table_roots.insert(tbl.to_owned(), hex::encode(root));
    }
    let manifest_jcs = canonicalize_jcs_bytes(&SnapshotRootManifest {
        org_id: org_id.to_owned(),
        tables: table_roots,
        dr_cr_total_minor: dr_cr.to_string(),
    })
    .map_err(|e| PgStoreError::Backend(format!("manifest jcs failed: {e}")))?;
    let snap_digest_hex = hex::encode(blake3::hash(&manifest_jcs).as_bytes());

    if hooks.delay_before_cas_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(hooks.delay_before_cas_ms)).await;
    }

    if started_at.elapsed().as_millis() as u64 >= CUTOVER_SOFT_ABORT_MS {
        return Err(PgStoreError::CutoverAborted(format!(
            "3800 ms soft-abort fence deadline reached before CAS (elapsed={} ms)",
            started_at.elapsed().as_millis()
        )));
    }

    let cutoff_seq = max_cdc_seq(source, tenant_id, org_id, source_epoch).await?;
    let elapsed_ms_i32 = (started_at.elapsed().as_millis() as i64).min(i64::from(i32::MAX)) as i32;

    let new_epoch: i64 = sqlx::query_scalar(
        "SELECT aifina_cp.cp_commit_migration_cas($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(org_id)
    .bind(job_id)
    .bind(source_epoch)
    .bind(new_pod_id)
    .bind(new_db_name)
    .bind(elapsed_ms_i32)
    .bind(format!("cdc_seq:{cutoff_seq}"))
    .bind(cutoff_seq)
    .bind(&snap_digest_hex)
    .fetch_one(cp_pool)
    .await
    .map_err(|e| PgStoreError::CutoverAborted(format!("cp_commit_migration_cas rejected: {e}")))?;

    if hooks.kill_after_cp_cas {
        return Err(PgStoreError::CutoverAborted(
            "fault_injected: coordinator killed after CP CAS committed N+1".to_owned(),
        ));
    }

    promote_target_and_seal_source(source, target, tenant_id, org_id, new_epoch, now_ms).await?;

    let final_fence_ms = (started_at.elapsed().as_millis() as i64).min(i64::from(i32::MAX)) as i32;
    sqlx::query("UPDATE aifina_cp.cp_mode_migration_job SET fence_duration_ms = $2 WHERE id = $1")
        .bind(job_id)
        .bind(final_fence_ms)
        .execute(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("update final fence_duration_ms: {e}")))?;

    if final_fence_ms as u64 > CUTOVER_BUDGET_MS {
        return Err(PgStoreError::Backend(format!(
            "fence_duration_ms={final_fence_ms} exceeded 4000 ms budget after CAS"
        )));
    }

    Ok(CutoverOutcome::Committed {
        new_epoch,
        fence_duration_ms: final_fence_ms,
        snapshot_digest_hex: snap_digest_hex,
    })
}

/// Durable abort path: asks CP via serialized `cp_abort_migration_job` before touching source.
/// Reopens source `N` ONLY on `ABORTED` / `ALREADY_ABORTED`. Never blindly un-fences if CP is down!
#[allow(clippy::too_many_arguments)]
pub async fn initiate_durable_abort(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    reason: &str,
    now_ms: i64,
    simulate_cp_unreachable: bool,
) -> Result<CutoverOutcome, PgStoreError> {
    if simulate_cp_unreachable {
        return Ok(CutoverOutcome::AbortedRemainsFenced {
            reason: format!(
                "CP unreachable ({reason}); writes kept fenced to preserve single writer"
            ),
        });
    }

    let row = sqlx::query_as::<_, (String, i64, String)>(
        "SELECT outcome, current_epoch, current_pod_id
         FROM aifina_cp.cp_abort_migration_job($1, $2, $3, $4)",
    )
    .bind(org_id)
    .bind(job_id)
    .bind(source_epoch)
    .bind(reason)
    .fetch_one(cp_pool)
    .await;

    let (outcome, current_epoch, _) = match row {
        Ok(r) => r,
        Err(e) => {
            return Ok(CutoverOutcome::AbortedRemainsFenced {
                reason: format!("CP abort failed ({e}); keeping writes safely fenced"),
            });
        }
    };

    if outcome == "ALREADY_COMMITTED" {
        promote_target_and_seal_source(source, target, tenant_id, org_id, current_epoch, now_ms)
            .await?;
        return Ok(CutoverOutcome::RecoveredAtNextEpoch {
            new_epoch: current_epoch,
        });
    }

    fence_source_bounded(
        source,
        tenant_id,
        org_id,
        source_epoch,
        "ACTIVE",
        None,
        false,
        Instant::now(),
        now_ms,
    )
    .await?;
    Ok(CutoverOutcome::AbortedSourceReopened {
        reason: reason.to_owned(),
    })
}

/// Finishes recovery for an abandoned cutover job (coordinator crash at `N+1` or fenced `N`).
#[allow(clippy::too_many_arguments)]
pub async fn recover_abandoned_cutover(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    now_ms: i64,
) -> Result<CutoverOutcome, PgStoreError> {
    initiate_durable_abort(
        cp_pool,
        source,
        target,
        tenant_id,
        org_id,
        job_id,
        source_epoch,
        "recovery_of_abandoned_cutover",
        now_ms,
        false,
    )
    .await
}

/// Spawns an independent `5000 ms` watchdog that durably aborts or completes activation if cutover stalls.
#[allow(clippy::too_many_arguments)]
pub fn spawn_cutover_watchdog(
    cp_pool: PgPool,
    source: MigrationEndpoint,
    target: MigrationEndpoint,
    tenant_id: String,
    org_id: String,
    job_id: String,
    source_epoch: i64,
    now_ms: i64,
) -> tokio::task::JoinHandle<Result<CutoverOutcome, PgStoreError>> {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(CUTOVER_WATCHDOG_MS)).await;
        recover_abandoned_cutover(
            &cp_pool,
            &source,
            &target,
            &tenant_id,
            &org_id,
            &job_id,
            source_epoch,
            now_ms + CUTOVER_WATCHDOG_MS as i64,
        )
        .await
    })
}
