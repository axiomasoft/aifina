//! Verifies all 5 online migration directions (`SHARED_TO_DEDICATED`, `DEDICATED_TO_SHARED`,
//! `CLOUD_TO_ONPREM`, `ONPREM_TO_CLOUD`, `STANDALONE_TO_CLOUD`), `aifina_migrator` `FORCE RLS`
//! cross-org denial, and P2.3 `sys_*` paired RLS isolation.

use aifina_store_pg::{
    CutoverOutcome, DataPlanePoolFactory, FaultInjectionHooks, MigrationDirection,
    MigrationEndpoint, OnlineModeMigrationOrchestrator, PgStoreError, PoolFactoryConfig,
    PoolProfile, TenantPrologueCtx, TenantTx, TenantTxPrologue,
};

use super::fixtures::{
    TempDirGuard, TestPg19, bootstrap_pg_src_and_dst, bootstrap_sqlite_p23, connect_raw,
    register_cp_org_placement, seed_pg_10k_or_n_rows, seed_pg_org_and_accounts,
};

#[tokio::test]
async fn all_five_directions_migrator_rls_and_p23_sys_tables_isolated() -> Result<(), String> {
    let pg = TestPg19::start("dir5")?;
    let (su_src, su_dst) = bootstrap_pg_src_and_dst(&pg, "aifina_p23_dst").await?;
    let tmp = TempDirGuard::new("dir5")?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(&pg.src_db, "aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let mig_src = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(&pg.src_db, "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let mig_dst = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_p23_dst", "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let rt_src = connect_raw(&pg.dsn(&pg.src_db, "aifina_runtime", "aifina_rt_pw"), 4).await?;

    let ten = "ten_01J00000000000000000000101";
    let org_alpha = "org_01J00000000000000000000101";
    let org_beta = "org_01J00000000000000000000102";
    let act_alpha = "usr_01J00000000000000000000101";

    seed_pg_org_and_accounts(&su_src, ten, org_alpha, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_src, ten, org_beta, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org_alpha, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org_beta, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_10k_or_n_rows(&su_src, org_alpha, act_alpha, 20).await?;

    // 1. Cross-org denial with ACTUAL `aifina_migrator` role + `SET LOCAL session_replication_role = replica`
    let mut tx_mig = TenantTx::begin(
        &mig_dst,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: "sys:migrator".to_owned(),
            active_persona: "sys.migrator".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(tx_mig.conn())
        .await
        .map_err(|e| e.to_string())?;
    let cross_org_err = sqlx::query(
        "INSERT INTO public.doc_document
         (id, org_id, created_at, doc_type, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
         VALUES ('doc_01J00000000000000000000999', $1, 1000, 'INVOICE', 20260601, '2026-06-01', 'DRAFT', 'USD', 100, 0, 'API', '{}')",
    )
    .bind(org_beta)
    .execute(tx_mig.conn())
    .await;
    assert!(
        cross_org_err.is_err(),
        "aifina_migrator cross-org INSERT MUST fail under FORCE RLS"
    );
    let _ = tx_mig.rollback().await;

    // 2. Sandbox + missing-GUC write admission & P2.3 `sys_*` paired FORCE RLS denial
    let no_guc_res = sqlx::query(
        "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, 1)",
    )
    .bind(org_alpha)
    .execute(&rt_src)
    .await;
    assert!(
        no_guc_res.is_err(),
        "missing GUC write on sys_tenant_sync_seq MUST fail closed"
    );

    let mut sb_tx = TenantTx::begin(
        &rt_src,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: act_alpha.to_owned(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: true,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let sb_err = sqlx::query(
        "INSERT INTO public.doc_document
         (id, org_id, created_at, doc_type, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
         VALUES ('doc_01J00000000000000000000998', $1, 1000, 'INVOICE', 20260601, '2026-06-01', 'DRAFT', 'USD', 100, 0, 'API', '{}')",
    )
    .bind(org_alpha)
    .execute(sb_tx.conn())
    .await;
    assert!(
        sb_err.is_err(),
        "sandbox session MUST be rejected by write admission trigger"
    );
    let _ = sb_tx.rollback().await;

    // 3. Execute ALL 5 directions sequentially across org_alpha (`epoch 1 -> 2 -> 3 -> 4 -> 5 -> 6`)!
    register_cp_org_placement(
        &cp_pool,
        ten,
        org_alpha,
        "pod_s1",
        &pg.src_db,
        "pod_d2",
        "aifina_p23_dst",
        1,
    )
    .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
         VALUES ('pod_onp', 'DEDICATED_DB', '127.0.0.1:0', '127.0.0.1:0', 'sqlite_onp', 1, 'ONLINE_ACCEPTING'),
                ('pod_sa', 'DEDICATED_DB', '127.0.0.1:0', '127.0.0.1:0', 'sqlite_sa', 1, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    let ep_pg_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src.clone(),
    };
    let ep_pg_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };
    let onprem_sqlite = tmp.path.join("onprem.sqlite");
    let sa_sqlite = tmp.path.join("standalone.sqlite");
    bootstrap_sqlite_p23(&onprem_sqlite, ten, org_alpha, 3, "DRAINING_FREEZE", true)?;
    bootstrap_sqlite_p23(&sa_sqlite, ten, org_alpha, 5, "ACTIVE", false)?;
    let ep_onprem = MigrationEndpoint::Sqlite {
        db_path: onprem_sqlite.clone(),
    };
    let _ep_sa = MigrationEndpoint::Sqlite {
        db_path: sa_sqlite.clone(),
    };

    let hops = [
        (
            MigrationDirection::SharedToDedicated,
            &ep_pg_src,
            &ep_pg_dst,
            "pod_s1",
            "pod_d2",
            "aifina_p23_dst",
            1i64,
        ),
        (
            MigrationDirection::DedicatedToShared,
            &ep_pg_dst,
            &ep_pg_src,
            "pod_d2",
            "pod_s1",
            pg.src_db.as_str(),
            2i64,
        ),
        (
            MigrationDirection::CloudToOnprem,
            &ep_pg_src,
            &ep_onprem,
            "pod_s1",
            "pod_onp",
            "onprem.sqlite",
            3i64,
        ),
        (
            MigrationDirection::OnpremToCloud,
            &ep_onprem,
            &ep_pg_dst,
            "pod_onp",
            "pod_d2",
            "aifina_p23_dst",
            4i64,
        ),
    ];

    for (dir, src, dst, spod, dpod, ddb, epoch) in hops {
        let orch = OnlineModeMigrationOrchestrator::new(&cp_pool, src, dst);
        let rep = orch
            .run(
                ten,
                org_alpha,
                dir,
                spod,
                dpod,
                ddb,
                epoch,
                2000 + epoch * 100,
                None,
                &FaultInjectionHooks::default(),
            )
            .await
            .map_err(|e| format!("{dir:?} failed: {e}"))?;
        assert!(
            matches!(rep.outcome, CutoverOutcome::Committed { new_epoch, fence_duration_ms, .. } if new_epoch == epoch + 1 && fence_duration_ms <= 4_000)
        );
    }

    // 5th direction: STANDALONE_TO_CLOUD on a fresh org_sa (`epoch 1 -> 2`)
    let org_sa = "org_01J00000000000000000000103";
    seed_pg_org_and_accounts(&su_dst, ten, org_sa, 1, "DRAINING_FREEZE", true).await?;
    register_cp_org_placement(
        &cp_pool,
        ten,
        org_sa,
        "pod_sa",
        "sa.sqlite",
        "pod_d2",
        "aifina_p23_dst",
        1,
    )
    .await?;
    let sa2_sqlite = tmp.path.join("sa2.sqlite");
    bootstrap_sqlite_p23(&sa2_sqlite, ten, org_sa, 1, "ACTIVE", false)?;
    {
        let conn = rusqlite::Connection::open(&sa2_sqlite).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000555', ?1, 1000, 'INVOICE', 'SA-1', 20260601, '2026-06-01', 'DRAFT', 'USD', 77700, 0, 'API', '{}')",
            rusqlite::params![org_sa],
        ).map_err(|e| e.to_string())?;
    }
    let ep_sa2 = MigrationEndpoint::Sqlite {
        db_path: sa2_sqlite,
    };
    let sa_orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &ep_sa2, &ep_pg_dst);
    let rep_sa = sa_orch
        .run(
            ten,
            org_sa,
            MigrationDirection::StandaloneToCloud,
            "pod_sa",
            "pod_d2",
            "aifina_p23_dst",
            1,
            9000,
            None,
            &FaultInjectionHooks::default(),
        )
        .await
        .map_err(|e| format!("StandaloneToCloud failed: {e}"))?;
    assert!(matches!(
        rep_sa.outcome,
        CutoverOutcome::Committed { new_epoch: 2, .. }
    ));

    // Verify source `ep_pg_src` for org_alpha is now MOVED_READ_ONLY (4 -> Onprem moved out) & rejects writes
    let src_err = TenantTx::begin(
        &rt_src,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: act_alpha.to_owned(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: 5,
        }),
    )
    .await;
    if let Ok(mut tx) = src_err {
        assert!(matches!(
            tx.assert_write_admission().await,
            Err(PgStoreError::PlacementFenced(_))
        ));
        let _ = tx.rollback().await;
    }
    Ok(())
}
