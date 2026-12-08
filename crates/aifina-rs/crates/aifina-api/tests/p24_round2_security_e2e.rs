//! Live E2E regression suite verifying EVERY Round 2 security invariant (B1..B4, B6..B9, M1..M7)
//! across HTTP middleware, `AuthzCommandBus`, `AuthzSemanticQuery`, and stateless MCP `/mcp/v1`.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{
    JournalLineRow, PayrollAccrualInput, SodGovernanceMode, TrustedMfaEvidence, UserRoleAssignment,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, Money, OrgId, ProblemDetails, SessionId,
    TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, HumanActorProof, QueryPage,
    QueryRequest, SemanticQuery,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

struct FlakyCommandBus {
    fail_next: Arc<AtomicBool>,
}

impl CommandBus for FlakyCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let fail_next = Arc::clone(&self.fail_next);
        Box::pin(async move {
            if fail_next.swap(false, Ordering::SeqCst) {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "simulated inner CommandBus failure",
                ));
            }
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

struct PiiEchoQuery;

impl SemanticQuery for PiiEchoQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if query.view_key == "hr.employee_sample" {
                return Ok(QueryPage {
                    data: json!({
                        "note": "Сотрудник Иванов Иван Петрович ИНН 500100732259 СНИЛС 112-233-445 95 счёт 40817810099100001234",
                        "corp": "ООО Ромашка ИНН 7707083893 р/с 40702810900000001234"
                    }),
                    next_cursor: None,
                });
            }
            Ok(QueryPage {
                data: json!({ "view": query.view_key }),
                next_cursor: None,
            })
        })
    }
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value, String), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let bytes = match body {
        Some(v) => canonicalize_jcs_string(&v)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        None => Vec::new(),
    };
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if !bytes.is_empty() {
        b = b.header("Content-Type", "application/json");
    }
    let req = b
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, parsed, raw))
}

fn grant(
    state: &ApiState,
    org_id: &OrgId,
    uid: &ActorId,
    role_id: &str,
    valid_to: Option<i64>,
    mode: SodGovernanceMode,
    now: i64,
) -> Result<(), String> {
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: format!("asn_{uid}_{role_id}"),
                org_id: org_id.clone(),
                user_id: uid.to_string(),
                role_id: role_id.to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: valid_to,
                granted_by: "usr_root".to_owned(),
                grant_reason: "r2_test".to_owned(),
            },
            mode,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn round2_blockers_b1_b2_b3_b4_b6_b7_b8_b9_and_majors_m1_m2_m3_m4_m5_m6_m7()
-> Result<(), String> {
    let shutdown = CancellationToken::new();
    let fail_next_bus = Arc::new(AtomicBool::new(false));
    let state = Arc::new(ApiState::with_inner_cqrs(
        ApiConfig::default(),
        Arc::new(FlakyCommandBus {
            fail_next: Arc::clone(&fail_next_bus),
        }),
        Arc::new(PiiEchoQuery),
        shutdown.clone(),
    ));

    let now = 1_776_000_000i64;
    state.set_clock_override_epoch_secs(Some(now));
    let ten_a = TenantId::parse("ten_01J00000000000000000000081").map_err(|e| e.to_string())?;
    let org_a = OrgId::parse("org_01J00000000000000000000081").map_err(|e| e.to_string())?;
    let org_b = OrgId::parse("org_01J00000000000000000000082").map_err(|e| e.to_string())?;
    state
        .authz
        .set_governance_mode(&org_a, SodGovernanceMode::ControlledMatrix);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    // --- B1: Unassigned session MUST fail closed at middleware AND direct CommandBus ---
    let usr_unassigned =
        ActorId::parse("usr_01J00000000000000000000090").map_err(|e| e.to_string())?;
    let ses_unassigned =
        SessionId::parse("ses_01J00000000000000000000090").map_err(|e| e.to_string())?;
    state.register_bearer_session(
        "tok_unassigned",
        BearerSession {
            tenant_id: ten_a.clone(),
            org_id: org_a.clone(),
            actor_id: usr_unassigned.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_unassigned.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    let (st_b1, v_b1, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_unassigned")],
        None,
    )
    .await?;
    assert_eq!(st_b1, StatusCode::FORBIDDEN);
    assert_eq!(v_b1["code"], json!("aifina.auth.permission_denied"));

    let direct_ctx = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_unassigned,
        actor_kind: ActorKind::Human,
        session_id: ses_unassigned,
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };
    let direct_res = state
        .command_bus
        .dispatch(
            &direct_ctx,
            CommandEnvelope {
                command_key: "ledger.post_manual_memo".to_owned(),
                idempotency_key: "idem-b1-direct".to_owned(),
                payload: json!({ "bookCode": "RSBU" }),
            },
        )
        .await;
    assert!(
        direct_res.is_err(),
        "unassigned direct dispatch must fail closed"
    );

    // Seed real users in Org A and Org B.
    let usr_owner = ActorId::parse("usr_01J00000000000000000000091").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000091").map_err(|e| e.to_string())?;
    let usr_cfo = ActorId::parse("usr_01J00000000000000000000092").map_err(|e| e.to_string())?;
    let ses_cfo = SessionId::parse("ses_01J00000000000000000000092").map_err(|e| e.to_string())?;
    let usr_pa = ActorId::parse("usr_01J00000000000000000000093").map_err(|e| e.to_string())?;
    let ses_pa = SessionId::parse("ses_01J00000000000000000000093").map_err(|e| e.to_string())?;
    let usr_aud = ActorId::parse("usr_01J00000000000000000000094").map_err(|e| e.to_string())?;
    let ses_aud = SessionId::parse("ses_01J00000000000000000000094").map_err(|e| e.to_string())?;
    let usr_orgb = ActorId::parse("usr_01J00000000000000000000095").map_err(|e| e.to_string())?;
    let ses_orgb = SessionId::parse("ses_01J00000000000000000000095").map_err(|e| e.to_string())?;

    let aud_valid_to = now + 30 * 86_400;
    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.owner",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_cfo,
        "builtin.cfo",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_pa,
        "builtin.warehouse_manager",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_aud,
        "builtin.auditor",
        Some(aud_valid_to),
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_b,
        &usr_orgb,
        "builtin.owner",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;

    for (tok, org, uid, ses, role) in [
        ("tok_own", &org_a, &usr_owner, &ses_owner, "owner"),
        ("tok_cfo", &org_a, &usr_cfo, &ses_cfo, "cfo"),
        ("tok_pa", &org_a, &usr_pa, &ses_pa, "warehouse_marketplace"),
        ("tok_aud", &org_a, &usr_aud, &ses_aud, "external_auditor"),
        ("tok_orgb", &org_b, &usr_orgb, &ses_orgb, "owner"),
    ] {
        state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten_a.clone(),
                org_id: org.clone(),
                actor_id: uid.clone(),
                actor_kind: ActorKind::Human,
                session_id: ses.clone(),
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
            },
        );
    }

    // --- M7: Percent-encoded forbidden query keys return 400 ---
    for path in [
        "/api/v1/personas/effective-abilities?org%5Fid=org_spoof",
        "/api/v1/personas/effective-abilities?%6FrgId=org_spoof",
        "/api/v1/personas/effective-abilities?actor%5fid=usr_spoof",
    ] {
        let (st, v, _) = send_http(
            addr,
            Method::GET,
            path,
            &[("Authorization", "Bearer tok_own")],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "failed for {path}: {v}");
        assert_eq!(v["code"], json!("aifina.validation.boundary_arg_forbidden"));
    }

    // --- B8: Decision trace explanations are strictly org-scoped ---
    let (st_den, v_den, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b8-deny-0001"),
        ],
        Some(json!({ "bookCode": "RSBU" })),
    )
    .await?;
    assert_eq!(st_den, StatusCode::FORBIDDEN);
    let dref = v_den["decisionRef"].as_str().ok_or("missing decisionRef")?;
    let (st_xorg, _, _) = send_http(
        addr,
        Method::GET,
        &format!("/api/v1/personas/decisions/{dref}/explain"),
        &[("Authorization", "Bearer tok_orgb")],
        None,
    )
    .await?;
    assert_eq!(st_xorg, StatusCode::NOT_FOUND);

    // --- B4: bank.push_payment_order_draft rejects unbound legacy MFA proof ---
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_unbound_legacy".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_b4, v_b4, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/pay_01J00000000000000000000004/push-draft",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-b4-unbound-01"),
            ("X-Human-Actor-Proof", "mfa_unbound_legacy"),
        ],
        Some(json!({
            "amount": { "minor": "50000", "currency": "RUB" },
            "bankAccount": "40702810900000001234"
        })),
    )
    .await?;
    assert_eq!(st_b4, StatusCode::FORBIDDEN);
    assert_eq!(v_b4["code"], json!("aifina.auth.ai_execution_forbidden"));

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
            bound_operation: Some("bank.payment.sign_send".to_owned()),
            bound_amount_minor: None,
            bound_account: None,
        },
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
            "onBehalfOf": "usr_spoofed_first",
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

    // B2: Same authenticated owner spoofing onBehalfOf/initiatorUserId on decide MUST be blocked (403 SoD)!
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
            "decision": "approve",
            "onBehalfOf": "usr_spoofed_second",
            "initiatorUserId": "usr_spoofed_second"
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
            "onBehalfOf": "usr_spoofed_first",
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
        "onBehalfOf": "usr_spoofed_first",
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

    // --- M2: Failed Break-Glass mutation leaves ZERO committed sod_audit_log rows ---
    fail_next_bus.store(true, Ordering::SeqCst);
    let audit_before = state
        .authz
        .with_lock(|st| Ok(st.sod_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_m2, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-m2-fail-bg-01"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_m2_fail",
            "breakGlassReason": "Emergency statutory tax deadline payment",
            "targets": [{ "documentId": "doc_m2", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_m2, StatusCode::BAD_GATEWAY);
    let audit_after = state
        .authz
        .with_lock(|st| Ok(st.sod_audit_log.len()))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        audit_after, audit_before,
        "failed mutation must not leave committed SoD audit"
    );

    // --- M1: Failed control-plane PG write leaves role grant UNPUBLISHED ---
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_grant".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let rv_before = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(&org_a)))
        .map_err(|e| e.to_string())?;
    state.authz.set_control_plane_pg_failure(true);
    let (st_m1, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/authz/roles/grant",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-m1-pg-fail-01"),
            ("X-Human-Actor-Proof", "mfa_own_grant"),
        ],
        Some(json!({
            "userId": "usr_01J00000000000000000000099",
            "roleId": "builtin.warehouse_manager"
        })),
    )
    .await?;
    state.authz.set_control_plane_pg_failure(false);
    assert_eq!(st_m1, StatusCode::BAD_GATEWAY);
    let (rv_after, allowed_after) = state
        .authz
        .with_lock(|st| {
            Ok((
                st.registry.rules_version(&org_a),
                st.registry
                    .allowed_personas(&org_a, "usr_01J00000000000000000000099", now),
            ))
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(rv_after, rv_before);
    assert!(
        allowed_after.is_empty(),
        "failed PG write must leave role grant unpublished in memory"
    );

    // --- M3: SOD-01 latch lifecycle in live CommandBus execution ---
    // Grant `builtin.chief_accountant` to usr_owner (under SoloFasttrack, then restore ControlledMatrix)
    // so usr_owner can upsert a counterparty bank account under `chief_accountant` persona and then
    // attempt self-approval under `owner` persona!
    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    let ctx_owner_chief = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };
    let ctx_owner = TenantCtx {
        active_role_id: "owner".to_owned(),
        ..ctx_owner_chief.clone()
    };
    let ctx_cfo = TenantCtx {
        actor_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..ctx_owner.clone()
    };
    let proof_own_m3 = HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_m3".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_own_m3.clone());
    let proof_cfo_m3 = HumanActorProof {
        actor_user_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_cfo_m3".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo_m3.clone());

    // Failed bank account upsert does NOT latch!
    fail_next_bus.store(true, Ordering::SeqCst);
    assert!(
        aifina_api::authz_cqrs::with_human_proof_ctx(
            Some(proof_own_m3.clone()),
            state.command_bus.dispatch(
                &ctx_owner_chief,
                CommandEnvelope {
                    command_key: "party.bank_account.upsert".to_owned(),
                    idempotency_key: "idem-m3-upsert-fail".to_owned(),
                    payload: json!({ "bankAccount": "40702810900000007777" }),
                },
            ),
        )
        .await
        .is_err()
    );
    assert!(
        state
            .authz
            .with_lock(|st| Ok(st
                .sod
                .bank_account_latch(&org_a, "40702810900000007777")
                .is_none()))
            .map_err(|e| e.to_string())?
    );
    // Successful upsert latches -> owner self-approval blocked -> CFO payment clears latch -> owner payment succeeds!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3.clone()),
        state.command_bus.dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "party.bank_account.upsert".to_owned(),
                idempotency_key: "idem-m3-upsert-ok".to_owned(),
                payload: json!({ "bankAccount": "40702810900000007777" }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    let err_self_pay = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3.clone()),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-self-pay".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_1",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .err()
    .ok_or("expected SOD-01 self-approval block")?;
    assert_eq!(err_self_pay.code, "aifina.auth.sod_conflict");

    // Distinct principal CFO approves first payment -> clears latch!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo_m3),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-cfo-pay".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_2",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    // Now owner can approve subsequent payment on the verified bank account!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-own-after-verify".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_3",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    // --- B6 + M6: Server-derived audit sensitivity (omitting filter STILL audits!) + L0 Money wire ---
    let huge_minor: i64 = 9_007_199_254_740_993;
    state.authz.seed_journal_lines(
        &org_a,
        vec![
            JournalLineRow {
                entry_id: "jrn_s1".to_owned(),
                line_id: "jln_s1".to_owned(),
                account_code: "26".to_owned(),
                direction_id: None,
                debit: Money {
                    minor: huge_minor,
                    currency: CurrencyCode::RUB,
                },
                credit: Money::zero(CurrencyCode::RUB),
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            },
            JournalLineRow {
                entry_id: "jrn_s1".to_owned(),
                line_id: "jln_s2".to_owned(),
                account_code: "70".to_owned(),
                direction_id: None,
                debit: Money::zero(CurrencyCode::RUB),
                credit: Money {
                    minor: huge_minor,
                    currency: CurrencyCode::RUB,
                },
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            },
        ],
    );
    let read_aud_before = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_fls, v_fls, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?sensitivity=commercial",
        &[("Authorization", "Bearer tok_own")],
        None,
    )
    .await?;
    assert_eq!(st_fls, StatusCode::OK);
    assert_eq!(
        v_fls["data"]["visibleLines"][0]["debit"]["minor"],
        json!(huge_minor.to_string())
    );
    assert_eq!(
        v_fls["data"]["visibleLines"][0]["debit"]["currency"],
        json!("RUB")
    );
    let read_aud_after = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.clone()))
        .map_err(|e| e.to_string())?;
    assert_eq!(read_aud_after.len(), read_aud_before + 1);
    assert_eq!(
        read_aud_after[read_aud_after.len() - 1]
            .sensitivity
            .as_str(),
        "pii_subject"
    );

    // --- B7 + M4 + M5: MCP payroll authz, ExternalAuditor audit, sticky FY rollup, PII scrubbing ---
    state
        .authz
        .seed_known_pii_names(&org_a, vec!["Иванов Иван Петрович".to_owned()]);
    state.authz.seed_payroll_accruals(
        &org_a,
        vec![
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_small".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_1".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_small".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_2".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_3".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_4".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_5".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
        ],
    );

    // B7: warehouse_marketplace lacks `payroll.summary.read` -> tools/list hides it AND direct MCP call MUST return 403!
    let (st_wh_list, v_wh_list, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_pa")],
        Some(json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list", "params": {} })),
    )
    .await?;
    assert_eq!(st_wh_list, StatusCode::OK);
    assert!(v_wh_list["result"]["tools"].as_array().is_some_and(|arr| {
        arr.iter()
            .all(|t| t["name"] != json!("aifina.payroll.summary"))
    }));
    let (st_pa_mcp, v_pa_mcp, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_pa")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": {} }
        })),
    )
    .await?;
    assert_eq!(st_pa_mcp, StatusCode::FORBIDDEN);
    assert_eq!(v_pa_mcp["code"], json!("aifina.auth.permission_denied"));

    // B7 + M4: ExternalAuditor calling aifina.payroll.summary writes WORM audit AND triggers sticky rollup on dir_small!
    let aud_before_mcp = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_aud_mcp, v_aud_mcp, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_aud")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": {} }
        })),
    )
    .await?;
    assert_eq!(st_aud_mcp, StatusCode::OK, "aud mcp failed: {v_aud_mcp}");
    let aud_after_mcp = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.clone()))
        .map_err(|e| e.to_string())?;
    assert_eq!(aud_after_mcp.len(), aud_before_mcp + 1);
    assert_eq!(aud_after_mcp[aud_after_mcp.len() - 1].channel, "mcp_tool");

    // Add 3rd person to dir_small in SAME fiscal year 2026 -> M4 sticky rollup MUST keep dir_small rolled up!
    state
        .authz
        .with_lock(|st| {
            st.payroll_rows
                .entry(org_a.as_str().to_owned())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_a.clone(),
                    fiscal_year: 2026,
                    direction_id: Some("dir_small".to_owned()),
                    cost_account: "20".to_owned(),
                    person_id: "pty_6".to_owned(),
                    gross_minor: 100_000,
                    is_executive_secret: false,
                });
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let (st_sticky, v_sticky, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_own")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_small" } }
        })),
    )
    .await?;
    assert_eq!(st_sticky, StatusCode::OK);
    let sticky_text = v_sticky["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing text")?;
    let sticky_buckets: Value = serde_json::from_str(sticky_text).map_err(|e| e.to_string())?;
    assert_eq!(sticky_buckets[0]["directionId"], Value::Null);
    assert_eq!(sticky_buckets[0]["rolledUp"], json!(true));

    // M5: MCP `aifina.query` scrubs FIO + FL INN + SNILS + 40817* while preserving corporate INN & 40702*!
    let (st_pii, v_pii, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_own")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "aifina.query", "arguments": { "viewKey": "hr.employee_sample" } }
        })),
    )
    .await?;
    assert_eq!(st_pii, StatusCode::OK);
    let pii_text = v_pii["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing pii text")?;
    assert!(!pii_text.contains("Иванов Иван Петрович"));
    assert!(!pii_text.contains("500100732259"));
    assert!(!pii_text.contains("112-233-445 95"));
    assert!(!pii_text.contains("40817810099100001234"));
    assert!(pii_text.contains("[[PERSON_01]]"));
    assert!(pii_text.contains("[[INN_FL_01]]"));
    assert!(pii_text.contains("[[SNILS_01]]"));
    assert!(pii_text.contains("[[ACCOUNT_FL_01]]"));
    assert!(pii_text.contains("7707083893"));
    assert!(pii_text.contains("40702810900000001234"));

    // --- B9: Warm cached auditor session immediately rejected at `valid_to` without rules_version bump ---
    state.set_clock_override_epoch_secs(Some(aud_valid_to));
    let (st_exp, v_exp, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/personas/effective-abilities",
        &[("Authorization", "Bearer tok_aud")],
        None,
    )
    .await?;
    assert_eq!(st_exp, StatusCode::FORBIDDEN);
    assert_eq!(v_exp["code"], json!("aifina.auth.permission_denied"));

    shutdown.cancel();
    Ok(())
}

type ReplayReceiptMap = std::collections::BTreeMap<(String, String, String), CommandReceipt>;

struct IdempotentReplayTestBus {
    dispatches: Arc<std::sync::atomic::AtomicUsize>,
    receipts: Arc<std::sync::Mutex<ReplayReceiptMap>>,
}

impl CommandBus for IdempotentReplayTestBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let dispatches = Arc::clone(&self.dispatches);
        let receipts = Arc::clone(&self.receipts);
        Box::pin(async move {
            let key = (
                ctx.org_id.as_str().to_owned(),
                cmd.command_key.clone(),
                cmd.idempotency_key.clone(),
            );
            let mut guard = receipts.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            if let Some(existing) = guard.get(&key) {
                let mut replayed = existing.clone();
                replayed.idempotency_replayed = true;
                return Ok(replayed);
            }
            dispatches.fetch_add(1, Ordering::SeqCst);
            let receipt = CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            };
            guard.insert(key, receipt.clone());
            Ok(receipt)
        })
    }
}

#[tokio::test]
async fn round3_b3_m3_m4_step_a_dual_control_replay_latch_and_sticky_payroll() -> Result<(), String>
{
    let shutdown = CancellationToken::new();
    let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state = Arc::new(ApiState::with_inner_cqrs(
        ApiConfig::default(),
        Arc::new(IdempotentReplayTestBus {
            dispatches: Arc::clone(&dispatches),
            receipts: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        }),
        Arc::new(PiiEchoQuery),
        shutdown.clone(),
    ));

    let now = 1_776_100_000i64;
    state.set_clock_override_epoch_secs(Some(now));
    let ten_a = TenantId::parse("ten_01J00000000000000000000083").map_err(|e| e.to_string())?;
    let org_a = OrgId::parse("org_01J00000000000000000000083").map_err(|e| e.to_string())?;
    let org_thr = OrgId::parse("org_01J00000000000000000000084").map_err(|e| e.to_string())?;
    state
        .authz
        .set_governance_mode(&org_a, SodGovernanceMode::ControlledMatrix);
    state
        .authz
        .set_governance_mode(&org_thr, SodGovernanceMode::ControlledMatrix);

    let usr_owner = ActorId::parse("usr_01J00000000000000000000096").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000096").map_err(|e| e.to_string())?;
    let usr_cfo = ActorId::parse("usr_01J00000000000000000000097").map_err(|e| e.to_string())?;
    let ses_cfo = SessionId::parse("ses_01J00000000000000000000097").map_err(|e| e.to_string())?;

    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.owner",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_cfo,
        "builtin.cfo",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_thr,
        &usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;

    state.register_bearer_session(
        "tok_r3_owner",
        BearerSession {
            tenant_id: ten_a.clone(),
            org_id: org_a.clone(),
            actor_id: usr_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_owner.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    let ctx_owner = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };
    let ctx_owner_chief = TenantCtx {
        active_role_id: "chief_accountant".to_owned(),
        ..ctx_owner.clone()
    };
    let ctx_cfo = TenantCtx {
        actor_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..ctx_owner.clone()
    };
    let ctx_thr_chief = TenantCtx {
        org_id: org_thr.clone(),
        active_role_id: "chief_accountant".to_owned(),
        ..ctx_owner.clone()
    };

    let proof_owner = HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_owner".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_owner.clone());
    let proof_cfo = HumanActorProof {
        actor_user_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_r3_cfo".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo.clone());

    // --- B3 (1): Step-A `treasury.payment_request.create` covered by org dual_control_abilities ---
    state
        .authz
        .add_dual_control_ability(&org_a, "treasury.payment_request.create");
    let before_dispatches = dispatches.load(Ordering::SeqCst);
    let err_dc = state
        .command_bus
        .dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-pr-init".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_b3_1",
                    "amount": { "minor": "50000", "currency": "RUB" }
                }),
            },
        )
        .await
        .err()
        .ok_or("B3: step-A payment_request.create covered by dual control must require approval")?;
    assert_eq!(err_dc.code, "aifina.auth.dual_control_required");
    assert_eq!(
        dispatches.load(Ordering::SeqCst),
        before_dispatches,
        "B3: unapproved step-A command must NEVER reach inner dispatch"
    );

    // Distinct CFO approves exact operationDigest -> retry succeeds!
    let (apr_id, op_digest) = state
        .authz
        .with_lock(|st| {
            let list = st.sod.approvals.list_for_org(&org_a);
            let apr = list
                .iter()
                .find(|a| a.resource_id == "pr_r3_b3_1")
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.resource.not_found", "missing approval")
                })?;
            Ok((apr.approval_id.clone(), apr.operation_digest.clone()))
        })
        .map_err(|e| e.to_string())?;
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo.clone()),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "personas.approvals.decide".to_owned(),
                idempotency_key: "idem-r3-b3-pr-decide".to_owned(),
                payload: json!({
                    "approvalId": apr_id,
                    "operationDigest": op_digest,
                    "decision": "approve"
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    state
        .command_bus
        .dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-pr-exec".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_b3_1",
                    "amount": { "minor": "50000", "currency": "RUB" },
                    "approvalId": apr_id
                }),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(dispatches.load(Ordering::SeqCst), before_dispatches + 1);

    // --- B3 (2): Step-A command covered by org monetary dual_control_thresholds ---
    state.authz.set_dual_control_threshold(&org_thr, 100_000);
    let err_thr = state
        .command_bus
        .dispatch(
            &ctx_thr_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-thr-over".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_thr_1",
                    "amount": { "minor": "150000", "currency": "RUB" }
                }),
            },
        )
        .await
        .err()
        .ok_or("B3: step-A command above dual_control_threshold must require approval")?;
    assert_eq!(err_thr.code, "aifina.auth.dual_control_required");
    // Amount at or below threshold succeeds without approval.
    state
        .command_bus
        .dispatch(
            &ctx_thr_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-thr-under".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_thr_2",
                    "amount": { "minor": "100000", "currency": "RUB" }
                }),
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    // --- M3: Replaying a bank-account change after first payment MUST NOT re-arm cleared latch ---
    let acct = "40702810900000008888";
    let upsert_cmd = CommandEnvelope {
        command_key: "party.bank_account.upsert".to_owned(),
        idempotency_key: "idem-r3-m3-upsert-1".to_owned(),
        payload: json!({ "bankAccount": acct }),
    };
    let r_first = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner.clone()),
        state
            .command_bus
            .dispatch(&ctx_owner_chief, upsert_cmd.clone()),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!r_first.idempotency_replayed);

    // Distinct CFO approves first payment -> clears latch to Verified!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-m3-cfo-verify".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_m3_1",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Replay the original bank-account upsert -> idempotency_replayed == true -> latch MUST stay Verified!
    let r_replayed = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner.clone()),
        state.command_bus.dispatch(&ctx_owner_chief, upsert_cmd),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(r_replayed.idempotency_replayed);
    let is_verified = state
        .authz
        .with_lock(|st| {
            Ok(matches!(
                st.sod.bank_account_latch(&org_a, acct),
                Some(aifina_authz::BankAccountLatchState::Verified { .. })
            ))
        })
        .map_err(|e| e.to_string())?;
    assert!(
        is_verified,
        "M3: idempotent replay of bank account upsert must NOT re-arm cleared latch"
    );

    // Creator can still approve a subsequent payment on the verified bank account!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-m3-owner-after-replay".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_m3_2",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    // --- M4: Direction-filtered 2-person payroll request MUST record sticky suppression BEFORE sample guard ---
    state.authz.seed_payroll_accruals(
        &org_a,
        vec![
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_m4_pair".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_m4_1".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_m4_pair".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_m4_2".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
        ],
    );
    let (st_two, v_two, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_r3_owner")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_m4_pair" } }
        })),
    )
    .await?;
    assert_eq!(
        st_two,
        StatusCode::FORBIDDEN,
        "2-person filtered summary must fail k >= 3 sample guard: {v_two}"
    );

    // 3rd person joins `dir_m4_pair` in the SAME fiscal year 2026 (equal salaries, passes dominance!).
    state
        .authz
        .with_lock(|st| {
            st.payroll_rows
                .entry(org_a.as_str().to_owned())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_a.clone(),
                    fiscal_year: 2026,
                    direction_id: Some("dir_m4_pair".to_owned()),
                    cost_account: "20".to_owned(),
                    person_id: "pty_m4_3".to_owned(),
                    gross_minor: 100_000,
                    is_executive_secret: false,
                });
            Ok(())
        })
        .map_err(|e| e.to_string())?;

    let (st_three, v_three, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_r3_owner")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_m4_pair" } }
        })),
    )
    .await?;
    assert_eq!(st_three, StatusCode::OK, "unexpected: {v_three}");
    let txt = v_three["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing text")?;
    let buckets: Value = serde_json::from_str(txt).map_err(|e| e.to_string())?;
    assert_eq!(
        buckets[0]["directionId"],
        Value::Null,
        "M4: suppressed direction must stay rolled up through end of fiscal year 2026: {buckets}"
    );
    assert_eq!(buckets[0]["rolledUp"], json!(true));
    assert_eq!(buckets[0]["costAccount"], json!("26"));

    shutdown.cancel();
    Ok(())
}
