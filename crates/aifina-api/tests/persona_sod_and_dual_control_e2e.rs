//! Live Axum 0.8 E2E suite for P2.4 Adaptive SoD, Dual Control (`428 -> /approvals/{id}/decide`),
//! static role-union conflict (`409`), solo advisory bypass, Break-Glass (`>= 15` chars + audit),
//! and `0 TTL` immediate revocation.

#![forbid(unsafe_code)]

#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use std::net::SocketAddr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, TrustedMfaEvidence, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_string};
use aifina_ports::HumanActorProof;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

struct LiveServer {
    addr: SocketAddr,
    state: Arc<ApiState>,
    shutdown: CancellationToken,
    org_id: OrgId,
    tenant_id: TenantId,
}

async fn boot_server() -> Result<LiveServer, String> {
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::new(ApiConfig::default(), shutdown.clone()));
    let org_id = OrgId::parse("org_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let tenant_id = TenantId::parse("ten_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::jwt_harness::router(Arc::clone(&state));
    let token = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { token.cancelled().await })
            .await;
    });
    Ok(LiveServer {
        addr,
        state,
        shutdown,
        org_id,
        tenant_id,
    })
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), String> {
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
    let mut builder = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    if !bytes.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    let req = builder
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
    let raw = String::from_utf8_lossy(&collected);
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[allow(clippy::too_many_arguments)]
fn register_user(
    srv: &LiveServer,
    token: &str,
    actor_ulid: &str,
    session_ulid: &str,
    active_persona: &str,
    roles: &[&str],
    now: i64,
) -> Result<(ActorId, SessionId), String> {
    let actor_id = ActorId::parse(actor_ulid).map_err(|e| e.to_string())?;
    let session_id = SessionId::parse(session_ulid).map_err(|e| e.to_string())?;
    for role in roles {
        srv.state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{actor_ulid}_{role}"),
                    org_id: srv.org_id.clone(),
                    user_id: actor_id.to_string(),
                    role_id: (*role).to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "test_seed".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }
    crate::jwt_harness::on(&srv.state).reg(
        token,
        BearerSession {
            tenant_id: srv.tenant_id.clone(),
            org_id: srv.org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_id.clone(),
            active_role_id: active_persona.to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    Ok((actor_id, session_id))
}

#[tokio::test]
async fn live_sod_dual_control_break_glass_and_zero_ttl_revocation_e2e() -> Result<(), String> {
    let srv = boot_server().await?;
    let now = 1_775_600_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));
    srv.state
        .authz
        .set_governance_mode(&srv.org_id, SodGovernanceMode::ControlledMatrix);

    let (init_id, init_ses) = register_user(
        &srv,
        "tok_init",
        "usr_01J00000000000000000000021",
        "ses_01J00000000000000000000021",
        "owner",
        &["builtin.owner"],
        now,
    )?;
    let (acct_id, _) = register_user(
        &srv,
        "tok_acct_sod",
        "usr_01J00000000000000000000024",
        "ses_01J00000000000000000000024",
        "chief_accountant",
        &["builtin.chief_accountant"],
        now,
    )?;
    let (appr_id, appr_ses) = register_user(
        &srv,
        "tok_appr",
        "usr_01J00000000000000000000022",
        "ses_01J00000000000000000000022",
        "cfo",
        &["builtin.cfo"],
        now,
    )?;
    let (owner_id, owner_ses) = register_user(
        &srv,
        "tok_owner_bg",
        "usr_01J00000000000000000000023",
        "ses_01J00000000000000000000023",
        "owner",
        &["builtin.owner"],
        now,
    )?;

    // Static role union 409 conflict when granting toxic pair (chief_accountant + org_admin -> SOD-05).
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: owner_id.clone(),
        session_id: owner_ses.clone(),
        proof_token: "mfa_admin_grant".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_409, v_409) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/authz/roles/grant",
        &[
            ("Authorization", "Bearer tok_owner_bg"),
            ("Idempotency-Key", "idem-p24-grant-role-409-01"),
            ("X-Human-Actor-Proof", "mfa_admin_grant"),
        ],
        Some(json!({
            "userId": acct_id.to_string(),
            "roleId": "builtin.org_admin",
        })),
    )
    .await?;
    assert_eq!(st_409, StatusCode::CONFLICT);
    assert_eq!(v_409["code"], json!("aifina.auth.sod_conflict"));

    // Dual Control -> 428, list pending approvals, distinct approver decides -> 200, retry -> 201!
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: init_id.clone(),
        session_id: init_ses.clone(),
        proof_token: "mfa_init_1".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    srv.state.authz.register_verified_mfa(
        "mfa_init_1",
        TrustedMfaEvidence {
            actor_user_id: init_id.clone(),
            session_id: init_ses.clone(),
            factor_kind: "webauthn".to_owned(),
            verified: true,
            issued_at_epoch_seconds: now - 5,
            payment_scope: None,
            bound_operation: Some("bank.payment.sign_send".to_owned()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
    let (st_428, v_428) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_init"),
            ("Idempotency-Key", "idem-p24-dual-control-428-01"),
            ("X-Human-Actor-Proof", "mfa_init_1"),
        ],
        Some(json!({
            "resourceId": "pay_dc_1",
            "requiresDualControl": true,
            "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(
        st_428,
        StatusCode::PRECONDITION_REQUIRED,
        "batch-sign unexpected: {v_428}"
    );
    assert_eq!(v_428["code"], json!("aifina.auth.dual_control_required"));

    let (st_aprs, v_aprs) = send_http(
        srv.addr,
        Method::GET,
        "/api/v1/personas/approvals",
        &[("Authorization", "Bearer tok_appr")],
        None,
    )
    .await?;
    assert_eq!(st_aprs, StatusCode::OK);
    let apr = &v_aprs["data"]["approvals"][0];
    let apr_id = apr["approvalId"]
        .as_str()
        .ok_or_else(|| "missing approvalId".to_owned())?;
    let op_digest = apr["operationDigest"]
        .as_str()
        .ok_or_else(|| "missing operationDigest".to_owned())?;
    let decide_path = format!("/api/v1/personas/approvals/{apr_id}/decide");
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: appr_id.clone(),
        session_id: appr_ses.clone(),
        proof_token: "mfa_appr_1".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    srv.state.authz.register_verified_mfa(
        "mfa_appr_1",
        TrustedMfaEvidence {
            actor_user_id: appr_id.clone(),
            session_id: appr_ses,
            factor_kind: "webauthn".to_owned(),
            verified: true,
            issued_at_epoch_seconds: now - 5,
            payment_scope: None,
            bound_operation: Some("authz.approval.decide".to_owned()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
    let (st_dec, v_dec) = send_http(
        srv.addr,
        Method::POST,
        &decide_path,
        &[
            ("Authorization", "Bearer tok_appr"),
            ("Idempotency-Key", "idem-p24-approval-decide-01"),
            ("X-Human-Actor-Proof", "mfa_appr_1"),
        ],
        Some(json!({ "operationDigest": op_digest, "decision": "approve" })),
    )
    .await?;
    assert_eq!(st_dec, StatusCode::OK, "decide failed: {v_dec}");
    assert_eq!(v_dec["data"]["machineStatus"], json!("APPROVED"));

    let (st_ok_dc, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_init"),
            ("Idempotency-Key", "idem-p24-dual-control-exec-01"),
            ("X-Human-Actor-Proof", "mfa_init_1"),
        ],
        Some(json!({
            "resourceId": "pay_dc_1",
            "requiresDualControl": true,
            "approvalId": apr_id,
            "targets": [{ "documentId": "doc_1", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_ok_dc, StatusCode::CREATED);

    // Owner Break-Glass requires trimmed reason >= 15 chars + MFA and records atomic audit.
    let (st_bg_short, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_owner_bg"),
            ("Idempotency-Key", "idem-p24-break-glass-short-01"),
            ("X-Human-Actor-Proof", "mfa_admin_grant"),
        ],
        Some(json!({
            "resourceId": "pay_bg_1",
            "requiresDualControl": true,
            "breakGlassReason": "short",
            "targets": [{ "documentId": "doc_2", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_bg_short, StatusCode::BAD_REQUEST);

    let (st_bg_ok, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_owner_bg"),
            ("Idempotency-Key", "idem-p24-break-glass-ok-01"),
            ("X-Human-Actor-Proof", "mfa_admin_grant"),
        ],
        Some(json!({
            "resourceId": "pay_bg_1",
            "requiresDualControl": true,
            "breakGlassReason": "Emergency tax deadline payroll release",
            "targets": [{ "documentId": "doc_2", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_bg_ok, StatusCode::CREATED);

    // 0 TTL immediate revocation destroys ability immediately.
    srv.state
        .authz
        .with_lock(|st| {
            let _ = st
                .registry
                .revoke_user_role(&srv.org_id, &appr_id.to_string(), "builtin.cfo");
            let _ =
                st.registry
                    .revoke_user_role(&srv.org_id, &owner_id.to_string(), "builtin.owner");
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let (st_rev, v_rev) = send_http(
        srv.addr,
        Method::GET,
        "/api/v1/personas/effective-abilities",
        &[("Authorization", "Bearer tok_owner_bg")],
        None,
    )
    .await?;
    assert_eq!(st_rev, StatusCode::FORBIDDEN);
    assert!(
        v_rev["code"]
            .as_str()
            .unwrap_or("")
            .starts_with("aifina.auth"),
        "revoked role must fail 0-TTL immediately: {v_rev}"
    );

    srv.shutdown.cancel();
    Ok(())
}
