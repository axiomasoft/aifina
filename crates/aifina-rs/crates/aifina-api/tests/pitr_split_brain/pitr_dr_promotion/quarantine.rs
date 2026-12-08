use super::*;

pub(super) async fn assert_protected_writer_state(
    rw_pool: &sqlx::PgPool,
    worker_pool: &aifina_store_pg::WorkerPool,
    ctx: &TenantCtx,
    org: &OrgId,
    origin_lin: &str,
    now_ms: i64,
) -> Result<(), String> {
    // Blocker 6 regression: ordinary DB roles (`aifina_runtime` AND `aifina_worker`) MUST NOT be
    // able to clear quarantine via direct UPDATE, promote_runtime_lineage_dr, or quarantine helper!
    for (role_label, pool_ref) in [
        ("aifina_runtime", rw_pool),
        ("aifina_worker", worker_pool.pool()),
    ] {
        let mut rtx = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let direct_upd = sqlx::query(
            "UPDATE public.sys_runtime_lineage SET fenced_read_only = FALSE, reconciliation_status = 'CLEAN' WHERE org_id = $1",
        )
        .bind(org.as_str())
        .execute(rtx.conn())
        .await;
        assert!(
            direct_upd.is_err(),
            "{role_label} MUST NOT have UPDATE privilege on sys_runtime_lineage (Blocker 6)"
        );
        let _ = rtx.rollback().await;

        let mut rtx2 = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let priv_fn = sqlx::query(
            "SELECT axioma.promote_runtime_lineage_dr($1, $2, 99, 5, '{}', repeat('a', 128), $3)",
        )
        .bind(org.as_str())
        .bind(origin_lin)
        .bind(now_ms)
        .execute(rtx2.conn())
        .await;
        assert!(
            priv_fn.is_err(),
            "{role_label} MUST NOT be allowed to execute promote_runtime_lineage_dr (Blocker 6)"
        );
        let _ = rtx2.rollback().await;

        let mut rtx3 = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let clean_q = sqlx::query("SELECT axioma.quarantine_runtime_lineage($1, 'CLEAN', $2)")
            .bind(org.as_str())
            .bind(now_ms)
            .execute(rtx3.conn())
            .await;
        assert!(
            clean_q.is_err(),
            "{role_label} MUST NOT be able to pass 'CLEAN' to quarantine_runtime_lineage (Blocker 6)"
        );
        let _ = rtx3.rollback().await;
    }
    Ok(())
}
