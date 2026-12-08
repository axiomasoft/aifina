use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m12_outbox_concurrent_late_commit_never_skipped() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = make_ctx(1, 305);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Outbox M12 Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false).map_err(|e| e.to_string())?;

    // Case A: Tx1 acquires smaller event_id + smaller tx_xid, stays open while Tx2 acquires
    // larger event_id + larger tx_xid and commits FIRST. Reader MUST hold back Tx2 until Tx1
    // finishes, then deliver BOTH with 0 skips!
    let ev_1 = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_a".to_owned(),
        payload_jcs: r#"{"seq":1}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_001,
    };
    let ev_2 = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_a".to_owned(),
        payload_jcs: r#"{"seq":2}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_002,
    };
    assert!(ev_1.event_id.as_str() < ev_2.event_id.as_str());

    let mut tx1 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx1.conn(), &ev_1)
        .await
        .map_err(|e| e.to_string())?;

    let mut tx2 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx2.conn(), &ev_2)
        .await
        .map_err(|e| e.to_string())?;
    tx2.commit().await.map_err(|e| e.to_string())?;

    // While tx1 is still open, tx2's row MUST NOT be returned (prevents advancing cursor past tx1!)
    {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let mid_page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_a"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        assert!(
            mid_page.is_empty(),
            "tx2 MUST be held back while earlier tx1 is still uncommitted (got {mid_page:?})"
        );
    }

    // Now commit tx1 -> both ev_1 and ev_2 become visible together in strict order!
    tx1.commit().await.map_err(|e| e.to_string())?;
    let mut case_a_ids = Vec::new();
    let deadline_a = Instant::now() + Duration::from_secs(5);
    while case_a_ids.len() < 2 && Instant::now() < deadline_a {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_a"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !page.is_empty() {
            case_a_ids = page.into_iter().map(|(id, _)| id).collect();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        case_a_ids,
        vec![
            ev_1.event_id.as_str().to_owned(),
            ev_2.event_id.as_str().to_owned()
        ],
        "both concurrent events must be delivered in exact xid order with 0 skips"
    );

    // Case B: Cross-process out-of-order ID allocation: Process 1 allocates SMALLER event_id
    // BEFORE Process 2 allocates LARGER event_id; Process 2 inserts & commits FIRST and reader
    // advances cursor past Process 2's event; THEN Process 1 inserts & commits its smaller ID.
    // Because cursor orders by `(tx_xid, event_id)`, Process 1's late event MUST STILL BE DELIVERED!
    let ev_small_late = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_b".to_owned(),
        payload_jcs: r#"{"who":"late_small_id"}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_010,
    };
    let ev_large_early = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_b".to_owned(),
        payload_jcs: r#"{"who":"early_large_id"}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_011,
    };
    assert!(ev_small_late.event_id.as_str() < ev_large_early.event_id.as_str());

    // Process 2 inserts & commits ev_large_early FIRST
    let mut tx_b2 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx_b2.conn(), &ev_large_early)
        .await
        .map_err(|e| e.to_string())?;
    tx_b2.commit().await.map_err(|e| e.to_string())?;

    // Reader polls and advances cursor past ev_large_early
    let mut first_cursor: Option<OutboxCursor> = None;
    let deadline_b1 = Instant::now() + Duration::from_secs(5);
    while first_cursor.is_none() && Instant::now() < deadline_b1 {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let (page, cur) = list_pending_outbox_with_cursor(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !page.is_empty() {
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].0, ev_large_early.event_id.as_str());
            first_cursor = cur;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cursor_after_large = first_cursor.ok_or("expected ev_large_early to be polled")?;

    // NOW Process 1 inserts & commits its SMALLER event_id (`ev_small_late < ev_large_early`)
    let mut tx_b1 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx_b1.conn(), &ev_small_late)
        .await
        .map_err(|e| e.to_string())?;
    tx_b1.commit().await.map_err(|e| e.to_string())?;

    // Polling with BOTH typed cursor AND plain `after_event_id = Some(ev_large_early)` MUST
    // deliver `ev_small_late` (0 skips!)
    let mut delivered_typed = Vec::new();
    let mut delivered_plain = Vec::new();
    let deadline_b2 = Instant::now() + Duration::from_secs(5);
    while (delivered_typed.is_empty() || delivered_plain.is_empty()) && Instant::now() < deadline_b2
    {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let (p_typed, _) = list_pending_outbox_with_cursor(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            Some(&cursor_after_large),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        let p_plain = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            Some(ev_large_early.event_id.as_str()),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !p_typed.is_empty() && !p_plain.is_empty() {
            delivered_typed = p_typed;
            delivered_plain = p_plain;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(delivered_typed.len(), 1);
    assert_eq!(delivered_typed[0].0, ev_small_late.event_id.as_str());
    assert_eq!(delivered_plain.len(), 1);
    assert_eq!(delivered_plain[0].0, ev_small_late.event_id.as_str());

    Ok(())
}
