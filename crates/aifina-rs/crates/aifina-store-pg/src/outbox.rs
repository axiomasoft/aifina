//! PG 19 T14 (`ON CONFLICT DO SELECT FOR UPDATE`) idempotency store (`cmd_receipt`),
//! TX1/TX2 unit-of-work co-commit (`OutboxPort` + business effects + receipt completion on one
//! connection), `sea-query = 1.0.2` dynamic queries, and `t07_safe_chunk_rows` batching.

mod receipt;
pub use receipt::ClaimReceiptPg19Outcome;
pub use receipt::IdempotentClaimOutcome;
pub use receipt::begin_commit_cmd_receipt_pg19;
pub use receipt::claim_cmd_receipt_pg19;
pub use receipt::claim_idempotency_lease_pg19;
pub use receipt::complete_cmd_receipt_cas_pg19;
pub use receipt::mark_cmd_receipt_ambiguous_pg19;
pub use receipt::probe_cmd_receipt_pg19;
pub use receipt::record_cmd_receipt_wal_lsn_pg19;
pub use receipt::release_cmd_receipt_lease_pg19;
mod unit_of_work;
pub use unit_of_work::PgBoundOutbox;
pub use unit_of_work::PgCommandUnitOfWork;
pub use unit_of_work::PgOutboxStore;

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

/// Returns the number of `INSERT` chunks executed (not the number of rows).
///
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
