//! Fault injections & JCS precision tests:
//! - Delayed CAS colliding with `3800 ms` soft abort (`ERR_CP_JOB_ALREADY_ABORTED`, source `N` reopens)
//! - Coordinator crash right after CP CAS (`N+1`) recovered cleanly (`N+1` active, source `MOVED_READ_ONLY`)
//! - CP unreachable during abort keeps writes fenced (`0` blind thaw!)
//! - `4500 ms` Tower HTTP timeout -> `503 aifina.migration.cutover_aborted` + same-key replay recovery
//! - 1-bit Merkle corruption blocked & `2^53 + 1` vs `2^53` RFC 8785 JCS precision

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use aifina_core::{ActorId, OrgId, PrefixedUlid, TenantId};
use aifina_store_pg::{
    CutoverOutcome, DataPlanePoolFactory, FaultInjectionHooks, MigrationDirection,
    MigrationEndpoint, OnlineModeMigrationOrchestrator, PlacementRouter, PoolFactoryConfig,
    PoolProfile, enable_cdc_capture_drained, execute_4s_cutover,
    export_consistent_snapshot_with_boundary, hash_canonical_row_blake3, import_snapshot_scoped,
    initiate_durable_abort, recover_abandoned_cutover, remaining_budget_ms, stringify_row_numbers,
};
use hyper::{Method, StatusCode};
use serde_json::json;

use super::fixtures::{
    TempDirGuard, TestPg19, bootstrap_pg_src_and_dst, register_cp_org_placement,
    seed_pg_org_and_accounts, send_http_req, start_live_http,
};

#[tokio::test]
async fn delayed_cas_crash_recovery_4500ms_503_one_bit_tamper_and_jcs_2_53() -> Result<(), String> {
    // 1. 2^53 + 1 vs 2^53 lossless JCS + BLAKE3 check & 1-bit tamper check
    let r1 = stringify_row_numbers(
        json!({ "id": "doc_01J00000000000000000000001", "total_minor": 9_007_199_254_740_992_i64 }),
    );
    let r2 = stringify_row_numbers(
        json!({ "id": "doc_01J00000000000000000000001", "total_minor": 9_007_199_254_740_993_i64 }),
    );
    let h1 = hash_canonical_row_blake3("doc_document", &r1)?;
    let h2 = hash_canonical_row_blake3("doc_document", &r2)?;
    assert_ne!(h1, h2, "JCS + BLAKE3 MUST distinguish 2^53 from 2^53 + 1");
    assert_ne!(remaining_budget_ms(std::time::Instant::now(), 4000), -1);

    let pg = TestPg19::start("faults")?;
    let (su_src, su_dst) = bootstrap_pg_src_and_dst(&pg, "aifina_p23_flt_dst").await?;
    let tmp = TempDirGuard::new("faults")?;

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
        dsn: pg.dsn("aifina_p23_flt_dst", "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten = TenantId::parse("ten_01J00000000000000000000401").map_err(|e| e.to_string())?;
    let org = OrgId::parse("org_01J00000000000000000000401").map_err(|e| e.to_string())?;
    let act = ActorId::parse("usr_01J00000000000000000000401").map_err(|e| e.to_string())?;

    seed_pg_org_and_accounts(&su_src, ten.as_str(), org.as_str(), 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(
        &su_dst,
        ten.as_str(),
        org.as_str(),
        1,
        "DRAINING_FREEZE",
        true,
    )
    .await?;
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_document
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000411', $1, 1000, 'INVOICE', 'F-1', 20260601, '2026-06-01', 'DRAFT', 'USD', 9007199254740993, 0, 'API', '{}')",
        ).bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    register_cp_org_placement(
        &cp_pool,
        ten.as_str(),
        org.as_str(),
        "pod_s1",
        &pg.src_db,
        "pod_d2",
        "aifina_p23_flt_dst",
        1,
    )
    .await?;

    let ep_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src.clone(),
    };
    let ep_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };
    let orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &ep_src, &ep_dst);

    // 2. Inject >3800 ms delay before CAS -> 3800 ms soft-abort excludes CAS & reopens source N=1
    let abort_rep = orch
        .run(
            ten.as_str(),
            org.as_str(),
            MigrationDirection::SharedToDedicated,
            "pod_s1",
            "pod_d2",
            "aifina_p23_flt_dst",
            1,
            2_000,
            None,
            &FaultInjectionHooks {
                delay_before_cas_ms: 3_850,
                ..Default::default()
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        abort_rep.outcome,
        CutoverOutcome::AbortedSourceReopened { .. }
    ));

    // Confirm delayed CAS on that already-aborted job is REJECTED by CP!
    let late_cas = sqlx::query_scalar::<_, i64>(
        "SELECT aifina_cp.cp_commit_migration_cas($1, $2, 1, 'pod_d2', 'aifina_p23_flt_dst', 3900, 'cdc_seq:0', 0, '00')",
    ).bind(org.as_str()).bind(&abort_rep.job_id).fetch_one(&cp_pool).await;
    assert!(
        late_cas.is_err(),
        "delayed CAS MUST be rejected after durable abort"
    );

    // 3. Inject 1-bit digest corruption -> execute_4s_cutover aborts & reopens source cleanly
    enable_cdc_capture_drained(&ep_src, ten.as_str(), org.as_str(), 1, 2100)
        .await
        .map_err(|e| e.to_string())?;
    let snap = export_consistent_snapshot_with_boundary(&ep_src, ten.as_str(), org.as_str(), 1)
        .await
        .map_err(|e| e.to_string())?;
    let tamper_job = PrefixedUlid::generate("job")
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO aifina_cp.cp_mode_migration_job (id, org_id, migration_kind, source_pod_id, target_pod_id, source_epoch, target_epoch, state)
         VALUES ($1, $2, 'SHARED_TO_DEDICATED', 'pod_s1', 'pod_d2', 1, 2, 'WRITE_FENCED_CUTOVER')",
    ).bind(&tamper_job).bind(org.as_str()).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    import_snapshot_scoped(&ep_dst, &tamper_job, &snap, 2200)
        .await
        .map_err(|e| e.to_string())?;

    let mut sv = snap.verifiers.clone();
    let mut tv = snap.verifiers.clone();
    if let Some(v) = tv.get_mut("doc_document") {
        v.xor_digest[0] ^= 0x01; // 1-bit flip!
    }
    let tamper_out = execute_4s_cutover(
        &cp_pool,
        &ep_src,
        &ep_dst,
        ten.as_str(),
        org.as_str(),
        &tamper_job,
        1,
        "pod_d2",
        "aifina_p23_flt_dst",
        &mut sv,
        &mut tv,
        &mut BTreeSet::new(),
        2300,
        &FaultInjectionHooks::default(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        matches!(tamper_out, CutoverOutcome::AbortedSourceReopened { .. }),
        "1-bit corruption MUST block cutover"
    );

    // 4. CP unreachable during abort -> writes MUST stay fenced (AbortedRemainsFenced)
    let cp_down = initiate_durable_abort(
        &cp_pool,
        &ep_src,
        &ep_dst,
        ten.as_str(),
        org.as_str(),
        &tamper_job,
        1,
        "net_split",
        2400,
        true,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(matches!(
        cp_down,
        CutoverOutcome::AbortedRemainsFenced { .. }
    ));

    // 5. Coordinator death right after CAS N+1 + recovery finishes opening target & seals source MOVED_READ_ONLY
    let crash_rep = orch
        .run(
            ten.as_str(),
            org.as_str(),
            MigrationDirection::SharedToDedicated,
            "pod_s1",
            "pod_d2",
            "aifina_p23_flt_dst",
            1,
            2_500,
            None,
            &FaultInjectionHooks {
                kill_after_cp_cas: true,
                ..Default::default()
            },
        )
        .await;
    assert!(crash_rep.is_err());
    let crashed_job_id: String = sqlx::query_scalar(
        "SELECT id FROM aifina_cp.cp_mode_migration_job WHERE org_id = $1 ORDER BY started_at DESC LIMIT 1",
    ).bind(org.as_str()).fetch_one(&cp_pool).await.map_err(|e| e.to_string())?;
    let rec_out = recover_abandoned_cutover(
        &cp_pool,
        &ep_src,
        &ep_dst,
        ten.as_str(),
        org.as_str(),
        &crashed_job_id,
        1,
        2_600,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        rec_out,
        CutoverOutcome::RecoveredAtNextEpoch { new_epoch: 2 }
    );

    // 6. Tower 4500 ms timeout -> RFC 9457 503 `aifina.migration.cutover_aborted` + same-key replay recovery!
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    let rw_dst = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_p23_flt_dst", "aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    router.register_pod_pools(
        "pod_d2",
        rw_dst,
        DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.dsn("aifina_p23_flt_dst", "aifina_runtime", "aifina_rt_pw"),
            profile: PoolProfile::ReadOnlyStandby,
            max_connections: 4,
            acquire_timeout_ms: 5_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| e.to_string())?,
    );

    // Put placement in MIGRATING_FENCED via official CP CAS (2 -> 3) so retry loop exercises 4500ms timeout -> 503,
    // then restore ACTIVE (3 -> 4) so same-key replay recovers cleanly!
    sqlx::query_scalar::<_, i64>("SELECT aifina_cp.cp_cas_placement($1, 2, 'pod_d2', 'aifina_p23_flt_dst', 'MIGRATING_FENCED')")
        .bind(org.as_str()).fetch_one(&cp_pool).await.map_err(|e| e.to_string())?;
    let (addr, bearer, stop_tok, srv_h) = start_live_http(
        Arc::clone(&router),
        ten.clone(),
        org.clone(),
        act,
        &tmp.path.join("cas"),
    )
    .await?;

    let payload = serde_json::to_vec(&json!({ "bookCode": "IFRS" })).unwrap_or_default();
    let (st_503, body_503) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &bearer,
        &[
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-timeout-503"),
        ],
        payload.clone(),
    )
    .await?;
    assert_eq!(st_503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body_503.get("code").and_then(|v| v.as_str()),
        Some("aifina.migration.cutover_aborted")
    );

    // Reopen placement via CP CAS (3 -> 4) & promote target pod DB epoch -> 4, then replay SAME Idempotency-Key!
    sqlx::query_scalar::<_, i64>(
        "SELECT aifina_cp.cp_cas_placement($1, 3, 'pod_d2', 'aifina_p23_flt_dst', 'ACTIVE')",
    )
    .bind(org.as_str())
    .fetch_one(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    {
        let mut ttx = aifina_store_pg::TenantTx::begin(
            &mig_dst,
            aifina_store_pg::TenantTxPrologue::write(aifina_store_pg::TenantPrologueCtx {
                tenant_id: ten.as_str().to_owned(),
                org_id: org.as_str().to_owned(),
                actor_id: "sys:migrator".to_owned(),
                active_persona: "sys.migrator".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 4,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query("SELECT axioma.promote_org_local_epoch($1, 4, 3000)")
            .bind(org.as_str())
            .execute(ttx.conn())
            .await
            .map_err(|e| e.to_string())?;
        ttx.commit().await.map_err(|e| e.to_string())?;
    }
    router.invalidate(org.as_str());
    let (st_201, body_201) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &bearer,
        &[
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-timeout-503"),
        ],
        payload,
    )
    .await?;
    assert!(
        st_201.is_success(),
        "same-key replay after 503 MUST recover the single commit outcome: {st_201} {body_201}"
    );

    let _ = Duration::from_millis(1);
    let _ = BTreeMap::<String, String>::new();
    stop_tok.cancel();
    let _ = srv_h.await;
    Ok(())
}
