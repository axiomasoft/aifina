//! Shared constants and HTTP/WS/session helpers for the `P2.7` production E2E suite.

pub(crate) mod cluster;
pub(crate) mod cold_restart_and_tx2;
pub(crate) mod handover_crash_resume_and_409;
pub(crate) mod handover_signal_loss;
pub(crate) mod lane_sod08_and_theme;
pub(crate) mod radar_and_revoke_500orgs;
pub(crate) mod replicas_ws_races;
pub(crate) mod seed;

use std::net::SocketAddr;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_api::{ApiState, BearerSession, ws::WS_INTENTS_SUBPROTOCOL};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_string};
use aifina_ports::HumanActorProof;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

pub(crate) use cluster::PgPartnerCluster;

pub(crate) const TEST_CP_AUTH_SEED: [u8; 32] = [0x11u8; 32];
pub(crate) const TEST_PARTNER_ASSERTION_SEED: [u8; 32] = [0x22u8; 32];
pub(crate) const TEST_AXLIC_ISSUER_SEED: [u8; 32] = [0x33u8; 32];
pub(crate) const TEST_TARIFFLER_SEED: [u8; 32] = [0x44u8; 32];
pub(crate) const TEST_PARTNER_KEY_ID: &str = "partner-ed25519-p27-prod";
pub(crate) const TEST_AXLIC_KEY_ID: &str = "axioma-lic-ed25519-2026-q4";
pub(crate) const TEST_TARIFFLER_KEY_ID: &str = "trf-ed25519-p27-prod";

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1_760_000_000, |d| {
            i64::try_from(d.as_secs()).unwrap_or(i64::MAX)
        })
}

pub(crate) fn dsn_with_db(base_dsn: &str, db_name: &str) -> String {
    if let Some((prefix, _)) = base_dsn.rsplit_once('/') {
        format!("{prefix}/{db_name}")
    } else {
        base_dsn.to_owned()
    }
}

pub(crate) async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(12)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn register_actor_session(
    state: &ApiState,
    token: &str,
    tenant_id: &str,
    org_id: &str,
    actor_id: &str,
    session_id: &str,
    role_id: &str,
    read_sensitive: bool,
    human_proof_token: Option<&str>,
) -> Result<(), String> {
    let oid = OrgId::parse(org_id).map_err(|e| e.to_string())?;
    let aid = ActorId::parse(actor_id).map_err(|e| e.to_string())?;
    let sid = SessionId::parse(session_id).map_err(|e| e.to_string())?;
    let _ = state.authz.grant_role(
        UserRoleAssignment {
            id: format!("asn_{actor_id}_{org_id}_{role_id}"),
            org_id: oid.clone(),
            user_id: actor_id.to_owned(),
            role_id: role_id.to_owned(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "usr_root".to_owned(),
            grant_reason: "p27_e2e".to_owned(),
        },
        SodGovernanceMode::ControlledMatrix,
    );
    crate::jwt_harness::on(state).reg(
        token,
        BearerSession {
            tenant_id: TenantId::parse(tenant_id).map_err(|e| e.to_string())?,
            org_id: oid,
            actor_id: aid.clone(),
            actor_kind: ActorKind::Human,
            session_id: sid.clone(),
            active_role_id: role_id.to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive,
        },
    );
    if let Some(hp) = human_proof_token {
        state.register_human_actor_proof(HumanActorProof {
            actor_user_id: aid,
            session_id: sid,
            proof_token: hp.to_owned(),
            issued_at_epoch_seconds: now_secs(),
            max_age_seconds: 3600,
        });
    }
    Ok(())
}

pub(crate) async fn http_req_timed_us(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value, u128), String> {
    let payload_bytes = match body {
        Some(v) => Bytes::from(canonicalize_jcs_string(&v).map_err(|e| e.to_string())?),
        None => Bytes::new(),
    };
    let t0 = std::time::Instant::now();
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", "127.0.0.1")
        .header("Authorization", format!("Bearer {bearer}"));
    if !payload_bytes.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(payload_bytes))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let http_rtt_us = t0.elapsed().as_micros();
    let json: Value = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }));
    Ok((status, json, http_rtt_us))
}

pub(crate) async fn http_get_keepalive_series_us(
    addr: SocketAddr,
    count: usize,
    path: &str,
    bearer: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Vec<(StatusCode, Value, u128)>, String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header("Host", "127.0.0.1")
            .header("Connection", "keep-alive")
            .header("Authorization", format!("Bearer {bearer}"));
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder
            .body(Full::new(Bytes::new()))
            .map_err(|e| e.to_string())?;
        let t0 = std::time::Instant::now();
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let raw = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        let rtt_us = t0.elapsed().as_micros();
        let json: Value = serde_json::from_slice(&raw)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }));
        out.push((status, json, rtt_us));
    }
    Ok(out)
}

pub(crate) async fn http_req(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), String> {
    let (st, json, _) = http_req_timed_us(addr, method, path, bearer, extra_headers, body).await?;
    Ok((st, json))
}

pub(crate) async fn issue_assertion_header(
    addr: SocketAddr,
    bearer: &str,
    firm_id: &str,
    target_org_id: &str,
    lane_role: &str,
    ttl_seconds: i64,
) -> Result<(StatusCode, String, Value), String> {
    let (st, val) = http_req(
        addr,
        Method::POST,
        "/api/v1/partner/assertions/issue",
        bearer,
        &[],
        Some(json!({
            "partnerFirmId": firm_id,
            "targetOrgId": target_org_id,
            "laneRole": lane_role,
            "ttlSeconds": ttl_seconds,
        })),
    )
    .await?;
    let hdr = canonicalize_jcs_string(&val).unwrap_or_default();
    Ok((st, hdr, val))
}

pub(crate) async fn mint_ws_ticket(
    addr: SocketAddr,
    tok: &str,
    firm: &str,
    org: &str,
    lane_role: &str,
    ttl: i64,
) -> Result<(String, String, i64, i64), String> {
    let (st_a, hdr, aval) = issue_assertion_header(addr, tok, firm, org, lane_role, ttl).await?;
    assert_eq!(st_a, StatusCode::OK, "assertion issue: {aval}");
    let assert_exp = aval["payload"]["expiresAt"].as_i64().unwrap_or(0);
    let (st_t, tval) = http_req(
        addr,
        Method::POST,
        "/api/v1/personas/ws-ticket",
        tok,
        &[("X-Partner-Assertion", &hdr)],
        None,
    )
    .await?;
    assert_eq!(st_t, StatusCode::CREATED, "ws-ticket: {tval}");
    let ticket = tval["data"]["ticket"]
        .as_str()
        .ok_or("missing ticket")?
        .to_owned();
    let ticket_exp = tval["data"]["expiresAtEpochSeconds"].as_i64().unwrap_or(0);
    Ok((hdr, ticket, ticket_exp, assert_exp))
}

pub(crate) async fn open_ws_with_ticket(
    addr: SocketAddr,
    ticket: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    tokio_tungstenite::tungstenite::Error,
> {
    let mut ws_req = format!("ws://{addr}/ws/v1/intents").into_client_request()?;
    if let Ok(hv) = HeaderValue::from_str(&format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket}")) {
        ws_req.headers_mut().insert("Sec-WebSocket-Protocol", hv);
    }
    let (ws_stream, _) = tokio_tungstenite::connect_async(ws_req).await?;
    Ok(ws_stream)
}

pub(crate) fn compute_p95_us(samples: &[u128]) -> u128 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    if sorted.is_empty() {
        return 0;
    }
    // Exact integer ceil(len * 95 / 100) with 0 float arithmetic.
    let idx = sorted.len().saturating_mul(95).div_ceil(100);
    sorted[idx.saturating_sub(1).min(sorted.len() - 1)]
}

pub(crate) fn fmt_us_as_ms(us: u128) -> String {
    format!("{}.{:02}", us / 1000, (us % 1000) / 10)
}

pub(crate) fn make_ulid(prefix: &str, seq: u32) -> String {
    format!("{prefix}_01J9Z8K4M2N6P8Q0R2S4{seq:06}")
}
