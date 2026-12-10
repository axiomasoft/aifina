use super::*;

type Core = crate::frb_generated::RustOpaque<crate::api::AifinaLocalCore>;

async fn reopen(
    init: crate::api::InitializedLocalCore,
    dir: String,
    org: aifina_core::OrgId,
    seal: String,
) -> TestResult<Core> {
    crate::api::shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    Ok(crate::api::open_local_core(
        dir,
        org.to_string(),
        "in_memory_test".into(),
        crate::api::KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?)
}

async fn execute(core: &Core, sql: &str) -> TestResult {
    let tx = core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(sql)?;
    tx.commit()?;
    Ok(())
}

async fn stored(core: &Core) -> TestResult<(String, String)> {
    let tx = core.engine.host.begin_immediate_write().await?;
    let row = tx.conn()?.query_row(
        "SELECT status,payload FROM sync_inbox WHERE item_type='finbridge.signed_collection'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    tx.commit()?;
    Ok(row)
}

use super::scenario::page;

async fn check_interrupted(cursor: i64, offline: bool) -> TestResult {
    let (_root, dir, seal, org, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let facts = [
        member(&key, 2, false),
        member(&key, 8, false),
        member(&key, 19, false),
    ];
    let original = if offline {
        archive(&svc, &key, &facts)
    } else {
        page(&svc, &key, 0, &facts)
    };
    // Failure after the opening and WORM delivery were written, before progress commits.
    execute(&init.core,&format!("CREATE TRIGGER interrupt_member BEFORE UPDATE OF processed_cursor ON finbridge_stream WHEN NEW.processed_cursor={cursor} BEGIN SELECT RAISE(ABORT,'interrupt member'); END")).await?;
    let prior = if cursor == 2 { 0 } else { 2 };
    let gateway = Arc::new(Gateway::default());
    if offline {
        assert!(
            crate::FINBRIDGE_ARCHIVE
                .scope(svc.clone(), import(&init.core, &original))
                .await
                .is_err()
        );
    } else {
        let (state, worker) = host(&init.core.engine, &svc, &ctx, &gateway)?;
        gateway.expect(&svc, 0, Some(&facts), None, &key);
        if prior > 0 {
            gateway.expect(&svc, prior, None, None, &key);
        }
        assert!(worker.tick(&state).await.is_err());
        assert!(gateway.0.lock().unwrap().is_empty());
    }
    let (index, raw) = stored(&init.core).await?;
    let expected_index = if prior == 0 { "0" } else { "1" };
    assert_eq!(index, expected_index);
    assert_eq!(
        serde_json::from_str::<Value>(&raw)?["collection"],
        json!(original)
    );
    drop(svc);
    let core = reopen(init, dir, org, seal).await?;
    let svc = service(&ctx, &key);
    let (state, worker) = host(&core.engine, &svc, &ctx, &gateway)?;
    let changed = archive(&svc, &key, &facts[2..]);
    if offline {
        assert!(
            crate::FINBRIDGE_ARCHIVE
                .scope(svc.clone(), import(&core, &changed))
                .await
                .is_err()
        );
    } else {
        if prior > 0 {
            gateway.expect(&svc, prior, None, Some(receipt(&svc, prior)), &key);
        }
        assert!(worker.tick(&state).await.is_err());
    }
    assert_eq!(stored(&core).await?, (index, raw));
    let before = svc
        .inspect(state.semantic_query.as_ref(), &ctx, json!({}))
        .await?
        .data;
    assert_eq!(before["processed"], prior.to_string());
    assert_eq!(
        before["openings"].as_array().unwrap().len(),
        if prior == 0 { 0 } else { 1 }
    );
    execute(&core, "DROP TRIGGER interrupt_member").await?;
    if offline {
        assert_eq!(
            crate::FINBRIDGE_ARCHIVE
                .scope(svc.clone(), import(&core, &changed))
                .await
                .unwrap_err()
                .status,
            409
        );
        assert_eq!(
            crate::FINBRIDGE_ARCHIVE
                .scope(svc.clone(), import(&core, &original))
                .await?,
            "19"
        );
    } else {
        gateway.expect(&svc, 19, None, Some(receipt(&svc, 19)), &key);
        // The donor now offers only 19. It must still be waiting after the recovery tick.
        gateway.expect(&svc, prior, Some(&facts[2..]), None, &key);
        worker.tick(&state).await?;
        assert_eq!(gateway.0.lock().unwrap().len(), 1);
    }
    let p = svc.prefix(state.semantic_query.as_ref(), &ctx).await?;
    assert_eq!(
        (p.processed, p.pending, p.confirmed),
        (19, 19, if offline { 0 } else { 19 })
    );
    let tx = core.engine.host.begin_immediate_write().await?;
    let rows = tx
        .conn()?
        .prepare("SELECT signature_evidence_jcs FROM finbridge_delivery ORDER BY cursor_seq")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), 3);
    for (i, row) in rows.iter().enumerate() {
        let evidence: Value = serde_json::from_str(row)?;
        assert_eq!(evidence["collection"], json!(original));
        assert_eq!(evidence["index"], i);
    }
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM sync_inbox", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn retained_before_first_apply_survives_worker_reopen() -> TestResult {
    check_interrupted(2, false).await
}
#[tokio::test]
async fn rollback_and_pending_ack_precede_changed_pull() -> TestResult {
    check_interrupted(8, false).await
}
#[tokio::test]
async fn changed_archive_resumes_original_through_repeated_rollback() -> TestResult {
    check_interrupted(8, true).await
}

#[tokio::test]
async fn refused_signed_member_survives_receipt_removal_and_scoped_row_restore() -> TestResult {
    let (_root, dir, seal, org, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let mut bad: Value = serde_json::from_str(
        delivery(&key, 0, |f| f["cursorSeq"] = json!("8"))["body"]
            .as_str()
            .unwrap(),
    )?;
    bad["money"]["amount"] = json!("2.00");
    let facts = [member(&key, 2, false), bad, member(&key, 19, false)];
    let original = archive(&svc, &key, &facts);
    assert!(
        crate::FINBRIDGE_ARCHIVE
            .scope(svc.clone(), import(&init.core, &original))
            .await
            .is_err()
    );
    let saved = stored(&init.core).await?;
    let data: Value = serde_json::from_str(&saved.1)?;
    assert_eq!(saved.0, "1");
    assert_eq!(data["collection"], json!(original));
    assert_eq!(
        data["refusal"],
        json!({"index":1,"previous":"2","cursor":"8","reason":"FinBridge digest mismatch"})
    );
    execute(&init.core,"CREATE TEMP TABLE saved AS SELECT * FROM sync_inbox; DELETE FROM sync_inbox; INSERT INTO sync_inbox SELECT * FROM saved; DELETE FROM local_cmd_receipt WHERE command_type LIKE 'finbridge.%'").await?;
    drop(svc);
    let core = reopen(init, dir, org, seal).await?;
    let svc = service(&ctx, &key);
    let changed = page(&svc, &key, 2, &facts[2..]);
    let gateway = Arc::new(Gateway::default());
    let (state, worker) = host(&core.engine, &svc, &ctx, &gateway)?;
    gateway.expect(&svc, 2, None, Some(receipt(&svc, 2)), &key);
    assert_eq!(
        worker.tick(&state).await.unwrap_err().detail,
        "FinBridge digest mismatch"
    );
    assert!(
        crate::FINBRIDGE_ARCHIVE
            .scope(
                svc.clone(),
                import(&core, &archive(&svc, &key, &facts[2..]))
            )
            .await
            .is_err()
    );
    for proof in [
        signed_payload(&key, 2, &facts[2]),
        json!({"kind":"page","after":2,"body":changed.body,"signature":changed.signature,"index":0}),
        json!({"kind":"collection","collection":changed,"index":0}),
    ] {
        assert_eq!(
            svc.dispatch(state.command_bus.as_ref(), &ctx, INGEST, proof)
                .await
                .unwrap_err()
                .status,
            409
        );
    }
    let mut other = ctx.clone();
    other.read_sensitive = false;
    assert_eq!(
        svc.inspect(
            state.semantic_query.as_ref(),
            &other,
            json!({"retained":true})
        )
        .await
        .unwrap_err()
        .status,
        403
    );
    assert_eq!(stored(&core).await?, saved);
    let p = svc.prefix(state.semantic_query.as_ref(), &ctx).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (2, 2, 2));
    Ok(())
}
#[tokio::test]
async fn retained_signed_collection_on_native_bus() -> TestResult {
    let (_root, _, _, _, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    scenario::exercise(
        &service(&ctx, &key),
        &key,
        &ctx,
        init.core.engine.command_bus.as_ref(),
        &NativeSemanticQuery(init.core.engine.host.clone()),
    )
    .await
}

#[tokio::test]
async fn retention_backpressure_retries_exact_selection_before_new_egress() -> TestResult {
    let (_root, _, _, _, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let gateway = Arc::new(Gateway::default());
    let (state, worker) = host(&init.core.engine, &svc, &ctx, &gateway)?;
    let facts = [member(&key, 2, false), member(&key, 8, false)];
    gateway.expect(&svc, 0, Some(&facts), None, &key);
    execute(&init.core,"CREATE TRIGGER storage_full BEFORE INSERT ON sync_inbox BEGIN SELECT RAISE(ABORT,'storage full'); END").await?;
    for _ in 0..2 {
        assert!(
            worker
                .tick(&state)
                .await
                .unwrap_err()
                .detail
                .contains("storage full")
        );
        assert!(
            svc.inspect(state.semantic_query.as_ref(), &ctx, json!({}))
                .await?
                .data
                .is_null()
        );
    }
    assert!(
        svc.dispatch(
            state.command_bus.as_ref(),
            &ctx,
            INGEST,
            signed_payload(&key, 0, &facts[1])
        )
        .await
        .is_err()
    );
    execute(&init.core, "DROP TRIGGER storage_full").await?;
    gateway.expect(&svc, 8, None, Some(receipt(&svc, 8)), &key);
    worker.tick(&state).await?;
    assert_eq!(
        svc.prefix(state.semantic_query.as_ref(), &ctx)
            .await?
            .confirmed,
        8
    );
    assert!(gateway.0.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn remote_ack_through_full_width_cursor_commits_once_after_reopen() -> TestResult {
    let (_root, dir, seal, org, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let gateway = Arc::new(Gateway::default());
    let safe = aifina_core::IJSON_MAX_SAFE_INT;
    {
        let (state, worker) = host(&init.core.engine, &svc, &ctx, &gateway)?;
        gateway.expect(&svc, 0, Some(&[member(&key, safe, false)]), None, &key);
        gateway.expect(&svc, safe, None, Some(receipt(&svc, safe)), &key);
        worker.tick(&state).await?;
        execute(&init.core,&format!("UPDATE finbridge_stream SET effect_version={safe}; CREATE TRIGGER reject_confirmation BEFORE UPDATE OF confirmed_ack_cursor ON finbridge_stream BEGIN SELECT RAISE(ABORT,'confirmation fault'); END")).await?;
        let next = [member(&key, safe + 1, false)];
        gateway.expect(&svc, safe, Some(&next), None, &key);
        gateway.expect(&svc, safe + 1, None, Some(receipt(&svc, safe + 1)), &key);
        assert!(
            worker
                .tick(&state)
                .await
                .unwrap_err()
                .detail
                .contains("confirmation fault")
        );
    }
    drop(svc);
    let core = reopen(init, dir, org, seal).await?;
    execute(
        &core,
        &format!(
            "DROP TRIGGER reject_confirmation; UPDATE finbridge_stream SET effect_version={}",
            i64::MAX - 1
        ),
    )
    .await?;
    let svc = service(&ctx, &key);
    let (state, worker) = host(&core.engine, &svc, &ctx, &gateway)?;
    gateway.expect(&svc, safe + 1, None, Some(receipt(&svc, safe + 1)), &key);
    let last = [member(&key, i64::MAX, false)];
    gateway.expect(&svc, safe + 1, Some(&last), None, &key);
    gateway.expect(&svc, i64::MAX, None, Some(receipt(&svc, i64::MAX)), &key);
    worker.tick(&state).await?;
    for (cursor, version, count) in [
        (safe, safe, 1),
        (safe + 1, safe + 1, 2),
        (i64::MAX, i64::MAX, 3),
    ] {
        let data = svc
            .inspect(
                state.semantic_query.as_ref(),
                &ctx,
                json!({"cursor":cursor.to_string(),"effectVersion":version.to_string()}),
            )
            .await?
            .data;
        assert_eq!(data["openings"].as_array().unwrap().len(), count);
        assert_eq!(data["confirmed"], i64::MAX.to_string());
    }
    gateway.expect(&svc, i64::MAX, Some(&[]), None, &key);
    worker.tick(&state).await?;
    let tx = core.engine.host.begin_immediate_write().await?;
    let (confirmed,rows):(String,i64)=tx.conn()?.query_row("SELECT ack_receipt_jcs,(SELECT count(*) FROM local_cmd_receipt WHERE command_type='finbridge.confirm_ack') FROM finbridge_stream",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(
        serde_json::from_str::<Value>(&confirmed)?["cursor"],
        i64::MAX.to_string()
    );
    assert_eq!(rows, 3);
    tx.commit()?;
    Ok(())
}
