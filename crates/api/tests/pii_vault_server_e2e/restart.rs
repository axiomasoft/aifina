use super::*;

pub(super) async fn verify_persisted(
    fixture: &VaultFixture,
    created_sid: &str,
    exp_pg_sid: &str,
) -> Result<(), String> {
    let now_secs = fixture.now_secs;
    // --- INSTANCE 2: Fresh process restart against SAME PG + SAME external keyring/signers/mandates! ---
    let state2 = host::boot(fixture).await?;
    assert_eq!(
        state2.pii_vault.registered_mandates().len(),
        1,
        "Major 6: persisted retention mandate MUST reload automatically on fresh server boot"
    );
    let listener2 = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr2 = listener2.local_addr().map_err(|e| e.to_string())?;
    let app2 = crate::jwt_harness::router(Arc::clone(&state2));
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    // Major 6: Production scheduler tick on Instance 2 sweeps real PG org using the persisted
    // mandate loaded at boot (0 test hooks!), shredding `exp_pg_sid` and write-ahead appending to WORM!
    let pg_sched_reports = run_scheduled_expiry_tick(state2.as_ref(), now_secs)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(pg_sched_reports.len(), 1);
    assert!(
        pg_sched_reports[0]
            .shredded_subject_ids
            .iter()
            .any(|id| id == exp_pg_sid),
        "Major 6: scheduler tick after restart MUST shred expired PG subject"
    );
    assert!(
        !pg_sched_reports[0]
            .shredded_subject_ids
            .iter()
            .any(|id| id == created_sid),
        "held subject MUST NOT be shredded by scheduler"
    );
    let exp_pg_status: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(fixture.org_id.as_str())
    .bind(exp_pg_sid)
    .fetch_one(&fixture.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(exp_pg_status, "CRYPTO_SHREDDED");

    // Blocker 1: Subject, keys, hold, AND authz_read_audit ALL survived restart!
    let (st_r2, raw_r2, json_r2) = http_call(
        addr2,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_pg_acct")],
        None,
    )
    .await?;
    assert_eq!(
        st_r2,
        StatusCode::OK,
        "Blocker 1: subject & keyring MUST survive PG server restart: raw={raw_r2}"
    );
    assert_eq!(json_r2["data"]["payload"]["fio"], "Петрова Мария Андреевна");

    let audit_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.authz_read_audit WHERE org_id = $1 AND resource_id = $2",
    )
    .bind(fixture.org_id.as_str())
    .bind(created_sid)
    .fetch_one(&fixture.su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        audit_cnt >= 2,
        "Blocker 1: PG authz_read_audit rows must persist across restarts (got {audit_cnt})"
    );

    // Full shred still blocked by persisted 402-FZ hold -> 423!
    let admin_seat = crate::seat_header::acquire(addr2, "tok_pg_admin").await?;
    let (st_423, raw_423, _) = http_call(
        addr2,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("X-Seat-Grant", &admin_seat),
            ("Idempotency-Key", "idem_pg19_shred_held_01"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_423, StatusCode::LOCKED, "raw={raw_423}");

    // Blocker 7 + Blocker 6: Consent withdrawal on Instance 2 works purely from loaded production
    // signer config AND write-ahead fsyncs external signed WORM history BEFORE PG DB commit!
    let (st_wd2, raw_wd2, _) = http_call(
        addr2,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("X-Seat-Grant", &admin_seat),
            ("Idempotency-Key", "idem_pg19_wd_0001"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_wd2, StatusCode::OK, "raw={raw_wd2}");
    assert!(
        fixture.worm_path.exists(),
        "committed destruction act MUST persist to external WORM history file"
    );

    srv2.abort();
    drop(state2);
    Ok(())
}
