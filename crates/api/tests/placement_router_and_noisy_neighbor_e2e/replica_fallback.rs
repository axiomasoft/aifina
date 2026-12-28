use super::*;

pub(super) async fn verify(
    db: &Database,
    prod_addr: SocketAddr,
    prod_addr_2: SocketAddr,
    lsn1: &str,
    grant: &str,
) -> Result<(), String> {
    // Major 4: Ensure standby has replayed up to Server 2's cached watermark BEFORE pausing
    // standby WAL replay, so a stale cached watermark on Server 2 WOULD have caused a stale
    // standby read if M4 were not enforced!
    let pre_pause_lsn: String = sqlx::query_scalar("SELECT pg_current_wal_lsn()::text")
        .fetch_one(&db.primary)
        .await
        .map_err(|e| e.to_string())?;
    let wait_pre_pause = format!(
        "WAIT FOR LSN '{pre_pause_lsn}' WITH (MODE 'standby_replay', TIMEOUT '5000ms', NO_THROW);"
    );
    let pre_pause_res: String = sqlx::query_scalar(AssertSqlSafe(wait_pre_pause))
        .fetch_one(&db.standby)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(pre_pause_res, "success");

    // Replay after post-commit LSN capture failure on Server 1 MUST NEVER acknowledge
    // on Server 2 without a usable X-Wal-Lsn, and MUST NEVER allow Server 2's older cached
    // watermark to serve the next read from a lagging standby replica!
    sqlx::query("SELECT pg_wal_replay_pause()")
        .execute(&db.standby)
        .await
        .map_err(|e| e.to_string())?;

    // Inject exact M4 fault: allow TX1 lease claim (`status = 'IN_PROGRESS'`) to succeed,
    // let TX2 COMMIT `sys_outbox` + `cmd_receipt` (`status = 'COMPLETED'`), and FAIL strictly
    // on post-commit `axioma.wal_insert_end_lsn()` capture!
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION axioma.wal_insert_end_lsn()
         RETURNS pg_lsn LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
         BEGIN
             IF EXISTS (
                 SELECT 1 FROM public.cmd_receipt
                 WHERE idempotency_key = 'idem-e2e-m4-lsn-fail-001'
                   AND status = 'COMPLETED'
             ) THEN
                 RAISE EXCEPTION 'ERR_SIMULATED_POST_COMMIT_LSN_FAILURE';
             END IF;
             RETURN CASE
                 WHEN (pg_current_wal_insert_lsn() - '0/0'::pg_lsn) % 8192 = 0
                     THEN pg_current_wal_insert_lsn() + 1
                 ELSE pg_current_wal_insert_lsn()
             END;
         END;
         $$;
         ALTER FUNCTION axioma.wal_insert_end_lsn() OWNER TO postgres;
         GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO aifina_runtime, aifina_worker;",
    )
    .execute(&db.primary)
    .await
    .map_err(|e| e.to_string())?;

    let m4_body = article_body(101, "M4 post-commit LSN failure check")?;
    let (st_m4_w1, _, _) = send_http(
        prod_addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-m4-lsn-fail-001"),
        ],
        Some(m4_body.clone()),
    )
    .await?;
    assert_eq!(
        st_m4_w1,
        StatusCode::SERVICE_UNAVAILABLE,
        "write whose post-commit LSN capture fails must return 503 (never acknowledge without watermark)"
    );

    // Retry on Server 2 (which cached older `lsn1` from earlier replay!) while LSN capture is still failing:
    let (st_m4_rep_fail, _, _) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-m4-lsn-fail-001"),
        ],
        Some(m4_body.clone()),
    )
    .await?;
    assert_eq!(
        st_m4_rep_fail,
        StatusCode::SERVICE_UNAVAILABLE,
        "peer replay MUST fail closed (never return 201 without X-Wal-Lsn) when LSN capture fails"
    );

    // Next read on Server 2 (WITHOUT X-Min-Wal-Lsn!) MUST NOT use stale `lsn1` against the paused
    // standby — Server 2 must have invalidated its watermark to ForcePrimary and read fresh data!
    let (st_m4_read_1, hdr_m4_read_1, body_m4_read_1) = send_http(
        prod_addr_2,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_org_c_srv2")],
        None,
    )
    .await?;
    assert_eq!(st_m4_read_1, StatusCode::OK);
    assert_eq!(
        header_val(&hdr_m4_read_1, "x-read-route"),
        Some("primary_fallback"),
        "after failed replay LSN capture, Server 2 must route next read to primary_fallback (never lagging standby)"
    );
    let json_m4_read_1: Value =
        serde_json::from_slice(&body_m4_read_1).map_err(|e| e.to_string())?;
    assert_eq!(
        json_m4_read_1["data"]["outboxCount"],
        json!(3),
        "primary_fallback read on Server 2 must observe the committed M4 write (outboxCount=3)"
    );

    // Restore `axioma.wal_insert_end_lsn()` while standby is STILL paused/lagging!
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION axioma.wal_insert_end_lsn()
         RETURNS pg_lsn LANGUAGE sql VOLATILE PARALLEL UNSAFE AS $$
             SELECT CASE
                 WHEN (pg_current_wal_insert_lsn() - '0/0'::pg_lsn) % 8192 = 0
                     THEN pg_current_wal_insert_lsn() + 1
                 ELSE pg_current_wal_insert_lsn()
             END;
         $$;
         ALTER FUNCTION axioma.wal_insert_end_lsn() OWNER TO aifina_owner;
         GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO aifina_runtime, aifina_worker;",
    )
    .execute(&db.primary)
    .await
    .map_err(|e| e.to_string())?;

    // Retry on Server 2 now succeeds WITH a fresh usable X-Wal-Lsn >= L_commit and updates Server 2's watermark!
    let (st_m4_rep_ok, hdr_m4_rep_ok, _) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-m4-lsn-fail-001"),
        ],
        Some(m4_body),
    )
    .await?;
    assert_eq!(st_m4_rep_ok, StatusCode::CREATED);
    assert_eq!(
        header_val(&hdr_m4_rep_ok, "x-idempotency-replayed"),
        Some("true")
    );
    let lsn_m4_recovered = header_val(&hdr_m4_rep_ok, "x-wal-lsn")
        .ok_or("recovered peer replay MUST return usable X-Wal-Lsn")?
        .to_owned();
    assert_ne!(lsn_m4_recovered, lsn1);

    // Subsequent read on Server 2 (even WITHOUT X-Min-Wal-Lsn!) waits for recovered LSN on paused
    // standby (~500ms) and falls back to primary with 0 stale reads!
    let m4_read_t0 = Instant::now();
    let (st_m4_read_2, hdr_m4_read_2, body_m4_read_2) = send_http(
        prod_addr_2,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_org_c_srv2")],
        None,
    )
    .await?;
    assert_eq!(st_m4_read_2, StatusCode::OK);
    assert!(m4_read_t0.elapsed() >= Duration::from_millis(450));
    assert_eq!(
        header_val(&hdr_m4_read_2, "x-read-route"),
        Some("primary_fallback")
    );
    let json_m4_read_2: Value =
        serde_json::from_slice(&body_m4_read_2).map_err(|e| e.to_string())?;
    assert_eq!(json_m4_read_2["data"]["outboxCount"], json!(3));

    // Mutate again on primary while standby is paused, assert explicit X-Min-Wal-Lsn -> 500ms timeout -> primary_fallback!
    let body_c2 = article_body(102, "Primary fallback check 2")?;
    let (st_w2, hdr_w2, resp_w2) = send_http(
        prod_addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-standby-write-002"),
        ],
        Some(body_c2),
    )
    .await?;
    assert_eq!(
        st_w2,
        StatusCode::CREATED,
        "Org C POST 2 failed: {}",
        String::from_utf8_lossy(&resp_w2)
    );
    let lsn2 = header_val(&hdr_w2, "x-wal-lsn")
        .ok_or("missing X-Wal-Lsn on POST 2")?
        .to_owned();

    let fb_start = Instant::now();
    let (st_r2, hdr_r2, body_r2) = send_http(
        prod_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("X-Min-Wal-Lsn", &lsn2),
        ],
        None,
    )
    .await?;
    let fb_elapsed = fb_start.elapsed();
    assert_eq!(st_r2, StatusCode::OK);
    assert!(
        fb_elapsed >= Duration::from_millis(450),
        "paused standby WAIT FOR LSN must wait ~500ms before fallback (elapsed={fb_elapsed:?})"
    );
    assert_eq!(
        header_val(&hdr_r2, "x-read-route"),
        Some("primary_fallback"),
        "paused standby read must fall back to primary; body={}",
        String::from_utf8_lossy(&body_r2)
    );
    let json_r2: Value = serde_json::from_slice(&body_r2).map_err(|e| e.to_string())?;
    assert_eq!(
        json_r2["data"]["outboxCount"],
        json!(4),
        "primary fallback must return fresh committed outboxCount=4 (0 stale reads)"
    );

    sqlx::query("SELECT pg_wal_replay_resume()")
        .execute(&db.standby)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}
