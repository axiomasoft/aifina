use super::*;

pub(super) async fn create_and_stop(fixture: &VaultFixture) -> Result<(String, String), String> {
    let today_iso = utc_date_from_epoch_secs(fixture.now_secs);
    let yesterday_iso = today_iso
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();

    let now_secs = fixture.now_secs;
    // --- INSTANCE 1: Create person party via HTTP + test B2 atomic rollback + register persistent mandate ---
    let state1 = host::boot(fixture).await?;
    let listener1 = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr1 = listener1.local_addr().map_err(|e| e.to_string())?;
    let app1 = crate::jwt_harness::router(Arc::clone(&state1));
    let srv1 = tokio::spawn(async move {
        let _ = axum::serve(listener1, app1).await;
    });

    let pty_id = "pty_01J00000000000000000000655";
    let acct_seat = crate::seat_header::acquire(addr1, "tok_pg_acct").await?;
    let (st_c, raw_c, json_c) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("X-Seat-Grant", &acct_seat),
            ("Idempotency-Key", "idem_pg19_party_0001"),
        ],
        Some(json!({
            "partyId": pty_id,
            "kind": "person",
            "name": "Петрова Мария Андреевна",
            "piiPayload": {
                "fio": "Петрова Мария Андреевна",
                "snils": "112-233-445 95",
                "phone": "+79996660066",
                "email": "petrova@example.ru"
            }
        })),
    )
    .await?;
    assert_eq!(st_c, StatusCode::CREATED, "raw={raw_c}");
    let created_sid = json_c["data"]["piiSubjectId"]
        .as_str()
        .ok_or("missing piiSubjectId")?
        .to_owned();

    // Blocker 2 regression test: duplicate SNILS blind index fails INSIDE PG TX2 after `party_party`
    // and `pii_vault_subject` inserts! PG MUST roll back the entire TX2 so ZERO `201 Created` receipt,
    // ZERO orphan party, and ZERO orphan subject are committed — and retrying the SAME Idempotency-Key
    // MUST NOT replay `201 Created`!
    let pty_dup_id = "pty_01J00000000000000000000656";
    let dup_body = json!({
        "partyId": pty_dup_id,
        "kind": "person",
        "name": "Дубль СНИЛС Ошибка",
        "piiPayload": {
            "fio": "Дубль СНИЛС Ошибка",
            "snils": "112-233-445 95",
            "phone": "+79996660099",
            "email": "dup@example.ru"
        }
    });
    let (st_dup1, raw_dup1, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("X-Seat-Grant", &acct_seat),
            ("Idempotency-Key", "idem_pg19_party_dup_fail"),
        ],
        Some(dup_body.clone()),
    )
    .await?;
    assert_ne!(
        st_dup1,
        StatusCode::CREATED,
        "Blocker 2 regression: failed subject creation MUST NOT return 201 Created: raw={raw_dup1}"
    );
    let dup_party_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1 AND id = $2")
            .bind(fixture.org_id.as_str())
            .bind(pty_dup_id)
            .fetch_one(&fixture.su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        dup_party_cnt, 0,
        "Blocker 2 regression: failed TX2 MUST roll back party_party insert"
    );
    let dup_completed_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.cmd_receipt
         WHERE org_id = $1 AND idempotency_key = 'idem_pg19_party_dup_fail' AND status = 'COMPLETED'",
    )
    .bind(fixture.org_id.as_str())
    .fetch_one(&fixture.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        dup_completed_receipts, 0,
        "Blocker 2 regression: failed subject creation MUST NOT cache a COMPLETED 201 cmd_receipt"
    );
    let (st_dup2, raw_dup2, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("X-Seat-Grant", &acct_seat),
            ("Idempotency-Key", "idem_pg19_party_dup_fail"),
        ],
        Some(dup_body),
    )
    .await?;
    assert_ne!(
        st_dup2,
        StatusCode::CREATED,
        "Blocker 2 regression: retry with same Idempotency-Key MUST NOT replay cached 201 Created: raw={raw_dup2}"
    );

    // Seed an expired CANDIDATE_30D subject on PG, and register a standing retention mandate via
    // production HTTP `POST /api/v1/org/pii/retention-mandates` (persisted atomically to disk, Major 6!).
    let exp_pg_sid = "pii_01J00000000000000000000699".to_owned();
    let seed_ctx = TenantCtx {
        tenant_id: fixture.ten_id.clone(),
        org_id: fixture.org_id.clone(),
        actor_id: fixture.acct_actor.clone(),
        actor_kind: ActorKind::Service,
        session_id: fixture.acct_ses.clone(),
        active_role_id: "sys.worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    state1
        .pii_vault
        .create_person_subject_for_ctx(
            &seed_ctx,
            Arc::clone(&state1.custody),
            exp_pg_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(yesterday_iso.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Кандидат ПГ Истёкший"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79997770099"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            yesterday_iso,
        )
        .await
        .map_err(|e| e.to_string())?;

    let admin_seat = crate::seat_header::acquire(addr1, "tok_pg_admin").await?;
    let (st_mnd, raw_mnd, json_mnd) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/pii/retention-mandates",
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("X-Seat-Grant", &admin_seat),
            ("Idempotency-Key", "idem_pg19_mandate_0001"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({
            "mandateId": "mnd_pg19_prod_001",
            "validFromSecs": now_secs - 60,
            "validUntilSecs": now_secs + 7200
        })),
    )
    .await?;
    assert_eq!(st_mnd, StatusCode::CREATED, "raw={raw_mnd}");
    assert_eq!(json_mnd["data"]["mandateId"], "mnd_pg19_prod_001");
    assert!(
        fixture.mandates_path.exists(),
        "Major 6: retention mandate MUST be persisted durably on disk across restarts"
    );

    // Perform an audited read on Instance 1 so `authz_read_audit` is written in PG!
    let (st_r1, raw_r1, json_r1) = http_call(
        addr1,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_pg_acct")],
        None,
    )
    .await?;
    assert_eq!(st_r1, StatusCode::OK, "raw={raw_r1}");
    assert_eq!(json_r1["data"]["payload"]["fio"], "Петрова Мария Андреевна");

    // Blocker 2: Inspect PG `public.sys_outbox` AND `public.cmd_receipt` directly — ZERO raw PII!
    let outbox_rows = sqlx::query("SELECT payload_jcs FROM public.sys_outbox WHERE org_id = $1")
        .bind(fixture.org_id.as_str())
        .fetch_all(&fixture.su)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        !outbox_rows.is_empty(),
        "expected org.party.upsert row in PG sys_outbox"
    );
    for row in &outbox_rows {
        let p: String = row.try_get(0).map_err(|e| e.to_string())?;
        for forbidden in [
            "Петрова",
            "Мария",
            "112-233-445 95",
            "+79996660066",
            "petrova@example.ru",
            "piiPayload",
        ] {
            assert!(
                !p.contains(forbidden),
                "Blocker 2: raw PII token '{forbidden}' leaked into PG sys_outbox: {p}"
            );
        }
    }
    let receipt_rows = sqlx::query("SELECT result_json FROM public.cmd_receipt WHERE org_id = $1")
        .bind(fixture.org_id.as_str())
        .fetch_all(&fixture.su)
        .await
        .map_err(|e| e.to_string())?;
    for row in &receipt_rows {
        let r: Option<String> = row.try_get(0).map_err(|e| e.to_string())?;
        if let Some(txt) = r {
            for forbidden in [
                "Петрова",
                "112-233-445 95",
                "+79996660066",
                "petrova@example.ru",
            ] {
                assert!(
                    !txt.contains(forbidden),
                    "Blocker 2: raw PII token '{forbidden}' leaked into PG cmd_receipt: {txt}"
                );
            }
        }
    }

    // STOP AND COMPLETELY DROP SERVER INSTANCE 1 (simulating process restart!)
    srv1.abort();
    drop(state1);
    Ok((created_sid, exp_pg_sid))
}
