use super::*;

#[derive(Clone, Copy, Iden)]
enum Wide40Batch {
    Table,
    RowId,
    C01,
    C02,
    C03,
    C04,
    C05,
    C06,
    C07,
    C08,
    C09,
    C10,
    C11,
    C12,
    C13,
    C14,
    C15,
    C16,
    C17,
    C18,
    C19,
    C20,
    C21,
    C22,
    C23,
    C24,
    C25,
    C26,
    C27,
    C28,
    C29,
    C30,
    C31,
    C32,
    C33,
    C34,
    C35,
    C36,
    C37,
    C38,
    C39,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t07_chunk_batch_2500_rows_40_cols() -> Result<(), String> {
    assert_eq!(t07_safe_chunk_rows(40), 400);
    assert_eq!(t07_safe_chunk_rows(7), 500);

    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    // Build 40-column table using sea-query 1.0.2
    let mut create = Table::create();
    create.table(Wide40Batch::Table).if_not_exists().col(
        ColumnDef::new(Wide40Batch::RowId)
            .integer()
            .not_null()
            .primary_key(),
    );
    let cols_39 = [
        Wide40Batch::C01,
        Wide40Batch::C02,
        Wide40Batch::C03,
        Wide40Batch::C04,
        Wide40Batch::C05,
        Wide40Batch::C06,
        Wide40Batch::C07,
        Wide40Batch::C08,
        Wide40Batch::C09,
        Wide40Batch::C10,
        Wide40Batch::C11,
        Wide40Batch::C12,
        Wide40Batch::C13,
        Wide40Batch::C14,
        Wide40Batch::C15,
        Wide40Batch::C16,
        Wide40Batch::C17,
        Wide40Batch::C18,
        Wide40Batch::C19,
        Wide40Batch::C20,
        Wide40Batch::C21,
        Wide40Batch::C22,
        Wide40Batch::C23,
        Wide40Batch::C24,
        Wide40Batch::C25,
        Wide40Batch::C26,
        Wide40Batch::C27,
        Wide40Batch::C28,
        Wide40Batch::C29,
        Wide40Batch::C30,
        Wide40Batch::C31,
        Wide40Batch::C32,
        Wide40Batch::C33,
        Wide40Batch::C34,
        Wide40Batch::C35,
        Wide40Batch::C36,
        Wide40Batch::C37,
        Wide40Batch::C38,
        Wide40Batch::C39,
    ];
    for c in &cols_39 {
        create.col(ColumnDef::new(*c).big_integer().not_null());
    }
    let ddl_sql = create.to_string(PostgresQueryBuilder);
    sqlx::raw_sql(AssertSqlSafe(ddl_sql))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("GRANT SELECT, INSERT ON public.wide40_batch TO axioma_app")
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let worker_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_worker", "aifina_worker_dev"),
        profile: PoolProfile::BackgroundWorker,
        max_connections: 4,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // 2500 rows x 40 cols -> chunk size 400 -> 7 chunks (16_000 params max per batch)
    let chunk_size = t07_safe_chunk_rows(40);
    let mut tx = worker_pool.begin().await.map_err(|e| e.to_string())?;
    let mut chunk_count = 0usize;
    let all_ids: Vec<i32> = (0..2_500).collect();

    for chunk in all_ids.chunks(chunk_size) {
        let mut ins = Query::insert();
        let mut all_cols = vec![Wide40Batch::RowId];
        all_cols.extend_from_slice(&cols_39);
        ins.into_table(Wide40Batch::Table).columns(all_cols);
        for &id in chunk {
            let mut vals: Vec<sea_query::SimpleExpr> = vec![id.into()];
            for i in 0..39 {
                vals.push(i64::from(id + i).into());
            }
            ins.values_panic(vals);
        }
        let (sql, values) = ins.build_sqlx(PostgresQueryBuilder);
        sqlx::query_with(AssertSqlSafe(sql), values)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        chunk_count += 1;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(chunk_count, 7);

    let inserted: i64 = sqlx::query_scalar("SELECT count(*) FROM public.wide40_batch")
        .fetch_one(&worker_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(inserted, 2_500);

    // Also test batch_insert_outbox_chunked & list_pending_outbox_dynamic
    let ctx = make_ctx(1, 301);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Batch Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Major 6: batch_insert_outbox_chunked MUST reject OLTP `aifina_runtime` connections!
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 2,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Major 12: Generate 550 events via real `CommandReceiptId::generate()` in a tight loop
    // (same millisecond!) and verify keyset cursor pagination never skips a single event!
    let events: Vec<OutboxEvent> = (0..550)
        .map(|i| OutboxEvent {
            event_id: CommandReceiptId::generate().into(),
            org_id: ctx.org_id.clone(),
            topic: "batch.sync".to_owned(),
            payload_jcs: format!(r#"{{"seq":{i}}}"#),
            occurred_at_utc_ms: 1_775_100_000_000,
        })
        .collect();
    for pair in events.windows(2) {
        assert!(
            pair[1].event_id.as_str() > pair[0].event_id.as_str(),
            "generated outbox event_ids must be strictly monotonic"
        );
    }

    let prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false).map_err(|e| e.to_string())?;
    let mut rt_tx = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let oltp_batch_err = batch_insert_outbox_chunked(rt_tx.conn(), &events[..1]).await;
    let _ = rt_tx.rollback().await;
    assert!(
        matches!(oltp_batch_err, Err(PgStoreError::InvalidPoolRole(_))),
        "batch_insert_outbox_chunked MUST reject aifina_runtime OLTP connection"
    );

    // The SDK batch writer checks its own login in addition to the typed pool.
    sqlx::raw_sql("CREATE ROLE axioma_worker LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD 'sdk_worker_dev' IN ROLE axioma_app; ALTER ROLE axioma_worker SET search_path = public, axioma, ext;")
        .execute(&su).await.map_err(|e|e.to_string())?;
    let typed_worker = erp_sdk_store_pg::DataPlanePoolFactory::connect_worker(
        &pg.dsn("axioma_worker", "sdk_worker_dev"),
        4,
        3_000,
    )
    .await
    .map_err(|e| e.to_string())?;
    // Both logins are supported. A duplicate in chunk two must roll back chunk one.
    let native = DataPlanePoolFactory::connect_worker(
        &pg.dsn("aifina_worker", "aifina_worker_dev"),
        4,
        3_000,
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut repeated = events.clone();
    repeated.push(events[0].clone());
    assert!(
        batch_insert_outbox_chunked_on_worker(&native, &prologue, &repeated)
            .await
            .is_err()
    );
    let outbox_chunks = batch_insert_outbox_chunked_on_worker(&native, &prologue, &events)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(outbox_chunks, 2);
    assert_eq!(
        batch_insert_outbox_chunked_on_worker(&typed_worker, &prologue, &[])
            .await
            .map_err(|e| e.to_string())?,
        0
    );

    // Keyset-paginate ALL 550 events via `after_event_id` cursor and assert 0 skipped events!
    // Poll with fresh read snapshots in case another parallel test briefly holds an older xid.
    let mut collected_ids = Vec::new();
    let mut cursor: Option<String> = None;
    let poll_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut rtx = aifina_store_pg::begin_read_tx(&worker_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("batch.sync"),
            cursor.as_deref(),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if page.is_empty() {
            if collected_ids.len() >= events.len() || Instant::now() >= poll_deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        cursor = page.last().map(|(id, _)| id.clone());
        collected_ids.extend(page.into_iter().map(|(id, _)| id));
    }
    let expected_ids: Vec<String> = events
        .iter()
        .map(|e| e.event_id.as_str().to_owned())
        .collect();
    assert_eq!(
        collected_ids, expected_ids,
        "keyset cursor pagination must deliver every monotonic event in exact order with 0 skips"
    );

    Ok(())
}
