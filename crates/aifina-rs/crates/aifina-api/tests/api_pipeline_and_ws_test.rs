//! End-to-end HTTP/WS/MCP integration tests over a real Axum 0.8 TCP server (`127.0.0.1:0`)
//! covering ALL P1.5 §3 & §4 invariants:
//! - Strict 9-barrier ordering: `IdempotencyReplayProbe` strictly BEFORE `KillSwitchAndLicenseGate`
//! - `{b,m,o,p,q,r}` fingerprint conflict (`422`), active lease `409 + Retry-After: 2`, expired lease
//!   takeover + `lease_token` CAS (`committed_business_writes == 1`), `streaming_artifact` + `Range` (`206`)
//! - Chunked `4 MiB + 1` -> `413`, float/lone-surrogate -> `400`, `9007199254740992` -> `422`,
//!   recursive Boundary-Free Payload Law (`orgId` deeply nested -> `400`), query `?org_id=` -> `400`
//! - MCP `/mcp/v1`: `GET`/`DELETE` -> `405 + Allow: POST`, `POST /mcp/v1` `rmcp` JSON-RPC -> `200`
//! - `actor_kind = Ai` + `ai_forbidden` -> `403 aifina.auth.ai_execution_forbidden`
//! - `X-Flex-Sibling-Token` (Ed25519 JWS <= 45s + JTI anti-replay + `policy_epoch`)
//! - `X-Axioma-Wire-Signature` (Ed25519 over RFC 8785 JCS)
//! - Canonical OpenAPI 3.1 JCS parity against committed `contracts/openapi/aifina-v1.openapi.json`
//! - Two-step ticketed WS `/ws/v1/intents` (`?token`/`?ticket` -> `400`, single-use ticket,
//!   `Sec-WebSocket-Protocol: aifina.intents.v1` strictly with ZERO `ticket.*` echo,
//!   cross-org subscribe -> `1008`, `RingBuffer` `resume`/`resync_required`, `staff_epoch` -> `4001`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, KillSwitchSnapshot, SiblingJwsClaims, SiblingJwsHeader,
    WS_CLOSE_POLICY_VIOLATION, WS_CLOSE_STAFF_EPOCH_REVOKED, WS_INTENTS_SUBPROTOCOL, build_router,
    fill_ticket_entropy_with, jcs_json_response,
};
use aifina_authz::{SodGovernanceMode, TrustedMfaEvidence, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EntitlementMode, HumanActorProof,
    QueryPage, QueryRequest, SemanticQuery,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;

struct CountingCommandBus {
    dispatches: Arc<AtomicU64>,
    last_payload: Arc<std::sync::Mutex<Value>>,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let dispatches = Arc::clone(&self.dispatches);
        Box::pin(async move {
            dispatches.fetch_add(1, Ordering::SeqCst);
            self.last_payload
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone_from(&cmd.payload);
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

struct TestServer {
    addr: SocketAddr,
    state: Arc<ApiState>,
    command_dispatches: Arc<AtomicU64>,
    last_payload: Arc<std::sync::Mutex<Value>>,
    human_token: String,
    ai_token: String,
    service_token: String,
    org_id: OrgId,
    actor_id: ActorId,
    session_id: SessionId,
    sibling_sk: SigningKey,
    wire_sk: SigningKey,
}

async fn spawn_test_server(mut config: ApiConfig) -> Result<TestServer, String> {
    config.enable_migrations = false;
    let shutdown = CancellationToken::new();
    let mut state_inner = ApiState::new(config, shutdown);
    let command_dispatches = Arc::new(AtomicU64::new(0));
    let last_payload = Arc::new(std::sync::Mutex::new(Value::Null));
    state_inner.command_bus = Arc::new(CountingCommandBus {
        last_payload: Arc::clone(&last_payload),
        dispatches: Arc::clone(&command_dispatches),
    });

    let sibling_sk = SigningKey::from_bytes(&[0x11u8; 32]);
    let wire_sk = SigningKey::from_bytes(&[0x22u8; 32]);
    state_inner
        .sibling_verifying_keys
        .insert("sib-kid-1".to_owned(), sibling_sk.verifying_key());
    state_inner
        .wire_verifying_keys
        .insert("wire-kid-1".to_owned(), wire_sk.verifying_key());

    let tenant_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let ai_actor_id =
        ActorId::parse("usr_01J00000000000000000000002").map_err(|e| e.to_string())?;
    let svc_actor_id =
        ActorId::parse("usr_01J00000000000000000000003").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let svc_session_id =
        SessionId::parse("ses_01J00000000000000000000003").map_err(|e| e.to_string())?;

    state_inner.default_tenant_id = tenant_id.clone();
    state_inner.default_org_id = org_id.clone();
    let state = Arc::new(state_inner);

    let human_token = "tok_human_001".to_owned();
    let ai_token = "tok_ai_001".to_owned();
    let service_token = "tok_service_001".to_owned();
    for (uid, role_id) in [
        (&actor_id, "builtin.chief_accountant"),
        (&ai_actor_id, "builtin.accountant"),
        (&svc_actor_id, "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_pipe_{uid}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_string(),
                    role_id: role_id.to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "pipeline_test".to_owned(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }
    state.register_bearer_session(
        &human_token,
        BearerSession {
            tenant_id: tenant_id.clone(),
            org_id: org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_id.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    state.register_bearer_session(
        &ai_token,
        BearerSession {
            tenant_id: tenant_id.clone(),
            org_id: org_id.clone(),
            actor_id: ai_actor_id,
            actor_kind: ActorKind::Ai,
            session_id: session_id.clone(),
            active_role_id: "primary_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    state.register_bearer_session(
        &service_token,
        BearerSession {
            tenant_id,
            org_id: org_id.clone(),
            actor_id: svc_actor_id,
            actor_kind: ActorKind::Service,
            session_id: svc_session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let app = build_router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(TestServer {
        addr,
        state,
        command_dispatches,
        last_payload,
        human_token,
        ai_token,
        service_token,
        org_id,
        actor_id,
        session_id,
        sibling_sk,
        wire_sk,
    })
}

async fn http_request(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, hyper::HeaderMap, Vec<u8>), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://{addr}{path}"))
        .header("Host", addr.to_string());
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let resp_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes()
        .to_vec();
    Ok((status, resp_headers, resp_bytes))
}

fn sign_sibling_jws(sk: &SigningKey, claims: &SiblingJwsClaims) -> Result<String, String> {
    let hdr = SiblingJwsHeader {
        alg: "EdDSA".to_owned(),
        crv: "Ed25519".to_owned(),
        typ: "axioma.sibling+jwt".to_owned(),
        kid: "sib-kid-1".to_owned(),
    };
    let h_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&hdr).map_err(|e| e.to_string())?);
    let p_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(|e| e.to_string())?);
    let signing_input = format!("{h_b64}.{p_b64}");
    let sig = sk.sign(signing_input.as_bytes());
    let s_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
    Ok(format!("{signing_input}.{s_b64}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_idempotency_replay_precedes_kill_switch_and_license_gate() -> Result<(), String> {
    let srv = spawn_test_server(ApiConfig::default()).await?;
    let auth = format!("Bearer {}", srv.human_token);
    let memo_body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-01",
        "totalDebit": { "minor": "1250050", "currency": "RUB" },
        "totalCredit": { "minor": "1250050", "currency": "RUB" },
        "description": "Opening accrual"
    }))
    .map_err(|e| e.to_string())?;

    // 1. Initial write succeeds (201 Created, X-Idempotency-Replayed: false).
    let (st1, h1, b1) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-replay-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st1, StatusCode::CREATED);
    assert_eq!(
        h1.get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let j1: Value = serde_json::from_slice(&b1).map_err(|e| e.to_string())?;
    assert_eq!(j1["meta"]["idempotencyReplayed"], json!(false));

    // 2. Activate BOTH KillSwitch AND EXPIRED_READ_EXPORT_ONLY simultaneously!
    srv.state.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "emergency freeze".to_owned(),
        retryable: true,
    });
    srv.state
        .set_entitlement_mode(&srv.org_id, EntitlementMode::ExpiredReadExportOnly);

    // 3. Replaying the EXACT SAME Idempotency-Key MUST STILL RETURN 201 with
    //    X-Idempotency-Replayed: true and a BYTE-FOR-BYTE identical JCS body
    //    because Barrier 6 (IdempotencyReplayProbe) executes strictly BEFORE Barrier 7!
    let (st_rep, hr, b_rep) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-replay-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(
        st_rep,
        StatusCode::CREATED,
        "idempotency replay must succeed before KillSwitch/LicenseGate, got: {}",
        String::from_utf8_lossy(&b_rep)
    );
    assert_eq!(
        hr.get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(
        b_rep, b1,
        "replayed response body must be strictly byte-for-byte identical to original response"
    );

    // 4. A NEW Idempotency-Key MUST be blocked by KillSwitch (503)!
    let (st_ks, _hks, _bks) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-new-002"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st_ks, StatusCode::SERVICE_UNAVAILABLE);

    // 5. Clear KillSwitch while keeping EXPIRED_READ_EXPORT_ONLY:
    //    - New write -> 402 Payment Required
    //    - GET /api/v1/org/current -> 200 OK
    //    - POST /api/v1/reports/export/xlsx -> 200 OK (export allowed in EXPIRED_READ_EXPORT_ONLY!)
    srv.state.set_kill_switch(KillSwitchSnapshot::default());
    let (st_lic, _hl, _bl) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-key-new-003"),
        ],
        memo_body,
    )
    .await?;
    assert_eq!(st_lic, StatusCode::PAYMENT_REQUIRED);

    let (st_get, _hg, _bg) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/org/current",
        &[("Authorization", &auth)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_get, StatusCode::OK);

    let (st_exp, _he, _be) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-export-expired-001"),
        ],
        br#"{"sheetTitle":"OSV"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_exp, StatusCode::OK);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_idempotency_fingerprint_conflict_lease_409_cas_and_streaming_range()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        lease_ttl_secs: Some(5),
        ..ApiConfig::default()
    })
    .await?;
    let auth = format!("Bearer {}", srv.human_token);

    // 1. {b,m,o,p,q,r} path conflict: same Idempotency-Key on /entries/A vs /entries/B -> 422!
    let (st_a, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/entries/jrn_01J0000000000000000000000A/red-storno",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-storno-path-conflict"),
        ],
        br#"{"reason":"correction"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_a, StatusCode::CREATED);

    let (st_b, _, b_b) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/entries/jrn_01J0000000000000000000000B/red-storno",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-storno-path-conflict"),
        ],
        br#"{"reason":"correction"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_b, StatusCode::UNPROCESSABLE_ENTITY);
    let jb: Value = serde_json::from_slice(&b_b).map_err(|e| e.to_string())?;
    assert_eq!(jb["code"], json!("aifina.idempotency.fingerprint_mismatch"));

    // 2. Active lease returns 409 + Retry-After: 2; expired lease takeover + CAS commits strictly ONCE
    //    AND invokes `CommandBus::dispatch` strictly ONCE (zero duplicate financial effects!).
    srv.state
        .committed_business_writes
        .store(0, Ordering::SeqCst);
    srv.command_dispatches.store(0, Ordering::SeqCst);
    srv.state.set_clock_override_epoch_secs(Some(1_775_000_000));
    srv.state
        .simulated_handler_delay_ms
        .store(220, Ordering::SeqCst);

    let addr = srv.addr;
    let auth_c = auth.clone();
    let memo_body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-02",
        "totalDebit": { "minor": "50000", "currency": "RUB" },
        "totalCredit": { "minor": "50000", "currency": "RUB" }
    }))
    .map_err(|e| e.to_string())?;
    let memo_c = memo_body.clone();

    let slow_worker = tokio::spawn(async move {
        http_request(
            addr,
            Method::POST,
            "/api/v1/ledger/manual-operations",
            &[
                ("Authorization", &auth_c),
                ("Content-Type", "application/json"),
                ("Idempotency-Key", "idem-cas-race-001"),
            ],
            memo_c,
        )
        .await
    });

    // Wait 40ms so Worker 1 holds active lease, then send Worker 2 -> 409 + Retry-After: 2!
    tokio::time::sleep(Duration::from_millis(40)).await;
    let (st_409, h_409, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-cas-race-001"),
        ],
        memo_body.clone(),
    )
    .await?;
    assert_eq!(st_409, StatusCode::CONFLICT);
    assert_eq!(
        h_409.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("2")
    );

    // Advance virtual clock past lease_ttl_secs (+10s) and lower delay to 0 so Worker 3 takes over
    // and commits FIRST, forcing delayed Worker 1's TX2 CAS to see lease_token stolen!
    srv.state.set_clock_override_epoch_secs(Some(1_775_000_010));
    srv.state
        .simulated_handler_delay_ms
        .store(0, Ordering::SeqCst);
    let (st_takeover, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-cas-race-001"),
        ],
        memo_body,
    )
    .await?;
    assert_eq!(st_takeover, StatusCode::CREATED);

    let (st_slow, _, _) = slow_worker.await.map_err(|e| e.to_string())??;
    assert_eq!(
        st_slow,
        StatusCode::CONFLICT,
        "stale worker after lease takeover must fail pre-write CAS with 409 Conflict"
    );
    assert_eq!(
        srv.command_dispatches.load(Ordering::SeqCst),
        1,
        "CommandBus::dispatch must be invoked strictly ONCE across lease takeover (zero duplicate business writes!)"
    );
    assert_eq!(
        srv.state.committed_business_writes.load(Ordering::SeqCst),
        1,
        "CAS must guarantee strictly 1 committed business write across lease takeover!"
    );

    // 3. streaming_artifact + Range replay -> 206 Partial Content!
    let (st_full, h_full, full_bytes) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-stream-range-001"),
        ],
        br#"{"sheetTitle":"Balance"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_full, StatusCode::OK);
    assert_eq!(
        h_full.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert!(full_bytes.len() > 16);

    let (st_part, h_part, part_bytes) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-stream-range-001"),
            ("Range", "bytes=0-15"),
        ],
        br#"{"sheetTitle":"Balance"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_part, StatusCode::PARTIAL_CONTENT);
    assert!(h_part.get("content-range").is_some());
    assert_eq!(part_bytes.as_slice(), &full_bytes[..16]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_negative_barriers_chunked_4mib_json_boundary_mcp_ai_seams_and_openapi()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig::default()).await?;
    let auth = format!("Bearer {}", srv.human_token);
    let ai_auth = format!("Bearer {}", srv.ai_token);

    // 1. Chunked 4 MiB + 1 body (no Content-Length!) -> 413 Payload Too Large!
    {
        let stream = TcpStream::connect(srv.addr)
            .await
            .map_err(|e| e.to_string())?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let chunks = vec![
            Ok::<_, std::convert::Infallible>(Frame::data(Bytes::from(vec![
                b'a';
                2 * 1024 * 1024
            ]))),
            Ok(Frame::data(Bytes::from(vec![b'b'; 2 * 1024 * 1024 + 1]))),
        ];
        let body = StreamBody::new(futures_util::stream::iter(chunks));
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "http://{}/api/v1/ledger/manual-operations",
                srv.addr
            ))
            .header("Host", srv.addr.to_string())
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "idem-4mib-chunked")
            .body(body)
            .map_err(|e| e.to_string())?;
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    // 2. Float literal -> 400; lone surrogate -> 400; unsafe int 9007199254740992 -> 422;
    //    deeply nested orgId -> 400; query ?org_id= -> 400!
    let (st_flt, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-float"),
        ],
        br#"{"amount":100.50}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_flt, StatusCode::BAD_REQUEST);

    let (st_sur, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-sur"),
        ],
        br#"{"bad":"\ud800"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_sur, StatusCode::BAD_REQUEST);

    let (st_int53, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-int53"),
        ],
        br#"{"badInt":9007199254740992}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_int53, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_deep_org, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-boundary"),
        ],
        br#"{"nested":{"items":[{"orgId":"org_01J00000000000000000000099"}]}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_deep_org, StatusCode::BAD_REQUEST);

    let (st_q_org, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/org/current?org_id=org_01J00000000000000000000099",
        &[("Authorization", &auth)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_q_org, StatusCode::BAD_REQUEST);

    // 3. MCP /mcp/v1: GET & DELETE -> 405 + Allow: POST; POST initialize -> 200!
    for m in [Method::GET, Method::DELETE] {
        let (st_m, h_m, _) = http_request(
            srv.addr,
            m,
            "/mcp/v1",
            &[("Authorization", &auth)],
            Vec::new(),
        )
        .await?;
        assert_eq!(st_m, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(h_m.get("allow").and_then(|v| v.to_str().ok()), Some("POST"));
    }
    let (st_mcp, _, b_mcp) = http_request(
        srv.addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-mcp-init-001"),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_mcp, StatusCode::OK);
    let j_mcp: Value = serde_json::from_slice(&b_mcp).map_err(|e| e.to_string())?;
    assert_eq!(j_mcp["jsonrpc"], json!("2.0"));
    assert!(j_mcp["result"]["serverInfo"]["name"].is_string());

    // 4. actor_kind = Ai calling ai_forbidden endpoint -> 403 aifina.auth.ai_execution_forbidden!
    let (st_ai, _, b_ai) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/pay_01J00000000000000000000001/push-draft",
        &[
            ("Authorization", &ai_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-ai-forbid-001"),
        ],
        br#"{"confirm":true}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_ai, StatusCode::FORBIDDEN);
    let j_ai: Value = serde_json::from_slice(&b_ai).map_err(|e| e.to_string())?;
    assert_eq!(j_ai["code"], json!("aifina.auth.ai_execution_forbidden"));

    // 5. X-Flex-Sibling-Token (Ed25519 JWS <= 45s + JTI replay + policy_epoch)
    let now = 1_775_100_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));
    let claims = SiblingJwsClaims {
        iss: "urn:axioma:flexcrm".to_owned(),
        aud: "urn:axioma:aifina".to_owned(),
        account_id: "ten_01J00000000000000000000001".to_owned(),
        company_id: srv.org_id.to_string(),
        subject_id: srv.actor_id.to_string(),
        actor_kind: "human".to_owned(),
        active_role_id: "role_chief_accountant".to_owned(),
        crm_policy_epoch: 1,
        aifina_policy_epoch: 1,
        jti: "jti-unique-001".to_owned(),
        iat: now,
        exp: now + 30,
    };
    let good_jws = sign_sibling_jws(&srv.sibling_sk, &claims)?;
    let (st_sib_ok, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-1/invoices",
        &[("X-Flex-Sibling-Token", &good_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_sib_ok, StatusCode::OK);

    // Replaying exact same JTI -> rejected (401)!
    let (st_sib_rep, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-1/invoices",
        &[("X-Flex-Sibling-Token", &good_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_sib_rep, StatusCode::UNAUTHORIZED);

    // Stale aifina_policy_epoch -> rejected (409 Conflict)!
    let mut stale_epoch = claims.clone();
    stale_epoch.jti = "jti-stale-epoch".to_owned();
    stale_epoch.aifina_policy_epoch = 999;
    let stale_jws = sign_sibling_jws(&srv.sibling_sk, &stale_epoch)?;
    let (st_stale, _, b_stale) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-1/invoices",
        &[("X-Flex-Sibling-Token", &stale_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_stale, StatusCode::CONFLICT);
    let j_stale: Value = serde_json::from_slice(&b_stale).map_err(|e| e.to_string())?;
    assert_eq!(j_stale["code"], json!("aifina.auth.policy_epoch_stale"));

    // TTL > 45s -> rejected (401)!
    let mut long_ttl = claims.clone();
    long_ttl.jti = "jti-long-ttl".to_owned();
    long_ttl.exp = now + 60;
    let bad_ttl_jws = sign_sibling_jws(&srv.sibling_sk, &long_ttl)?;
    let (st_ttl, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/deal-1/invoices",
        &[("X-Flex-Sibling-Token", &bad_ttl_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_ttl, StatusCode::UNAUTHORIZED);

    // 6. X-Axioma-Wire-Signature over RFC 8785 JCS on /api/v1/seams/finbridge/wakeup
    let wire_payload = json!({"cursorSeq": "10450", "installationRef": "inst_1"});
    let wire_jcs = canonicalize_jcs_bytes(&wire_payload).map_err(|e| e.to_string())?;
    let wire_sig = srv.wire_sk.sign(&wire_jcs);
    let wire_hdr = format!(
        "ed25519;kid=wire-kid-1;sig={}",
        URL_SAFE_NO_PAD.encode(wire_sig.to_bytes())
    );
    let (st_wire_ok, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Content-Type", "application/json"),
            ("X-Axioma-Wire-Signature", &wire_hdr),
            ("Idempotency-Key", "idem-wire-wakeup-001"),
        ],
        // Intentionally pass non-sorted JSON keys to prove server canonicalizes via JCS!
        br#"{"installationRef":"inst_1","cursorSeq":"10450"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_wire_ok, StatusCode::OK);

    let (st_wire_bad, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Content-Type", "application/json"),
            ("X-Axioma-Wire-Signature", &wire_hdr),
            ("Idempotency-Key", "idem-wire-wakeup-002"),
        ],
        br#"{"installationRef":"inst_1","cursorSeq":"99999"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_wire_bad, StatusCode::UNAUTHORIZED);

    // 7. GET /api/v1/openapi.json matches committed contracts/openapi/aifina-v1.openapi.json byte-for-byte!
    let (st_oa, _, oa_bytes) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/openapi.json",
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_oa, StatusCode::OK);
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let committed =
        std::fs::read_to_string(repo_root.join("contracts/openapi/aifina-v1.openapi.json"))
            .map_err(|e| e.to_string())?;
    assert_eq!(
        String::from_utf8_lossy(&oa_bytes).trim(),
        committed.trim(),
        "live /api/v1/openapi.json must match committed contracts/openapi/aifina-v1.openapi.json"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ws_v1_intents_ticket_subprotocol_isolation_ring_resume_and_staff_epoch()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        ws_ring_capacity: 2,
        ..ApiConfig::default()
    })
    .await?;
    let auth = format!("Bearer {}", srv.human_token);

    // 1. Query ?token / ?ticket MUST be rejected with 400 BEFORE upgrade!
    for bad_q in ["/ws/v1/intents?token=secret", "/ws/v1/intents?ticket=abc"] {
        let (st, _, _) = http_request(srv.addr, Method::GET, bad_q, &[], Vec::new()).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 2. Issue single-use 32-byte ticket via POST /api/v1/personas/ws-ticket
    let issue_ticket = |idem: String| {
        let addr = srv.addr;
        let auth_c = auth.clone();
        async move {
            let (st, _, body) = http_request(
                addr,
                Method::POST,
                "/api/v1/personas/ws-ticket",
                &[
                    ("Authorization", &auth_c),
                    ("Content-Type", "application/json"),
                    ("Idempotency-Key", &idem),
                ],
                b"{}".to_vec(),
            )
            .await?;
            assert_eq!(st, StatusCode::CREATED);
            let j: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            j["data"]["ticket"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "missing ticket".to_owned())
        }
    };

    let ticket1 = issue_ticket("idem-ws-t1".to_owned()).await?;

    // 3. Connect with Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>
    let mut ws_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket1}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_stream, ws_resp) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // Verify response echoes STRICTLY `aifina.intents.v1` and ZERO `ticket.*`!
    let echoed_proto = ws_resp
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(echoed_proto, WS_INTENTS_SUBPROTOCOL);
    assert!(!echoed_proto.contains("ticket."));

    // 4. Reusing ticket1 a second time MUST fail (single-use ticket)!
    let mut reuse_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    reuse_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket1}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    assert!(
        tokio_tungstenite::connect_async(reuse_req).await.is_err(),
        "single-use WS ticket must reject second connection"
    );

    // 5. RingBuffer resume & resync_required (ring capacity = 2)
    let ev1 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 1}),
    );
    let ev2 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 2}),
    );
    // Drain the 2 live broadcast frames first
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await;

    // Ask for resume after ev1 -> should receive replayed ev2 + resumed marker!
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": ev1.event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let msg_rep = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for replayed intent".to_owned())?
        .ok_or_else(|| "ws closed".to_owned())?
        .map_err(|e| e.to_string())?;
    let j_rep: Value = serde_json::from_str(&msg_rep.into_text().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    assert_eq!(j_rep["replayed"], json!(true));
    assert_eq!(j_rep["event"]["eventId"], json!(ev2.event_id));
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await; // "resumed" ack

    // Publish ev3 -> evicts ev1 from ring (cap = 2); resuming from ev1 returns resync_required!
    let _ev3 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 3}),
    );
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await; // live ev3
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": ev1.event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let msg_resync = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for resync_required".to_owned())?
        .ok_or_else(|| "ws closed".to_owned())?
        .map_err(|e| e.to_string())?;
    let j_resync: Value = serde_json::from_str(&msg_resync.into_text().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    assert_eq!(j_resync["type"], json!("resync_required"));

    // 6. Cross-org subscribe MUST immediately close connection with 1008 Policy Violation!
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "subscribe", "channel": "org.org_01J00000000000000000000099.inbox"})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let close_1008 = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for 1008 close".to_owned())?
        .ok_or_else(|| "stream ended without close frame".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_1008 {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_POLICY_VIOLATION);
        }
        other => return Err(format!("expected Close(1008), got {other:?}")),
    }

    // 7. staff_epoch bump MUST immediately close active WS session with close code 4001!
    let ticket2 = issue_ticket("idem-ws-t2".to_owned()).await?;
    let mut ws_req2 = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req2.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket2}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws2, _) = tokio_tungstenite::connect_async(ws_req2)
        .await
        .map_err(|e| e.to_string())?;

    let _new_epoch = srv.state.bump_staff_epoch(&srv.actor_id);
    let close_4001 = tokio::time::timeout(Duration::from_secs(1), ws2.next())
        .await
        .map_err(|_| "timeout waiting for 4001 close".to_owned())?
        .ok_or_else(|| "stream ended without 4001 close".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_4001 {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_STAFF_EPOCH_REVOKED);
        }
        other => return Err(format!("expected Close(4001), got {other:?}")),
    }
    Ok(())
}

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

    // --- Major 8: JCS serialization failure MUST return HTTP 500 + application/problem+json ---
    let bad_resp = jcs_json_response(
        StatusCode::OK,
        &json!({"unsafeInt": 9_007_199_254_740_992u64}),
        &[],
    );
    assert_eq!(
        bad_resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "JCS serialization failure must NOT preserve HTTP 200"
    );
    assert_eq!(
        bad_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/problem+json; charset=utf-8")
    );
    let bad_body = bad_resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let bad_json: Value = serde_json::from_slice(&bad_body).map_err(|e| e.to_string())?;
    assert_eq!(bad_json["status"], json!(500));
    assert_eq!(bad_json["code"], json!("aifina.infra.upstream_unavailable"));

    // End-to-end handler returning an out-of-range integer via SemanticQuery -> HTTP 500 Problem Details!
    struct UnsafeIntSemanticQuery;
    impl SemanticQuery for UnsafeIntSemanticQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            _query: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                Ok(QueryPage {
                    data: json!({"overflow": 9_007_199_254_740_992u64}),
                    next_cursor: None,
                })
            })
        }
    }
    let mut bad_state_inner = ApiState::new(ApiConfig::default(), CancellationToken::new());
    bad_state_inner.semantic_query = Arc::new(UnsafeIntSemanticQuery);
    let bad_state = Arc::new(bad_state_inner);
    bad_state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_bad_query".to_owned(),
                org_id: srv.org_id.clone(),
                user_id: srv.actor_id.to_string(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "pipeline_test".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    bad_state.register_bearer_session(
        "tok_bad_query",
        BearerSession {
            tenant_id: TenantId::parse("ten_01J00000000000000000000001")
                .map_err(|e| e.to_string())?,
            org_id: srv.org_id.clone(),
            actor_id: srv.actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: srv.session_id.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let bad_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let bad_addr = bad_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(bad_listener, build_router(bad_state)).await;
    });
    let (st_q500, h_q500, b_q500) = http_request(
        bad_addr,
        Method::GET,
        "/api/v1/org/current",
        &[("Authorization", "Bearer tok_bad_query")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_q500, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        h_q500.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json; charset=utf-8")
    );
    let jq500: Value = serde_json::from_slice(&b_q500).map_err(|e| e.to_string())?;
    assert_eq!(jq500["status"], json!(500));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_r3_b1_cancelled_dispatch_after_commit_cannot_duplicate_write() -> Result<(), String> {
    struct CommitThenHangCommandBus {
        committed_effects: Arc<AtomicU64>,
        committed_notify: Arc<tokio::sync::Notify>,
    }

    impl CommandBus for CommitThenHangCommandBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            cmd: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            let committed_effects = Arc::clone(&self.committed_effects);
            let committed_notify = Arc::clone(&self.committed_notify);
            Box::pin(async move {
                // Simulate financial write committing BEFORE handler cancellation!
                committed_effects.fetch_add(1, Ordering::SeqCst);
                committed_notify.notify_one();
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 201,
                    data: cmd.payload,
                    idempotency_replayed: false,
                })
            })
        }
    }

    let committed_effects = Arc::new(AtomicU64::new(0));
    let committed_notify = Arc::new(tokio::sync::Notify::new());
    let mut state_inner = ApiState::new(
        ApiConfig {
            enable_migrations: false,
            request_deadline_ms: 80,
            lease_ttl_secs: Some(5),
            ..ApiConfig::default()
        },
        CancellationToken::new(),
    );
    state_inner.command_bus = Arc::new(CommitThenHangCommandBus {
        committed_effects: Arc::clone(&committed_effects),
        committed_notify: Arc::clone(&committed_notify),
    });

    let tenant_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let state = Arc::new(state_inner);
    state.set_clock_override_epoch_secs(Some(1_775_300_000));
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_cancel_test".to_owned(),
                org_id: org_id.clone(),
                user_id: actor_id.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "pipeline_test".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state.register_bearer_session(
        "tok_cancel_test",
        BearerSession {
            tenant_id,
            org_id,
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-03",
        "totalDebit": { "minor": "750000", "currency": "RUB" },
        "totalCredit": { "minor": "750000", "currency": "RUB" }
    }))
    .map_err(|e| e.to_string())?;

    // 1. Initial call commits inside CommandBus, then Barrier 2 deadline cancels handler -> 504!
    let (st1, _, b1) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body.clone(),
    )
    .await?;
    assert_eq!(
        st1,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504 on post-commit cancellation, got {}: {}",
        st1,
        String::from_utf8_lossy(&b1)
    );
    assert_eq!(committed_effects.load(Ordering::SeqCst), 1);
    assert_eq!(state.active_tx_count.load(Ordering::Acquire), 0);

    // 2. Immediate retry MUST NOT re-dispatch (returns 409 Ambiguous / InProgress)!
    let (st2, _, b2) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body.clone(),
    )
    .await?;
    assert_eq!(st2, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&b2).map_err(|e| e.to_string())?["code"],
        json!("aifina.idempotency.command_in_progress")
    );
    assert_eq!(committed_effects.load(Ordering::SeqCst), 1);

    // 3. Even far past lease TTL (+300s), retry MUST STILL NOT duplicate the financial write!
    state.set_clock_override_epoch_secs(Some(1_775_300_300));
    let (st3, _, _) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body,
    )
    .await?;
    assert_eq!(st3, StatusCode::CONFLICT);
    assert_eq!(
        committed_effects.load(Ordering::SeqCst),
        1,
        "cancelled post-commit dispatch must NEVER be re-dispatched after TTL expiry"
    );

    // 4. Reusing key with a different payload still detects fingerprint mismatch (claim preserved).
    let (st4, _, b4) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        br#"{"bookCode":"IFRS","totalDebit":{"minor":"999","currency":"RUB"}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st4, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<Value>(&b4).map_err(|e| e.to_string())?["code"],
        json!("aifina.idempotency.fingerprint_mismatch")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_r3_m2_ws_replay_immediately_aborts_on_staff_epoch_revocation() -> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        ws_ring_capacity: 512,
        ..ApiConfig::default()
    })
    .await?;
    let now = 1_775_310_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));

    // Pre-populate 320 large (~32 KiB) buffered events (~10 MiB total) so replay cannot finish
    // synchronously inside kernel TCP buffers and must yield mid-replay.
    let total_events: usize = 320;
    let blob = "X".repeat(32 * 1024);
    let mut first_event_id = String::new();
    for i in 0..total_events {
        let ev = srv.state.ws_hub.publish_event(
            &srv.org_id,
            format!("org.{}.inbox", srv.org_id),
            "doc.bulk_replay",
            json!({ "seq": i, "pad": blob }),
        );
        if i == 0 {
            first_event_id = ev.event_id;
        }
    }

    let (ticket, _) = srv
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
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // Request replay of 319 buffered events.
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": first_event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;

    // Read the first replayed frame to confirm replay is underway, then immediately revoke!
    let first_msg = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for first replayed frame".to_owned())?
        .ok_or_else(|| "ws closed before first replayed frame".to_owned())?
        .map_err(|e| e.to_string())?;
    let first_json: Value =
        serde_json::from_str(&first_msg.into_text().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    assert_eq!(first_json["replayed"], json!(true));

    let _ = srv.state.bump_staff_epoch(&srv.actor_id);

    let mut replayed_count: usize = 1;
    let mut saw_resumed = false;
    let mut close_code: Option<u16> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, ws_stream.next()).await {
            Ok(Some(Ok(WsMsg::Text(txt)))) => {
                let j: Value = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
                if j["type"] == json!("resumed") {
                    saw_resumed = true;
                } else if j["replayed"] == json!(true) {
                    replayed_count += 1;
                }
            }
            Ok(Some(Ok(WsMsg::Close(Some(frame))))) => {
                close_code = Some(u16::from(frame.code));
                break;
            }
            Ok(Some(Ok(WsMsg::Close(None))) | None) => break,
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(format!("ws read error: {e}")),
            Err(_) => return Err("timed out waiting for Close(4001) during replay".to_owned()),
        }
    }

    assert_eq!(
        close_code,
        Some(WS_CLOSE_STAFF_EPOCH_REVOKED),
        "staff_epoch bump during replay must close with 4001"
    );
    assert!(
        !saw_resumed,
        "revoked replay must NEVER send final `resumed` marker"
    );
    assert!(
        replayed_count < total_events - 1,
        "replay loop must abort before draining all {} buffered events (received {replayed_count})",
        total_events - 1
    );
    Ok(())
}
