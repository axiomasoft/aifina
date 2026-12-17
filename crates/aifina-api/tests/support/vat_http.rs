//! Shared authenticated HTTP + license harness for multi-org/multi-tenant VAT restart E2E.

use super::jwt_harness;
use crate::seat_client as client;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::HumanActorProof;
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementRouter};
use aifina_testkit::{TestPg19, document_scenario::Call};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

pub(super) type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) async fn open_http(
    pg: &TestPg19,
    db: &str,
    router_fn: impl FnOnce(&PgPool, &[&TenantCtx]) -> Arc<PlacementRouter>,
    routes: &[&TenantCtx],
    sessions: &[(&str, &TenantCtx, &str)],
) -> TestRes<(PgPool, Router, Arc<PgCommandBus>)> {
    let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime")).await?;
    let router = router_fn(&pool, routes);
    let adm = Arc::new(PerOrgTokenBucket::new());
    let bus = Arc::new(super::licensed_bus::licensed_bus(
        PgCommandBus::new_pre_admitted(router.clone(), adm.clone()),
        router.clone(),
    )?);
    let q = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        adm,
        bus.clone(),
        q,
        CancellationToken::new(),
    );
    for c in routes {
        state
            .authz
            .set_governance_mode(&c.org_id, SodGovernanceMode::SoloFasttrack);
    }
    for &(tok, c, role) in sessions {
        state.authz.grant_role(
            UserRoleAssignment {
                id: format!("asn_{tok}"),
                org_id: c.org_id.clone(),
                user_id: c.actor_id.to_string(),
                role_id: format!("builtin.{role}"),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "vat http fixture".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        jwt_harness::on(&state).reg(
            tok,
            BearerSession {
                tenant_id: c.tenant_id.clone(),
                org_id: c.org_id.clone(),
                actor_id: c.actor_id.clone(),
                actor_kind: c.actor_kind,
                session_id: c.session_id.clone(),
                active_role_id: role.into(),
                policy_epoch: c.policy_epoch,
                staff_epoch: c.staff_epoch,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        state.register_human_actor_proof(HumanActorProof {
            actor_user_id: c.actor_id.clone(),
            session_id: c.session_id.clone(),
            proof_token: format!("mfa_{tok}"),
            issued_at_epoch_seconds: jiff::Timestamp::now().as_second() - 5,
            max_age_seconds: 300,
        });
    }
    let mut seats = std::collections::HashMap::new();
    for c in routes {
        let seat = client::connect(router.clone(), c).await?;
        let header = axum::http::HeaderValue::from_str(&canonicalize_jcs_string(&seat)?)?;
        for &(tok, actor, _) in sessions {
            // The forged-tenant probe presents the owner's real header so a
            // missing seat cannot mask the paired tenant / org check.
            if c.org_id == actor.org_id
                && (c.actor_id == actor.actor_id || c.tenant_id != actor.tenant_id)
            {
                seats.insert(format!("Bearer {tok}"), header.clone());
            }
        }
    }
    let app = jwt_harness::router(Arc::new(state)).layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            if let Some(grant) = req
                .headers()
                .get("authorization")
                .and_then(|h| h.to_str().ok())
                .and_then(|k| seats.get(k))
            {
                req.headers_mut().insert("x-seat-grant", grant.clone());
            }
            async move { req }
        },
    ));
    Ok((pool, app, bus))
}

pub(super) async fn http_post(
    app: &Router,
    tok: &str,
    key: &str,
    idem: &str,
    body: &Value,
) -> Result<(StatusCode, bool, Value), String> {
    let raw = canonicalize_jcs_string(body).map_err(|e| e.to_string())?;
    let req = Request::post(format!("/api/v1/metadata/commands/{key}"))
        .header("Authorization", format!("Bearer {tok}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", idem)
        .header("X-Human-Actor-Proof", format!("mfa_{tok}"))
        .body(Body::from(raw))
        .map_err(|e| e.to_string())?;
    let r = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let st = r.status();
    let replayed = r
        .headers()
        .get("x-idempotency-replayed")
        .is_some_and(|v| v == "true");
    let bytes = r
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    Ok((
        st,
        replayed,
        serde_json::from_slice(&bytes).unwrap_or_default(),
    ))
}

pub(super) async fn http_cmd(
    app: &Router,
    tok: &str,
    call: Call,
) -> Result<(String, bool), String> {
    let (st, replayed, v) = http_post(app, tok, call.key, &call.idempotency, &call.body).await?;
    if !st.is_success() {
        return Err(format!("{} {}", st.as_u16(), v));
    }
    let d = &v["data"];
    let id = d["entryId"]
        .as_str()
        .or_else(|| d["aggregateId"].as_str())
        .or_else(|| d["id"].as_str())
        .or_else(|| v["meta"]["cmdReceiptId"].as_str())
        .unwrap_or_default()
        .to_owned();
    Ok((id, replayed))
}

pub(super) async fn http_view(
    app: &Router,
    tok: &str,
    key: &str,
    filters: Value,
) -> Result<Value, String> {
    let enc: String = canonicalize_jcs_string(&filters)
        .map_err(|e| e.to_string())?
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let req = Request::get(format!("/api/v1/metadata/views/{key}?filters={enc}"))
        .header("Authorization", format!("Bearer {tok}"))
        .body(Body::empty())
        .map_err(|e| e.to_string())?;
    let r = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let st = r.status();
    let bytes = r
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if !st.is_success() {
        return Err(format!("{} {}", st.as_u16(), v));
    }
    Ok(v["data"].clone())
}

pub(super) fn sess_for(key: &str) -> &'static str {
    if key == "tax.install_pack" {
        "admin-sess"
    } else if key.starts_with("ledger.month_close.") {
        "owner-sess"
    } else {
        "chief-sess"
    }
}
