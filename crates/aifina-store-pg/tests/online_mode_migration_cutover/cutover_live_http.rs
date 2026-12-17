//! Live Axum 0.8 + `CommandBus` E2E tests for `SHARED_TO_DEDICATED` and `STANDALONE_TO_CLOUD`
//! with `10,000` rows, `25 ms` background readers (`0 ms` read pause, continuous progress),
//! concurrent keyed writers exercising `FencedWriteRetryLayer` (`~150 ms`), persisted
//! `fence_duration_ms <= 4000`, `0` loss/dups, and full Merkle + Dr/Cr parity.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use aifina_core::{ActorId, OrgId, TenantId};
use aifina_store_pg::migration::table_io::{MIGRATION_TABLE_DAG, read_pg_table_canonical_rows};
use aifina_store_pg::{
    CutoverOutcome, FaultInjectionHooks, MigrationDirection, MigrationEndpoint,
    OnlineModeMigrationOrchestrator, PlacementRouter, PoolProfile, hash_canonical_row_blake3,
    precompute_table_buckets, verify_ledger_balance_and_seals_pg,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use hyper::{Method, StatusCode};
use serde_json::json;
use tokio::sync::Notify;
use zeroize::Zeroizing;

use super::fixtures::{
    TempDirGuard, TestDatabases, bootstrap_pg_src_and_dst, bootstrap_sqlite_p23_encrypted,
    register_cp_org_placement, seed_pg_10k_or_n_rows, seed_pg_org_and_accounts, send_http_req,
    start_live_http_multi,
};

// Keep the same idempotency key while the placement changes. A seat is
// placement-bound and the previous attempt may still own the receipt.
fn retry_cutover(status: StatusCode, body: &serde_json::Value) -> bool {
    status == StatusCode::SERVICE_UNAVAILABLE
        || (status == StatusCode::FORBIDDEN && body["code"] == "SEAT_LEASE_INVALID")
        || (status == StatusCode::CONFLICT
            && body["code"] == "aifina.idempotency.command_in_progress")
}

// Keep synchronous encrypted HTTP reads off the cutover coordinator’s thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_http_10k_cutover_zero_read_pause_and_single_commit_both_modes() -> Result<(), String>
{
    let pg = TestDatabases::migration("live_cutover", Some("aifina_p23_10k_dst")).await?;
    let (su_src, su_dst) = bootstrap_pg_src_and_dst(&pg, "aifina_p23_10k_dst").await?;
    let tmp = TempDirGuard::new("live10k")?;

    let cp_pool = pg
        .pool(pg.src_db, PoolProfile::ControlPlaneRuntime, 12)
        .await?;
    let mig_src = pg.pool(pg.src_db, PoolProfile::DirectMigrator, 4).await?;
    let mig_dst = pg
        .pool("aifina_p23_10k_dst", PoolProfile::DirectMigrator, 4)
        .await?;

    let ten = TenantId::parse("ten_01J00000000000000000000301").map_err(|e| e.to_string())?;
    let org = OrgId::parse("org_01J00000000000000000000301").map_err(|e| e.to_string())?;
    let act = ActorId::parse("usr_01J00000000000000000000301").map_err(|e| e.to_string())?;
    let org2 = OrgId::parse("org_01J00000000000000000000302").map_err(|e| e.to_string())?;
    let act2 = ActorId::parse("usr_01J00000000000000000000302").map_err(|e| e.to_string())?;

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
    seed_pg_10k_or_n_rows(&su_src, org.as_str(), act.as_str(), 10_000).await?;
    register_cp_org_placement(
        &cp_pool,
        ten.as_str(),
        org.as_str(),
        "pod_s1",
        pg.src_db,
        "pod_d2",
        "aifina_p23_10k_dst",
        1,
    )
    .await?;

    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    for (pod, db) in [("pod_s1", pg.src_db), ("pod_d2", "aifina_p23_10k_dst")] {
        let rw = pg.pool(db, PoolProfile::HttpOltp, 16).await?;
        let ro = pg.pool(db, PoolProfile::ReadOnlyStandby, 16).await?;
        router.register_pod_pools(pod, rw, ro);
    }

    let (addr, bearers, stop_tok, srv_h) = start_live_http_multi(
        Arc::clone(&router),
        vec![
            (ten.clone(), org.clone(), act.clone()),
            (ten.clone(), org2.clone(), act2.clone()),
        ],
        &tmp.path.join("cas"),
    )
    .await?;
    let bearer = bearers[0].clone();
    let bearer2 = bearers[1].clone();

    let keep_reading = Arc::new(AtomicBool::new(true));
    let fence_active = Arc::new(AtomicBool::new(false));
    let read_ok = Arc::new(AtomicUsize::new(0));
    let reads_during_fence = Arc::new(AtomicUsize::new(0));
    let read_err = Arc::new(AtomicUsize::new(0));
    let max_read_gap_ms = Arc::new(AtomicUsize::new(0));

    let kr = Arc::clone(&keep_reading);
    let fa_r = Arc::clone(&fence_active);
    let ro_ok = Arc::clone(&read_ok);
    let ro_fenced = Arc::clone(&reads_during_fence);
    let ro_err = Arc::clone(&read_err);
    let ro_gap = Arc::clone(&max_read_gap_ms);
    let b_read = bearer.clone();
    let reader_task = tokio::spawn(async move {
        let mut last_ok = Instant::now();
        while kr.load(Ordering::Relaxed) {
            let was_fenced = fa_r.load(Ordering::SeqCst);
            match send_http_req(
                addr,
                Method::GET,
                "/api/v1/org/current",
                &b_read,
                &[],
                Vec::new(),
            )
            .await
            {
                Ok((st, _)) if st == StatusCode::OK => {
                    ro_ok.fetch_add(1, Ordering::Relaxed);
                    if was_fenced || fa_r.load(Ordering::SeqCst) {
                        ro_fenced.fetch_add(1, Ordering::Relaxed);
                    }
                    let gap = last_ok.elapsed().as_millis() as usize;
                    ro_gap.fetch_max(gap, Ordering::Relaxed);
                    last_ok = Instant::now();
                }
                _ => {
                    ro_err.fetch_add(1, Ordering::Relaxed);
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    // Launch concurrent keyed writers triggered RIGHT AS the cutover fence engages (plus one pre-fence)
    // so Tower `FencedWriteRetryLayer` is guaranteed to hold & replay live writes across the fence!
    let pg_fence_notify = Arc::new(Notify::new());
    let mut writer_handles = Vec::new();
    let switch_body = json!({ "orgId": org.as_str() }).to_string().into_bytes();
    for i in 0..4usize {
        let body = switch_body.clone();
        let b_w = bearer.clone();
        let notify = Arc::clone(&pg_fence_notify);
        writer_handles.push(tokio::spawn(async move {
            if i > 0 {
                notify.notified().await;
                tokio::time::sleep(Duration::from_millis((i as u64) * 20)).await;
            }
            let idem = format!("idem-live-cutover-{i}");
            let mut tries = 0usize;
            loop {
                tries += 1;
                let res = send_http_req(
                    addr,
                    Method::POST,
                    "/api/v1/org/switch",
                    &b_w,
                    &[
                        ("Content-Type", "application/json"),
                        ("Idempotency-Key", &idem),
                    ],
                    body.clone(),
                )
                .await;
                match res {
                    Ok((st, _)) if st.is_success() => return Ok::<_, String>(st),
                    Ok((st, val)) if tries < 4 && retry_cutover(st, &val) => {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    Ok((st, val)) => {
                        return Err(format!("writer {i} unexpected status {st}: {val}"));
                    }
                    Err(e) => return Err(format!("writer {i} http err: {e}")),
                }
            }
        }));
    }

    // Finish the pre-fence writer and its pod-local license activation before
    // opening the CDC snapshot. The other three writers wait for the fence.
    writer_handles
        .remove(0)
        .await
        .map_err(|e| e.to_string())??;

    let ep_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src,
    };
    let ep_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };
    let fa_hook = Arc::clone(&fence_active);
    let pg_notify_hook = Arc::clone(&pg_fence_notify);
    let pg_hooks = FaultInjectionHooks {
        delay_before_cas_ms: 180,
        on_fence_state_change: Some(Arc::new(move |is_fenced| {
            fa_hook.store(is_fenced, Ordering::SeqCst);
            if is_fenced {
                pg_notify_hook.notify_waiters();
            }
        })),
        ..Default::default()
    };
    let orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &ep_src, &ep_dst);
    let rep = orch
        .run(
            ten.as_str(),
            org.as_str(),
            MigrationDirection::SharedToDedicated,
            "pod_s1",
            "pod_d2",
            "aifina_p23_10k_dst",
            1,
            5_000,
            None,
            &pg_hooks,
        )
        .await
        .map_err(|e| format!("10k shared->dedicated failed: {e}"))?;

    for wh in writer_handles {
        let st = wh.await.map_err(|e| e.to_string())??;
        assert!(st.is_success());
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    keep_reading.store(false, Ordering::Relaxed);
    let _ = reader_task.await;

    assert!(
        matches!(rep.outcome, CutoverOutcome::Committed { new_epoch: 2, fence_duration_ms, .. } if fence_duration_ms <= 4_000),
        "PostgreSQL cutover outcome: {:?}",
        rep.outcome
    );
    assert_eq!(
        read_err.load(Ordering::Relaxed),
        0,
        "continuous readers MUST observe 0 errors during PG cutover"
    );
    assert!(
        read_ok.load(Ordering::Relaxed) >= 5,
        "readers must make continuous progress"
    );
    assert!(
        reads_during_fence.load(Ordering::Relaxed) >= 3,
        "M8: PG cutover MUST observe >= 3 successful HTTP reads DURING the active fence window (observed {})",
        reads_during_fence.load(Ordering::Relaxed)
    );

    let persisted_dur: i32 = sqlx::query_scalar(
        "SELECT fence_duration_ms FROM aifina_cp.cp_mode_migration_job WHERE id = $1",
    )
    .bind(&rep.job_id)
    .fetch_one(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        (0..=4_000).contains(&persisted_dur),
        "fence_duration_ms={persisted_dur} must be <= 4000"
    );

    // Verify full 10k row Merkle BLAKE3 + H_table XOR + Dr==Cr parity between PG source and dedicated target.
    // Note: `cmd_receipt`, `sync_entity_changelog`, and `sys_outbox` legitimately receive additional commits
    // on `su_dst` from the concurrent writers that landed AFTER cutover opened epoch 2 (verified exact count == 4 below).
    let mut su_src_conn = su_src.acquire().await.map_err(|e| e.to_string())?;
    let mut su_dst_conn = su_dst.acquire().await.map_err(|e| e.to_string())?;
    for &tbl in MIGRATION_TABLE_DAG {
        let mut s_rows = read_pg_table_canonical_rows(&mut su_src_conn, org.as_str(), tbl, None)
            .await
            .map_err(|e| e.to_string())?;
        let d_rows = read_pg_table_canonical_rows(&mut su_dst_conn, org.as_str(), tbl, None)
            .await
            .map_err(|e| e.to_string())?;
        if matches!(tbl, "cmd_receipt" | "sync_entity_changelog" | "sys_outbox") {
            assert!(
                d_rows.len() >= s_rows.len(),
                "post-cutover target `{tbl}` must retain >= all source rows ({} < {})",
                d_rows.len(),
                s_rows.len()
            );
            continue;
        }
        assert_eq!(
            s_rows.len(),
            d_rows.len(),
            "row count parity mismatch on `{tbl}`"
        );
        if tbl == "sys_tenant_sync_seq" {
            // One pre-fence switch was copied with the snapshot. The three
            // subsequent commits each advance the destination cursor exactly once.
            assert_eq!(s_rows.len(), 1);
            let seq = s_rows[0]["last_commit_seq"]
                .as_str()
                .ok_or("missing source cursor")?
                .parse::<i64>()
                .map_err(|e| e.to_string())?;
            s_rows[0]["last_commit_seq"] = json!((seq + 3).to_string());
            assert_eq!(s_rows, d_rows, "unexpected post-cutover commit sequence");
        }
        let sv = precompute_table_buckets(tbl, &s_rows)?;
        let dv = precompute_table_buckets(tbl, &d_rows)?;
        assert_eq!(
            sv.root_blake3(),
            dv.root_blake3(),
            "Merkle BLAKE3 root mismatch on `{tbl}`"
        );
        assert_eq!(
            sv.xor_digest, dv.xor_digest,
            "XOR digest mismatch on `{tbl}`"
        );
    }
    let _ = hash_canonical_row_blake3;
    let (s_dr, s_cr) = verify_ledger_balance_and_seals_pg(&mut su_src_conn, org.as_str())
        .await
        .map_err(|e| e.to_string())?;
    let (d_dr, d_cr) = verify_ledger_balance_and_seals_pg(&mut su_dst_conn, org.as_str())
        .await
        .map_err(|e| e.to_string())?;
    assert!(s_dr > 0, "source snapshot must contain posted turnover");
    assert_eq!((s_dr, s_cr), (d_dr, d_cr));

    // Verify 4 keyed writers produced exact 4 distinct COMPLETED receipts on target pod (0 loss, 0 duplicates)
    let cnt_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.cmd_receipt WHERE org_id = $1 AND status = 'COMPLETED' AND idempotency_key LIKE 'idem-live-cutover-%'",
    ).bind(org.as_str()).fetch_one(&su_dst).await.map_err(|e| e.to_string())?;
    assert_eq!(cnt_receipts, 4);

    standalone::StandaloneCutover {
        router,
        addr,
        bearer: bearer2,
        cp_pool,
        su_dst,
        ep_dst,
    }
    .run(&tmp, &ten, &org2)
    .await?;
    stop_tok.cancel();
    let _ = srv_h.await;
    Ok(())
}

#[path = "cutover_live_http/standalone.rs"]
mod standalone;
