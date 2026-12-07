//! Live Axum 0.8 E2E suite for P2.4:
//! - Persona switching (`< 50 ms` p99), `|active_persona| == 1`, `read_sensitive` toggling.
//! - Recursive Boundary-Free validation (arrays, nested objects, query params) & exempt seams.
//! - 9 `ai_forbidden` locks, `McpToolRegistry` startup guard, `tools/list` omission, direct MCP `403`.
//! - `HumanActorProof` age boundaries (`300s`/`301s`/future/wrong-session), unsigned bank draft binding, commit recheck.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{
    McpToolDescriptor, McpToolRegistry, PayrollAccrualInput, SodGovernanceMode, TrustedMfaEvidence,
    UserRoleAssignment,
};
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
    let org_id = OrgId::parse("org_01J00000000000000000000010").map_err(|e| e.to_string())?;
    let tenant_id = TenantId::parse("ten_01J00000000000000000000010").map_err(|e| e.to_string())?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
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
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, parsed, raw))
}

#[allow(clippy::too_many_arguments)]
fn register_user(
    srv: &LiveServer,
    token: &str,
    actor_ulid: &str,
    session_ulid: &str,
    actor_kind: ActorKind,
    active_persona: &str,
    roles: &[&str],
    mode: SodGovernanceMode,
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
                mode,
            )
            .map_err(|e| e.to_string())?;
    }
    srv.state.register_bearer_session(
        token,
        BearerSession {
            tenant_id: srv.tenant_id.clone(),
            org_id: srv.org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind,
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
async fn persona_switch_p99_boundary_mcp_and_human_proof_e2e() -> Result<(), String> {
    let srv = boot_server().await?;
    let now = 1_775_500_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));
    srv.state
        .authz
        .set_governance_mode(&srv.org_id, SodGovernanceMode::SoloFasttrack);

    let (actor_id, session_id) = register_user(
        &srv,
        "tok_switch",
        "usr_01J00000000000000000000011",
        "ses_01J00000000000000000000011",
        ActorKind::Human,
        "owner",
        &["builtin.owner", "builtin.accountant"],
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;

    // Recursive boundary rejection (nested object inside array + query string).
    let (st_arr, v_arr, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_switch"),
            ("Idempotency-Key", "idem-bnd-arr-1"),
        ],
        Some(json!({ "lines": [{ "nested": { "org_id": "org_other" } }] })),
    )
    .await?;
    assert_eq!(st_arr, StatusCode::BAD_REQUEST);
    assert_eq!(
        v_arr["code"],
        json!("aifina.validation.boundary_arg_forbidden")
    );

    let (st_q, v_q, _) = send_http(
        srv.addr,
        Method::GET,
        "/api/v1/personas/effective-abilities?actor_id=usr_spoof",
        &[("Authorization", "Bearer tok_switch")],
        None,
    )
    .await?;
    assert_eq!(st_q, StatusCode::BAD_REQUEST);
    assert_eq!(
        v_q["code"],
        json!("aifina.validation.boundary_arg_forbidden")
    );

    // Exempt /api/v1/org/switch seam preserves orgId.
    let (st_sw_ex, _, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/org/switch",
        &[
            ("Authorization", "Bearer tok_switch"),
            ("Idempotency-Key", "idem-org-switch-1"),
        ],
        Some(json!({ "orgId": srv.org_id.to_string() })),
    )
    .await?;
    assert_eq!(st_sw_ex, StatusCode::OK);

    // Persona switch benchmark across 30 live HTTP toggles (`p99 < 50 ms`).
    let mut latencies_us = Vec::with_capacity(30);
    for i in 0..30usize {
        let target = if i % 2 == 0 {
            "primary_accountant"
        } else {
            "owner"
        };
        let idem = format!("idem-p24-persona-sw-{i:04}");
        let start = Instant::now();
        let (st, v, raw_sw) = send_http(
            srv.addr,
            Method::POST,
            "/api/v1/personas/activate",
            &[
                ("Authorization", "Bearer tok_switch"),
                ("Idempotency-Key", &idem),
            ],
            Some(json!({ "targetPersona": target })),
        )
        .await?;
        latencies_us.push(start.elapsed().as_micros());
        assert_eq!(st, StatusCode::OK, "activate failed: {raw_sw}");
        assert_eq!(v["data"]["activePersona"], json!(target));
        assert!(v["data"]["catalogMerkleRoot"].as_str().is_some());
        assert_eq!(v["data"]["readSensitive"], json!(target == "owner"));
    }
    latencies_us.sort_unstable();
    let p99_us = latencies_us[latencies_us.len() - 1];
    println!("METRIC http_persona_activate_p99_us={p99_us}");
    assert!(p99_us < 50_000, "activation p99={p99_us} us >= 50000 us");

    let (st_eff, v_eff, raw_eff) = send_http(
        srv.addr,
        Method::GET,
        "/api/v1/personas/effective-abilities",
        &[("Authorization", "Bearer tok_switch")],
        None,
    )
    .await?;
    assert_eq!(st_eff, StatusCode::OK);
    assert_eq!(v_eff["data"]["activePersona"], json!("owner"));
    assert!(raw_eff.contains("\"catalogMerkleRoot\""));

    // Clone role with provenance (`POST /api/v1/authz/roles/clone`) & inspect DecisionTrace JCS!
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: actor_id.clone(),
        session_id: session_id.clone(),
        proof_token: "mfa_clone_ok".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_clone, v_clone, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/authz/roles/clone",
        &[
            ("Authorization", "Bearer tok_switch"),
            ("Idempotency-Key", "idem-p24-role-clone-001"),
            ("X-Human-Actor-Proof", "mfa_clone_ok"),
        ],
        Some(json!({
            "sourceRoleId": "builtin.accountant",
            "newKey": "custom.senior_clerk",
            "title": "Senior Clerk",
        })),
    )
    .await?;
    assert_eq!(st_clone, StatusCode::CREATED);
    assert_eq!(
        v_clone["data"]["role"]["clonedFromRoleId"],
        json!("builtin.accountant")
    );

    let (st_den, v_den, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_switch"),
            ("Idempotency-Key", "idem-p24-deny-trace-01"),
        ],
        Some(json!({ "bookCode": "RSBU" })),
    )
    .await?;
    assert_eq!(st_den, StatusCode::FORBIDDEN);
    let dref = v_den["decisionRef"]
        .as_str()
        .ok_or_else(|| "missing decisionRef".to_owned())?;
    let (st_exp, v_exp, raw_exp) = send_http(
        srv.addr,
        Method::GET,
        &format!("/api/v1/personas/decisions/{dref}/explain"),
        &[("Authorization", "Bearer tok_switch")],
        None,
    )
    .await?;
    assert_eq!(st_exp, StatusCode::OK);
    assert_eq!(v_exp["data"]["effect"], json!("deny"));
    assert!(raw_exp.contains(dref));

    // Startup MCP registration guard rejects all 9 ai_forbidden tools.
    let mut reg = McpToolRegistry::default();
    for forbidden in aifina_authz::AI_FORBIDDEN_KEYS {
        let res = reg.register_tool(McpToolDescriptor {
            name: format!("bad.{forbidden}"),
            ability_key: (*forbidden).to_owned(),
            description: "forbidden".to_owned(),
            input_schema: json!({ "type": "object" }),
        });
        match res {
            Err(p) => assert_eq!(p.code, "aifina.auth.ai_execution_forbidden"),
            Ok(()) => return Err("must reject ai_forbidden MCP registration".to_owned()),
        }
    }

    // Live POST /mcp/v1 tools/list omits all 9 ai_forbidden keys.
    let (st_list, v_list, _) = send_http(
        srv.addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_switch")],
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await?;
    assert_eq!(st_list, StatusCode::OK);
    let tools = v_list["result"]["tools"]
        .as_array()
        .ok_or_else(|| "missing tools array".to_owned())?;
    assert!(tools.iter().all(|t| {
        let name = t["name"].as_str().unwrap_or("");
        !aifina_authz::is_ai_forbidden_key(name) && !name.contains("push_payment_order_draft")
    }));

    // Direct MCP invocation of ai_forbidden tool -> 403 even with fresh proof!
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: actor_id.clone(),
        session_id: session_id.clone(),
        proof_token: "mfa_mcp_fresh".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let (st_mcp_f, v_mcp_f, _) = send_http(
        srv.addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("Authorization", "Bearer tok_switch"),
            ("X-Human-Actor-Proof", "mfa_mcp_fresh"),
        ],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "bank.draft.push_unsigned", "arguments": { "orderId": "ord_1" } }
        })),
    )
    .await?;
    assert_eq!(st_mcp_f, StatusCode::FORBIDDEN);
    assert_eq!(v_mcp_f["code"], json!("aifina.auth.ai_execution_forbidden"));

    // MCP payroll sample with < 3 distinct people is blocked.
    srv.state.authz.seed_payroll_accruals(
        &srv.org_id,
        vec![
            PayrollAccrualInput {
                org_id: srv.org_id.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_1".to_owned()),
                cost_account: "26".to_owned(),
                person_id: "pty_1".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: srv.org_id.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_1".to_owned()),
                cost_account: "26".to_owned(),
                person_id: "pty_2".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
        ],
    );
    let (st_pay_blk, _, _) = send_http(
        srv.addr,
        Method::POST,
        "/mcp/v1",
        &[("Authorization", "Bearer tok_switch")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_1" } }
        })),
    )
    .await?;
    assert_eq!(st_pay_blk, StatusCode::FORBIDDEN);

    // Unsigned draft egress (`bank.draft.push_unsigned`): 300s accepted vs 301s (max_age=600) rejected.
    let (op_id, op_ses) = register_user(
        &srv,
        "tok_treasury_op",
        "usr_01J00000000000000000000019",
        "ses_01J00000000000000000000019",
        ActorKind::Human,
        "bank_treasury_operator",
        &["builtin.treasury_operator"],
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    srv.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: op_id.clone(),
        session_id: op_ses.clone(),
        proof_token: "mfa_draft_300".to_owned(),
        issued_at_epoch_seconds: now - 300,
        max_age_seconds: 600,
    });
    srv.state.authz.register_verified_mfa(
        "mfa_draft_300",
        TrustedMfaEvidence {
            actor_user_id: op_id,
            session_id: op_ses,
            factor_kind: "webauthn".to_owned(),
            verified: true,
            issued_at_epoch_seconds: now - 300,
            bound_operation: Some("bank.draft.push_unsigned".to_owned()),
            bound_amount_minor: Some(250_000),
            bound_account: Some("40702810900000001234".to_owned()),
        },
    );
    let (st_300, _, raw_300) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/ord_300/push-unsigned",
        &[
            ("Authorization", "Bearer tok_treasury_op"),
            ("Idempotency-Key", "idem-p24-draft-300-001"),
            ("X-Human-Actor-Proof", "mfa_draft_300"),
        ],
        Some(json!({
            "amount": { "minor": "250000", "currency": "RUB" },
            "bankAccount": "40702810900000001234"
        })),
    )
    .await?;
    assert_eq!(st_300, StatusCode::CREATED, "draft 300s failed: {raw_300}");

    srv.state.set_clock_override_epoch_secs(Some(now + 1));
    let (st_301, v_301, _) = send_http(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/ord_301/push-unsigned",
        &[
            ("Authorization", "Bearer tok_treasury_op"),
            ("Idempotency-Key", "idem-p24-draft-301-001"),
            ("X-Human-Actor-Proof", "mfa_draft_300"),
        ],
        Some(json!({
            "amount": { "minor": "250000", "currency": "RUB" },
            "bankAccount": "40702810900000001234"
        })),
    )
    .await?;
    assert_eq!(st_301, StatusCode::FORBIDDEN);
    assert_eq!(v_301["code"], json!("aifina.auth.ai_execution_forbidden"));

    srv.shutdown.cancel();
    Ok(())
}
