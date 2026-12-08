//! §4.2 & §4.4 Live `new_production_pg` tests for:
//! - Dedicated Ed25519 `POST /api/v1/partner/assertions/issue` (`TTL <= 45s`), unassigned org / wrong lane / unknown keyId
//! - `BANK_OPERATOR` live server `403` on `is_sensitive` payroll (`fls-ledger?drilldownSensitive=true`),
//!   period close (`/api/v1/ledger/periods/{periodId}/close`), and batch bank sign
//! - `SOD-08` cross-INN ban on `/api/v1/partner/tax/batch-sign`
//! - `DTCG oklch` white-label theme (`PUT`/`GET`, `#E60000` adaptation, owner-only authz).

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{ActorId, SessionId, canonicalize_jcs_string};
use aifina_ports::HumanActorProof;
use hyper::{Method, StatusCode};
use serde_json::json;

use super::{
    PgPartnerCluster, TEST_PARTNER_KEY_ID, http_req, issue_assertion_header, make_ulid, now_secs,
    register_actor_session,
};

#[tokio::test]
async fn p27_live_server_lane_isolation_assertions_sod08_and_theme() -> Result<(), String> {
    let cluster = PgPartnerCluster::start("lane_theme").await?;
    let (rep, addr, cancel) = cluster.boot_production_replica().await?;

    let firm_1 = make_ulid("prt", 20);
    let firm_2 = make_ulid("prt", 21);
    let firm1_owner = make_ulid("usr", 20);
    let firm2_owner = make_ulid("usr", 21);
    let bank_staff_id = make_ulid("pst", 22);
    let bank_ident = make_ulid("usr", 22);
    let lead_staff_id = make_ulid("pst", 23);
    let lead_ident = make_ulid("usr", 23);
    let tenant_1 = make_ulid("ten", 20);
    let org_assigned = make_ulid("org", 20);
    let org_unassigned = make_ulid("org", 21);

    cluster
        .seed_org_on_pod("pod_01", &tenant_1, &org_assigned, &firm1_owner, true)
        .await?;
    cluster
        .seed_org_on_pod("pod_01", &tenant_1, &org_unassigned, &firm1_owner, true)
        .await?;
    cluster
        .activate_direct_license(&rep, &tenant_1, &tenant_1, &org_assigned, &firm1_owner)
        .await?;

    cluster
        .seed_partner_firm(&firm_1, &firm1_owner, "alpha-firm", "Alpha")
        .await?;
    cluster
        .seed_partner_firm(&firm_2, &firm2_owner, "beta-firm", "Beta")
        .await?;
    cluster
        .seed_partner_staff(&bank_staff_id, &firm_1, &bank_ident, "BANK_OPERATOR")
        .await?;
    cluster
        .seed_partner_staff(&lead_staff_id, &firm_1, &lead_ident, "LEAD_ACCOUNTANT")
        .await?;
    cluster
        .seed_client_grant(
            &make_ulid("grt", 20),
            &firm_1,
            &tenant_1,
            &org_assigned,
            None,
        )
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 22),
            &firm_1,
            &bank_staff_id,
            &org_assigned,
            "BANK_OPERATOR",
        )
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 23),
            &firm_1,
            &lead_staff_id,
            &org_assigned,
            "LEAD_ACCOUNTANT",
        )
        .await?;

    // Even with chief_accountant persona, BANK_OPERATOR lane MUST enforce lane isolation!
    register_actor_session(
        &rep,
        "tok_bank_op",
        &tenant_1,
        &org_assigned,
        &bank_ident,
        &make_ulid("ses", 22),
        "builtin.chief_accountant",
        true,
        Some("hp_bank_op"),
    )?;
    register_actor_session(
        &rep,
        "tok_lead_acc",
        &tenant_1,
        &org_assigned,
        &lead_ident,
        &make_ulid("ses", 23),
        "builtin.chief_accountant",
        true,
        Some("hp_lead_acc"),
    )?;
    register_actor_session(
        &rep,
        "tok_firm1_owner",
        &tenant_1,
        &org_assigned,
        &firm1_owner,
        &make_ulid("ses", 24),
        "builtin.owner",
        true,
        Some("hp_f1_owner"),
    )?;
    register_actor_session(
        &rep,
        "tok_firm2_owner",
        &tenant_1,
        &org_unassigned,
        &firm2_owner,
        &make_ulid("ses", 25),
        "builtin.owner",
        true,
        Some("hp_f2_owner"),
    )?;

    // 1. Live `POST /api/v1/partner/assertions/issue` succeeds with dedicated keyId & TTL <= 45s.
    let (st_iss, bank_hdr, bank_val) = issue_assertion_header(
        addr,
        "tok_bank_op",
        &firm_1,
        &org_assigned,
        "BANK_OPERATOR",
        999,
    )
    .await?;
    assert_eq!(st_iss, StatusCode::OK, "issue bank assertion: {bank_val}");
    assert_eq!(bank_val["keyId"], TEST_PARTNER_KEY_ID);
    let ttl = bank_val["payload"]["expiresAt"].as_i64().unwrap_or(0)
        - bank_val["payload"]["issuedAt"].as_i64().unwrap_or(0);
    assert!(ttl > 0 && ttl <= 45, "assertion TTL must be clamped <= 45s");

    // Wrong lane & unassigned org issuance MUST fail 403!
    let (st_wrong_lane, _, _) = issue_assertion_header(
        addr,
        "tok_bank_op",
        &firm_1,
        &org_assigned,
        "LEAD_ACCOUNTANT",
        30,
    )
    .await?;
    assert_eq!(st_wrong_lane, StatusCode::FORBIDDEN);
    let (st_unassigned, _, _) = issue_assertion_header(
        addr,
        "tok_bank_op",
        &firm_1,
        &org_unassigned,
        "BANK_OPERATOR",
        30,
    )
    .await?;
    assert_eq!(st_unassigned, StatusCode::FORBIDDEN);

    // Unknown keyId in X-Partner-Assertion MUST fail 401!
    let mut bad_key = bank_val.clone();
    bad_key["keyId"] = json!("unknown-kid-999");
    let bad_hdr = canonicalize_jcs_string(&bad_key).map_err(|e| e.to_string())?;
    let (st_bad_kid, _) = http_req(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_bank_op",
        &[("X-Partner-Assertion", &bad_hdr)],
        None,
    )
    .await?;
    assert_eq!(st_bad_kid, StatusCode::UNAUTHORIZED);

    // 2. §4.2 Live server `BANK_OPERATOR` lane isolation:
    // (a) `is_sensitive` payroll drilldown -> 403
    let (st_pay, val_pay) = http_req(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?drilldownSensitive=true",
        "tok_bank_op",
        &[("X-Partner-Assertion", &bank_hdr)],
        None,
    )
    .await?;
    assert_eq!(
        st_pay,
        StatusCode::FORBIDDEN,
        "payroll drilldown: {val_pay}"
    );

    // (b) Period close -> 403
    let (st_close, val_close) = http_req(
        addr,
        Method::POST,
        "/api/v1/ledger/periods/2026-11/close",
        "tok_bank_op",
        &[
            ("X-Partner-Assertion", &bank_hdr),
            ("Idempotency-Key", "idem_bank_close_01"),
            ("X-Human-Actor-Proof", "hp_bank_op"),
        ],
        Some(json!({ "bookCode": "RSBU" })),
    )
    .await?;
    assert_eq!(st_close, StatusCode::FORBIDDEN, "period close: {val_close}");

    // (c) Batch bank sign -> 403
    let (st_bsign, val_bsign) = http_req(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_bank_op",
        &[
            ("X-Partner-Assertion", &bank_hdr),
            ("Idempotency-Key", "idem_bank_bsign_01"),
            ("X-Human-Actor-Proof", "hp_bank_op"),
        ],
        Some(json!({ "targets": [{ "inn": "7707083893", "documentId": "doc_1" }] })),
    )
    .await?;
    assert_eq!(st_bsign, StatusCode::FORBIDDEN, "batch sign: {val_bsign}");

    // (d) Allowed: push unsigned payment draft with operation-bound HumanActorProof -> 201!
    let draft_ts = now_secs();
    let bank_aid = ActorId::parse(&bank_ident).map_err(|e| e.to_string())?;
    let bank_sid = SessionId::parse(&make_ulid("ses", 22)).map_err(|e| e.to_string())?;
    rep.register_human_actor_proof(HumanActorProof {
        actor_user_id: bank_aid.clone(),
        session_id: bank_sid.clone(),
        proof_token: "hp_bank_draft_bound".to_owned(),
        issued_at_epoch_seconds: draft_ts,
        max_age_seconds: 3600,
    });
    rep.authz.register_verified_mfa(
        "hp_bank_draft_bound",
        TrustedMfaEvidence {
            actor_user_id: bank_aid,
            session_id: bank_sid,
            factor_kind: "webauthn_passkey".to_owned(),
            verified: true,
            issued_at_epoch_seconds: draft_ts,
            bound_operation: Some("bank.draft.push_unsigned".to_owned()),
            bound_amount_minor: Some(150_000),
            bound_account: Some("40702810000000000001".to_owned()),
        },
    );
    let (st_draft, val_draft) = http_req(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/pay_01J00000000000000000000027/push-draft",
        "tok_bank_op",
        &[
            ("X-Partner-Assertion", &bank_hdr),
            ("Idempotency-Key", "idem_bank_draft_01"),
        ],
        Some(json!({
            "inn": "7707083893",
            "humanProofToken": "hp_bank_draft_bound",
            "bankAccount": "40702810000000000001",
            "amount": { "minor": "150000", "currency": "RUB" }
        })),
    )
    .await?;
    assert_eq!(st_draft, StatusCode::CREATED, "push-draft: {val_draft}");
    let payloads: Vec<String> = sqlx::query_scalar(
        "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='bank.push_payment_order_draft'
         UNION ALL SELECT c.payload_jcs FROM sync_entity_changelog c JOIN cmd_receipt r
         ON r.org_id=c.org_id AND r.id=c.id WHERE r.org_id=$1 AND r.idempotency_key='idem_bank_draft_01'",
    ).bind(&org_assigned).fetch_all(&cluster.su_pod1).await.map_err(|e| e.to_string())?;
    assert_eq!(payloads.len(), 2);
    for raw in payloads {
        let saved: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        assert_eq!(saved["orderId"], "pay_01J00000000000000000000027");
        assert!(saved.get("humanProofToken").is_none());
        assert!(!raw.contains("hp_bank_draft_bound"));
    }

    // 3. `LEAD_ACCOUNTANT` SOD-08 cross-INN ban on `/api/v1/partner/tax/batch-sign`.
    let (st_lead_iss, lead_hdr, _) = issue_assertion_header(
        addr,
        "tok_lead_acc",
        &firm_1,
        &org_assigned,
        "LEAD_ACCOUNTANT",
        45,
    )
    .await?;
    assert_eq!(st_lead_iss, StatusCode::OK);
    let (st_sod08, val_sod08) = http_req(
        addr,
        Method::POST,
        "/api/v1/partner/tax/batch-sign",
        "tok_lead_acc",
        &[
            ("X-Partner-Assertion", &lead_hdr),
            ("Idempotency-Key", "idem_sod08_xinn_01"),
            ("X-Human-Actor-Proof", "hp_lead_acc"),
        ],
        Some(json!({
            "items": [
                { "orgId": org_assigned, "inn": "7707083893", "mchdGuid": "550e8400-e29b-41d4-a716-446655440000" },
                { "orgId": org_unassigned, "inn": "7728168971", "mchdGuid": "550e8400-e29b-41d4-a716-446655440001" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_sod08, StatusCode::FORBIDDEN, "sod08: {val_sod08}");
    assert_eq!(val_sod08["code"], "aifina.auth.tax_hygiene_cross_inn_ban");

    // 4. White-label theme owner-only authz + `#E60000` red_storno adaptation.
    let (st_unauth_put, _) = http_req(
        addr,
        Method::PUT,
        "/api/v1/partner/whitelabel/theme",
        "tok_firm2_owner",
        &[],
        Some(json!({ "partnerFirmId": firm_1, "brandName": "Spoof", "primaryHex": "#112233" })),
    )
    .await?;
    assert_eq!(st_unauth_put, StatusCode::FORBIDDEN);

    let (st_put, val_put) = http_req(
        addr,
        Method::PUT,
        "/api/v1/partner/whitelabel/theme",
        "tok_firm1_owner",
        &[],
        Some(json!({ "partnerFirmId": firm_1, "brandName": "Crimson", "primaryHex": "#E60000" })),
    )
    .await?;
    assert_eq!(st_put, StatusCode::OK, "put theme: {val_put}");
    assert_eq!(val_put["hueAdaptedForRedStornoSafety"], true);

    let (st_get, val_get) = http_req(
        addr,
        Method::GET,
        &format!("/api/v1/partner/whitelabel/theme?partnerFirmId={firm_1}&orgId={org_assigned}"),
        "tok_firm1_owner",
        &[],
        None,
    )
    .await?;
    assert_eq!(st_get, StatusCode::OK, "get theme: {val_get}");
    assert_eq!(
        val_get["tokens"]["ax"]["color"]["accounting"]["red_storno"]["$value"]["css"],
        "oklch(0.5500 0.2200 27.00)"
    );
    assert_eq!(
        val_get["tokens"]["ax"]["color"]["status"]["danger"]["$value"]["css"],
        "oklch(0.5500 0.2200 27.00)"
    );

    cancel.cancel();
    Ok(())
}
