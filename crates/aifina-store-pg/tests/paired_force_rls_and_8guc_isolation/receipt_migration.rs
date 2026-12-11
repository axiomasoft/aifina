use super::*;

#[tokio::test]
async fn cmd_receipt_timestamptz_upgrade_to_bigint_and_claim_succeeds() -> Result<(), String> {
    let pg = isolation_database("receipt_upgrade").await?;
    let su = pg.superuser(pg.src_db).await?;

    let ten_id = "ten_01J00000000000000000000031";
    let org_id = "org_01J00000000000000000000031";
    let act_id = "usr_01J00000000000000000000031";
    let legacy_id = "cmd_01J00000000000000000000031";
    let legacy_sha = "a".repeat(64);
    let new_id = "cmd_01J00000000000000000000032";
    let new_sha = "b".repeat(64);

    // 1. Seed organization and an authentic R1 `public.cmd_receipt` table with TIMESTAMPTZ
    //    `created_at`/`updated_at` and INTEGER `status_code`, plus a pre-existing completed row.
    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES ($1, 1000, 'R1 Upgrade Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')",
    )
    .bind(org_id)
    .bind(ten_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::raw_sql(
        "CREATE TABLE public.cmd_receipt (
            id                      TEXT COLLATE \"C\" NOT NULL
                CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
            org_id                  TEXT COLLATE \"C\" NOT NULL,
            command_type            TEXT COLLATE \"C\" NOT NULL,
            idempotency_key         TEXT COLLATE \"C\" NOT NULL,
            payload_sha256          TEXT COLLATE \"C\" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
            status                  TEXT COLLATE \"C\" NOT NULL
                CHECK (status IN ('IN_PROGRESS', 'COMMITTING', 'AMBIGUOUS', 'COMPLETED')),
            lease_token             TEXT COLLATE \"C\",
            lease_until_epoch_secs  BIGINT,
            status_code             INTEGER,
            result_json             TEXT COLLATE \"C\",
            commit_wal_lsn          TEXT COLLATE \"C\",
            created_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
            updated_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
            PRIMARY KEY (org_id, idempotency_key),
            UNIQUE (org_id, id)
        );
        CALL axioma.install_paired_force_rls('public', 'cmd_receipt', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("create legacy R1 cmd_receipt: {e}"))?;

    sqlx::query(
        "INSERT INTO public.cmd_receipt \
         (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code, result_json, created_at, updated_at) \
         VALUES ($1, $2, 'ledger.post', 'r1-existing-key', $3, 'COMPLETED', 201, '{\"ok\":true}', \
                 '2026-06-15 12:34:56.789+00'::timestamptz, '2026-06-15 12:35:00.123+00'::timestamptz)",
    )
    .bind(legacy_id)
    .bind(org_id)
    .bind(&legacy_sha)
    .execute(&su)
    .await
    .map_err(|e| format!("seed R1 receipt row: {e}"))?;

    // 2. Apply revised DATA_PLANE_IDEMPOTENCY_DDL_SQL TWICE (upgrade + idempotency), then 0003 DDL.
    for pass in 1..=2 {
        sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| format!("upgrade pass {pass}: {e}"))?;
    }
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003 after R1 upgrade: {e}"))?;

    // 3. Verify column types migrated to BIGINT and existing R1 row epoch-ms preserved accurately.
    let col_types: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod) \
         FROM pg_catalog.pg_attribute a \
         WHERE a.attrelid = 'public.cmd_receipt'::regclass \
           AND a.attname IN ('created_at', 'updated_at', 'status_code') \
           AND a.attnum > 0 AND NOT a.attisdropped \
         ORDER BY a.attname",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        col_types,
        vec![
            ("created_at".to_owned(), "bigint".to_owned()),
            ("status_code".to_owned(), "bigint".to_owned()),
            ("updated_at".to_owned(), "bigint".to_owned()),
        ],
        "upgraded cmd_receipt columns must all be BIGINT"
    );

    let (migrated_created_at, migrated_updated_at): (i64, i64) = sqlx::query_as(
        "SELECT created_at, updated_at FROM public.cmd_receipt WHERE org_id = $1 AND idempotency_key = 'r1-existing-key'",
    )
    .bind(org_id)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(migrated_created_at, 1_781_526_896_789);
    assert_eq!(migrated_updated_at, 1_781_526_900_123);

    // 4. Verify runtime R2 claim/probe/complete/WAL-LSN flow works seamlessly against upgraded table!
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = TenantPrologueCtx {
        tenant_id: ten_id.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: act_id.to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };

    let mut tx_probe = TenantTx::begin(&rt_pool, TenantTxPrologue::read(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let probed = probe_cmd_receipt_pg19(tx_probe.conn(), org_id, "r1-existing-key", &legacy_sha)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "migrated R1 receipt row must remain readable".to_owned())?;
    tx_probe.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(probed.cmd_receipt_id, legacy_id);
    assert_eq!(probed.status, "COMPLETED");
    assert_eq!(probed.status_code, Some(201));

    let mut tx_claim = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let claimed = claim_cmd_receipt_pg19(
        tx_claim.conn(),
        new_id,
        org_id,
        "ledger.post",
        "r2-new-key-after-upgrade",
        &new_sha,
        "lease_01J000000000000000000001",
        2_000_000_000,
    )
    .await
    .map_err(|e| format!("R2 claim against upgraded R1 cmd_receipt failed: {e}"))?;
    assert!(claimed.is_new);
    assert_eq!(claimed.cmd_receipt_id, new_id);

    let completed_id = complete_cmd_receipt_cas_pg19(
        tx_claim.conn(),
        org_id,
        "r2-new-key-after-upgrade",
        "lease_01J000000000000000000001",
        201,
        "{\"upgraded\":true}",
    )
    .await
    .map_err(|e| format!("R2 complete against upgraded R1 cmd_receipt failed: {e}"))?;
    assert_eq!(completed_id, new_id);

    let lsn_recorded = record_cmd_receipt_wal_lsn_pg19(
        tx_claim.conn(),
        org_id,
        "r2-new-key-after-upgrade",
        "0/16B3748",
    )
    .await
    .map_err(|e| format!("R2 WAL LSN update against upgraded R1 cmd_receipt failed: {e}"))?;
    assert!(lsn_recorded);
    tx_claim.commit().await.map_err(|e| e.to_string())?;

    rt_pool.close().await;
    su.close().await;
    Ok(())
}
