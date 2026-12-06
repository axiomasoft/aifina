//! Four-second atomic cutover (`<= 4000 ms`), `1500 ms` lock wait, actively enforced
//! `3800 ms` soft-abort timeout, live `5000 ms` independent watchdog, durable CP CAS/abort
//! serialization, and pod-verified `N+1` / superseded-safe recovery.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_core::canonicalize_jcs_bytes;
use serde::Serialize;
use sqlx::PgPool;

use crate::migration::cutover_and_recovery_ops::{
    assert_zero_dispatching_intents, fence_source_bounded, max_cdc_seq,
    promote_target_and_seal_source, verify_full_parity_and_integrity,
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

/// Fault injection & observability hooks for deterministic CI testing of every failure mode.
#[derive(Clone, Default)]
pub struct FaultInjectionHooks {
    /// Artificial sleep injected right BEFORE calling `cp_commit_migration_cas` (actively bounded by 3800 ms timeout!).
    pub delay_before_cas_ms: u64,
    /// Simulates coordinator crash immediately AFTER CP CAS commits `N+1`, BEFORE opening target.
    pub kill_after_cp_cas: bool,
    /// Simulates CP unreachability when initiating abort (source must stay fenced, no blind thaw).
    pub cp_unreachable_on_abort: bool,
    /// Optional observer callback invoked with `true` right after source fence commits and `false` once cutover ends.
    pub on_fence_state_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
}

impl fmt::Debug for FaultInjectionHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FaultInjectionHooks")
            .field("delay_before_cas_ms", &self.delay_before_cas_ms)
            .field("kill_after_cp_cas", &self.kill_after_cp_cas)
            .field("cp_unreachable_on_abort", &self.cp_unreachable_on_abort)
            .field(
                "on_fence_state_change",
                &self.on_fence_state_change.is_some(),
            )
            .finish()
    }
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
    /// Delayed CAS outcome already committed `N+1` on THIS job's target pod; target opened & source sealed.
    RecoveredAtNextEpoch {
        /// Committed placement epoch (`N + 1`).
        new_epoch: i64,
    },
    /// Stale job was superseded by a newer placement on another pod/epoch; NO source/target mutation performed!
    SupersededNoOp {
        /// Authoritative current CP placement epoch.
        current_epoch: i64,
        /// Authoritative current CP pod ID.
        current_pod_id: String,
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

/// Executes the `<= 4.0 s` bounded cutover protocol from one monotonic clock `started_at`,
/// spawning an independent `5000 ms` watchdog and actively enforcing the `3800 ms` soft-abort
/// deadline around every pre-CAS operation.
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
            new_pod_id,
            &format!("source fence failed: {e}"),
            now_ms,
            hooks.cp_unreachable_on_abort,
        )
        .await;
    }

    if let Some(ref cb) = hooks.on_fence_state_change {
        cb(true);
    }

    // Spawn the independent 5000 ms watchdog strictly once the source is fenced so a stalled
    // coordinator can never leave the source fenced past 5000 ms while CP is reachable.
    let watchdog = (!hooks.cp_unreachable_on_abort && !hooks.kill_after_cp_cas).then(|| {
        spawn_cutover_watchdog(
            cp_pool.clone(),
            source.clone(),
            target.clone(),
            tenant_id.to_owned(),
            org_id.to_owned(),
            job_id.to_owned(),
            source_epoch,
            new_pod_id.to_owned(),
            now_ms,
        )
    });

    let res = run_fenced_tail_verify_and_cas(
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
    .await;

    let final_res = match res {
        Ok(outcome) => Ok(outcome),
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
                new_pod_id,
                &e.to_string(),
                now_ms,
                hooks.cp_unreachable_on_abort,
            )
            .await
        }
    };

    if let Some(wd) = watchdog {
        wd.abort();
    }
    if let Some(ref cb) = hooks.on_fence_state_change {
        cb(false);
    }
    final_res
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
    // Actively enforce the 3800 ms soft-abort deadline around ALL pre-CAS work so a stalled
    // operation is immediately interrupted instead of running past the budget!
    let pre_cas_rem = Duration::from_millis(
        CUTOVER_SOFT_ABORT_MS.saturating_sub(started_at.elapsed().as_millis() as u64),
    );
    if pre_cas_rem.is_zero() {
        return Err(PgStoreError::CutoverAborted(
            "3800 ms soft-abort fence deadline already reached before tail drain".to_owned(),
        ));
    }

    let (snap_digest_hex, cutoff_seq) = tokio::time::timeout(pre_cas_rem, async {
        // Defense-in-depth: confirm zero DISPATCHING intents remain after source write fence.
        assert_zero_dispatching_intents(source, tenant_id, org_id, source_epoch).await?;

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
        let digest = hex::encode(blake3::hash(&manifest_jcs).as_bytes());

        if hooks.delay_before_cas_ms > 0 {
            tokio::time::sleep(Duration::from_millis(hooks.delay_before_cas_ms)).await;
        }

        let seq = max_cdc_seq(source, tenant_id, org_id, source_epoch).await?;
        Ok::<_, PgStoreError>((digest, seq))
    })
    .await
    .map_err(|_| {
        PgStoreError::CutoverAborted(format!(
            "3800 ms soft-abort fence deadline actively interrupted pre-CAS work (elapsed={} ms)",
            started_at.elapsed().as_millis()
        ))
    })??;

    if started_at.elapsed().as_millis() as u64 >= CUTOVER_SOFT_ABORT_MS {
        return Err(PgStoreError::CutoverAborted(format!(
            "3800 ms soft-abort fence deadline reached before CAS (elapsed={} ms)",
            started_at.elapsed().as_millis()
        )));
    }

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

/// Durable abort path: asks CP via serialized `cp_abort_migration_job` before touching source/target.
/// - Reopens source `N` ONLY on `ABORTED` / `ALREADY_ABORTED` at `current_epoch == source_epoch`.
/// - Promotes target ONLY on `ALREADY_COMMITTED` when `current_pod_id == expected_target_pod_id`
///   and `current_epoch == source_epoch + 1`.
/// - On `SUPERSEDED` (stale job after a newer move), performs ZERO mutations on source or target!
/// - Never blindly un-fences if CP is unreachable!
#[allow(clippy::too_many_arguments)]
pub async fn initiate_durable_abort(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    expected_target_pod_id: &str,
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

    let (outcome, current_epoch, current_pod_id) = match row {
        Ok(r) => r,
        Err(e) => {
            return Ok(CutoverOutcome::AbortedRemainsFenced {
                reason: format!("CP abort failed ({e}); keeping writes safely fenced"),
            });
        }
    };

    match outcome.as_str() {
        "ALREADY_COMMITTED" => {
            if current_pod_id != expected_target_pod_id || current_epoch != source_epoch + 1 {
                return Ok(CutoverOutcome::SupersededNoOp {
                    current_epoch,
                    current_pod_id,
                });
            }
            promote_target_and_seal_source(
                source,
                target,
                tenant_id,
                org_id,
                current_epoch,
                now_ms,
            )
            .await?;
            Ok(CutoverOutcome::RecoveredAtNextEpoch {
                new_epoch: current_epoch,
            })
        }
        "SUPERSEDED" => Ok(CutoverOutcome::SupersededNoOp {
            current_epoch,
            current_pod_id,
        }),
        "ABORTED" | "ALREADY_ABORTED" if current_epoch == source_epoch => {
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
        _ => Ok(CutoverOutcome::SupersededNoOp {
            current_epoch,
            current_pod_id,
        }),
    }
}

/// Finishes recovery for an abandoned cutover job (coordinator crash at `N+1`, fenced `N`,
/// or safely no-ops if superseded by a newer placement on another pod).
#[allow(clippy::too_many_arguments)]
pub async fn recover_abandoned_cutover(
    cp_pool: &PgPool,
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    expected_target_pod_id: &str,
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
        expected_target_pod_id,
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
    expected_target_pod_id: String,
    now_ms: i64,
) -> tokio::task::JoinHandle<Result<CutoverOutcome, PgStoreError>> {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(CUTOVER_WATCHDOG_MS)).await;
        recover_abandoned_cutover(
            &cp_pool,
            &source,
            &target,
            &tenant_id,
            &org_id,
            &job_id,
            source_epoch,
            &expected_target_pod_id,
            now_ms + CUTOVER_WATCHDOG_MS as i64,
        )
        .await
    })
}
