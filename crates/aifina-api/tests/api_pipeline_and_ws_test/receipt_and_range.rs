use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_idempotency_replay_precedes_kill_switch_and_license_gate() -> Result<(), String> {
    let srv = spawn_test_server(ApiConfig::default()).await?;
    let auth = format!("Bearer {}", srv.human_token);
    let memo_body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-01",
        "totalDebit": { "minor": "1250050", "currency": "RUB" },
        "totalCredit": { "minor": "1250050", "currency": "RUB" },
        "description": "Opening accrual"
    }))
    .map_err(|e| e.to_string())?;

    // 1. Initial write succeeds (201 Created, X-Idempotency-Replayed: false).
    let (st1, h1, b1) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-replay-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st1, StatusCode::CREATED);
    assert_eq!(
        h1.get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let j1: Value = serde_json::from_slice(&b1).map_err(|e| e.to_string())?;
    assert_eq!(j1["meta"]["idempotencyReplayed"], json!(false));

    // 2. Activate BOTH KillSwitch AND EXPIRED_READ_EXPORT_ONLY simultaneously!
    srv.state.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "emergency freeze".to_owned(),
        retryable: true,
    });
    srv.state
        .set_entitlement_mode(&srv.org_id, EntitlementMode::ExpiredReadExportOnly);

    // 3. Replaying the EXACT SAME Idempotency-Key MUST STILL RETURN 201 with
    //    X-Idempotency-Replayed: true and a BYTE-FOR-BYTE identical JCS body
    //    because Barrier 6 (IdempotencyReplayProbe) executes strictly BEFORE Barrier 7!
    let (st_rep, hr, b_rep) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-replay-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(
        st_rep,
        StatusCode::CREATED,
        "idempotency replay must succeed before KillSwitch/LicenseGate, got: {}",
        String::from_utf8_lossy(&b_rep)
    );
    assert_eq!(
        hr.get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(
        b_rep, b1,
        "replayed response body must be strictly byte-for-byte identical to original response"
    );

    // 4. A NEW Idempotency-Key MUST be blocked by KillSwitch (503)!
    let (st_ks, _hks, _bks) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-new-002"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st_ks, StatusCode::SERVICE_UNAVAILABLE);

    // 5. Clear KillSwitch while keeping EXPIRED_READ_EXPORT_ONLY:
    //    - New write -> 402 Payment Required
    //    - GET /api/v1/org/current -> 200 OK
    //    - POST /api/v1/reports/export/xlsx -> 200 OK (export allowed in EXPIRED_READ_EXPORT_ONLY!)
    srv.state.set_kill_switch(KillSwitchSnapshot::default());
    let (st_lic, _hl, _bl) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-new-003"),
        ],
        memo_body,
    )
    .await?;
    assert_eq!(st_lic, StatusCode::PAYMENT_REQUIRED);

    let (st_get, _hg, _bg) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/org/current",
        &[("Authorization", &auth)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_get, StatusCode::OK);

    let (st_exp, _he, _be) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-export-expired-001"),
        ],
        br#"{"sheetTitle":"OSV"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_exp, StatusCode::OK);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_idempotency_fingerprint_conflict_lease_409_cas_and_streaming_range()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        lease_ttl_secs: Some(5),
        ..ApiConfig::default()
    })
    .await?;
    let auth = format!("Bearer {}", srv.human_token);

    // 1. {b,m,o,p,q,r} path conflict: same Idempotency-Key on /entries/A vs /entries/B -> 422!
    let (st_a, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/entries/jrn_01J0000000000000000000000A/red-storno",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-storno-path-conflict"),
        ],
        br#"{"reason":"correction"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_a, StatusCode::CREATED);

    let (st_b, _, b_b) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/entries/jrn_01J0000000000000000000000B/red-storno",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-storno-path-conflict"),
        ],
        br#"{"reason":"correction"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_b, StatusCode::UNPROCESSABLE_ENTITY);
    let jb: Value = serde_json::from_slice(&b_b).map_err(|e| e.to_string())?;
    assert_eq!(jb["code"], json!("aifina.idempotency.fingerprint_mismatch"));

    // 2. Active lease returns 409 + Retry-After: 2; expired lease takeover + CAS commits strictly ONCE
    //    AND invokes `CommandBus::dispatch` strictly ONCE (zero duplicate financial effects!).
    srv.state
        .committed_business_writes
        .store(0, Ordering::SeqCst);
    srv.command_dispatches.store(0, Ordering::SeqCst);
    srv.state.set_clock_override_epoch_secs(Some(1_775_000_000));
    srv.state
        .simulated_handler_delay_ms
        .store(220, Ordering::SeqCst);

    let addr = srv.addr;
    let auth_c = auth.clone();
    let memo_body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-02",
        "totalDebit": { "minor": "50000", "currency": "RUB" },
        "totalCredit": { "minor": "50000", "currency": "RUB" }
    }))
    .map_err(|e| e.to_string())?;
    let memo_c = memo_body.clone();

    let slow_worker = tokio::spawn(async move {
        http_request(
            addr,
            Method::POST,
            "/api/v1/ledger/manual-operations",
            &[
                ("Authorization", &auth_c),
                ("Content-Type", "application/json"),
                ("Idempotency-Key", "idem-cas-race-001"),
            ],
            memo_c,
        )
        .await
    });

    // Wait 40ms so Worker 1 holds active lease, then send Worker 2 -> 409 + Retry-After: 2!
    tokio::time::sleep(Duration::from_millis(40)).await;
    let (st_409, h_409, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-cas-race-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st_409, StatusCode::CONFLICT);
    assert_eq!(
        h_409.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("2")
    );

    // Advance virtual clock past lease_ttl_secs (+10s) and lower delay to 0 so Worker 3 takes over
    // and commits FIRST, forcing delayed Worker 1's TX2 CAS to see lease_token stolen!
    srv.state.set_clock_override_epoch_secs(Some(1_775_000_010));
    srv.state
        .simulated_handler_delay_ms
        .store(0, Ordering::SeqCst);
    let (st_takeover, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-cas-race-001"),
        ],
        memo_body,
    )
    .await?;
    assert_eq!(st_takeover, StatusCode::CREATED);

    let (st_slow, _, _) = slow_worker.await.map_err(|e| e.to_string())??;
    assert_eq!(
        st_slow,
        StatusCode::CONFLICT,
        "stale worker after lease takeover must fail pre-write CAS with 409 Conflict"
    );
    assert_eq!(
        srv.command_dispatches.load(Ordering::SeqCst),
        1,
        "CommandBus::dispatch must be invoked strictly ONCE across lease takeover (zero duplicate business writes!)"
    );
    assert_eq!(
        srv.state.committed_business_writes.load(Ordering::SeqCst),
        1,
        "CAS must guarantee strictly 1 committed business write across lease takeover!"
    );

    // 3. streaming_artifact + Range replay -> 206 Partial Content!
    let (st_full, h_full, full_bytes) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-stream-range-001"),
        ],
        br#"{"sheetTitle":"Balance"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_full, StatusCode::OK);
    assert_eq!(
        h_full.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert!(full_bytes.len() > 16);

    let (st_part, h_part, part_bytes) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-stream-range-001"),
            ("Range", "bytes=0-15"),
        ],
        br#"{"sheetTitle":"Balance"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_part, StatusCode::PARTIAL_CONTENT);
    assert!(h_part.get("content-range").is_some());
    assert_eq!(part_bytes.as_slice(), &full_bytes[..16]);
    Ok(())
}
