use super::*;

pub(super) async fn approve_once(
    state: &ApiState,
    addr: SocketAddr,
    usr_owner: &ActorId,
    ses_owner: &SessionId,
    usr_cfo: &ActorId,
    ses_cfo: &SessionId,
    now: i64,
) -> Result<(), String> {
    // --- B2 + B3: Server-derived dual control (NO requiresDualControl in body!), principal spoofing
    // blocked, bogus/tampered/epoch-revoked/replayed approval IDs ALL rejected! ---
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_sign".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    state.authz.register_verified_mfa(
        "mfa_own_sign",
        TrustedMfaEvidence {
            actor_user_id: usr_owner.clone(),
            session_id: ses_owner.clone(),
            factor_kind: "webauthn".to_owned(),
            verified: true,
            issued_at_epoch_seconds: now - 5,
            payment_scope: None,
            bound_operation: Some("bank.payment.sign_send".to_owned()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
    // A client-supplied delegation field is a boundary violation before any authz decision.
    let (st_spoof, v_spoof, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b3-spoof-001"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_b3_1",
            "onBehalfOf": "usr_spoofed_first",
            "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_spoof, StatusCode::BAD_REQUEST, "got {v_spoof}");
    assert_eq!(
        v_spoof["code"],
        json!("aifina.validation.boundary_arg_forbidden")
    );

    // Omitting `requiresDualControl` MUST STILL trigger 428 in CONTROLLED_MATRIX!
    let (st_428, v_428, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b3-init-0001"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_b3_1",
            "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_428, StatusCode::PRECONDITION_REQUIRED, "got {v_428}");

    // Bogus approvalId MUST be rejected!
    let (st_bogus, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b3-bogus-001"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_b3_1",
            "approvalId": "apr_nonexistent_fake",
            "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_bogus, StatusCode::PRECONDITION_REQUIRED);

    // Fetch pending approval: firstApproverId MUST be real usr_owner, NOT usr_spoofed_first (B2)!
    let (_, v_list, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/personas/approvals",
        &[("Authorization", "Bearer tok_cfo")],
        None,
    )
    .await?;
    let apr = &v_list["data"]["approvals"][0];
    assert_eq!(apr["firstApproverId"], json!(usr_owner.to_string()));
    let apr_id = apr["approvalId"].as_str().ok_or("missing apr_id")?;
    let op_digest = apr["operationDigest"].as_str().ok_or("missing digest")?;

    // B2: the same authenticated owner deciding its own approval MUST be blocked (403 SoD).
    // Spoofed onBehalfOf/initiatorUserId fields are now rejected at the boundary instead.
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_dec".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_self_dec, v_self_dec, _) = send_http(
        addr,
        Method::POST,
        &format!("/api/v1/personas/approvals/{apr_id}/decide"),
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-b2-self-decide"),
            ("X-Human-Actor-Proof", "mfa_own_dec"),
        ],
        Some(json!({
            "operationDigest": op_digest,
            "decision": "approve"
        })),
    )
    .await?;
    assert_eq!(st_self_dec, StatusCode::FORBIDDEN);
    assert_eq!(v_self_dec["code"], json!("aifina.auth.sod_conflict"));

    // Distinct CFO approves -> then tampered payload rejected -> exact payload succeeds ONCE -> replay rejected!
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_cfo_dec".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_cfo_dec, _, _) = send_http(
        addr,
        Method::POST,
        &format!("/api/v1/personas/approvals/{apr_id}/decide"),
        &[
            ("Authorization", "Bearer tok_cfo"),
            ("Idempotency-Key", "idem-b3-cfo-decide"),
            ("X-Human-Actor-Proof", "mfa_cfo_dec"),
        ],
        Some(json!({ "operationDigest": op_digest, "decision": "approve" })),
    )
    .await?;
    assert_eq!(st_cfo_dec, StatusCode::OK);

    // Tampered targets -> digest mismatch (409)!
    let (st_tamper, v_tamper, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b3-tamper-01"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_b3_1",
            "approvalId": apr_id,
            "targets": [{ "documentId": "doc_TAMPERED", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_tamper, StatusCode::CONFLICT);
    assert_eq!(v_tamper["code"], json!("aifina.conflict.revision_mismatch"));

    // Exact approved payload succeeds ONCE (201), then second use fails (409 one-time consumption)!
    let exact_body = json!({
        "resourceId": "pay_b3_1",
        "approvalId": apr_id,
        "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
    });
    let (st_exec1, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b3-exec-0001"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(exact_body.clone()),
    )
    .await?;
    assert_eq!(st_exec1, StatusCode::CREATED);

    let (st_replay, v_replay, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-b3-exec-replay"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(exact_body),
    )
    .await?;
    assert_eq!(st_replay, StatusCode::CONFLICT);
    assert_eq!(v_replay["code"], json!("aifina.conflict.revision_mismatch"));
    Ok(())
}
