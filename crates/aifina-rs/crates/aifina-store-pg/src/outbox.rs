//! PG 19 T14 (`ON CONFLICT DO SELECT FOR UPDATE`) idempotency store (`cmd_receipt`),
//! TX1/TX2 unit-of-work co-commit (`OutboxPort` + business effects + receipt completion on one
//! connection), `sea-query = 1.0.2` dynamic queries, and `t07_safe_chunk_rows` batching.

use std::sync::Arc;

use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, OutboxEvent, OutboxPort};
use sea_query::{Alias, Cond, Expr, ExprTrait, Iden, Order, PostgresQueryBuilder, Query};
use sea_query_sqlx::SqlxBinder;
use sqlx::pool::PoolConnection;
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Postgres, Row};
use tokio::sync::Mutex;

use crate::pool_factory::{PgStoreError, WorkerPool};
use crate::tenant_tx::{
    TenantPrologueCtx, begin_write_tx, capture_post_commit_wal_lsn_on_conn_impl, map_sqlx_error,
};

/// T07 safe chunk size (`<= 500` rows AND `<= 16_000` bind parameters across SQLite & PG 19).
#[inline]
#[must_use]
pub const fn t07_safe_chunk_rows(cols_per_row: usize) -> usize {
    assert!(cols_per_row > 0, "cols_per_row must be > 0");
    const HARD_ROW_CAP: usize = 500;
    const SAFE_PARAM_BUDGET: usize = 16_000;
    let by_params = SAFE_PARAM_BUDGET / cols_per_row;
    if by_params == 0 {
        1
    } else if by_params < HARD_ROW_CAP {
        by_params
    } else {
        HARD_ROW_CAP
    }
}

/// Result of PG 19 T14 `claim_cmd_receipt_pg19`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimReceiptPg19Outcome {
    /// `true` when inserted fresh; `false` on conflict (`OLD.idempotency_key IS NULL` is false).
    pub is_new: bool,
    /// Receipt ULID (`cmd_...`).
    pub cmd_receipt_id: String,
    /// Stored status (`IN_PROGRESS`, `COMMITTING`, `AMBIGUOUS`, `COMPLETED`).
    pub status: String,
    /// Stored SHA-256 hex digest.
    pub payload_sha256: String,
    /// Stored lease token.
    pub lease_token: Option<String>,
    /// Stored lease expiry (Unix epoch seconds).
    pub lease_until_epoch_secs: Option<i64>,
    /// Stored HTTP status code when completed.
    pub status_code: Option<i32>,
    /// Stored canonical JCS result JSON string when completed.
    pub result_json: Option<String>,
    /// Persisted post-commit WAL LSN watermark (`pg_lsn` text) recorded after TX2 commit.
    pub commit_wal_lsn: Option<String>,
}

/// High-level TX1 claim outcome compatible with the 9-barrier TX1/TX2 lease protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotentClaimOutcome {
    /// Fresh `IN_PROGRESS` lease acquired.
    ClaimedFresh {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Unique CAS lease token.
        lease_token: String,
    },
    /// Expired `IN_PROGRESS` lease atomically taken over with a rotated `lease_token`.
    StolenExpired {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Newly rotated CAS lease token.
        lease_token: String,
    },
    /// Receipt was already `COMPLETED` with identical fingerprint — replay stored response byte-for-byte.
    AlreadyCompleted {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Original HTTP status code.
        status_code: i32,
        /// Exact stored canonical result JSON string.
        cached_response_jcs: String,
        /// Persisted post-commit WAL LSN watermark (`pg_lsn` text), if already recorded.
        commit_wal_lsn: Option<String>,
    },
    /// Another worker holds an active non-expired lease (or ambiguous post-dispatch state).
    AlreadyInProgress,
}

/// Read-only Barrier 6 idempotency probe against PostgreSQL `public.cmd_receipt`.
///
/// Returns `Ok(None)` if no receipt exists yet, `Err(PgStoreError::IdempotencyPayloadMismatch)`
/// if the key was reused with a different `{b,m,o,p,q,r}` fingerprint, or `Ok(Some(...))`
/// with the stored receipt record.
pub async fn probe_cmd_receipt_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    payload_sha256: &str,
) -> Result<Option<ClaimReceiptPg19Outcome>, PgStoreError> {
    let row = sqlx::query(
        "SELECT id, command_type, status, payload_sha256, lease_token,
                lease_until_epoch_secs, status_code::INTEGER AS status_code, result_json, commit_wal_lsn
         FROM public.cmd_receipt
         WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(row) = row else {
        return Ok(None);
    };
    let stored_hash: String = row.get("payload_sha256");
    if stored_hash != payload_sha256 {
        return Err(PgStoreError::IdempotencyPayloadMismatch);
    }

    Ok(Some(ClaimReceiptPg19Outcome {
        is_new: false,
        cmd_receipt_id: row.get("id"),
        status: row.get("status"),
        payload_sha256: stored_hash,
        lease_token: row.get("lease_token"),
        lease_until_epoch_secs: row.get("lease_until_epoch_secs"),
        status_code: row.get("status_code"),
        result_json: row.get("result_json"),
        commit_wal_lsn: row.get("commit_wal_lsn"),
    }))
}

/// Releases an `IN_PROGRESS` TX1 lease on pre-dispatch failure by expiring its lease window
/// immediately (`lease_until_epoch_secs = 0`) while strictly refusing to modify `COMMITTING`,
/// `AMBIGUOUS`, or `COMPLETED` receipts.
pub async fn release_cmd_receipt_lease_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET lease_until_epoch_secs = 0, updated_at = $4
         WHERE org_id = $1
           AND idempotency_key = $2
           AND lease_token = $3
           AND status = 'IN_PROGRESS'",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}

/// Acquires the exclusive TX2 `COMMITTING` lock (`IN_PROGRESS -> COMMITTING`) matching
/// `expected_lease_token` before invoking external non-transactional side effects (such as
/// streaming artifact custody uploads).
pub async fn begin_commit_cmd_receipt_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<String, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'COMMITTING', updated_at = $4
         WHERE org_id = $1
           AND idempotency_key = $2
           AND lease_token = $3
           AND status = 'IN_PROGRESS'
         RETURNING id",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(r) = row else {
        return Err(PgStoreError::IdempotencyRevisionMismatch(format!(
            "TX2 begin_commit CAS failed for ({org_id}, {idempotency_key}): lease_token rotated or missing"
        )));
    };
    Ok(r.get("id"))
}

/// PG 19 native T14 (`ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE`).
///
/// Same-fingerprint conflicts return the locked row (`is_new = false`); payload hash
/// mismatches return `Err(PgStoreError::IdempotencyPayloadMismatch)` (`409`).
#[allow(clippy::too_many_arguments)]
pub async fn claim_cmd_receipt_pg19(
    conn: &mut PgConnection,
    receipt_id: &str,
    org_id: &str,
    command_type: &str,
    idempotency_key: &str,
    payload_sha256: &str,
    lease_token: &str,
    lease_until_epoch_secs: i64,
) -> Result<ClaimReceiptPg19Outcome, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "INSERT INTO public.cmd_receipt
             (id, org_id, command_type, idempotency_key, payload_sha256,
              status, lease_token, lease_until_epoch_secs, result_json, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, 'IN_PROGRESS', $6, $7, NULL, $8, $8)
         ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE
         RETURNING id, command_type, status, payload_sha256, lease_token,
                   lease_until_epoch_secs, status_code::INTEGER AS status_code, result_json, commit_wal_lsn,
                   (OLD.idempotency_key IS NULL) AS is_new;",
    )
    .bind(receipt_id)
    .bind(org_id)
    .bind(command_type)
    .bind(idempotency_key)
    .bind(payload_sha256)
    .bind(lease_token)
    .bind(lease_until_epoch_secs)
    .bind(now_ms)
    .fetch_one(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let is_new: bool = row.get("is_new");
    let stored_hash: String = row.get("payload_sha256");
    if !is_new && stored_hash != payload_sha256 {
        return Err(PgStoreError::IdempotencyPayloadMismatch);
    }

    Ok(ClaimReceiptPg19Outcome {
        is_new,
        cmd_receipt_id: row.get("id"),
        status: row.get("status"),
        payload_sha256: stored_hash,
        lease_token: row.get("lease_token"),
        lease_until_epoch_secs: row.get("lease_until_epoch_secs"),
        status_code: row.get("status_code"),
        result_json: row.get("result_json"),
        commit_wal_lsn: row.get("commit_wal_lsn"),
    })
}

/// TX1 claim / expired-lease takeover using PG 19 T14 `DO SELECT FOR UPDATE` inside `conn`.
pub async fn claim_idempotency_lease_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    command_type: &str,
    idempotency_key: &str,
    payload_sha256: &str,
    now_epoch_secs: i64,
    lease_ttl_secs: i64,
) -> Result<IdempotentClaimOutcome, PgStoreError> {
    let candidate_id = CommandReceiptId::generate().to_string();
    let candidate_lease = CommandReceiptId::generate().to_string();
    let lease_until = now_epoch_secs + Ord::max(lease_ttl_secs, 1);

    let outcome = claim_cmd_receipt_pg19(
        conn,
        &candidate_id,
        org_id,
        command_type,
        idempotency_key,
        payload_sha256,
        &candidate_lease,
        lease_until,
    )
    .await?;

    if outcome.is_new {
        return Ok(IdempotentClaimOutcome::ClaimedFresh {
            cmd_receipt_id: outcome.cmd_receipt_id,
            lease_token: candidate_lease,
        });
    }

    match outcome.status.as_str() {
        "COMPLETED" => Ok(IdempotentClaimOutcome::AlreadyCompleted {
            cmd_receipt_id: outcome.cmd_receipt_id,
            status_code: outcome.status_code.unwrap_or(200),
            cached_response_jcs: outcome.result_json.unwrap_or_else(|| "{}".to_owned()),
            commit_wal_lsn: outcome.commit_wal_lsn,
        }),
        "IN_PROGRESS" => {
            let stored_until = outcome.lease_until_epoch_secs.unwrap_or(i64::MAX);
            if now_epoch_secs < stored_until {
                return Ok(IdempotentClaimOutcome::AlreadyInProgress);
            }
            let new_lease = CommandReceiptId::generate().to_string();
            let new_until = now_epoch_secs + Ord::max(lease_ttl_secs, 1);
            let now_ms = jiff::Timestamp::now().as_millisecond();
            sqlx::query(
                "UPDATE public.cmd_receipt
                 SET lease_token = $1, lease_until_epoch_secs = $2, updated_at = $5
                 WHERE org_id = $3 AND idempotency_key = $4 AND status = 'IN_PROGRESS'",
            )
            .bind(&new_lease)
            .bind(new_until)
            .bind(org_id)
            .bind(idempotency_key)
            .bind(now_ms)
            .execute(&mut *conn)
            .await
            .map_err(|e| map_sqlx_error(e, org_id))?;

            Ok(IdempotentClaimOutcome::StolenExpired {
                cmd_receipt_id: outcome.cmd_receipt_id,
                lease_token: new_lease,
            })
        }
        _ => Ok(IdempotentClaimOutcome::AlreadyInProgress),
    }
}

/// TX2 CAS verification & receipt completion on the same transaction connection.
pub async fn complete_cmd_receipt_cas_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
    status_code: i32,
    result_jcs: &str,
) -> Result<String, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'COMPLETED',
             status_code = $1,
             result_json = $2,
             updated_at = $6
         WHERE org_id = $3
           AND idempotency_key = $4
           AND lease_token = $5
           AND status IN ('IN_PROGRESS', 'COMMITTING')
         RETURNING id",
    )
    .bind(status_code)
    .bind(result_jcs)
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(r) = row else {
        return Err(PgStoreError::IdempotencyRevisionMismatch(format!(
            "TX2 CAS failed for ({org_id}, {idempotency_key}): lease_token rotated or missing"
        )));
    };
    Ok(r.get("id"))
}

/// Persists a verified post-commit WAL LSN watermark onto an already-`COMPLETED` `cmd_receipt`
/// row (monotonic/idempotent: only populates `commit_wal_lsn` when `NULL`).
pub async fn record_cmd_receipt_wal_lsn_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    commit_wal_lsn: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET commit_wal_lsn = $1, updated_at = $4
         WHERE org_id = $2
           AND idempotency_key = $3
           AND status = 'COMPLETED'
           AND commit_wal_lsn IS NULL",
    )
    .bind(commit_wal_lsn)
    .bind(org_id)
    .bind(idempotency_key)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}

/// Transitions an `IN_PROGRESS` / `COMMITTING` claim to `AMBIGUOUS` when post-dispatch
/// processing is aborted or fails outside the TX2 rollback boundary.
pub async fn mark_cmd_receipt_ambiguous_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'AMBIGUOUS', updated_at = $4
         WHERE org_id = $1 AND idempotency_key = $2 AND lease_token = $3
           AND status IN ('IN_PROGRESS', 'COMMITTING')",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}

/// Appends an immutable [`OutboxEvent`] onto an active transaction connection (`sys_outbox`).
pub async fn enqueue_outbox_event_on_conn(
    conn: &mut PgConnection,
    event: &OutboxEvent,
) -> Result<(), PgStoreError> {
    sqlx::query(
        "INSERT INTO public.sys_outbox
             (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
         VALUES ($1, $2, $3, $4, 'PENDING', $5, $6)",
    )
    .bind(event.event_id.as_str())
    .bind(event.org_id.as_str())
    .bind(&event.topic)
    .bind(&event.payload_jcs)
    .bind(event.occurred_at_utc_ms)
    .bind(event.occurred_at_utc_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, event.org_id.as_str()))?;
    Ok(())
}

/// Active single-connection PG unit of work coordinating business effects, [`OutboxPort`],
/// and `cmd_receipt` TX2 CAS completion in one atomic PostgreSQL transaction.
pub struct PgCommandUnitOfWork {
    conn: Arc<Mutex<Option<PoolConnection<Postgres>>>>,
    org_id: String,
    committed: bool,
}

impl PgCommandUnitOfWork {
    /// Opens a write transaction on one pooled connection with 8-GUC prologue,
    /// `pg_advisory_xact_lock_shared`, and `axioma.assert_write_admission`.
    pub async fn begin_write(
        pool: &PgPool,
        prologue: &TenantPrologueCtx,
    ) -> Result<Self, PgStoreError> {
        prologue.validate()?;
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        sqlx::query("BEGIN")
            .execute(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        let init_res: Result<(), PgStoreError> = async {
            sqlx::query("SET LOCAL statement_timeout = '15000ms'")
                .execute(&mut *conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            let read_sens = if prologue.read_sensitive {
                "true"
            } else {
                "false"
            };
            let sandbox = if prologue.sandbox { "true" } else { "false" };
            let epoch_s = prologue.placement_epoch.to_string();

            sqlx::query(
                "SELECT
                    set_config('axioma.tenant_id',             $1, true),
                    set_config('axioma.org_id',                $2, true),
                    set_config('axioma.actor_id',              $3, true),
                    set_config('axioma.active_persona',        $4, true),
                    set_config('axioma.visible_direction_ids', $5, true),
                    set_config('axioma.read_sensitive',        $6, true),
                    set_config('axioma.sandbox',               $7, true),
                    set_config('axioma.placement_epoch',       $8, true)",
            )
            .bind(&prologue.tenant_id)
            .bind(&prologue.org_id)
            .bind(&prologue.actor_id)
            .bind(&prologue.active_persona)
            .bind(&prologue.visible_direction_ids)
            .bind(read_sens)
            .bind(sandbox)
            .bind(epoch_s)
            .execute(&mut *conn)
            .await
            .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &prologue.org_id))?;

            sqlx::query("SELECT axioma.assert_write_admission($1)")
                .bind(&prologue.org_id)
                .execute(&mut *conn)
                .await
                .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &prologue.org_id))?;

            Ok(())
        }
        .await;

        if let Err(err) = init_res {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            return Err(err);
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(Some(conn))),
            org_id: prologue.org_id.clone(),
            committed: false,
        })
    }

    /// Returns an [`OutboxPort`] handle bound directly to this unit-of-work transaction connection.
    #[must_use]
    pub fn bound_outbox(&self) -> PgBoundOutbox {
        PgBoundOutbox {
            conn: Arc::clone(&self.conn),
        }
    }

    /// Runs arbitrary SQL mutations on the unit-of-work transaction connection.
    pub async fn execute_on_tx<F, T>(&self, op: F) -> Result<T, PgStoreError>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> BoxFuture<'c, Result<T, PgStoreError>>,
    {
        let mut guard = self.conn.lock().await;
        let Some(conn) = guard.as_mut() else {
            return Err(PgStoreError::Backend(
                "unit-of-work transaction already closed".to_owned(),
            ));
        };
        op(&mut *conn).await
    }

    /// Verifies `lease_token` ownership, completes `cmd_receipt`, commits the single PG
    /// transaction (business effects + outbox + receipt), and captures the post-commit WAL LSN.
    pub async fn commit_with_receipt_cas(
        mut self,
        idempotency_key: &str,
        expected_lease_token: &str,
        status_code: i32,
        result_jcs: &str,
    ) -> Result<(String, String), PgStoreError> {
        let mut guard = self.conn.lock().await;
        let Some(mut conn) = guard.take() else {
            return Err(PgStoreError::Backend(
                "unit-of-work transaction already closed".to_owned(),
            ));
        };

        let receipt_res = complete_cmd_receipt_cas_pg19(
            &mut conn,
            &self.org_id,
            idempotency_key,
            expected_lease_token,
            status_code,
            result_jcs,
        )
        .await;

        let receipt_id = match receipt_res {
            Ok(id) => id,
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };

        if let Err(err) = sqlx::query("COMMIT").execute(&mut *conn).await {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            return Err(crate::tenant_tx::map_sqlx_error(err, &self.org_id));
        }

        self.committed = true;
        let post_commit_lsn = capture_post_commit_wal_lsn_on_conn_impl(&mut conn).await?;
        Ok((receipt_id, post_commit_lsn))
    }

    /// Explicitly rolls back the unit of work (business writes + outbox + receipt update).
    pub async fn rollback(mut self) -> Result<(), PgStoreError> {
        let mut guard = self.conn.lock().await;
        self.committed = true;
        if let Some(mut conn) = guard.take() {
            sqlx::query("ROLLBACK")
                .execute(&mut *conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for PgCommandUnitOfWork {
    fn drop(&mut self) {
        if !self.committed
            && let Ok(mut guard) = self.conn.try_lock()
            && let Some(conn) = guard.take()
        {
            // Dropping an uncommitted PoolConnection whose transaction was open:
            // close() terminates the backend cleanly instead of returning a dirty connection.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                drop(handle.spawn(async move {
                    let _ = conn.close().await;
                }));
            }
        }
    }
}

/// [`OutboxPort`] implementation bound to a [`PgCommandUnitOfWork`] connection.
///
/// Guarantees that `OutboxPort::enqueue_event(&ctx, event)` writes into `public.sys_outbox`
/// inside the exact same PostgreSQL transaction as business effects and `cmd_receipt` completion.
#[derive(Clone)]
pub struct PgBoundOutbox {
    conn: Arc<Mutex<Option<PoolConnection<Postgres>>>>,
}

impl OutboxPort for PgBoundOutbox {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if event.org_id != ctx.org_id {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    "outbox event org_id does not match TenantCtx.org_id",
                ));
            }
            let mut guard = self.conn.lock().await;
            let Some(conn) = guard.as_mut() else {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "outbox transaction already closed",
                ));
            };
            enqueue_outbox_event_on_conn(&mut *conn, &event)
                .await
                .map_err(|e| e.to_problem_details())
        })
    }
}

/// Standalone [`OutboxPort`] adapter opening an isolated 8-GUC transaction on `pool`
/// when invoked outside an explicit [`PgCommandUnitOfWork`].
#[derive(Clone)]
pub struct PgOutboxStore {
    pool: PgPool,
}

impl PgOutboxStore {
    /// Creates a new [`PgOutboxStore`].
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl OutboxPort for PgOutboxStore {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if event.org_id != ctx.org_id {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    "outbox event org_id does not match TenantCtx.org_id",
                ));
            }
            let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)
                .map_err(|e| e.to_problem_details())?;
            let uow = PgCommandUnitOfWork::begin_write(&self.pool, &prologue)
                .await
                .map_err(|e| e.to_problem_details())?;
            uow.bound_outbox().enqueue_event(ctx, event).await?;
            let mut mut_uow = uow;
            mut_uow.committed = true;
            let mut guard = mut_uow.conn.lock().await;
            if let Some(mut conn) = guard.take() {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()).to_problem_details())?;
            }
            Ok(())
        })
    }
}

#[derive(Iden)]
enum SysOutbox {
    Table,
    EventId,
    OrgId,
    Topic,
    PayloadJcs,
    Status,
    OccurredAtMs,
    CreatedAtMs,
    TxXid,
}

/// Commit-visibility-safe keyset cursor for [`list_pending_outbox_with_cursor`] and
/// [`list_pending_outbox_dynamic`] (`(tx_xid, event_id)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxCursor {
    /// PostgreSQL 64-bit inserting transaction ID (`xid8` decimal text).
    pub tx_xid: String,
    /// Monotonic event ULID tie-breaker within the same transaction.
    pub event_id: String,
}

impl OutboxCursor {
    /// Encodes this cursor as `"<tx_xid>:<event_id>"` for opaque cursor transport.
    #[must_use]
    pub fn encode(&self) -> String {
        format!("{}:{}", self.tx_xid, self.event_id)
    }

    /// Parses an encoded `"<tx_xid>:<event_id>"` cursor string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let (xid, ev) = raw.split_once(':')?;
        if xid.is_empty() || !xid.bytes().all(|b| b.is_ascii_digit()) || ev.is_empty() {
            return None;
        }
        Some(Self {
            tx_xid: xid.to_owned(),
            event_id: ev.to_owned(),
        })
    }
}

/// Dynamic keyset-paginated outbox reader built with `sea-query = 1.0.2`, PG snapshot-visibility
/// barrier (`tx_xid < pg_snapshot_xmin(pg_current_snapshot())`), and commit-safe
/// `(tx_xid ASC, event_id ASC)` tie-break (`LIMIT <= 500`).
///
/// Guarantees that concurrent late-committing transactions (even with smaller pre-allocated
/// `event_id`s) are NEVER skipped by outbox polling.
pub async fn list_pending_outbox_with_cursor(
    conn: &mut PgConnection,
    org_id: &str,
    topic_filter: Option<&str>,
    after_cursor: Option<&OutboxCursor>,
    limit: u64,
) -> Result<(Vec<(String, String)>, Option<OutboxCursor>), PgStoreError> {
    let mut q = Query::select();
    q.columns([SysOutbox::EventId, SysOutbox::PayloadJcs])
        .expr(Expr::col(SysOutbox::TxXid).cast_as(Alias::new("text")))
        .from(SysOutbox::Table)
        .and_where(Expr::col(SysOutbox::OrgId).eq(org_id))
        .and_where(Expr::col(SysOutbox::Status).eq("PENDING"))
        // Safe PG visibility watermark: hold back rows whose tx_xid >= oldest active xid so
        // an in-flight concurrent transaction holding an earlier xid can never be skipped.
        .and_where(
            Expr::col(SysOutbox::TxXid).lt(Expr::cust("pg_snapshot_xmin(pg_current_snapshot())")),
        );

    if let Some(topic) = topic_filter {
        q.and_where(Expr::col(SysOutbox::Topic).eq(topic));
    }
    if let Some(cursor) = after_cursor {
        let xid_expr = Expr::val(cursor.tx_xid.clone()).cast_as(Alias::new("xid8"));
        q.cond_where(
            Cond::any()
                .add(Expr::col(SysOutbox::TxXid).gt(xid_expr.clone()))
                .add(
                    Cond::all()
                        .add(Expr::col(SysOutbox::TxXid).eq(xid_expr))
                        .add(Expr::col(SysOutbox::EventId).gt(cursor.event_id.as_str())),
                ),
        );
    }
    q.order_by(SysOutbox::TxXid, Order::Asc)
        .order_by(SysOutbox::EventId, Order::Asc)
        .limit(limit.clamp(1, 500));

    let (sql, values) = q.build_sqlx(PostgresQueryBuilder);
    let rows = sqlx::query_with(AssertSqlSafe(sql), values)
        .fetch_all(conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let mut next_cursor = None;
    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let event_id: String = r.get(0);
        let payload_jcs: String = r.get(1);
        let tx_xid: String = r.get(2);
        next_cursor = Some(OutboxCursor {
            tx_xid,
            event_id: event_id.clone(),
        });
        items.push((event_id, payload_jcs));
    }
    Ok((items, next_cursor))
}

/// Dynamic keyset-paginated outbox reader built with `sea-query = 1.0.2`, snapshot-visibility
/// barrier (`tx_xid < pg_snapshot_xmin(pg_current_snapshot())`), and `(tx_xid ASC, event_id ASC)`
/// ordering (`LIMIT <= 500`).
///
/// Accepts either an encoded [`OutboxCursor`] (`"<tx_xid>:<event_id>"`) or a plain `event_id`
/// (resolving its `tx_xid` from `public.sys_outbox` automatically so late-committing concurrent
/// transactions are never skipped).
pub async fn list_pending_outbox_dynamic(
    conn: &mut PgConnection,
    org_id: &str,
    topic_filter: Option<&str>,
    after_event_id: Option<&str>,
    limit: u64,
) -> Result<Vec<(String, String)>, PgStoreError> {
    if let Some(raw_cursor) = after_event_id {
        if let Some(parsed) = OutboxCursor::parse(raw_cursor) {
            let (items, _) =
                list_pending_outbox_with_cursor(conn, org_id, topic_filter, Some(&parsed), limit)
                    .await?;
            return Ok(items);
        }

        let resolved_xid: Option<String> = sqlx::query_scalar(
            "SELECT tx_xid::text FROM public.sys_outbox WHERE org_id = $1 AND event_id = $2",
        )
        .bind(org_id)
        .bind(raw_cursor)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        if let Some(tx_xid) = resolved_xid {
            let cursor = OutboxCursor {
                tx_xid,
                event_id: raw_cursor.to_owned(),
            };
            let (items, _) =
                list_pending_outbox_with_cursor(conn, org_id, topic_filter, Some(&cursor), limit)
                    .await?;
            return Ok(items);
        }

        // Fallback when caller supplied a synthetic event_id not present in sys_outbox:
        // still enforce the snapshot visibility barrier and deterministic ordering.
        let mut q = Query::select();
        q.columns([SysOutbox::EventId, SysOutbox::PayloadJcs])
            .from(SysOutbox::Table)
            .and_where(Expr::col(SysOutbox::OrgId).eq(org_id))
            .and_where(Expr::col(SysOutbox::Status).eq("PENDING"))
            .and_where(
                Expr::col(SysOutbox::TxXid)
                    .lt(Expr::cust("pg_snapshot_xmin(pg_current_snapshot())")),
            )
            .and_where(Expr::col(SysOutbox::EventId).gt(raw_cursor));
        if let Some(topic) = topic_filter {
            q.and_where(Expr::col(SysOutbox::Topic).eq(topic));
        }
        q.order_by(SysOutbox::TxXid, Order::Asc)
            .order_by(SysOutbox::EventId, Order::Asc)
            .limit(limit.clamp(1, 500));

        let (sql, values) = q.build_sqlx(PostgresQueryBuilder);
        let rows = sqlx::query_with(AssertSqlSafe(sql), values)
            .fetch_all(conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        return Ok(rows
            .into_iter()
            .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
            .collect());
    }

    let (items, _) =
        list_pending_outbox_with_cursor(conn, org_id, topic_filter, None, limit).await?;
    Ok(items)
}

/// Inserts a batch of [`OutboxEvent`]s using `sea-query = 1.0.2` in T07-safe chunks
/// (`<= 500` rows AND `<= 16_000` bind parameters).
///
/// Enforces worker isolation fail-closed: rejects any connection whose active role is not
/// `aifina_worker` so batch workloads can never consume `aifina_runtime` OLTP capacity.
pub async fn batch_insert_outbox_chunked(
    conn: &mut PgConnection,
    events: &[OutboxEvent],
) -> Result<usize, PgStoreError> {
    let current_user: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if current_user != crate::pool_factory::PoolProfile::BackgroundWorker.expected_role() {
        return Err(PgStoreError::InvalidPoolRole(format!(
            "batch_insert_outbox_chunked requires isolated `aifina_worker` pool, got `{current_user}`"
        )));
    }
    if events.is_empty() {
        return Ok(0);
    }
    const COLS_PER_ROW: usize = 7;
    let chunk_size = t07_safe_chunk_rows(COLS_PER_ROW);
    let mut chunks_executed = 0usize;

    for chunk in events.chunks(chunk_size) {
        let mut insert = Query::insert();
        insert.into_table(SysOutbox::Table).columns([
            SysOutbox::EventId,
            SysOutbox::OrgId,
            SysOutbox::Topic,
            SysOutbox::PayloadJcs,
            SysOutbox::Status,
            SysOutbox::OccurredAtMs,
            SysOutbox::CreatedAtMs,
        ]);
        for ev in chunk {
            insert.values_panic([
                ev.event_id.as_str().into(),
                ev.org_id.as_str().into(),
                ev.topic.as_str().into(),
                ev.payload_jcs.as_str().into(),
                "PENDING".into(),
                ev.occurred_at_utc_ms.into(),
                ev.occurred_at_utc_ms.into(),
            ]);
        }
        let (sql, values) = insert.build_sqlx(PostgresQueryBuilder);
        sqlx::query_with(AssertSqlSafe(sql), values)
            .execute(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        chunks_executed += 1;
    }

    Ok(chunks_executed)
}

/// Executes a T07-chunked outbox batch strictly on an isolated [`WorkerPool`] (`aifina_worker`)
/// inside a fenced write [`TenantTx`](crate::TenantTx).
pub async fn batch_insert_outbox_chunked_on_worker(
    worker_pool: &WorkerPool,
    prologue: &TenantPrologueCtx,
    events: &[OutboxEvent],
) -> Result<usize, PgStoreError> {
    let mut tx = begin_write_tx(worker_pool.pool(), prologue).await?;
    match batch_insert_outbox_chunked(tx.conn(), events).await {
        Ok(chunks) => {
            tx.commit().await?;
            Ok(chunks)
        }
        Err(err) => {
            let _ = tx.rollback().await;
            Err(err)
        }
    }
}
