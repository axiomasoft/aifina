//! The pinned SDK checks its default worker name even for a branded WorkerPool.
//! Keep its receipts, cursors and chunk limits, binding batches to our login role.
use crate::{
    PgStoreError, TenantPrologueCtx, WorkerPool, begin_write_tx, pool_factory::aifina_pg_roles,
    tenant_tx::map_sqlx_error,
};
pub use erp_sdk_store_pg::outbox::*;
use aifina_ports::OutboxEvent;
use sqlx::PgConnection;

/// Insert on the caller's worker transaction and return the number of chunks.
pub async fn batch_insert_outbox_chunked(
    conn: &mut PgConnection,
    events: &[OutboxEvent],
) -> Result<usize, PgStoreError> {
    let worker = aifina_pg_roles().worker_role;
    let (login, role): (String, String) =
        sqlx::query_as("SELECT session_user::text, current_user::text")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| map_sqlx_error(e, "sys_outbox"))?;
    if login == role && role == crate::PoolProfile::BackgroundWorker.expected_role() {
        return erp_sdk_store_pg::outbox::batch_insert_outbox_chunked(conn, events).await;
    }
    if login != worker || role != worker {
        return Err(PgStoreError::InvalidPoolRole(format!(
            "batch_insert_outbox_chunked requires isolated `{worker}` pool"
        )));
    }

    let mut count = 0;
    for batch in events.chunks(t07_safe_chunk_rows(7)) {
        sqlx::query(
            "INSERT INTO public.sys_outbox
                (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
             SELECT id, org, topic, payload, 'PENDING', at_ms, at_ms
             FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::bigint[])
             AS batch(id, org, topic, payload, at_ms)",
        )
        .bind(
            batch
                .iter()
                .map(|e| e.event_id.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(batch.iter().map(|e| e.org_id.as_str()).collect::<Vec<_>>())
        .bind(batch.iter().map(|e| e.topic.as_str()).collect::<Vec<_>>())
        .bind(
            batch
                .iter()
                .map(|e| e.payload_jcs.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(
            batch
                .iter()
                .map(|e| e.occurred_at_utc_ms)
                .collect::<Vec<_>>(),
        )
        .execute(&mut *conn)
        .await
        .map_err(|e| map_sqlx_error(e, "sys_outbox"))?;
        count += 1;
    }
    Ok(count)
}

/// Commit the entire batch under one tenant and placement fence.
pub async fn batch_insert_outbox_chunked_on_worker(
    worker_pool: &WorkerPool,
    prologue: &TenantPrologueCtx,
    events: &[OutboxEvent],
) -> Result<usize, PgStoreError> {
    let mut tx = begin_write_tx(worker_pool.pool(), prologue).await?;
    let chunks = batch_insert_outbox_chunked(tx.conn(), events).await?;
    tx.commit().await?;
    Ok(chunks)
}
