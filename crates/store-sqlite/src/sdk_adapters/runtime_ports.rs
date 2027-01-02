//! Durable SQLite `STRICT` implementations of `erp-sdk-runtime`'s outbox, inbox, and scheduler
//! ports (`DurableOutboxPort`, `InboxDeduplicationPort`, `InboxPort`, `SchedulerPort`).

use std::sync::Arc;

use erp_sdk_core::{EventEnvelope, EventId, ProblemDetails, TenantCtx};
use erp_sdk_ports::{BoxFuture, InboxClaimVerdict, InboxPort};
use erp_sdk_runtime::{
    DurableOutboxPort, InboxDeduplicationPort, JobLease, JobRunRecord, JobRunStatus, MisfirePolicy,
    OutboxRecord, ScheduledJobSpec, SchedulerPort,
};
use rusqlite::{OptionalExtension, params};

use super::ops::{db_err, outbox_enqueue};
use crate::standalone_db_opener::SqliteLifecycleHost;

fn open_err(e: impl std::fmt::Display) -> ProblemDetails {
    db_err(e.to_string())
}

/// SQLite-backed [`DurableOutboxPort`] with lease/fencing and DLQ support.
#[derive(Clone)]
pub struct SqliteDurableOutbox {
    host: Arc<SqliteLifecycleHost>,
}

impl SqliteDurableOutbox {
    /// Creates a new [`SqliteDurableOutbox`].
    #[must_use]
    pub const fn new(host: Arc<SqliteLifecycleHost>) -> Self {
        Self { host }
    }

    /// Lists outbox rows for `org_id` filtered by optional `status` (`"pending"`, `"claimed"`, `"dispatched"`, `"dlq"`).
    pub async fn list_rows(
        &self,
        org_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<(String, String, i64, Option<String>)>, ProblemDetails> {
        let oid = org_id.to_owned();
        let st = status.map(str::to_owned);
        self.host
            .with_reader(move |conn| {
                let sql = if st.is_some() {
                    "SELECT outbox_id, status, attempt_count, last_error FROM sdk_outbox WHERE org_id = ?1 AND status = ?2 ORDER BY outbox_id ASC"
                } else {
                    "SELECT outbox_id, status, attempt_count, last_error FROM sdk_outbox WHERE org_id = ?1 ORDER BY outbox_id ASC"
                };
                let mut stmt = conn
                    .prepare(sql)
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                let rows = if let Some(s) = st {
                    stmt.query_map(params![oid, s], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                } else {
                    stmt.query_map(params![oid], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                };
                Ok(rows)
            })
            .await
            .map_err(open_err)
    }
}

impl DurableOutboxPort for SqliteDurableOutbox {
    fn enqueue<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let id = outbox_enqueue(tx.conn().map_err(open_err)?, &org, &event)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            let lease_until = now_ms
                .checked_add(lease_ms)
                .ok_or_else(|| db_err("lease timestamp overflow"))?;
            let lim = i64::from(limit.max(1));
            // A moved source retains pending rows. Do not select a fenced
            // organization ahead of an active one on the same appliance.
            let online: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='sys_org_local_epoch')",
                    [],
                    |r| r.get(0),
                )
                .map_err(open_err)?;
            let admission = if online {
                "AND EXISTS (SELECT 1 FROM core_organization o
                    JOIN sys_org_local_epoch e ON e.org_id=o.id
                    JOIN sys_runtime_lineage l ON l.org_id=o.id
                    WHERE o.id=sdk_outbox.org_id AND o.write_fence_state='ACTIVE'
                        AND e.active_epoch=o.placement_epoch AND e.write_fenced=0 AND e.effect_admission_open=1
                        AND l.fenced_read_only=0 AND l.reconciliation_status='CLEAN')"
            } else {
                ""
            };
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT outbox_id, org_id, event_json, attempt_count, fencing_token
                     FROM sdk_outbox
                     WHERE ((status = 'pending' AND next_attempt_at_ms <= ?1)
                        OR (status = 'claimed' AND lease_until_ms <= ?1))
                     {admission} ORDER BY outbox_id ASC LIMIT ?2"
                ))
                .map_err(open_err)?;
            let rows: Vec<(String, String, String, i64, i64)> = stmt
                .query_map(params![now_ms, lim], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(open_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(open_err)?;
            drop(stmt);
            let mut claimed = Vec::with_capacity(rows.len());
            for (obx_id, org_id, event_json, attempt_count, fencing) in rows {
                let next_fencing = fencing
                    .checked_add(1)
                    .ok_or_else(|| db_err("fencing token overflow"))?;
                let next_attempt = attempt_count
                    .checked_add(1)
                    .ok_or_else(|| db_err("attempt count overflow"))?;
                conn.execute(
                    "UPDATE sdk_outbox
                     SET status = 'claimed',
                         attempt_count = ?1,
                         fencing_token = ?2,
                         lease_owner = ?3,
                         lease_until_ms = ?4
                     WHERE outbox_id = ?5",
                    params![next_attempt, next_fencing, worker, lease_until, obx_id],
                )
                .map_err(open_err)?;
                let event: EventEnvelope = serde_json::from_str(&event_json).map_err(open_err)?;
                claimed.push(OutboxRecord {
                    outbox_id: obx_id,
                    org_id,
                    event,
                    attempt_count: u32::try_from(next_attempt).unwrap_or(u32::MAX),
                    fencing_token: u64::try_from(next_fencing).unwrap_or(0),
                });
            }
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let ft = i64::try_from(fencing_token).map_err(open_err)?;
            let updated = tx
                .conn()
                .map_err(open_err)?
                .execute(
                    "UPDATE sdk_outbox
                     SET status = 'dispatched', lease_owner = NULL, lease_until_ms = ?1
                     WHERE outbox_id = ?2 AND fencing_token = ?3",
                    params![now_ms, oid, ft],
                )
                .map_err(open_err)?;
            if updated == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let ft = i64::try_from(fencing_token).map_err(open_err)?;
            let updated = tx
                .conn()
                .map_err(open_err)?
                .execute(
                    "UPDATE sdk_outbox
                     SET status = 'pending', lease_owner = NULL, lease_until_ms = 0,
                         next_attempt_at_ms = ?1, last_error = ?2
                     WHERE outbox_id = ?3 AND fencing_token = ?4",
                    params![next_attempt_at_ms, err_s, oid, ft],
                )
                .map_err(open_err)?;
            if updated == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let ft = i64::try_from(fencing_token).map_err(open_err)?;
            let updated = tx
                .conn()
                .map_err(open_err)?
                .execute(
                    "UPDATE sdk_outbox
                     SET status = 'dlq', lease_owner = NULL, lease_until_ms = ?1, last_error = ?2
                     WHERE outbox_id = ?3 AND fencing_token = ?4",
                    params![now_ms, reason_s, oid, ft],
                )
                .map_err(open_err)?;
            if updated == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.outbox.fencing_stale",
                    "outbox fencing token mismatch",
                )
                .with_status(409));
            }
            tx.commit().map_err(open_err)?;
            Ok(())
        })
    }
}

/// SQLite-backed [`InboxDeduplicationPort`] and [`InboxPort`].
#[derive(Clone)]
pub struct SqliteInboxStore {
    host: Arc<SqliteLifecycleHost>,
}

impl SqliteInboxStore {
    /// Creates a new [`SqliteInboxStore`].
    #[must_use]
    pub const fn new(host: Arc<SqliteLifecycleHost>) -> Self {
        Self { host }
    }

    /// Releases an inbox deduplication claim after a failed delivery so retries can re-attempt it.
    pub async fn release_claim(
        &self,
        org_id: &str,
        subscriber_id: &str,
        event_id: &str,
    ) -> Result<(), ProblemDetails> {
        let oid = org_id.to_owned();
        let sub = subscriber_id.to_owned();
        let eid = event_id.to_owned();
        let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
        tx.conn()
            .map_err(open_err)?
            .execute(
                "DELETE FROM sdk_event_inbox WHERE org_id = ?1 AND subscriber_id = ?2 AND event_id = ?3",
                params![oid, sub, eid],
            )
            .map_err(open_err)?;
        tx.commit().map_err(open_err)?;
        Ok(())
    }
}

impl InboxDeduplicationPort for SqliteInboxStore {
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rows = tx
                .conn()
                .map_err(open_err)?
                .execute(
                    "INSERT OR IGNORE INTO sdk_event_inbox
                        (org_id, subscriber_id, event_id, payload_sha256, processed, claimed_at_ms)
                     VALUES (?1, ?2, ?3, '', 1, ?4)",
                    params![org, sub, eid, now_ms],
                )
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
            Ok(rows == 1)
        })
    }
}

impl InboxPort for SqliteInboxStore {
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            let existing: Option<(String, i64)> = conn
                .query_row(
                    "SELECT payload_sha256, processed FROM sdk_event_inbox
                     WHERE org_id = ?1 AND subscriber_id = ?2 AND event_id = ?3",
                    params![org, sub, key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(open_err)?;
            if let Some((old_sha, processed)) = existing {
                if old_sha != sha {
                    return Ok(InboxClaimVerdict::PayloadConflict);
                }
                return Ok(if processed != 0 {
                    InboxClaimVerdict::DuplicateCompleted
                } else {
                    InboxClaimVerdict::DuplicateInProgress
                });
            }
            conn.execute(
                "INSERT INTO sdk_event_inbox
                    (org_id, subscriber_id, event_id, payload_sha256, processed, claimed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 0, 0)",
                params![org, sub, key, sha],
            )
            .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            tx.conn()
                .map_err(open_err)?
                .execute(
                    "UPDATE sdk_event_inbox SET processed = 1
                     WHERE org_id = ?1 AND subscriber_id = ?2 AND event_id = ?3",
                    params![org, sub, key],
                )
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            tx.conn()
                .map_err(open_err)?
                .execute(
                    "DELETE FROM sdk_event_inbox
                     WHERE org_id = ?1 AND subscriber_id = ?2 AND event_id = ?3 AND processed = 0",
                    params![org, sub, key],
                )
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
            Ok(())
        })
    }
}

/// SQLite-backed [`SchedulerPort`] enforcing exclusive leases, fencing tokens, and run audits.
#[derive(Clone)]
pub struct SqliteSchedulerStore {
    host: Arc<SqliteLifecycleHost>,
}

impl SqliteSchedulerStore {
    /// Creates a new [`SqliteSchedulerStore`].
    #[must_use]
    pub const fn new(host: Arc<SqliteLifecycleHost>) -> Self {
        Self { host }
    }
}

impl SqliteSchedulerStore {
    /// Lists recorded job runs for `(org_id, job_key)`.
    pub async fn list_job_runs(
        &self,
        org_id: &str,
        job_key: &str,
    ) -> Result<Vec<(String, String, Option<String>)>, ProblemDetails> {
        let oid = org_id.to_owned();
        let jk = job_key.to_owned();
        self.host
            .with_reader(move |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT run_key, status, diagnostic FROM sdk_job_runs
                         WHERE org_id = ?1 AND job_key = ?2 ORDER BY seq ASC",
                    )
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })?;
                let rows = stmt
                    .query_map(params![oid, jk], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })?;
                Ok(rows)
            })
            .await
            .map_err(open_err)
    }
}

impl SchedulerPort for SqliteSchedulerStore {
    fn register_job<'a>(
        &'a self,
        spec: &'a ScheduledJobSpec,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let spec = spec.clone();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let policy = match spec.misfire_policy {
                MisfirePolicy::Skip => "skip",
                MisfirePolicy::CatchUpOne => "catch_up_one",
            };
            let interval = i64::try_from(spec.interval_secs).map_err(open_err)?;
            tx.conn()
                .map_err(open_err)?
                .execute(
                    "INSERT INTO sdk_scheduled_jobs
                        (job_key, module_id, interval_secs, misfire_policy, lease_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(job_key) DO UPDATE SET
                        module_id = excluded.module_id,
                        interval_secs = excluded.interval_secs,
                        misfire_policy = excluded.misfire_policy,
                        lease_ms = excluded.lease_ms",
                    params![
                        spec.job_key,
                        spec.module_id,
                        interval,
                        policy,
                        spec.lease_ms
                    ],
                )
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            let lease_until = now_ms
                .checked_add(lease_ms)
                .ok_or_else(|| db_err("lease expiry overflow"))?;
            let existing: Option<(i64, i64, i64)> = conn
                .query_row(
                    "SELECT fencing_token, lease_until_ms, completed FROM sdk_job_leases
                     WHERE job_key = ?1 AND org_id = ?2 AND run_key = ?3",
                    params![jk, org, rk],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(open_err)?;
            let next_fencing = match existing {
                Some((_, _, 1)) => return Ok(None),
                Some((_, lu, _)) if lu > now_ms => return Ok(None),
                Some((ft, _, _)) => ft
                    .checked_add(1)
                    .ok_or_else(|| db_err("fencing overflow"))?,
                None => 1,
            };
            conn.execute(
                "INSERT INTO sdk_job_leases
                    (job_key, org_id, run_key, worker_id, fencing_token, lease_until_ms, completed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
                 ON CONFLICT(job_key, org_id, run_key) DO UPDATE SET
                    worker_id = excluded.worker_id,
                    fencing_token = excluded.fencing_token,
                    lease_until_ms = excluded.lease_until_ms",
                params![jk, org, rk, wk, next_fencing, lease_until],
            )
            .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            let status_s = match record.status {
                JobRunStatus::Succeeded => "succeeded",
                JobRunStatus::Failed => "failed",
                JobRunStatus::SkippedRevoked => "skipped_revoked",
            };
            conn.execute(
                "INSERT INTO sdk_job_runs
                    (job_key, org_id, run_key, worker_id, started_at_ms, finished_at_ms, status, diagnostic)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    record.job_key,
                    record.org_id,
                    record.run_key,
                    record.worker_id,
                    record.started_at_ms,
                    record.finished_at_ms,
                    status_s,
                    record.diagnostic,
                ],
            )
            .map_err(open_err)?;
            let completed = i64::from(matches!(record.status, JobRunStatus::Succeeded));
            let ft = i64::try_from(lease.fencing_token).map_err(open_err)?;
            conn.execute(
                "UPDATE sdk_job_leases
                 SET completed = ?1, lease_until_ms = 0
                 WHERE job_key = ?2 AND org_id = ?3 AND run_key = ?4 AND fencing_token = ?5",
                params![completed, lease.job_key, lease.org_id, lease.run_key, ft],
            )
            .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
            Ok(())
        })
    }
}
