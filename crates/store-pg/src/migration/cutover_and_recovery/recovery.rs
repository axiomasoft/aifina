use super::{
    CUTOVER_WATCHDOG_MS, CutoverOutcome, Duration, Instant, MigrationEndpoint, PgPool,
    PgStoreError, fence_source_bounded, promote_target_and_seal_source,
};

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
