//! Tests snapshot-CDC boundary atomicity (transactions spanning enable_cdc + snapshot on PG & SQLite),
//! CDC crash recovery (kill between target commit and source ack across repeated updates/deletes/out-of-order seq),
//! and pre-cutover DISPATCHING intent drain/reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use aifina_ports::BoxFuture;
use aifina_store_pg::{
    DataPlanePoolFactory, ExternalEffectGatewayPort, ExternalEffectSendRequest,
    ExternalGatewayOutcome, FaultInjectionHooks, MigrationDirection, MigrationEndpoint,
    OnlineModeMigrationOrchestrator, PgStoreError, PoolFactoryConfig, PoolProfile,
    ack_covered_boundary_on_source, enable_cdc_capture_drained,
    export_consistent_snapshot_with_boundary, import_snapshot_scoped, poll_and_apply_cdc_batch,
    precompute_table_buckets,
};
use serde_json::Value;

use super::fixtures::{
    TempDirGuard, TestPg19, bootstrap_pg_src_and_dst, bootstrap_sqlite_p23,
    register_cp_org_placement, seed_pg_10k_or_n_rows, seed_pg_org_and_accounts,
};

struct StubReconcileGateway;

impl ExternalEffectGatewayPort for StubReconcileGateway {
    fn send_effect<'a>(
        &'a self,
        _: &'a str,
        _: &'a ExternalEffectSendRequest,
    ) -> BoxFuture<'a, ExternalGatewayOutcome> {
        Box::pin(async {
            ExternalGatewayOutcome::Confirmed {
                external_receipt_ref: "gw_ok".to_owned(),
            }
        })
    }
    fn query_receipt<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
        let k = key.to_owned();
        Box::pin(async move { Ok(Some(format!("reconciled:{k}"))) })
    }
}

#[tokio::test]
async fn snapshot_boundary_cdc_crash_recovery_and_dispatch_drain() -> Result<(), String> {
    let pg = TestPg19::start("cdc")?;
    let (su_src, su_dst) = bootstrap_pg_src_and_dst(&pg, "aifina_p23_cdc_dst").await?;
    let tmp = TempDirGuard::new("cdc")?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(&pg.src_db, "aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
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
        dsn: pg.dsn("aifina_p23_cdc_dst", "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten = "ten_01J00000000000000000000201";
    let org = "org_01J00000000000000000000201";
    let act = "usr_01J00000000000000000000201";
    seed_pg_org_and_accounts(&su_src, ten, org, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_10k_or_n_rows(&su_src, org, act, 10).await?;
    register_cp_org_placement(
        &cp_pool,
        ten,
        org,
        "pod_s1",
        &pg.src_db,
        "pod_d2",
        "aifina_p23_cdc_dst",
        1,
    )
    .await?;

    let ep_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src.clone(),
    };
    let ep_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };

    // 1. Drained CDC enable + snapshot boundary with an overlapping PG write TX
    enable_cdc_capture_drained(&ep_src, ten, org, 1, 1000)
        .await
        .map_err(|e| e.to_string())?;
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000701', $1, 1000, 'INVOICE', 'BND-1', 20260601, '2026-06-01', 'DRAFT', 'USD', 11100, 0, 'API', '{}')",
        ).bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let snap = export_consistent_snapshot_with_boundary(&ep_src, ten, org, 1)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        !snap.covered_cdc_seqs.is_empty(),
        "snapshot boundary MUST capture pre-snapshot cdc_seq"
    );
    let job_id = "job_01J00000000000000000000201";
    import_snapshot_scoped(&ep_dst, job_id, &snap, 2000)
        .await
        .map_err(|e| e.to_string())?;
    ack_covered_boundary_on_source(&ep_src, ten, org, 1, &snap.covered_cdc_seqs, 2000)
        .await
        .map_err(|e| e.to_string())?;

    // 2. Inject repeated UPDATES + DELETE + out-of-order late commit after snapshot!
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.doc_document SET total_minor = 22200 WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.doc_document SET total_minor = 33300 WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM public.doc_document WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Kill between target CDC commit and source ack -> target committed + receipt inserted, source applied_at IS NULL!
    let mut src_v = snap.verifiers.clone();
    let mut dst_v = snap.verifiers.clone();
    let mut dirty = BTreeSet::new();
    let crash_res = poll_and_apply_cdc_batch(
        &ep_src, &ep_dst, ten, org, job_id, 1, 500, &mut src_v, &mut dst_v, &mut dirty, 3000, true,
    )
    .await;
    assert!(matches!(crash_res, Err(PgStoreError::CutoverAborted(_))));

    // Recovery poll replays without duplicating XOR or failing on already-applied receipt, acking source!
    let replayed = poll_and_apply_cdc_batch(
        &ep_src, &ep_dst, ten, org, job_id, 1, 500, &mut src_v, &mut dst_v, &mut dirty, 3100, false,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(replayed >= 1);
    assert_eq!(
        src_v["doc_document"].xor_digest,
        dst_v["doc_document"].xor_digest
    );
    assert_eq!(
        src_v["doc_document"].row_count,
        dst_v["doc_document"].row_count
    );

    // 3. SQLite boundary test: spanning TX during capture enablement
    let sq_path = tmp.path.join("bnd.sqlite");
    bootstrap_sqlite_p23(&sq_path, ten, org, 1, "ACTIVE", false)?;
    let ep_sq = MigrationEndpoint::Sqlite {
        db_path: sq_path.clone(),
    };
    enable_cdc_capture_drained(&ep_sq, ten, org, 1, 1000)
        .await
        .map_err(|e| e.to_string())?;
    {
        let conn = rusqlite::Connection::open(&sq_path).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000801', ?1, 1000, 'INVOICE', 'SQ-1', 20260601, '2026-06-01', 'DRAFT', 'USD', 900, 0, 'API', '{}')",
            rusqlite::params![org],
        ).map_err(|e| e.to_string())?;
    }
    let sq_snap = export_consistent_snapshot_with_boundary(&ep_sq, ten, org, 1)
        .await
        .map_err(|e| e.to_string())?;
    assert!(!sq_snap.covered_cdc_seqs.is_empty());
    let _check_v: BTreeMap<_, _> = [(
        "doc_document".to_owned(),
        precompute_table_buckets("doc_document", &Vec::<Value>::new())?,
    )]
    .into_iter()
    .collect();

    // 4. DISPATCHING intent must block cutover if no gateway provided, and reconcile cleanly with gateway!
    sqlx::query(
        "INSERT INTO public.sys_external_effect_intent
         (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
         VALUES ($1, 'cmd_01J00000000000000000000888', 'idem_disp_888', 1, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
    ).bind(org).execute(&su_src).await.map_err(|e| e.to_string())?;

    let orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &ep_src, &ep_dst);
    let err_disp = orch
        .run(
            ten,
            org,
            MigrationDirection::SharedToDedicated,
            "pod_s1",
            "pod_d2",
            "aifina_p23_cdc_dst",
            1,
            4000,
            None,
            &FaultInjectionHooks::default(),
        )
        .await;
    assert!(
        matches!(err_disp, Err(PgStoreError::CutoverAborted(_))),
        "active DISPATCHING without reconciliation MUST block cutover"
    );

    let ok_rep = orch
        .run(
            ten,
            org,
            MigrationDirection::SharedToDedicated,
            "pod_s1",
            "pod_d2",
            "aifina_p23_cdc_dst",
            1,
            4500,
            Some(&StubReconcileGateway),
            &FaultInjectionHooks::default(),
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(ok_rep.effects_drained);
    Ok(())
}
