//! Durable PostgreSQL 19 implementations of `erp-sdk-runtime`'s outbox, inbox, and scheduler
//! ports using `FOR UPDATE SKIP LOCKED` lease/fencing and 8-GUC tenant RLS prologues.

use erp_sdk_core::{EventEnvelope, EventId, ProblemDetails, TenantCtx};
use erp_sdk_ports::{BoxFuture, InboxClaimVerdict, InboxPort};
use erp_sdk_runtime::{
    DurableOutboxPort, InboxDeduplicationPort, JobLease, JobRunRecord, JobRunStatus, MisfirePolicy,
    OutboxRecord, ScheduledJobSpec, SchedulerPort,
};
use sqlx::{PgPool, Row};

use super::ops::{begin_tenant_tx, db_err, outbox_enqueue};

/// PG19-backed [`DurableOutboxPort`] with `FOR UPDATE SKIP LOCKED` batch claiming.
#[derive(Clone)]
pub struct PgDurableOutbox {
    pool: PgPool,
}

impl PgDurableOutbox {
    /// Creates a new [`PgDurableOutbox`].
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Lists outbox rows for `org_id` filtered by optional `status`.
    pub async fn list_rows(
        &self,
        org_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<(String, String, i32, Option<String>)>, ProblemDetails> {
        let rows = if let Some(st) = status {
            sqlx::query(
                "SELECT outbox_id, status, attempt_count, last_error FROM sdk_outbox
                 WHERE org_id = $1 AND status = $2 ORDER BY outbox_id ASC",
            )
            .bind(org_id)
            .bind(st)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?
        } else {
            sqlx::query(
                "SELECT outbox_id, status, attempt_count, last_error FROM sdk_outbox
                 WHERE org_id = $1 ORDER BY outbox_id ASC",
            )
            .bind(org_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?
        };
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                    r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                    r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                    r.try_get(3).map_err(|e| db_err(e.to_string()))?,
                ))
            })
            .collect()
    }
}

impl DurableOutboxPort for PgDurableOutbox {
    fn enqueue<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let id = outbox_enqueue(&mut tx, &org, &event).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(id)
        })
    }

    fn claim_batch<'a>(
        &'a self,
        worker_id: &'a str,
        now_ms: i64,
        lease_ms: i64,
        limit: u32,
    ) -> BoxFuture<'a, Result<Vec<OutboxRecord>, ProblemDetails>> {
        let worker = worker_id.to_owned();
        Box::pin(async move {
            let lease_until = now_ms
                .checked_add(lease_ms)
                .ok_or_else(|| db_err("lease expiry overflow"))?;
            let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
            let rows = sqlx::query(
                "SELECT outbox_id, org_id, event_json, attempt_count, fencing_token
                 FROM sdk_outbox
                 WHERE (status = 'pending' AND next_attempt_at_ms <= $1)
                    OR (status = 'claimed' AND lease_until_ms <= $1)
                 ORDER BY outbox_id ASC
                 LIMIT $2
                 FOR UPDATE SKIP LOCKED",
            )
            .bind(now_ms)
            .bind(i64::from(limit.max(1)))
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            let mut claimed = Vec::with_capacity(rows.len());
            for r in rows {
                let outbox_id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                let org_id: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                let event_json: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                let attempt_count: i32 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
                let fencing: i64 = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
                let next_attempt = attempt_count
                    .checked_add(1)
                    .ok_or_else(|| db_err("attempt overflow"))?;
                let next_fencing = fencing
                    .checked_add(1)
                    .ok_or_else(|| db_err("fencing overflow"))?;
                sqlx::query(
                    "UPDATE sdk_outbox
                     SET status = 'claimed', attempt_count = $1, fencing_token = $2,
                         lease_owner = $3, lease_until_ms = $4
                     WHERE outbox_id = $5",
                )
                .bind(next_attempt)
                .bind(next_fencing)
                .bind(&worker)
                .bind(lease_until)
                .bind(&outbox_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(e.to_string()))?;
                let event: EventEnvelope =
                    serde_json::from_str(&event_json).map_err(|e| db_err(e.to_string()))?;
                claimed.push(OutboxRecord {
                    outbox_id,
                    org_id,
                    event,
                    attempt_count: u32::try_from(next_attempt).unwrap_or(u32::MAX),
                    fencing_token: u64::try_from(next_fencing).unwrap_or(0),
                });
            }
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(claimed)
        })
    }

    fn mark_dispatched<'a>(
        &'a self,
        outbox_id: &'a str,
        fencing_token: u64,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = outbox_id.to_owned();
        Box::pin(async move {
            let ft = i64::try_from(fencing_token).map_err(|e| db_err(e.to_string()))?;
            let res = sqlx::query(
                "UPDATE sdk_outbox SET status = 'dispatched', lease_owner = NULL, lease_until_ms = $1
                 WHERE outbox_id = $2 AND fencing_token = $3",
            )
            .bind(now_ms)
            .bind(&oid)
            .bind(ft)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            if res.rows_affected() == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            Ok(())
        })
    }

    fn schedule_retry<'a>(
        &'a self,
        outbox_id: &'a str,
        fencing_token: u64,
        next_attempt_at_ms: i64,
        last_error: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = outbox_id.to_owned();
        let err_s = last_error.to_owned();
        Box::pin(async move {
            let ft = i64::try_from(fencing_token).map_err(|e| db_err(e.to_string()))?;
            let res = sqlx::query(
                "UPDATE sdk_outbox
                 SET status = 'pending', lease_owner = NULL, lease_until_ms = 0,
                     next_attempt_at_ms = $1, last_error = $2
                 WHERE outbox_id = $3 AND fencing_token = $4",
            )
            .bind(next_attempt_at_ms)
            .bind(&err_s)
            .bind(&oid)
            .bind(ft)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            if res.rows_affected() == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            Ok(())
        })
    }

    fn move_to_dlq<'a>(
        &'a self,
        outbox_id: &'a str,
        fencing_token: u64,
        now_ms: i64,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = outbox_id.to_owned();
        let reason_s = reason.to_owned();
        Box::pin(async move {
            let ft = i64::try_from(fencing_token).map_err(|e| db_err(e.to_string()))?;
            let res = sqlx::query(
                "UPDATE sdk_outbox
                 SET status = 'dlq', lease_owner = NULL, lease_until_ms = $1, last_error = $2
                 WHERE outbox_id = $3 AND fencing_token = $4",
            )
            .bind(now_ms)
            .bind(&reason_s)
            .bind(&oid)
            .bind(ft)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            if res.rows_affected() == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            Ok(())
        })
    }
}

/// PG19-backed [`InboxDeduplicationPort`] and [`InboxPort`] scoped by `app.org_id`.
#[derive(Clone)]
pub struct PgInboxStore {
    pool: PgPool,
}

impl PgInboxStore {
    /// Creates a new [`PgInboxStore`].
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Releases an inbox deduplication claim after a failed delivery so retries can re-attempt it.
    pub async fn release_claim(
        &self,
        org_id: &str,
        subscriber_id: &str,
        event_id: &str,
    ) -> Result<(), ProblemDetails> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
        sqlx::query("SELECT set_config('app.org_id', $1, true)")
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
        sqlx::query(
            "DELETE FROM sdk_event_inbox WHERE org_id = $1 AND subscriber_id = $2 AND event_id = $3",
        )
        .bind(org_id)
        .bind(subscriber_id)
        .bind(event_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        tx.commit().await.map_err(|e| db_err(e.to_string()))?;
        Ok(())
    }
}

impl InboxDeduplicationPort for PgInboxStore {
    fn try_claim<'a>(
        &'a self,
        org_id: &'a str,
        subscriber_id: &'a str,
        event_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        let org = org_id.to_owned();
        let sub = subscriber_id.to_owned();
        let eid = event_id.to_owned();
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
            sqlx::query("SELECT set_config('app.org_id', $1, true)")
                .bind(&org)
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(e.to_string()))?;
            let res = sqlx::query(
                "INSERT INTO sdk_event_inbox
                    (org_id, subscriber_id, event_id, payload_sha256, processed, claimed_at_ms)
                 VALUES ($1, $2, $3, '', true, $4)
                 ON CONFLICT (org_id, subscriber_id, event_id) DO NOTHING",
            )
            .bind(&org)
            .bind(&sub)
            .bind(&eid)
            .bind(now_ms)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(res.rows_affected() == 1)
        })
    }
}

impl InboxPort for PgInboxStore {
    fn claim_once<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
        _event_id: &'a EventId,
        payload_sha256: &'a str,
    ) -> BoxFuture<'a, Result<InboxClaimVerdict, ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        let sub = consumer_id.to_owned();
        let key = dedup_key.to_owned();
        let sha = payload_sha256.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let existing = sqlx::query(
                "SELECT payload_sha256, processed FROM sdk_event_inbox
                 WHERE org_id = $1 AND subscriber_id = $2 AND event_id = $3",
            )
            .bind(&org)
            .bind(&sub)
            .bind(&key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            if let Some(r) = existing {
                let old_sha: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                let processed: bool = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                if old_sha != sha {
                    return Ok(InboxClaimVerdict::PayloadConflict);
                }
                return Ok(if processed {
                    InboxClaimVerdict::DuplicateCompleted
                } else {
                    InboxClaimVerdict::DuplicateInProgress
                });
            }
            sqlx::query(
                "INSERT INTO sdk_event_inbox
                    (org_id, subscriber_id, event_id, payload_sha256, processed, claimed_at_ms)
                 VALUES ($1, $2, $3, $4, false, 0)",
            )
            .bind(&org)
            .bind(&sub)
            .bind(&key)
            .bind(&sha)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(InboxClaimVerdict::Admitted)
        })
    }

    fn mark_processed<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        let sub = consumer_id.to_owned();
        let key = dedup_key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            sqlx::query(
                "UPDATE sdk_event_inbox SET processed = true
                 WHERE org_id = $1 AND subscriber_id = $2 AND event_id = $3",
            )
            .bind(&org)
            .bind(&sub)
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn mark_failed<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        let sub = consumer_id.to_owned();
        let key = dedup_key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            sqlx::query(
                "DELETE FROM sdk_event_inbox
                 WHERE org_id = $1 AND subscriber_id = $2 AND event_id = $3 AND processed = false",
            )
            .bind(&org)
            .bind(&sub)
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }
}

/// PG19-backed [`SchedulerPort`] with exclusive lease/fencing and RLS-scoped run audits.
#[derive(Clone)]
pub struct PgSchedulerStore {
    pool: PgPool,
}

impl PgSchedulerStore {
    /// Creates a new [`PgSchedulerStore`].
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl PgSchedulerStore {
    /// Lists recorded job runs for `(org_id, job_key)` under `app.org_id` RLS scoping.
    pub async fn list_job_runs(
        &self,
        org_id: &str,
        job_key: &str,
    ) -> Result<Vec<(String, String, Option<String>)>, ProblemDetails> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
        sqlx::query("SELECT set_config('app.org_id', $1, true)")
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
        let rows = sqlx::query(
            "SELECT run_key, status, diagnostic FROM sdk_job_runs
             WHERE org_id = $1 AND job_key = $2 ORDER BY seq ASC",
        )
        .bind(org_id)
        .bind(job_key)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        tx.commit().await.map_err(|e| db_err(e.to_string()))?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                    r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                    r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                ))
            })
            .collect()
    }
}

impl SchedulerPort for PgSchedulerStore {
    fn register_job<'a>(
        &'a self,
        spec: &'a ScheduledJobSpec,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let spec = spec.clone();
        Box::pin(async move {
            let policy = match spec.misfire_policy {
                MisfirePolicy::Skip => "skip",
                MisfirePolicy::CatchUpOne => "catch_up_one",
            };
            let interval = i64::try_from(spec.interval_secs).map_err(|e| db_err(e.to_string()))?;
            sqlx::query(
                "INSERT INTO sdk_scheduled_jobs
                    (job_key, module_id, interval_secs, misfire_policy, lease_ms)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (job_key) DO UPDATE SET
                    module_id = EXCLUDED.module_id,
                    interval_secs = EXCLUDED.interval_secs,
                    misfire_policy = EXCLUDED.misfire_policy,
                    lease_ms = EXCLUDED.lease_ms",
            )
            .bind(&spec.job_key)
            .bind(&spec.module_id)
            .bind(interval)
            .bind(policy)
            .bind(spec.lease_ms)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn try_acquire_lease<'a>(
        &'a self,
        job_key: &'a str,
        org_id: &'a str,
        run_key: &'a str,
        worker_id: &'a str,
        now_ms: i64,
        lease_ms: i64,
    ) -> BoxFuture<'a, Result<Option<JobLease>, ProblemDetails>> {
        let jk = job_key.to_owned();
        let org = org_id.to_owned();
        let rk = run_key.to_owned();
        let wk = worker_id.to_owned();
        Box::pin(async move {
            let lease_until = now_ms
                .checked_add(lease_ms)
                .ok_or_else(|| db_err("lease expiry overflow"))?;
            let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
            sqlx::query("SELECT set_config('app.org_id', $1, true)")
                .bind(&org)
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(e.to_string()))?;
            let existing = sqlx::query(
                "SELECT fencing_token, lease_until_ms, completed FROM sdk_job_leases
                 WHERE job_key = $1 AND org_id = $2 AND run_key = $3 FOR UPDATE",
            )
            .bind(&jk)
            .bind(&org)
            .bind(&rk)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            let next_fencing = match existing {
                Some(r) => {
                    let ft: i64 = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                    let lu: i64 = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                    let done: bool = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                    if done || lu > now_ms {
                        return Ok(None);
                    }
                    ft.checked_add(1)
                        .ok_or_else(|| db_err("fencing overflow"))?
                }
                None => 1,
            };
            sqlx::query(
                "INSERT INTO sdk_job_leases
                    (job_key, org_id, run_key, worker_id, fencing_token, lease_until_ms, completed)
                 VALUES ($1, $2, $3, $4, $5, $6, false)
                 ON CONFLICT (job_key, org_id, run_key) DO UPDATE SET
                    worker_id = EXCLUDED.worker_id,
                    fencing_token = EXCLUDED.fencing_token,
                    lease_until_ms = EXCLUDED.lease_until_ms",
            )
            .bind(&jk)
            .bind(&org)
            .bind(&rk)
            .bind(&wk)
            .bind(next_fencing)
            .bind(lease_until)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(Some(JobLease {
                job_key: jk,
                org_id: org,
                run_key: rk,
                fencing_token: u64::try_from(next_fencing).unwrap_or(1),
                lease_until_ms: lease_until,
            }))
        })
    }

    fn record_run<'a>(
        &'a self,
        lease: &'a JobLease,
        record: JobRunRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let lease = lease.clone();
        Box::pin(async move {
            let status_s = match record.status {
                JobRunStatus::Succeeded => "succeeded",
                JobRunStatus::Failed => "failed",
                JobRunStatus::SkippedRevoked => "skipped_revoked",
            };
            let mut tx = self.pool.begin().await.map_err(|e| db_err(e.to_string()))?;
            sqlx::query("SELECT set_config('app.org_id', $1, true)")
                .bind(&record.org_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(e.to_string()))?;
            sqlx::query(
                "INSERT INTO sdk_job_runs
                    (job_key, org_id, run_key, worker_id, started_at_ms, finished_at_ms, status, diagnostic)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(&record.job_key)
            .bind(&record.org_id)
            .bind(&record.run_key)
            .bind(&record.worker_id)
            .bind(record.started_at_ms)
            .bind(record.finished_at_ms)
            .bind(status_s)
            .bind(&record.diagnostic)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            let done = matches!(record.status, JobRunStatus::Succeeded);
            let ft = i64::try_from(lease.fencing_token).map_err(|e| db_err(e.to_string()))?;
            sqlx::query(
                "UPDATE sdk_job_leases SET completed = $1, lease_until_ms = 0
                 WHERE job_key = $2 AND org_id = $3 AND run_key = $4 AND fencing_token = $5",
            )
            .bind(done)
            .bind(&lease.job_key)
            .bind(&lease.org_id)
            .bind(&lease.run_key)
            .bind(ft)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }
}
