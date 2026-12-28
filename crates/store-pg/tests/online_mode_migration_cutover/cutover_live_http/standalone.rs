use super::*;

pub(super) struct StandaloneCutover {
    pub(super) router: Arc<PlacementRouter>,
    pub(super) addr: std::net::SocketAddr,
    pub(super) bearer: String,
    pub(super) cp_pool: sqlx::PgPool,
    pub(super) su_dst: sqlx::PgPool,
    pub(super) ep_dst: MigrationEndpoint,
}

impl StandaloneCutover {
    pub(super) async fn run(
        self,
        tmp: &TempDirGuard,
        ten: &TenantId,
        org2: &OrgId,
    ) -> Result<(), String> {
        let Self {
            router,
            addr,
            bearer: bearer2,
            cp_pool,
            su_dst,
            ep_dst,
        } = self;
        // M8 + M3: Run STANDALONE_TO_CLOUD on a second org with 10,000 rows in a REAL ENCRYPTED
        // `sqlite3mc 2.7.1` DB (256-bit DEK) WITH live HTTP continuous readers AND concurrent keyed
        // HTTP writers routed DIRECTLY to `sa_10k_encrypted.sqlite` (`pod_sa`) BEFORE & DURING its
        // live write fence, then transitioning seamlessly to PostgreSQL `pod_d2` at epoch 2!
        let sa_db = tmp.path.join("sa_10k_encrypted.sqlite");
        let sa_dek = Zeroizing::new([0x99u8; 32]);
        bootstrap_sqlite_p23_encrypted(
            &sa_db,
            &sa_dek,
            ten.as_str(),
            org2.as_str(),
            1,
            "ACTIVE",
            false,
        )?;
        {
            let (mut conn, _guard) = open_hardened_connection(
                &sa_db,
                &sa_dek,
                false,
                SyncProfile::StrictPowerLoss,
                DeviceProfile::Desktop,
            )
            .map_err(|e| format!("reopen encrypted sa_10k: {e}"))?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
            "UPDATE core_organization SET settings = '{\"mode\":\"standalone_10k\"}', period_locked_until = 202605 WHERE id = ?1",
            rusqlite::params![org2.as_str()],
        )
        .map_err(|e| e.to_string())?;
            for n in 0..10_000usize {
                let did = format!("doc_01J00000000000000000{:06}", n);
                tx.execute(
                "INSERT INTO doc_header
                 (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
                 VALUES (?1, ?2, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 100, 0, 'API', '{}')",
                rusqlite::params![did, org2.as_str()],
            ).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        // Register the REAL encrypted SQLite file (`sa_10k_encrypted.sqlite`) as `pod_sa` in BOTH
        // Control Plane placement AND `PlacementRouter` (ZERO seeding of `org2` on `pod_s1`!).
        // Target `pod_d2` is pre-seeded fenced (`DRAINING_FREEZE`, `write_fenced=true`).
        seed_pg_org_and_accounts(
            &su_dst,
            ten.as_str(),
            org2.as_str(),
            1,
            "DRAINING_FREEZE",
            true,
        )
        .await?;
        router.register_sqlite_pod("pod_sa", sa_db.clone(), Some(Zeroizing::new(*sa_dek)));
        register_cp_org_placement(
            &cp_pool,
            ten.as_str(),
            org2.as_str(),
            "pod_sa",
            "sa_10k_encrypted.sqlite",
            "pod_d2",
            "aifina_p23_10k_dst",
            1,
        )
        .await?;

        // Verify pre-cutover HTTP write commits directly into the encrypted SQLite source BEFORE cutover!
        let sa_switch_body = json!({ "orgId": org2.as_str() }).to_string().into_bytes();
        {
            let (st_pre, val_pre) = send_http_req(
                addr,
                Method::POST,
                "/api/v1/org/switch",
                &bearer2,
                &[
                    ("Content-Type", "application/json"),
                    ("Idempotency-Key", "idem-sa-live-cutover-0"),
                ],
                sa_switch_body.clone(),
            )
            .await?;
            assert!(
                st_pre.is_success(),
                "M8: pre-cutover write to encrypted SQLite source MUST succeed, got {st_pre}: {val_pre}"
            );
            let (conn, _guard) = open_hardened_connection(
                &sa_db,
                &sa_dek,
                true,
                SyncProfile::StrictPowerLoss,
                DeviceProfile::Desktop,
            )
            .map_err(|e| format!("verify pre-fence sqlite receipt: {e}"))?;
            let sa_rcpt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM cmd_receipt WHERE org_id = ?1 AND idempotency_key = 'idem-sa-live-cutover-0' AND status = 'COMPLETED'",
                rusqlite::params![org2.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
            assert_eq!(
                sa_rcpt, 1,
                "M8: pre-cutover HTTP write MUST land directly in sa_10k_encrypted.sqlite"
            );
        }

        let sa_keep_reading = Arc::new(AtomicBool::new(true));
        let sa_fence_active = Arc::new(AtomicBool::new(false));
        let sa_read_ok = Arc::new(AtomicUsize::new(0));
        let sa_sqlite_reads_during_fence = Arc::new(AtomicUsize::new(0));
        let sa_pg_reads_after_cutover = Arc::new(AtomicUsize::new(0));
        let sa_read_err = Arc::new(AtomicUsize::new(0));
        let sa_fence_notify = Arc::new(Notify::new());

        let sa_reader = {
            let kr = Arc::clone(&sa_keep_reading);
            let fa = Arc::clone(&sa_fence_active);
            let ok = Arc::clone(&sa_read_ok);
            let sqlite_fenced_ok = Arc::clone(&sa_sqlite_reads_during_fence);
            let pg_post_ok = Arc::clone(&sa_pg_reads_after_cutover);
            let err = Arc::clone(&sa_read_err);
            let b2 = bearer2.clone();
            tokio::spawn(async move {
                while kr.load(Ordering::Relaxed) {
                    let was_fenced = fa.load(Ordering::SeqCst);
                    match send_http_req(
                        addr,
                        Method::GET,
                        "/api/v1/org/current",
                        &b2,
                        &[],
                        Vec::new(),
                    )
                    .await
                    {
                        Ok((st, val)) if st == StatusCode::OK => {
                            ok.fetch_add(1, Ordering::Relaxed);
                            let route_kind = val
                                .get("data")
                                .and_then(|d| d.get("readRoute"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if route_kind == "sqlite_standalone" {
                                if was_fenced || fa.load(Ordering::SeqCst) {
                                    let doc_cnt = val
                                        .get("data")
                                        .and_then(|d| d.get("docCount"))
                                        .and_then(|v| v.as_i64())
                                        .unwrap_or(0);
                                    if doc_cnt == 10_000 {
                                        sqlite_fenced_ok.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            } else if matches!(route_kind, "primary_fallback" | "standby_replica") {
                                pg_post_ok.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        _ => {
                            err.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
        };

        let mut sa_writer_handles = Vec::new();
        for i in 1..4usize {
            let body = sa_switch_body.clone();
            let b_w = bearer2.clone();
            let notify = Arc::clone(&sa_fence_notify);
            sa_writer_handles.push(tokio::spawn(async move {
                notify.notified().await;
                tokio::time::sleep(Duration::from_millis(((i - 1) as u64) * 20)).await;
                let idem = format!("idem-sa-live-cutover-{i}");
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
                            return Err(format!("sa writer {i} unexpected status {st}: {val}"));
                        }
                        Err(e) => return Err(format!("sa writer {i} http err: {e}")),
                    }
                }
            }));
        }

        let sa_fa_hook = Arc::clone(&sa_fence_active);
        let sa_notify_hook = Arc::clone(&sa_fence_notify);
        let sa_hooks = FaultInjectionHooks {
            delay_before_cas_ms: 250,
            on_fence_state_change: Some(Arc::new(move |is_fenced| {
                sa_fa_hook.store(is_fenced, Ordering::SeqCst);
                if is_fenced {
                    sa_notify_hook.notify_waiters();
                }
            })),
            ..Default::default()
        };

        let sa_ep = MigrationEndpoint::sqlite_encrypted(sa_db, sa_dek);
        let sa_orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &sa_ep, &ep_dst);
        let rep_sa = sa_orch
            .run(
                ten.as_str(),
                org2.as_str(),
                MigrationDirection::StandaloneToCloud,
                "pod_sa",
                "pod_d2",
                "aifina_p23_10k_dst",
                1,
                9_000,
                None,
                &sa_hooks,
            )
            .await
            .map_err(|e| format!("standalone encrypted 10k failed: {e}"))?;

        for wh in sa_writer_handles {
            let st = wh.await.map_err(|e| e.to_string())??;
            assert!(st.is_success());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        sa_keep_reading.store(false, Ordering::Relaxed);
        let _ = sa_reader.await;

        assert!(
            matches!(rep_sa.outcome, CutoverOutcome::Committed { new_epoch: 2, fence_duration_ms, .. } if fence_duration_ms <= 4_000),
            "standalone cutover outcome: {:?}",
            rep_sa.outcome
        );
        assert_eq!(
            sa_read_err.load(Ordering::Relaxed),
            0,
            "M8: STANDALONE_TO_CLOUD readers MUST observe 0 errors"
        );
        assert!(
            sa_sqlite_reads_during_fence.load(Ordering::Relaxed) >= 3,
            "M8: STANDALONE_TO_CLOUD MUST observe >= 3 successful HTTP reads directly from encrypted SQLite DURING the active fence window (observed {})",
            sa_sqlite_reads_during_fence.load(Ordering::Relaxed)
        );
        assert!(
            sa_pg_reads_after_cutover.load(Ordering::Relaxed) >= 1,
            "M8: STANDALONE_TO_CLOUD readers MUST seamlessly transition to PostgreSQL pod_d2 after cutover"
        );
        assert!(
            router.sqlite_fenced_write_rejections() >= 1,
            "M8: concurrent writers during STANDALONE_TO_CLOUD fence MUST hit encrypted SQLite's write-admission fence trigger (observed {})",
            router.sqlite_fenced_write_rejections()
        );

        let (dst_org2_settings, dst_org2_lock): (String, Option<i64>) = sqlx::query_as(
            "SELECT settings, period_locked_until FROM public.core_organization WHERE id = $1",
        )
        .bind(org2.as_str())
        .fetch_one(&su_dst)
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(dst_org2_settings, "{\"mode\":\"standalone_10k\"}");
        assert_eq!(dst_org2_lock, Some(202605));

        let cnt_sa_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.cmd_receipt WHERE org_id = $1 AND status = 'COMPLETED' AND idempotency_key LIKE 'idem-sa-live-cutover-%'",
    )
    .bind(org2.as_str())
    .fetch_one(&su_dst)
    .await
    .map_err(|e| e.to_string())?;
        assert_eq!(
            cnt_sa_receipts, 4,
            "M8: all 4 keyed writers across STANDALONE_TO_CLOUD cutover (1 pre-fence on SQLite + 3 across fence onto PG) MUST commit exactly once"
        );

        let cnt_sa_dst: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.doc_header WHERE org_id = $1")
                .bind(org2.as_str())
                .fetch_one(&su_dst)
                .await
                .map_err(|e| e.to_string())?;
        assert_eq!(cnt_sa_dst, 10_000);
        Ok(())
    }
}
