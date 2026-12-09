use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlx_4423_cancel_race_and_t14_idempotency() -> Result<(), String> {
    let _fn_read_guard = wal_lsn_fn_lock().read().await;
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_effect_ledger (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             amount_minor BIGINT NOT NULL
         );
         CALL axioma.install_paired_force_rls('public', 'dp_effect_ledger', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let ctx = make_ctx(1, 201);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'T14 Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    super::connection_cancellation::verify_pool_after_cancellation(pg, &su).await?;
    // 2. TX1 claim + TX2 cancellation BEFORE commit -> zero effects, zero outbox events
    let pool_tx = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 6,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let prologue =
        TenantPrologueCtx::from_tenant_ctx(&ctx, 1, "*", true, false).map_err(|e| e.to_string())?;

    let idem_cancel = "idem-pg19-cancel-before-commit-01";
    let fp_cancel = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut tx1 = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let claim = claim_idempotency_lease_pg19(
        tx1.conn(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_cancel,
        fp_cancel,
        1_775_100_000,
        30,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx1.commit().await.map_err(|e| e.to_string())?;

    let IdempotentClaimOutcome::ClaimedFresh { lease_token, .. } = claim else {
        return Err("expected ClaimedFresh".to_owned());
    };

    // Start TX2, write business row + OutboxPort::enqueue_event, then DROP/rollback before commit!
    {
        let uow = PgCommandUnitOfWork::begin_write(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let outbox = uow.bound_outbox();
        let oid = ctx.org_id.to_string();
        uow.execute_on_tx(|conn| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ('eff_cancelled', $1, 500)",
                )
                .bind(&oid)
                .execute(conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

        outbox
            .enqueue_event(
                &ctx,
                OutboxEvent {
                    event_id: PrefixedUlid::from_parts("cmd", 1_775_100_000_000, 0, 77)
                        .map_err(|e| e.to_string())?,
                    org_id: ctx.org_id.clone(),
                    topic: "ledger.entry_posted".to_owned(),
                    payload_jcs: r#"{"amount":"500"}"#.to_owned(),
                    occurred_at_utc_ms: 1_775_100_000_000,
                },
            )
            .await
            .map_err(|e| e.to_string())?;

        uow.rollback().await.map_err(|e| e.to_string())?;
    }

    let cancelled_eff: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.dp_effect_ledger WHERE id = 'eff_cancelled'",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        cancelled_eff, 0,
        "rolled-back TX2 must leave 0 business effects"
    );

    // 3. Complete TX2 atomically (business effect + OutboxPort + receipt) then test retry + mismatch
    let expected_result_jcs = canonicalize_jcs_string(&json!({
        "entryId": "jrn_01J00000000000000000000001",
        "amount": { "currency": "RUB", "minor": "1250050" }
    }))
    .map_err(|e| e.to_string())?;

    {
        let uow = PgCommandUnitOfWork::begin_write(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let outbox = uow.bound_outbox();
        let oid = ctx.org_id.to_string();
        uow.execute_on_tx(|conn| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ('eff_committed_1', $1, 1250050)",
                )
                .bind(&oid)
                .execute(conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

        outbox
            .enqueue_event(
                &ctx,
                OutboxEvent {
                    event_id: PrefixedUlid::from_parts("cmd", 1_775_100_000_000, 0, 88)
                        .map_err(|e| e.to_string())?,
                    org_id: ctx.org_id.clone(),
                    topic: "ledger.entry_posted".to_owned(),
                    payload_jcs: expected_result_jcs.clone(),
                    occurred_at_utc_ms: 1_775_100_000_000,
                },
            )
            .await
            .map_err(|e| e.to_string())?;

        let (_receipt_id, _lsn) = uow
            .commit_with_receipt_cas(idem_cancel, &lease_token, 201, &expected_result_jcs)
            .await
            .map_err(|e| e.to_string())?;
    }

    // Simulated response loss after commit + concurrent retries with same fingerprint
    let r_a = {
        let mut tx = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let res = claim_idempotency_lease_pg19(
            tx.conn(),
            ctx.org_id.as_str(),
            "POST /api/v1/ledger/manual-operations",
            idem_cancel,
            fp_cancel,
            1_775_100_005,
            30,
        )
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        res
    };
    match r_a {
        IdempotentClaimOutcome::AlreadyCompleted {
            status_code,
            cached_response_jcs,
            ..
        } => {
            assert_eq!(status_code, 201);
            assert_eq!(cached_response_jcs, expected_result_jcs);
        }
        other => return Err(format!("expected AlreadyCompleted, got {other:?}")),
    }

    // Mutated payload fingerprint -> 409 aifina.idempotency.fingerprint_mismatch
    let mut tx_bad = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let mismatch = claim_cmd_receipt_pg19(
        tx_bad.conn(),
        &CommandReceiptId::generate().to_string(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_cancel,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "lease_ignored",
        1_775_100_050,
    )
    .await;
    assert!(matches!(
        mismatch,
        Err(PgStoreError::IdempotencyPayloadMismatch)
    ));
    if let Err(err) = mismatch {
        let prob = err.to_problem_details();
        assert_eq!(prob.status, 409);
        assert_eq!(prob.code, "aifina.idempotency.fingerprint_mismatch");
    }
    tx_bad.rollback().await.map_err(|e| e.to_string())?;

    // Verify strictly 1 business effect & 1 outbox event exist
    let total_eff: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.dp_effect_ledger WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_eff, 1);

    let total_outbox: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_outbox, 1);

    // 4. Concurrent retries racing on a fresh (org_id, idempotency_key) -> strictly 1 commit & 1 outbox event
    let idem_race = "idem-pg19-concurrent-race-01";
    let fp_race = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let race_expected_jcs = canonicalize_jcs_string(&json!({
        "entryId": "jrn_01J00000000000000000000099",
        "amount": { "currency": "RUB", "minor": "770000" }
    }))
    .map_err(|e| e.to_string())?;

    let mut race_futs = Vec::new();
    for worker_idx in 0..5usize {
        let pool_w = pool_tx.clone();
        let prol_w = prologue.clone();
        let ctx_w = ctx.clone();
        let jcs_w = race_expected_jcs.clone();
        race_futs.push(tokio::spawn(async move {
            let mut tx1_w = aifina_store_pg::begin_write_tx(&pool_w, &prol_w)
                .await
                .map_err(|e| e.to_string())?;
            let outcome = claim_idempotency_lease_pg19(
                tx1_w.conn(),
                ctx_w.org_id.as_str(),
                "POST /api/v1/ledger/manual-operations",
                idem_race,
                fp_race,
                1_775_100_100,
                30,
            )
            .await
            .map_err(|e| e.to_string())?;
            tx1_w.commit().await.map_err(|e| e.to_string())?;

            if let IdempotentClaimOutcome::ClaimedFresh { lease_token, .. } = outcome {
                let uow = PgCommandUnitOfWork::begin_write(&pool_w, &prol_w)
                    .await
                    .map_err(|e| e.to_string())?;
                let outbox = uow.bound_outbox();
                let oid = ctx_w.org_id.to_string();
                let eff_id = format!("eff_race_{worker_idx}");
                uow.execute_on_tx(|conn| {
                    Box::pin(async move {
                        sqlx::query(
                            "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ($1, $2, 770000)",
                        )
                        .bind(&eff_id)
                        .bind(&oid)
                        .execute(conn)
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                outbox
                    .enqueue_event(
                        &ctx_w,
                        OutboxEvent {
                            event_id: PrefixedUlid::from_parts(
                                "cmd",
                                1_775_100_100_000,
                                0,
                                100 + worker_idx as u64,
                            )
                            .map_err(|e| e.to_string())?,
                            org_id: ctx_w.org_id.clone(),
                            topic: "ledger.entry_posted".to_owned(),
                            payload_jcs: jcs_w.clone(),
                            occurred_at_utc_ms: 1_775_100_100_000,
                        },
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let _ = uow
                    .commit_with_receipt_cas(idem_race, &lease_token, 201, &jcs_w)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<&'static str, String>("committed")
            } else {
                Ok("suppressed")
            }
        }));
    }

    let mut committed_workers = 0usize;
    for h in race_futs {
        let res = h.await.map_err(|e| e.to_string())??;
        if res == "committed" {
            committed_workers += 1;
        }
    }
    assert_eq!(
        committed_workers, 1,
        "concurrent race on same (org_id, idempotency_key) must elect strictly 1 committer"
    );

    // Retry returns byte-for-byte stored JCS and DB holds strictly 1 race effect & 1 event
    let mut tx_replay = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let race_replay = claim_idempotency_lease_pg19(
        tx_replay.conn(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_race,
        fp_race,
        1_775_100_105,
        30,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx_replay.commit().await.map_err(|e| e.to_string())?;
    match race_replay {
        IdempotentClaimOutcome::AlreadyCompleted {
            status_code,
            cached_response_jcs,
            ..
        } => {
            assert_eq!(status_code, 201);
            assert_eq!(cached_response_jcs, race_expected_jcs);
        }
        other => return Err(format!("expected AlreadyCompleted, got {other:?}")),
    }

    let total_eff_after_race: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.dp_effect_ledger WHERE org_id = $1 AND amount_minor = 770000",
    )
    .bind(ctx.org_id.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(total_eff_after_race, 1);

    let total_outbox_after_race: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_outbox_after_race, 2);

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unit_of_work_outbox_write_is_rejected_after_its_authz_deadline() -> Result<(), String> {
    let _fn_read_guard = wal_lsn_fn_lock().read().await;
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    let ctx = make_ctx(1, 310);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'UoW Deadline Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 2,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let prologue =
        TenantPrologueCtx::from_tenant_ctx(&ctx, 1, "*", true, false).map_err(|e| e.to_string())?;

    // A deadline in the past is inherited from the caller's scope, like for `TenantTx`.
    let uow = aifina_store_pg::with_authz_valid_until_ms(
        Some(1),
        PgCommandUnitOfWork::begin_write(&pool, &prologue),
    )
    .await
    .map_err(|e| e.to_string())?;
    uow.bound_outbox()
        .enqueue_event(
            &ctx,
            OutboxEvent {
                event_id: PrefixedUlid::from_parts("cmd", 1_775_100_000_000, 0, 310)
                    .map_err(|e| e.to_string())?,
                org_id: ctx.org_id.clone(),
                topic: "ledger.entry_posted".to_owned(),
                payload_jcs: r#"{"amount":"1"}"#.to_owned(),
                occurred_at_utc_ms: 1_775_100_000_000,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    // Deferred constraint triggers run at COMMIT; forcing them now exercises the same guard.
    let guard_result = uow
        .execute_on_tx(|conn| {
            Box::pin(async move {
                sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
                    .execute(conn)
                    .await
                    .map(|_| ())
                    .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
        })
        .await;
    uow.rollback().await.map_err(|e| e.to_string())?;
    let err = guard_result
        .err()
        .ok_or("an expired authz deadline must reject the outbox write")?;
    assert!(
        err.to_string().contains("ERR_AUTHZ_VALID_UNTIL_EXPIRED"),
        "unexpected error: {err}"
    );

    let outbox_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(outbox_rows, 0);
    Ok(())
}
