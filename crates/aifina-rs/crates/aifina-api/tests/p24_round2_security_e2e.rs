//! Live E2E regression suite verifying EVERY Round 2 security invariant (B1..B4, B6..B9, M1..M7)
//! across HTTP middleware, `AuthzCommandBus`, `AuthzSemanticQuery`, and stateless MCP `/mcp/v1`.

#![forbid(unsafe_code)]

#[path = "authorization_checks/session_admission.rs"]
mod session_admission;

#[path = "authorization_checks/control_plane_rollback.rs"]
mod control_plane_rollback;
#[path = "authorization_checks/dual_control.rs"]
mod dual_control;
#[path = "authorization_checks/payment_approval.rs"]
mod payment_approval;
#[path = "authorization_checks/sensitive_reports.rs"]
mod sensitive_reports;

#[path = "authorization_checks/receipt_replay.rs"]
mod receipt_replay;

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

    session_admission::assert_unassigned_denied(&state, addr, &ten_a, &org_a).await?;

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

    dual_control::approve_once(
        &state, addr, &usr_owner, &ses_owner, &usr_cfo, &ses_cfo, now,
    )
    .await?;

    control_plane_rollback::abort_failed_writes(
        &fail_next_bus,
        &state,
        addr,
        &org_a,
        &usr_owner,
        &ses_owner,
        now,
    )
    .await?;

    payment_approval::verify_bank_account(payment_approval::VerifyBankAccountContext {
        fail_next_bus: &fail_next_bus,
        state: &state,
        org_a: &org_a,
        ten_a: &ten_a,
        usr_owner: &usr_owner,
        ses_owner: &ses_owner,
        usr_cfo: &usr_cfo,
        ses_cfo: &ses_cfo,
        now,
    })
    .await?;

    sensitive_reports::assert_visibility_and_audit(&state, addr, &org_a).await?;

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
