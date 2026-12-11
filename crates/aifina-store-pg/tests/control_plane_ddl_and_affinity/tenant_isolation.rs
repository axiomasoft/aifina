use super::*;

pub(super) async fn verify_reused_roles(
    pg: &ControlPlaneDb,
    su: &PgPool,
) -> Result<TenantCtx, String> {
    // Create a test org-scoped table with paired FORCE RLS + core_organization rows
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_rls_probe (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             note TEXT NOT NULL
         );
         CALL axioma.install_paired_force_rls('public', 'dp_rls_probe', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let ctx_a = make_ctx(1, 101);
    let ctx_b = make_ctx(1, 102);

    // Seed core_organization rows and control plane placements
    for (oid, epoch, fence) in [
        (ctx_a.org_id.as_str(), 1i64, "ACTIVE"),
        (ctx_b.org_id.as_str(), 1i64, "ACTIVE"),
    ] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
             VALUES ($1, 1000, 'Org', 'jur_01J00000000000000000000001', 'RUB', $2, $3)
             ON CONFLICT (id) DO UPDATE SET placement_epoch = EXCLUDED.placement_epoch, write_fence_state = EXCLUDED.write_fence_state",
        )
        .bind(oid)
        .bind(epoch)
        .bind(fence)
        .execute(su)
        .await
        .map_err(|e| e.to_string())?;
    }

    // 1. Test both actual runtime & worker roles with max_connections = 1 (connection reuse!)
    for (user, pw, profile) in [
        (
            "aifina_runtime",
            "aifina_runtime_dev",
            PoolProfile::HttpOltp,
        ),
        (
            "aifina_worker",
            "aifina_worker_dev",
            PoolProfile::BackgroundWorker,
        ),
    ] {
        let pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.dsn(user, pw),
            profile,
            max_connections: 1,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| e.to_string())?;

        // 1a. Missing context -> SELECT returns 0 rows, INSERT fails RLS
        let missing_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(missing_rows, 0);

        let row_id = format!("probe_{user}_a");
        let missing_ins = sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ($1, $2, 'no-ctx')",
        )
        .bind(&row_id)
        .bind(ctx_a.org_id.as_str())
        .execute(&pool)
        .await;
        assert!(
            missing_ins.is_err(),
            "{user} write without context must fail RLS"
        );

        // 1b. Write as Org A inside TenantTx
        let p_a = TenantPrologueCtx::from_tenant_ctx(&ctx_a, 1, "*", true, false)
            .map_err(|e| e.to_string())?;
        let mut tx_a = aifina_store_pg::begin_write_tx(&pool, &p_a)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ($1, $2, 'org-a-secret')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&row_id)
        .bind(ctx_a.org_id.as_str())
        .execute(tx_a.conn())
        .await
        .map_err(|e| e.to_string())?;
        tx_a.commit().await.map_err(|e| e.to_string())?;

        // 1c. Reuse SAME single pooled connection for Org B -> must see 0 rows of Org A and reject write into Org A!
        let p_b = TenantPrologueCtx::from_tenant_ctx(&ctx_b, 1, "*", true, false)
            .map_err(|e| e.to_string())?;
        let mut tx_b = aifina_store_pg::begin_write_tx(&pool, &p_b)
            .await
            .map_err(|e| e.to_string())?;
        let visible_to_b: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe WHERE id = $1")
                .bind(&row_id)
                .fetch_one(tx_b.conn())
                .await
                .map_err(|e| e.to_string())?;
        assert_eq!(
            visible_to_b, 0,
            "Org B must see 0 rows of Org A on reused connection"
        );

        let cross_ins = sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('bad_cross', $1, 'leak')",
        )
        .bind(ctx_a.org_id.as_str())
        .execute(tx_b.conn())
        .await;
        assert!(
            cross_ins.is_err(),
            "{user} Org B cannot insert row for Org A"
        );
        tx_b.rollback().await.map_err(|e| e.to_string())?;

        // 1d. After rollback, borrowing the same single connection WITHOUT GUCs sees 0 rows (no GUC bleed!)
        let bleed_check: Option<String> = sqlx::query_scalar("SELECT axioma.current_org_id()")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(
            bleed_check, None,
            "pooled connection must not retain org_id GUC"
        );
    }
    Ok(ctx_a)
}
