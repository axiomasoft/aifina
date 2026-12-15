//! Barrier 1 `RegHub` Kill-Switch guard for HTTP (strictly AFTER Barrier 6
//! `IdempotencyReplayProbe`), `rmcp` `POST /mcp/v1` (`Mcp-Name` cut & `tools/list` filtering),
//! and CORS `Access-Control-Allow-Origin: null` prohibition.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_reghub::{FourBarrierKillSwitchCoordinator, InFlightGuard};
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN;
use axum::http::{HeaderMap, Response};
use serde_json::Value;

use crate::mcp::McpJsonRpcRequest;
use crate::middleware::is_export_route;
use crate::router::ApiState;
use crate::routes::reghub::MODULE_INVOKE_PREFIX;
use crate::wire::jcs_problem_response_with_headers;

/// Default `Retry-After` seconds emitted strictly when `retryable == true`.
pub const KILLSWITCH_RETRY_AFTER_SECS: u64 = 5;

/// Builds `503 aifina.plugin.incompatible_or_parked` with `Retry-After` iff `retryable == true`.
#[must_use]
pub fn killswitch_problem_response(
    reason: &str,
    retryable: bool,
    path: &str,
    corr: &str,
) -> Response<Body> {
    let prob = ProblemDetails::from_code(
        "aifina.plugin.incompatible_or_parked",
        format!("Kill-Switch engaged: {reason}"),
    )
    .with_retryable(retryable)
    .with_instance(path)
    .with_correlation_id(corr.to_owned());
    jcs_problem_response_with_headers(
        &prob,
        retryable.then_some(KILLSWITCH_RETRY_AFTER_SECS),
        None,
    )
}

/// Extracts the `RegHub` module ID from `/api/v1/reghub/modules/{id}/` or, off that route, from
/// `X-Axioma-Module-Id`. The path wins: a client header must not redirect the Kill-Switch check
/// away from the module the route actually invokes.
#[must_use]
pub fn extract_target_module_id(headers: &HeaderMap, path: &str) -> Option<String> {
    let hdr = headers
        .get("X-Axioma-Module-Id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let seg = path
        .strip_prefix(MODULE_INVOKE_PREFIX)
        .and_then(|r| r.split('/').next())
        .filter(|s| !s.is_empty());
    seg.or(hdr).map(str::to_owned)
}

/// Barrier 7 enforcement strictly AFTER Barrier 6 `IdempotencyReplayProbe`.
pub fn check_barrier_7(
    state: &ApiState,
    req: &Request,
    mutating: bool,
    ctx: &TenantCtx,
) -> Result<Option<InFlightGuard>, Response<Body>> {
    let (headers, path, corr) = (
        req.headers(),
        req.uri().path(),
        ctx.correlation_id.to_string(),
    );
    let ks = state.kill_switch.load();
    if ks.engaged && mutating && !is_export_route(path) {
        return Err(killswitch_problem_response(
            &ks.reason,
            ks.retryable,
            path,
            &corr,
        ));
    }
    let coord = state.reghub_killswitch.load();
    let target = extract_target_module_id(headers, path).or_else(|| {
        headers
            .get("Mcp-Name")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| match_registered_module(&coord, raw.trim()))
    });
    if let Some(mod_id) = target {
        let live = state
            .reghub_capabilities
            .as_ref()
            .and_then(|store| store.loaded(ctx));
        let slot = live
            .as_ref()
            .filter(|l| l.coordinator.module_epochs_map().contains_key(&mod_id))
            .map_or(coord.as_ref(), |l| l.coordinator.as_ref());
        return slot
            .acquire_in_flight(&mod_id)
            .map(|(g, _, _)| Some(g))
            .map_err(|r| killswitch_problem_response(r.as_str(), r.is_retryable(), path, &corr));
    }
    Ok(None)
}

/// Checks `Mcp-Name` header and `tools/call` module ownership against `reghub_killswitch`.
#[must_use]
pub fn check_mcp_killswitch(
    state: &ApiState,
    headers: &HeaderMap,
    req: &McpJsonRpcRequest,
    ctx: &TenantCtx,
) -> Option<Response<Body>> {
    let coord = state.reghub_killswitch.load();
    let from_hdr = headers
        .get("Mcp-Name")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| match_registered_module(&coord, raw.trim()));
    let from_call = (req.method == "tools/call")
        .then(|| req.params.get("name").and_then(Value::as_str))
        .flatten()
        .and_then(|t| match_registered_module(&coord, t));
    let mod_id = from_hdr.or(from_call)?;
    let corr = ctx.correlation_id.to_string();
    coord
        .acquire_in_flight(&mod_id)
        .err()
        .map(|r| killswitch_problem_response(r.as_str(), r.is_retryable(), "/mcp/v1", &corr))
}

/// Removes tools owned by tripped/non-active modules from an MCP `tools/list` result payload.
pub fn filter_mcp_tools_list(coord: &FourBarrierKillSwitchCoordinator, result: &mut Value) {
    let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    tools.retain(|entry| {
        let owner = entry
            .get("x-module-id")
            .and_then(Value::as_str)
            .or_else(|| entry.pointer("/_meta/moduleId").and_then(Value::as_str))
            .map(str::to_owned)
            .or_else(|| {
                entry
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(|n| match_registered_module(coord, n))
            });
        owner.is_none_or(|m| coord.acquire_in_flight(&m).is_ok())
    });
}

fn match_registered_module(coord: &FourBarrierKillSwitchCoordinator, name: &str) -> Option<String> {
    let head = name.split(['/', ':']).next().unwrap_or(name).trim();
    coord.module_epochs_map().into_keys().find(|m| {
        head == m
            || name.starts_with(&format!("{m}."))
            || name.starts_with(&format!("{}__", m.replace('.', "_")))
    })
}

/// Guarantees `Access-Control-Allow-Origin: null` is NEVER emitted to opaque sandboxed iframes.
pub fn enforce_no_null_cors(resp: &mut Response<Body>) {
    if resp
        .headers()
        .get(ACCESS_CONTROL_ALLOW_ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("null"))
    {
        resp.headers_mut().remove(ACCESS_CONTROL_ALLOW_ORIGIN);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, AtomicU32};

    use aifina_authz::{McpToolDescriptor, PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
    use aifina_reghub::{
        FLAG_ACTIVE, FourBarrierKillSwitchCoordinator, KillReason, PluginSlotState,
    };
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    use crate::router::{ApiConfig, ApiState, BearerSession, build_router};
    use crate::routes::reghub::{CAPABILITY_MINT_PATH, CAPABILITY_VERIFY_PATH};

    fn slot() -> PluginSlotState {
        PluginSlotState::Active {
            generation: 1,
            artifact_sha256: [3; 32],
            runtime_flag: Arc::new(AtomicU8::new(FLAG_ACTIVE)),
            in_flight: Arc::new(AtomicU32::new(0)),
        }
    }

    async fn send(
        app: &Router,
        uri: &str,
        hdrs: &[(&str, &str)],
        body: Value,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("Authorization", "Bearer tok-reghub")
            .header("Content-Type", "application/json");
        for &(k, v) in hdrs {
            b = b.header(k, v);
        }
        let resp = app
            .clone()
            .oneshot(b.body(Body::from(body.to_string()))?)
            .await?;
        let (st, hm) = (resp.status(), resp.headers().clone());
        let val = serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
        Ok((st, hm, val))
    }

    #[tokio::test]
    async fn http_replay_before_killswitch_mcp_cut_and_capability_mint()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        let mut admin = aifina_testkit::human_ctx("org_admin");
        admin.org_id = OrgId::from_parts(1, 0, 1);
        admin.tenant_id = TenantId::from_parts(1, 0, 1);
        let (_dir, host) = crate::routes::reghub::fixture::fixture(&admin).await?;
        state.reghub_capabilities = Some(crate::routes::reghub::CapabilityTokenStore::sqlite(host));
        let state = Arc::new(state);
        let store = state.reghub_capabilities.as_ref().ok_or("store")?;
        state.set_clock_override_epoch_secs(Some(1_700_000_000));
        let (org, actor) = (admin.org_id.clone(), ActorId::from_parts(1, 0, 1));
        state.authz.grant_role(
            UserRoleAssignment {
                id: SessionId::generate().to_string(),
                org_id: org.clone(),
                user_id: actor.to_string(),
                role_id: PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "test".into(),
                grant_reason: "reghub".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "tok-reghub",
            BearerSession {
                tenant_id: TenantId::from_parts(1, 0, 1),
                org_id: org,
                actor_id: actor,
                actor_kind: ActorKind::Human,
                session_id: SessionId::from_parts(1, 0, 1),
                active_role_id: "owner".into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        state.authz.with_lock(|s| {
            s.mcp_registry.register_tool(McpToolDescriptor {
                name: "ext.mcp.ping".into(),
                ability_key: "report.statutory.read".into(),
                description: "RegHub extension ping".into(),
                input_schema: json!({"type":"object"}),
            })
        })?;
        let coord = Arc::new(FourBarrierKillSwitchCoordinator::new(HashMap::from([
            ("ext.d".into(), slot()),
            ("ext.mcp".into(), slot()),
            ("ext.cap".into(), slot()),
        ])));
        state.set_reghub_killswitch(Arc::clone(&coord));
        store
            .register_granted_scopes(&admin, "ext.cap", &["docs:invoice:read".into()])
            .await?;
        let app = build_router(Arc::clone(&state));
        let inv = "/api/v1/reghub/modules/ext.d/invoke";

        // (a) Barrier 6 -> Barrier 7 + 0 Access-Control-Allow-Origin: null
        let (st, hm, _) = send(
            &app,
            inv,
            &[
                ("Idempotency-Key", "idem-reghub-key-0001"),
                ("Origin", "null"),
            ],
            json!({"op":"sync"}),
        )
        .await?;
        assert!(
            st == StatusCode::OK
                && hm
                    .get("access-control-allow-origin")
                    .and_then(|v| v.to_str().ok())
                    != Some("null")
        );
        coord.trip("ext.d", KillReason::AdminPark).ok_or("trip")?;

        let (st, hm, _) = send(
            &app,
            inv,
            &[("Idempotency-Key", "idem-reghub-key-0001")],
            json!({"op":"sync"}),
        )
        .await?;
        assert!(
            st == StatusCode::OK
                && hm
                    .get("x-idempotency-replayed")
                    .and_then(|v| v.to_str().ok())
                    == Some("true")
        );

        let (st, _, b) = send(
            &app,
            inv,
            &[("Idempotency-Key", "idem-reghub-key-0001")],
            json!({"op":"diff"}),
        )
        .await?;
        assert_eq!(
            (st, b["code"].as_str()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("aifina.idempotency.fingerprint_mismatch")
            )
        );

        let (st, _, _) = send(
            &app,
            inv,
            &[
                ("Idempotency-Key", "idem-reghub-key-0004"),
                ("X-Axioma-Module-Id", "ext.cap"),
            ],
            json!({"op":"spoofed"}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::SERVICE_UNAVAILABLE,
            "header must not bypass the path"
        );

        let (st, hm, b) = send(
            &app,
            inv,
            &[("Idempotency-Key", "idem-reghub-key-0002")],
            json!({"op":"new"}),
        )
        .await?;
        assert!(st == StatusCode::SERVICE_UNAVAILABLE && hm.contains_key("retry-after"));
        assert_eq!(
            (b["code"].as_str(), b["retryable"].as_bool()),
            (Some("aifina.plugin.incompatible_or_parked"), Some(true))
        );

        coord
            .trip("ext.d", KillReason::SecurityRevoked)
            .ok_or("rev")?;
        let (st, hm, b) = send(
            &app,
            inv,
            &[("Idempotency-Key", "idem-reghub-key-0003")],
            json!({"op":"new"}),
        )
        .await?;
        assert!(st == StatusCode::SERVICE_UNAVAILABLE && !hm.contains_key("retry-after"));
        assert_eq!(
            (b["code"].as_str(), b["retryable"].as_bool()),
            (Some("aifina.plugin.incompatible_or_parked"), Some(false))
        );

        // (b) POST /mcp/v1: Mcp-Name cut & tools/list filtering
        let lh = [
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/list"),
            ("Mcp-Name", "-"),
        ];
        let lq = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"query":"RegHub extension ping"}});
        let (st, _, lb) = send(&app, "/mcp/v1", &lh, lq.clone()).await?;
        assert!(
            st == StatusCode::OK
                && lb["result"]["tools"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|t| t["name"] == "ext.mcp.ping"))
        );

        coord.trip("ext.mcp", KillReason::AdminPark).ok_or("mcp")?;
        let ch = [
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "ext.mcp.ping"),
        ];
        let (st, hm, _) = send(
            &app,
            "/mcp/v1",
            &ch,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ext.mcp.ping"}}),
        )
        .await?;
        assert!(st == StatusCode::SERVICE_UNAVAILABLE && hm.contains_key("retry-after"));

        let (st, _, la) = send(&app, "/mcp/v1", &lh, lq).await?;
        assert!(
            st == StatusCode::OK
                && !la["result"]["tools"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|t| t["name"] == "ext.mcp.ping"))
        );

        // (c) capability/mint + ttl 15..=300 + scope check + 401 aifina.capability.revoked on trip()
        for bad in [14, 301] {
            let (st, _, _) = send(
                &app,
                CAPABILITY_MINT_PATH,
                &[],
                json!({"moduleId":"ext.cap","scopes":["docs:invoice:read"],"ttlSeconds":bad}),
            )
            .await?;
            assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let (st, _, _) = send(
            &app,
            CAPABILITY_MINT_PATH,
            &[],
            json!({"moduleId":"ext.cap","scopes":["bank:payment:write_draft"],"ttlSeconds":60}),
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, mb) = send(
            &app,
            CAPABILITY_MINT_PATH,
            &[],
            json!({"moduleId":"ext.cap","scopes":["docs:invoice:read"],"ttlSeconds":60}),
        )
        .await?;
        let tok = mb["capabilityToken"].as_str().ok_or("tok")?.to_owned();
        assert!(
            st == StatusCode::CREATED
                && tok.starts_with("af_cap_")
                && tok.len() == 71
                && store.stored_digest_count(&admin).await? == 1
        );
        let vp = json!({"capabilityToken":tok,"moduleId":"ext.cap","scope":"docs:invoice:read"});
        assert_eq!(
            send(&app, CAPABILITY_VERIFY_PATH, &[], vp.clone()).await?.0,
            StatusCode::OK
        );
        coord.trip("ext.cap", KillReason::AdminPark).ok_or("cap")?;
        let (st, _, rb) = send(&app, CAPABILITY_VERIFY_PATH, &[], vp).await?;
        assert_eq!(
            (st, rb["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("aifina.capability.revoked"))
        );
        Ok(())
    }
}
