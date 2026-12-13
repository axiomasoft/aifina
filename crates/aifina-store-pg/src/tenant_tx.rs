//! `TenantTx` facade over [`axioma_store_pg::tenant_tx`], preserving AiFina's task-local
//! `DOCUMENT_PERIOD` lock-periods hook on write transactions.

pub use axioma_store_pg::tenant_tx::{
    APPLY_MODULE_EPOCHS_LOCAL_SQL, ERR_PLG_MODULE_EPOCH_STALE, MAX_OLTP_STATEMENT_TIMEOUT_MS,
    MIN_OLTP_STATEMENT_TIMEOUT_MS, MODULE_EPOCHS_GUC, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, apply_module_epochs_guc, begin_read_tx, begin_read_tx_on_conn,
    begin_read_tx_with_timeout, canonicalize_active_persona, capture_post_commit_wal_lsn,
    current_authz_valid_until_ms, dual_db_sql, encode_module_epochs_jcs, map_module_epoch_error,
    map_sqlx_error, module_epoch, t07_safe_chunk_rows, with_authz_valid_until_ms,
};

use sqlx::PgPool;

use crate::pool_factory::PgStoreError;

tokio::task_local! {
    pub(crate) static DOCUMENT_PERIOD: Option<aifina_core::BusinessDate>;
}

/// Opens a write transaction with 1-RTT 8-GUC prologue (`$9 = true`, shared `org:` lock) followed
/// by AiFina's period-lock check (when scoped) and `axioma.assert_write_admission(org_id)`.
pub async fn begin_write_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'a>, PgStoreError> {
    begin_write_tx_with_timeout(pool, ctx, MAX_OLTP_STATEMENT_TIMEOUT_MS).await
}

/// Opens a fenced write transaction with an explicit OLTP `statement_timeout_ms` (clamped `<= 15_000 ms`).
pub async fn begin_write_tx_with_timeout<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
    statement_timeout_ms: u32,
) -> Result<TenantTx<'a>, PgStoreError> {
    let prologue =
        TenantTxPrologue::write(ctx.clone()).with_statement_timeout_ms(statement_timeout_ms);
    let mut tenant_tx = TenantTx::begin(pool, prologue).await?;
    if let Ok(Some(period)) = DOCUMENT_PERIOD.try_with(|day| *day) {
        use aifina_store_sqlite::adapters::hitl::lock_periods;
        let mut db = crate::adapters::tax::transaction::Transaction(tenant_tx.conn());
        lock_periods(&mut db, &ctx.org_id, period, true)
            .await
            .map_err(PgStoreError::Metadata)?;
    }
    // Sandbox writes still take all placement, authority and epoch fences. Statement
    // guards admit only the Studio branch and its scoped receipts and events.
    let admission = if ctx.sandbox {
        sqlx::query("SELECT axioma.assert_placement_admission($1)")
            .bind(&ctx.org_id)
            .execute(tenant_tx.conn())
            .await
            .map(|_| ())
            .map_err(|e| map_sqlx_error(e, &ctx.org_id))
    } else {
        tenant_tx.assert_write_admission().await
    };
    if let Err(err) = admission {
        let _ = tenant_tx.rollback().await;
        return Err(err);
    }
    Ok(tenant_tx)
}
