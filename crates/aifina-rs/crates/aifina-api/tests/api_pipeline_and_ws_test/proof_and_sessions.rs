#[path = "proof_and_sessions/jcs_response.rs"]
mod jcs_response;

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_r2_regression_seams_human_proof_sibling_org_epoch_ws_lossless_and_jcs_500()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig::default()).await?;
    let human_auth = format!("Bearer {}", srv.human_token);
    let svc_auth = format!("Bearer {}", srv.service_token);
    let now = 1_775_200_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));

    // --- Blocker 2: Unsigned FinBridge wakeup MUST reject Bearer auth (401) & never dispatch ---
    srv.command_dispatches.store(0, Ordering::SeqCst);
    let (st_unsigned_fb, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-unsigned-fb-001"),
        ],
        br#"{"cursorSeq":"42"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_unsigned_fb, StatusCode::UNAUTHORIZED);
    assert_eq!(srv.command_dispatches.load(Ordering::SeqCst), 0);

    // Unsigned FlexCRM seam MUST also reject Bearer auth (401)!
    let (st_unsigned_crm, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-99/invoices",
        &[("Authorization", &human_auth)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_unsigned_crm, StatusCode::UNAUTHORIZED);

    // --- Blocker 3: bank.push_payment_order_draft enforces ActorKind::Human + fresh bound HumanActorProof ---
    let push_path = "/api/v1/bank/payment-orders/pay_01J00000000000000000000010/push-draft";
    let push_body_no_proof = br#"{"amount":{"currency":"RUB","minor":"10000"}}"#.to_vec();

    // 3a. Service session rejected (403)!
    let (st_svc, _, b_svc) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &svc_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-svc-001"),
        ],
        push_body_no_proof.clone(),
    )
    .await?;
    assert_eq!(st_svc, StatusCode::FORBIDDEN);
    assert_eq!(
        serde_json::from_slice::<Value>(&b_svc).map_err(|e| e.to_string())?["code"],
        json!("aifina.auth.ai_execution_forbidden")
    );

    // 3b. Human session WITHOUT proof rejected (403)!
    let (st_no_proof, _, _) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-noproof-001"),
        ],
        push_body_no_proof,
    )
    .await?;
    assert_eq!(st_no_proof, StatusCode::FORBIDDEN);

    // 3c. Human session with EXPIRED proof (> 300s) rejected (403)!
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: srv.actor_id.clone(),
        session_id: srv.session_id.clone(),
        proof_token: "mfa-expired-001".to_owned(),
        issued_at_epoch_seconds: now - 301,
        max_age_seconds: 300,
    });
    let (st_exp_proof, _, _) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-expproof-001"),
        ],
        br#"{"amount":{"currency":"RUB","minor":"10000"},"humanProofToken":"mfa-expired-001"}"#
            .to_vec(),
    )
    .await?;
    assert_eq!(st_exp_proof, StatusCode::FORBIDDEN);

    // 3d. Human session with ANOTHER session's proof rejected (403)!
    let other_session =
        SessionId::parse("ses_01J00000000000000000000099").map_err(|e| e.to_string())?;
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: srv.actor_id.clone(),
        session_id: other_session,
        proof_token: "mfa-wrong-session-001".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_wrong_ses, _, _) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-wrongses-001"),
        ],
        br#"{"amount":{"currency":"RUB","minor":"10000"},"humanProofToken":"mfa-wrong-session-001"}"#
            .to_vec(),
    )
    .await?;
    assert_eq!(st_wrong_ses, StatusCode::FORBIDDEN);
    assert_eq!(srv.command_dispatches.load(Ordering::SeqCst), 0);

    // 3e. Human session with FRESH, actor+session+operation+amount+account-bound proof succeeds (201)!
    for token in ["mfa-valid-fresh-001", "mfa-valid-fresh-002"] {
        srv.state.register_human_actor_proof(HumanActorProof {
            actor_user_id: srv.actor_id.clone(),
            session_id: srv.session_id.clone(),
            proof_token: token.to_owned(),
            issued_at_epoch_seconds: now - 10,
            max_age_seconds: 300,
        });
        srv.state.authz.register_verified_mfa(
            token,
            TrustedMfaEvidence {
                actor_user_id: srv.actor_id.clone(),
                session_id: srv.session_id.clone(),
                factor_kind: "webauthn_passkey".to_owned(),
                verified: true,
                issued_at_epoch_seconds: now - 10,
                bound_operation: Some("bank.draft.push_unsigned".to_owned()),
                bound_amount_minor: Some(10_000),
                bound_account: Some("40702810900000001234".to_owned()),
            },
        );
    }
    let (st_ok_push, _, first_body) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-valid-001"),
        ],
        br#"{"amount":{"currency":"RUB","minor":"10000"},"bankAccount":"40702810900000001234","humanProofToken":"mfa-valid-fresh-001"}"#
            .to_vec(),
    )
    .await?;
    assert_eq!(st_ok_push, StatusCode::CREATED);
    assert_eq!(srv.command_dispatches.load(Ordering::SeqCst), 1);

    let stored = srv
        .last_payload
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert_eq!(stored["orderId"], "pay_01J00000000000000000000010");
    assert!(stored.get("humanProofToken").is_none());
    let (status, _, replay) = http_request(
        srv.addr, Method::POST, push_path, &[
            ("Authorization", &human_auth), ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-valid-001"),
        ],
        br#"{"amount":{"currency":"RUB","minor":"10000"},"bankAccount":"40702810900000001234","humanProofToken":"mfa-valid-fresh-002"}"#.to_vec(),
    ).await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(replay, first_body);
    assert_eq!(srv.command_dispatches.load(Ordering::SeqCst), 1);

    let (conflicting_order, _, problem) = http_request(
        srv.addr,
        Method::POST,
        push_path,
        &[
            ("Authorization", &human_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-push-conflicting-order"),
        ],
        br#"{"amount":{"currency":"RUB","minor":"10000"},"bankAccount":"40702810900000001234","humanProofToken":"mfa-valid-fresh-002","orderId":"pay_01J00000000000000000000011"}"#.to_vec(),
    )
    .await?;
    assert_eq!(conflicting_order, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<Value>(&problem).map_err(|e| e.to_string())?["code"],
        "aifina.validation.invalid_payload"
    );
    assert_eq!(srv.command_dispatches.load(Ordering::SeqCst), 1);

    // --- Major 1: Sibling token per-org policy_epoch & strict identity parsing (0 defaults!) ---
    let org_b = OrgId::parse("org_01J0000000000000000000000B").map_err(|e| e.to_string())?;
    srv.state.set_policy_epoch(&org_b, 5); // default org is still epoch 1!
    let base_claims = SiblingJwsClaims {
        iss: "urn:axioma:flexcrm".to_owned(),
        aud: "urn:axioma:aifina".to_owned(),
        account_id: "ten_01J00000000000000000000001".to_owned(),
        company_id: org_b.to_string(),
        subject_id: srv.actor_id.to_string(),
        actor_kind: "human".to_owned(),
        active_role_id: "role_chief_accountant".to_owned(),
        crm_policy_epoch: 1,
        aifina_policy_epoch: 1, // matches default org (1), STALE for org_b (5)!
        jti: "jti-orgb-stale-001".to_owned(),
        iat: now,
        exp: now + 30,
    };
    let stale_orgb_jws = sign_sibling_jws(&srv.sibling_sk, &base_claims)?;
    let (st_orgb_stale, _, b_orgb_stale) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-b/invoices",
        &[("X-Flex-Sibling-Token", &stale_orgb_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_orgb_stale, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&b_orgb_stale).map_err(|e| e.to_string())?["code"],
        json!("aifina.auth.policy_epoch_stale")
    );

    // Matching org_b epoch 5 succeeds with org_b context!
    let mut fresh_orgb = base_claims.clone();
    fresh_orgb.jti = "jti-orgb-fresh-001".to_owned();
    fresh_orgb.aifina_policy_epoch = 5;
    let fresh_orgb_jws = sign_sibling_jws(&srv.sibling_sk, &fresh_orgb)?;
    let (st_orgb_ok, _, b_orgb_ok) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-b/invoices",
        &[("X-Flex-Sibling-Token", &fresh_orgb_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_orgb_ok, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b_orgb_ok).map_err(|e| e.to_string())?["data"]["orgId"],
        json!(org_b.to_string())
    );

    // Malformed signed identity claims MUST reject (401), NEVER substitute defaults!
    for (idx, mutate) in [
        Box::new(|c: &mut SiblingJwsClaims| c.account_id = "bad-tenant".to_owned())
            as Box<dyn Fn(&mut SiblingJwsClaims)>,
        Box::new(|c: &mut SiblingJwsClaims| c.company_id = "bad-org".to_owned()),
        Box::new(|c: &mut SiblingJwsClaims| c.subject_id = "bad-actor".to_owned()),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad_claims = fresh_orgb.clone();
        bad_claims.jti = format!("jti-bad-id-{idx}");
        mutate(&mut bad_claims);
        let bad_jws = sign_sibling_jws(&srv.sibling_sk, &bad_claims)?;
        let (st_bad_id, _, _) = http_request(
            srv.addr,
            Method::GET,
            "/api/v1/seams/flexcrm/deals/deal-b/invoices",
            &[("X-Flex-Sibling-Token", &bad_jws)],
            Vec::new(),
        )
        .await?;
        assert_eq!(
            st_bad_id,
            StatusCode::UNAUTHORIZED,
            "malformed identity claim #{idx} must fail closed with 401"
        );
    }

    // --- Major 2: Lossless WS revocation survives > 64 concurrent bumps for other actors ---
    let (ticket_lossless, _) = srv
        .state
        .ws_hub
        .issue_ticket(
            srv.org_id.clone(),
            srv.actor_id.clone(),
            srv.session_id.clone(),
            1,
            now,
        )
        .map_err(|e| e.detail)?;
    let mut ws_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket_lossless}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // Saturate with 100 bumps for unrelated actors BEFORE & AFTER revoking our actor (> 64!).
    for i in 0..80u64 {
        let other = ActorId::from_parts(1_700_000_000_000, 0, 1000 + i);
        let _ = srv.state.bump_staff_epoch(&other);
    }
    let _ = srv.state.bump_staff_epoch(&srv.actor_id);
    for i in 80..160u64 {
        let other = ActorId::from_parts(1_700_000_000_000, 0, 1000 + i);
        let _ = srv.state.bump_staff_epoch(&other);
    }
    let close_msg = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for lossless 4001 close".to_owned())?
        .ok_or_else(|| "ws closed without 4001 frame".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_msg {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_STAFF_EPOCH_REVOKED);
        }
        other => {
            return Err(format!(
                "expected Close(4001) after 160 bumps, got {other:?}"
            ));
        }
    }

    // --- Major 3: Cross-platform WS ticket CSPRNG fails closed on RNG error ---
    let mut entropy = [0u8; 32];
    let rng_err =
        fill_ticket_entropy_with(&mut entropy, |_| Err("os csprng unavailable".to_owned()))
            .err()
            .ok_or_else(|| "CSPRNG failure must fail closed".to_owned())?;
    assert_eq!(rng_err.status, 503);
    let (t_a, _) = srv
        .state
        .ws_hub
        .issue_ticket(
            srv.org_id.clone(),
            srv.actor_id.clone(),
            srv.session_id.clone(),
            2,
            now,
        )
        .map_err(|e| e.detail)?;
    let (t_b, _) = srv
        .state
        .ws_hub
        .issue_ticket(
            srv.org_id.clone(),
            srv.actor_id.clone(),
            srv.session_id.clone(),
            2,
            now,
        )
        .map_err(|e| e.detail)?;
    assert_ne!(t_a, t_b);
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&t_a)
            .map_err(|e| e.to_string())?
            .len(),
        32
    );

    jcs_response::assert_serialization_failures(&srv).await?;
    Ok(())
}
