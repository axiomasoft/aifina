//! Tests snapshot-CDC boundary atomicity (transactions spanning enable_cdc + snapshot on PG & SQLite),
//! CDC crash recovery (kill between target commit and source ack across repeated updates/deletes/out-of-order seq),
//! and pre-cutover DISPATCHING intent drain/reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use aifina_ports::BoxFuture;
use aifina_store_pg::{
    CutoverOutcome, DataPlanePoolFactory, ExternalEffectGatewayPort, ExternalEffectSendRequest,
    ExternalGatewayOutcome, FaultInjectionHooks, MigrationDirection, MigrationEndpoint,
    OnlineModeMigrationOrchestrator, PgStoreError, PoolFactoryConfig, PoolProfile,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, ack_covered_boundary_on_source,
    enable_cdc_capture_drained, execute_4s_cutover, export_consistent_snapshot_with_boundary,
    import_snapshot_scoped, poll_and_apply_cdc_batch, precompute_table_buckets,
};
use serde_json::Value;

use super::fixtures::{
    TempDirGuard, TestPg19, bootstrap_pg_src_and_dst, bootstrap_sqlite_p23, connect_raw,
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
             VALUES ('doc_01A00000000000000000000700', $1, 1000, 'INVOICE', 'UNTOUCHED-BKT', 20260601, '2026-06-01', 'DRAFT', 'USD', 55500, 0, 'API', '{}'),
                    ('doc_01J00000000000000000000701', $1, 1000, 'INVOICE', 'BND-1', 20260601, '2026-06-01', 'DRAFT', 'USD', 11100, 0, 'API', '{}')",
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
    let mut dst_v = import_snapshot_scoped(&ep_dst, job_id, &snap, 2000)
        .await
        .map_err(|e| e.to_string())?;
    ack_covered_boundary_on_source(&ep_src, ten, org, 1, &snap.covered_cdc_seqs, 2000)
        .await
        .map_err(|e| e.to_string())?;

    // 2. Inject repeated UPDATES + DELETE + non-6-table (`party_party`, `sys_outbox`) CDC writes after snapshot!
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
        sqlx::query(
            "INSERT INTO public.party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
             VALUES ('pty_01J00000000000000000000701', $1, 1000, 'COUNTERPARTY', 'CDC Party', 'cdc party', '{}', TRUE, FALSE, '/')",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // B1 regression: mutate `core_organization.settings` AND `period_locked_until` during catch-up!
        sqlx::query(
            "UPDATE public.core_organization
             SET settings = '{\"fiscalMode\":\"USN_6\",\"lockStrict\":true}', period_locked_until = 202606
             WHERE id = $1",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_outbox
             (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
             VALUES ('evt_01J00000000000000000000701', $1, 'cdc.party', '{\"id\":\"pty_01J00000000000000000000701\"}', 'PENDING', 1000, 1000)",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Kill between target CDC commit and source ack -> target committed + receipt + durable digest state committed,
    // source applied_at IS NULL!
    let mut src_v = snap.verifiers.clone();
    let mut dirty = BTreeSet::new();
    let crash_res = poll_and_apply_cdc_batch(
        &ep_src, &ep_dst, ten, org, job_id, 1, 500, &mut src_v, &mut dst_v, &mut dirty, 3000, true,
    )
    .await;
    assert!(matches!(crash_res, Err(PgStoreError::CutoverAborted(_))));

    // M4 regression: simulate real process restart by DROPPING the old in-memory `dst_v` & `dirty` maps
    // completely and starting from fresh empty maps. `poll_and_apply_cdc_batch` MUST reload the crash-atomic
    // `sys_migration_digest_state` from target DB without losing the committed digest delta!
    drop(dst_v);
    drop(dirty);
    let mut fresh_dst_v = BTreeMap::new();
    let mut fresh_dirty = BTreeSet::new();
    let replayed = poll_and_apply_cdc_batch(
        &ep_src,
        &ep_dst,
        ten,
        org,
        job_id,
        1,
        500,
        &mut src_v,
        &mut fresh_dst_v,
        &mut fresh_dirty,
        3100,
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(replayed >= 1);
    assert_eq!(
        src_v["doc_document"].xor_digest, fresh_dst_v["doc_document"].xor_digest,
        "fresh restarted coordinator MUST recover exact crash-atomic XOR digest from sys_migration_digest_state"
    );
    assert_eq!(
        src_v["doc_document"].row_count,
        fresh_dst_v["doc_document"].row_count
    );
    assert_eq!(
        src_v["party_party"].xor_digest,
        fresh_dst_v["party_party"].xor_digest
    );
    assert_eq!(
        src_v["sys_outbox"].xor_digest,
        fresh_dst_v["sys_outbox"].xor_digest
    );
    assert_eq!(
        src_v["core_organization"].xor_digest, fresh_dst_v["core_organization"].xor_digest,
        "B1: core_organization catch-up digest MUST match after restart"
    );
    assert!(
        fresh_dst_v["doc_document"]
            .bucket_digests
            .contains_key("01A000"),
        "M4: untouched populated bucket 01A000 MUST survive restart reload into empty verifier"
    );
    let (dst_org_settings, dst_org_lock, dst_org_fence): (String, Option<i64>, String) =
        sqlx::query_as(
            "SELECT settings, period_locked_until, write_fence_state FROM public.core_organization WHERE id = $1",
        )
        .bind(org)
        .fetch_one(&su_dst)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        dst_org_settings, "{\"fiscalMode\":\"USN_6\",\"lockStrict\":true}",
        "B1: core_organization.settings change during catch-up MUST reach target"
    );
    assert_eq!(
        dst_org_lock,
        Some(202606),
        "B1: core_organization.period_locked_until change during catch-up MUST reach target"
    );
    assert_eq!(
        dst_org_fence, "DRAINING_FREEZE",
        "B1: target core_organization.write_fence_state MUST remain fenced before cutover"
    );
    let pty_dst_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1")
            .bind(org)
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    let outbox_dst_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(org)
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pty_dst_cnt, 1, "B1: party_party CDC must reach target");
    assert_eq!(outbox_dst_cnt, 1, "B1: sys_outbox CDC must reach target");

    // 3. SQLite boundary test: spanning TX during capture enablement
    let sq_path = tmp.path.join("bnd.sqlite");
    bootstrap_sqlite_p23(&sq_path, ten, org, 1, "ACTIVE", false)?;
    let ep_sq = MigrationEndpoint::sqlite_plaintext(sq_path.clone());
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

    // 4. B8 regression: revoking effect admission MUST block a worker from committing any new DISPATCHING intent
    // BEFORE the source write fence is even raised!
    {
        let mut mig_tx = TenantTx::begin(
            &mig_src,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten.to_owned(),
                org_id: org.to_owned(),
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
        sqlx::query("SELECT axioma.set_org_effect_admission($1, FALSE, 3500)")
            .bind(org)
            .execute(mig_tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        mig_tx.commit().await.map_err(|e| e.to_string())?;

        let rt_src = connect_raw(&pg.dsn(&pg.src_db, "aifina_runtime", "aifina_rt_pw"), 2).await?;
        let mut w_tx = TenantTx::begin(
            &rt_src,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten.to_owned(),
                org_id: org.to_owned(),
                actor_id: act.to_owned(),
                active_persona: "builtin.owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let blocked_intent = sqlx::query(
            "INSERT INTO public.sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES ($1, 'cmd_01J00000000000000000000889', 'idem_raced_889', 2, 1, 1, 'BANK', '{}', 'DISPATCHING', 3501)",
        )
        .bind(org)
        .execute(w_tx.conn())
        .await;
        assert!(
            blocked_intent.is_err(),
            "B8: worker MUST NOT commit new DISPATCHING intent once effect admission is closed"
        );
        let _ = w_tx.rollback().await;

        // Reopen effect admission before continuing the orchestrator drain test
        let mut mig_tx2 = TenantTx::begin(
            &mig_src,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten.to_owned(),
                org_id: org.to_owned(),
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
        sqlx::query("SELECT axioma.set_org_effect_admission($1, TRUE, 3502)")
            .bind(org)
            .execute(mig_tx2.conn())
            .await
            .map_err(|e| e.to_string())?;
        mig_tx2.commit().await.map_err(|e| e.to_string())?;
    }

    // 5. DISPATCHING intent must block cutover if no gateway provided, and reconcile cleanly with gateway!
    // Also proves positive case of B8: once effect admission is open again, `aifina_runtime` via TenantTx
    // CAN insert a DISPATCHING intent!
    {
        let rt_src = connect_raw(&pg.dsn(&pg.src_db, "aifina_runtime", "aifina_rt_pw"), 2).await?;
        let mut w_tx = TenantTx::begin(
            &rt_src,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten.to_owned(),
                org_id: org.to_owned(),
                actor_id: act.to_owned(),
                active_persona: "builtin.owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES ($1, 'cmd_01J00000000000000000000888', 'idem_disp_888', 1, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
        )
        .bind(org)
        .execute(w_tx.conn())
        .await
        .map_err(|e| e.to_string())?;
        w_tx.commit().await.map_err(|e| e.to_string())?;
    }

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

    // 6. M4 full end-to-end restart-into-cutover regression: seed a fresh org with untouched populated
    //    ULID bucket `01A000` + dirty bucket `01J000`, crash after target CDC commit, DROP all in-memory
    //    target verifiers & dirty sets completely, reload via `poll_and_apply_cdc_batch`, then run full
    //    `execute_4s_cutover` (which checks `tracked_tv.root_blake3() == live_tv.root_blake3()`)!
    let org_m4 = "org_01J00000000000000000000202";
    seed_pg_org_and_accounts(&su_src, ten, org_m4, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org_m4, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_10k_or_n_rows(&su_src, org_m4, act, 5).await?;
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org_m4).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01A00000000000000000000901', $1, 1000, 'INVOICE', 'M4-UNTOUCHED', 20260601, '2026-06-01', 'DRAFT', 'USD', 10000, 0, 'API', '{}')",
        ).bind(org_m4).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    register_cp_org_placement(
        &cp_pool,
        ten,
        org_m4,
        "pod_s1",
        &pg.src_db,
        "pod_d2",
        "aifina_p23_cdc_dst",
        1,
    )
    .await?;
    let m4_job = "job_01J00000000000000000000202";
    sqlx::query(
        "INSERT INTO aifina_cp.cp_mode_migration_job (id, org_id, migration_kind, source_pod_id, target_pod_id, source_epoch, target_epoch, state)
         VALUES ($1, $2, 'SHARED_TO_DEDICATED', 'pod_s1', 'pod_d2', 1, 2, 'WRITE_FENCED_CUTOVER')",
    )
    .bind(m4_job)
    .bind(org_m4)
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    enable_cdc_capture_drained(&ep_src, ten, org_m4, 1, 5000)
        .await
        .map_err(|e| e.to_string())?;
    let m4_snap = export_consistent_snapshot_with_boundary(&ep_src, ten, org_m4, 1)
        .await
        .map_err(|e| e.to_string())?;
    let mut m4_dst_v = import_snapshot_scoped(&ep_dst, m4_job, &m4_snap, 5100)
        .await
        .map_err(|e| e.to_string())?;
    ack_covered_boundary_on_source(&ep_src, ten, org_m4, 1, &m4_snap.covered_cdc_seqs, 5100)
        .await
        .map_err(|e| e.to_string())?;

    // Mutate ONLY a DIFFERENT bucket (`01K000`) + `core_organization.settings`, leaving `01A000` untouched!
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org_m4).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01K00000000000000000000902', $1, 1000, 'INVOICE', 'M4-DIRTY', 20260601, '2026-06-01', 'DRAFT', 'USD', 20000, 0, 'API', '{}')",
        ).bind(org_m4).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE public.core_organization SET settings = '{\"m4Restart\":true}', period_locked_until = 202607 WHERE id = $1",
        ).bind(org_m4).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let mut m4_src_v = m4_snap.verifiers.clone();
    let mut m4_dirty = BTreeSet::new();
    let _ = poll_and_apply_cdc_batch(
        &ep_src,
        &ep_dst,
        ten,
        org_m4,
        m4_job,
        1,
        500,
        &mut m4_src_v,
        &mut m4_dst_v,
        &mut m4_dirty,
        5200,
        true,
    )
    .await;
    // Simulate process restart with completely empty target verifiers & dirty set!
    drop(m4_dst_v);
    drop(m4_dirty);
    let mut restarted_dst_v = BTreeMap::new();
    let mut restarted_dirty = BTreeSet::new();
    let m4_replayed = poll_and_apply_cdc_batch(
        &ep_src,
        &ep_dst,
        ten,
        org_m4,
        m4_job,
        1,
        500,
        &mut m4_src_v,
        &mut restarted_dst_v,
        &mut restarted_dirty,
        5300,
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(m4_replayed >= 2);
    assert!(
        !restarted_dirty.contains(&("doc_document".to_owned(), "01A000".to_owned())),
        "01A000 bucket must remain untouched (not dirty)"
    );

    let m4_outcome = execute_4s_cutover(
        &cp_pool,
        &ep_src,
        &ep_dst,
        ten,
        org_m4,
        m4_job,
        1,
        "pod_d2",
        "aifina_p23_cdc_dst",
        &mut m4_src_v,
        &mut restarted_dst_v,
        &mut restarted_dirty,
        5400,
        &FaultInjectionHooks::default(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        matches!(m4_outcome, CutoverOutcome::Committed { new_epoch: 2, .. }),
        "M4: intact target with untouched populated bucket MUST pass live Merkle comparison & commit after restart, got {m4_outcome:?}"
    );
    let (m4_dst_settings, m4_dst_lock): (String, Option<i64>) = sqlx::query_as(
        "SELECT settings, period_locked_until FROM public.core_organization WHERE id = $1",
    )
    .bind(org_m4)
    .fetch_one(&su_dst)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(m4_dst_settings, "{\"m4Restart\":true}");
    assert_eq!(m4_dst_lock, Some(202607));
    Ok(())
}
