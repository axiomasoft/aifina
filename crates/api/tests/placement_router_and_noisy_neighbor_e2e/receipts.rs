use super::*;

pub(super) async fn replay(
    server: &Server,
    db: &Database,
    tenants: &Tenants,
    grant: &str,
) -> Result<(SocketAddr, String), String> {
    // Reject override headers fail-closed
    for (hdr, val) in [
        ("X-Org-Concurrency-Limit", "10"),
        ("X-Org-Wait-Timeout-Ms", "5000"),
        ("X-Rate-Limit-Override", "true"),
    ] {
        let (st, _, _) = send_http(
            server.addr,
            Method::GET,
            "/api/v1/org/current",
            vec![("Authorization", "Bearer tok_org_c"), (hdr, val)],
            None,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "header {hdr}={val} must fail closed"
        );
    }

    // Write via POST on Org C -> propagates post-commit X-Wal-Lsn header
    let body_c1 = article_body(100, "Standby sync check 1")?;
    let (st_w1, hdr_w1, resp_w1) = send_http(
        server.addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1.clone()),
    )
    .await?;
    assert_eq!(
        st_w1,
        StatusCode::CREATED,
        "Org C POST 1 failed: {}",
        String::from_utf8_lossy(&resp_w1)
    );
    let lsn1 = header_val(&hdr_w1, "x-wal-lsn")
        .ok_or("missing X-Wal-Lsn on write response")?
        .to_owned();

    // Read on Org C with X-Min-Wal-Lsn -> Standby WAIT FOR LSN 'success' -> standby_replica!
    let (st_r1, hdr_r1, body_r1) = send_http(
        server.addr,
        Method::GET,
        "/api/v1/org/current",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("X-Min-Wal-Lsn", &lsn1),
        ],
        None,
    )
    .await?;
    assert_eq!(st_r1, StatusCode::OK);
    assert_eq!(
        header_val(&hdr_r1, "x-read-route"),
        Some("standby_replica"),
        "synced standby read must return X-Read-Route: standby_replica; body={}",
        String::from_utf8_lossy(&body_r1)
    );
    let json_r1: Value = serde_json::from_slice(&body_r1).map_err(|e| e.to_string())?;
    assert_eq!(json_r1["data"]["orgVisible"], json!(true));
    assert_eq!(json_r1["data"]["outboxCount"], json!(2)); // 1 worker bootstrap + 1 POST write

    // Blocker 1: Verify Barrier 6 completed replay returns 201 EVEN WITH KillSwitch active,
    // emits X-Idempotency-Replayed: true + X-Wal-Lsn, and matches the ORIGINAL response body
    // BYTE-FOR-BYTE across BOTH same-server replay AND a completely separate Server 2 (restart)!
    assert_eq!(
        header_val(&hdr_w1, "x-idempotency-replayed"),
        Some("false"),
        "initial unary response must set X-Idempotency-Replayed: false"
    );
    server.state.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "incident_freeze".to_owned(),
        retryable: true,
    });
    let (st_replay, hdr_replay, body_replay) = send_http(
        server.addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1.clone()),
    )
    .await?;
    assert_eq!(
        st_replay,
        StatusCode::CREATED,
        "Barrier 6 replay must precede Barrier 7 KillSwitch even with PlacementRouter wired"
    );
    assert_eq!(
        header_val(&hdr_replay, "x-idempotency-replayed"),
        Some("true")
    );
    assert_eq!(header_val(&hdr_replay, "x-wal-lsn"), Some(lsn1.as_str()));
    assert_eq!(
        body_replay, resp_w1,
        "same-server replay MUST match ORIGINAL JCS response body BYTE-FOR-BYTE"
    );

    // Export an XLSX streaming artifact on Server 1 BEFORE spinning up Server 2 so we verify
    // shared PG custody serves both full (200) and Range (206) replays across restarts/peers!
    server.state.set_kill_switch(KillSwitchSnapshot::default());
    let xlsx_req_body = br#"{"sheetTitle":"CrossPeerRestart"}"#.to_vec();
    let (st_xlsx_1, hdr_xlsx_1, xlsx_orig_bytes) = send_http(
        server.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-xlsx-restart-001"),
        ],
        Some(xlsx_req_body.clone()),
    )
    .await?;
    assert_eq!(
        st_xlsx_1,
        StatusCode::OK,
        "Server 1 XLSX export failed: {}",
        String::from_utf8_lossy(&xlsx_orig_bytes)
    );
    assert_eq!(
        header_val(&hdr_xlsx_1, "x-idempotency-replayed"),
        Some("false")
    );
    assert!(
        header_val(&hdr_xlsx_1, "x-wal-lsn").is_some(),
        "initial PG XLSX export must include X-Wal-Lsn"
    );
    assert!(xlsx_orig_bytes.len() > 20);

    // Spin up a brand-new Server 2 (empty in-memory state, simulating restart / peer replica)
    // with a HIGHER policy_epoch=2 and KillSwitch engaged, and replay BOTH the unary receipt
    // AND the XLSX streaming artifact (full + Range 206)!
    let prod_state_2 = Arc::new(
        ApiState::new_production_pg(
            ApiConfig::default(),
            server.config.clone(),
            CancellationToken::new(),
        )
        .await
        .map_err(|p| format!("server 2 new_production_pg failed: {}", p.detail))?,
    );
    prod_state_2
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_prod2_c".to_owned(),
                org_id: tenants.c.org.clone(),
                user_id: tenants.c.actor.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "placement_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&prod_state_2).reg(
        "tok_org_c_srv2",
        BearerSession {
            tenant_id: tenants.c.tenant.clone(),
            org_id: tenants.c.org.clone(),
            actor_id: tenants.c.actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: tenants.c.session.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 2,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    prod_state_2.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "peer_server_freeze".to_owned(),
        retryable: true,
    });
    let app2 = crate::jwt_harness::router(Arc::clone(&prod_state_2));
    let listener2 = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let prod_addr_2 = listener2.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    let (st_replay_2, hdr_replay_2, body_replay_2) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1),
    )
    .await?;
    assert_eq!(
        st_replay_2,
        StatusCode::CREATED,
        "Server 2 must replay PG-persisted cmd_receipt cleanly across restarts/peers"
    );
    assert_eq!(
        header_val(&hdr_replay_2, "x-idempotency-replayed"),
        Some("true")
    );
    assert_eq!(header_val(&hdr_replay_2, "x-wal-lsn"), Some(lsn1.as_str()));
    assert_eq!(
        body_replay_2, resp_w1,
        "Server 2 replay MUST match Server 1 ORIGINAL JCS response BYTE-FOR-BYTE even with different policyEpoch/correlationId"
    );

    // Blocker 1 (XLSX cross-server replay): Server 2 has ZERO local custody memory, yet serves
    // both FULL (200) and byte-range (206) XLSX bytes identically from shared PG custody!
    let (st_xlsx_rep, hdr_xlsx_rep, xlsx_rep_bytes) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-xlsx-restart-001"),
        ],
        Some(xlsx_req_body.clone()),
    )
    .await?;
    assert_eq!(
        st_xlsx_rep,
        StatusCode::OK,
        "Server 2 must serve XLSX replay bytes from shared PG custody: {}",
        String::from_utf8_lossy(&xlsx_rep_bytes)
    );
    assert_eq!(
        header_val(&hdr_xlsx_rep, "x-idempotency-replayed"),
        Some("true")
    );
    assert!(header_val(&hdr_xlsx_rep, "x-wal-lsn").is_some());
    assert_eq!(
        xlsx_rep_bytes, xlsx_orig_bytes,
        "Server 2 XLSX replay bytes must match Server 1 ORIGINAL XLSX bytes BYTE-FOR-BYTE"
    );

    let (st_xlsx_part, hdr_xlsx_part, xlsx_part_bytes) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-xlsx-restart-001"),
            ("Range", "bytes=0-15"),
        ],
        Some(xlsx_req_body),
    )
    .await?;
    assert_eq!(st_xlsx_part, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        header_val(&hdr_xlsx_part, "x-idempotency-replayed"),
        Some("true")
    );
    assert!(header_val(&hdr_xlsx_part, "x-wal-lsn").is_some());
    assert_eq!(xlsx_part_bytes.as_slice(), &xlsx_orig_bytes[..16]);

    // Verify strictly 0 duplicate outbox events committed in PG across both replays!
    let outbox_cnt_after_replays: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.sys_outbox WHERE org_id = $1 AND topic = 'org.article.create'",
    )
    .bind(tenants.c.org.as_str())
    .fetch_one(&db.primary)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        outbox_cnt_after_replays, 1,
        "cross-server HTTP retries MUST commit strictly 1 outbox event in PG"
    );
    prod_state_2.set_kill_switch(KillSwitchSnapshot::default());

    Ok((prod_addr_2, lsn1))
}
