//! Common Data Plane bootstrap and tenant fixture.
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, apply_data_plane_p23_migrations,
};
use sqlx::{AssertSqlSafe, PgPool};
/// Apply the Data Plane DDL (RLS, SDK baseline, idempotency and placement migrations).
pub async fn apply_dp_ddl(su: &PgPool) -> Result<(), String> {
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(su)
        .await
        .map_err(|e| format!("0002: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(su)
        .await
        .map_err(|e| format!("0003: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(su)
        .await
        .map_err(|e| format!("idemp: {e}"))?;
    apply_data_plane_p23_migrations(su)
        .await
        .map_err(|e| format!("p23dp: {e}"))?;
    Ok(())
}

/// Seed one organization with its epoch, write fence, lineage and sync sequence.
pub async fn seed_pg_org_and_accounts(
    su: &PgPool,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let mut tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'USD', '840', 2, 'HALF_UP', 'HALF_UP', 1000) ON CONFLICT (code) DO NOTHING",
    ).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ($1, 1000, 'Org Test', 'ZZ', 'USD', 'LEGAL_ENTITY', $2, $3, $4, '{}')
         ON CONFLICT (id) DO UPDATE SET placement_epoch = EXCLUDED.placement_epoch, write_fence_state = EXCLUDED.write_fence_state",
    ).bind(org_id).bind(ten_id).bind(epoch).bind(fence_state).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, fenced_reason, updated_at)
         VALUES ($1, $2, $3, FALSE, NULL, 1000)
         ON CONFLICT (org_id) DO UPDATE SET active_epoch = EXCLUDED.active_epoch, write_fenced = EXCLUDED.write_fenced",
    ).bind(org_id).bind(epoch).bind(write_fenced).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    let lin_origin = format!("lin_orig_{org_id}");
    sqlx::query(
        "INSERT INTO public.sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES ($1, $2, $2, 1, 0, '0', FALSE, 'CLEAN', 1000) ON CONFLICT (org_id) DO NOTHING",
    ).bind(org_id).bind(&lin_origin).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, 0) ON CONFLICT (org_id) DO NOTHING")
        .bind(org_id).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}
