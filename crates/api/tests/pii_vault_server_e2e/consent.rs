use super::*;

pub(super) async fn revoke_held(addr: SocketAddr, held_sid: &str) -> Result<(), String> {
    // 1. Explicit full shred on held subject -> RFC 9457 HTTP 423 aifina.archive.legal_hold_locked (JCS)!
    let (st_423, raw_423, json_423) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_revoke_full_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_423, StatusCode::LOCKED, "raw={raw_423}");
    assert_eq!(json_423["code"], "aifina.archive.legal_hold_locked");
    assert_eq!(
        raw_423,
        canonicalize_jcs_string(&json_423).map_err(|e| e.to_string())?
    );

    // 2. AI actor calling revoke -> HTTP 403 aifina.auth.ai_execution_forbidden!
    let (st_ai, raw_ai, json_ai) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_ai"),
            ("Idempotency-Key", "idem_p25_revoke_ai_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_ai, StatusCode::FORBIDDEN, "raw={raw_ai}");
    assert_eq!(json_ai["code"], "aifina.auth.ai_execution_forbidden");

    // 2b. Blocker 7: Unregistered human actor MUST fail closed (no fabricated certificate thumbprint)!
    let (st_unreg, raw_unreg, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_unreg"),
            ("Idempotency-Key", "idem_p25_revoke_unreg_0001"),
            ("X-Human-Actor-Proof", "mfa_unreg_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(
        st_unreg,
        StatusCode::FORBIDDEN,
        "unregistered RKN-179 signer MUST be rejected: raw={raw_unreg}"
    );

    // 3. Consent withdrawal on held subject -> HTTP 200, signed by registered officer's real key & name!
    let (st_wd, raw_wd, json_wd) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_withdraw_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_wd, StatusCode::OK, "raw={raw_wd}");
    assert_eq!(json_wd["data"]["vaultStatus"], "RESTRICTED_LEGAL_HOLD");
    assert_eq!(json_wd["data"]["destroyedSlot"], "OPT_OPERATIONAL_DEK");

    Ok(())
}
pub(super) async fn ledger_and_party(addr: SocketAddr, state: &ApiState) -> Result<(), String> {
    // 4. Live POST /api/v1/ledger/manual-operations with RF passport & SNILS -> HTTP 422!
    let writes_before = state
        .committed_business_writes
        .load(std::sync::atomic::Ordering::SeqCst);
    let (st_leak, raw_leak, json_leak) = http_call(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_leak_memo_0001"),
        ],
        Some(json!({
            "bookCode": "RSBU",
            "description": "Выплата по паспорту 4512 345678 и СНИЛС 112-233-445 95"
        })),
    )
    .await?;
    assert_eq!(st_leak, StatusCode::UNPROCESSABLE_ENTITY, "raw={raw_leak}");
    assert!(!raw_leak.contains("4512 345678"));
    assert!(!raw_leak.contains("112-233-445 95"));
    assert!(
        json_leak["violations"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v["code"] == PII_LEAK_VIOLATION_CODE))
    );
    assert_eq!(
        state
            .committed_business_writes
            .load(std::sync::atomic::Ordering::SeqCst),
        writes_before
    );

    // 5a. Blocker 3: Explicit `"core"` sub-object with operational contact (`mobilePhone`) MUST be rejected!
    let (st_bad_core, raw_bad_core, json_bad_core) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_party_bad_core_01"),
        ],
        Some(json!({
            "partyId": "pty_01J00000000000000000000554",
            "kind": "person",
            "name": "Нарушитель Слота",
            "piiPayload": {
                "core": {
                    "fio": "Нарушитель Слота",
                    "mobilePhone": "+79998887766"
                }
            }
        })),
    )
    .await?;
    assert_eq!(
        st_bad_core,
        StatusCode::BAD_REQUEST,
        "Blocker 3: explicit core.mobilePhone MUST be rejected with 400 invalid_payload: raw={raw_bad_core}"
    );
    assert_eq!(json_bad_core["code"], "aifina.validation.invalid_payload");

    // 5. Blocker 3: Live POST /api/v1/org/parties (kind='person') partitions CORE vs OPERATIONAL;
    //    subsequent consent_withdrawal destroys phone, mobilePhone, email, and notes from the archive!
    let pty_id = "pty_01J00000000000000000000555";
    let (st_pty, raw_pty, json_pty) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_party_person_01"),
        ],
        Some(json!({
            "partyId": pty_id,
            "kind": "person",
            "name": "Смирнов Алексей Викторович",
            "piiPayload": {
                "fio": "Смирнов Алексей Викторович",
                "snils": "112-233-445 95",
                "phone": "+79995550055",
                "mobilePhone": "+79995550099",
                "email": "smirnov@example.ru",
                "notes": "предпочитает звонки после 18:00"
            }
        })),
    )
    .await?;
    assert_eq!(st_pty, StatusCode::CREATED, "raw={raw_pty}");
    assert_eq!(json_pty["data"]["name"], format!("Физлицо #{pty_id}"));
    let created_sid = json_pty["data"]["piiSubjectId"]
        .as_str()
        .ok_or("expected piiSubjectId")?;
    assert!(created_sid.starts_with("pii_"));

    // Withdraw consent under active 402-FZ hold on newly created person party:
    let (st_p_wd, raw_p_wd, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_party_person_wd_01"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_p_wd, StatusCode::OK, "raw={raw_p_wd}");

    // Archive read MUST return statutory FIO + SNILS and MUST NOT contain phone, mobilePhone, email, or notes!
    let (st_p_arch, raw_p_arch, json_p_arch) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?mode=archive&purpose=NDFL6_REPORT"),
        &[
            ("Authorization", "Bearer tok_acct"),
            ("X-Human-Actor-Proof", "mfa_acct_proof"),
        ],
        None,
    )
    .await?;
    assert_eq!(st_p_arch, StatusCode::OK, "raw={raw_p_arch}");
    assert_eq!(
        json_p_arch["data"]["payload"]["fio"],
        "Смирнов Алексей Викторович"
    );
    assert_eq!(json_p_arch["data"]["payload"]["snils"], "112-233-445 95");
    assert!(
        json_p_arch["data"]["payload"].get("phone").is_none()
            && json_p_arch["data"]["payload"].get("mobilePhone").is_none()
            && !raw_p_arch.contains("+79995550055")
            && !raw_p_arch.contains("+79995550099"),
        "Blocker 3: phone/mobilePhone MUST NOT survive consent withdrawal in CORE archive: {raw_p_arch}"
    );
    assert!(
        json_p_arch["data"]["payload"].get("email").is_none()
            && !raw_p_arch.contains("smirnov@example.ru"),
        "Blocker 3: email MUST NOT survive consent withdrawal in CORE archive: {raw_p_arch}"
    );
    assert!(
        json_p_arch["data"]["payload"].get("notes").is_none()
            && !raw_p_arch.contains("после 18:00"),
        "Blocker 3: operational notes MUST NOT survive consent withdrawal: {raw_p_arch}"
    );

    Ok(())
}
