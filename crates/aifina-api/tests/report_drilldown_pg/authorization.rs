use super::*;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
#[expect(dead_code, reason = "Reuse only stored report link and claim fixtures")]
#[path = "../support/agent_evidence.rs"]
mod evidence;

async fn query_report(app: &Router, req: &QueryRequest, status: u16, code: &str) -> Check<Value> {
    let (actual, _, body) = http::http_post_as(
        app,
        "reader",
        "/api/v1/reports/query",
        "quarter-query",
        &json!(req),
    )
    .await?;
    let v: Value = serde_json::from_slice(&body)?;
    assert_eq!(actual.as_u16(), status, "{v}");
    assert_eq!(canonicalize_jcs_bytes(&v)?, body.as_ref());
    if status == 403 {
        assert_eq!(v["code"], code);
        assert_eq!(v["status"], 403);
        assert_eq!(
            v["type"],
            if code == "aifina.auth.permission_denied" {
                "urn:axioma:problem:auth:permission-denied"
            } else {
                "urn:axioma:problem:unknown:aifina:analytics:scope_partial_restricted"
            }
        );
        assert!(v.get("data").is_none());
    }
    Ok(v)
}
async fn rpc(app: &Router, req: Value, status: u16) -> Check<String> {
    let params = &req["params"];
    let request = Request::post("/mcp/v1")
        .header("Authorization", "Bearer reader")
        .header("Content-Type", "application/json")
        .header("Mcp-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", req["method"].as_str().ok_or("method")?)
        .header(
            "Mcp-Name",
            params["name"]
                .as_str()
                .or(params["uri"].as_str())
                .ok_or("target")?,
        )
        .header("Idempotency-Key", format!("quarter-resource-{}", req["id"]))
        .body(Body::from(canonicalize_jcs_bytes(&req)?))?;
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    let raw = String::from_utf8(body.collect().await?.to_bytes().to_vec())?;
    assert_eq!(parts.status.as_u16(), status, "{raw}");
    Ok(raw)
}
async fn issue(app: &Router) -> Check<QueryRequest> {
    let mut r = quarter("account_osv", None);
    r.filters["accountId"] = "acc_01J00000000000000000000051".into();
    let page = query_report(app, &r, 200, "").await?;
    assert_eq!(page["data"]["pinnedWatermark"], "610");
    let row = &page["data"]["rows"][0];
    assert_eq!(row["turnoverDr"], json!({"minor":"960","currency":"USD"}));
    r.view_key = "reports.drilldown".into();
    r.filters["token"] = row["debitToken"].clone();
    let detail = query_report(app, &r, 200, "").await?;
    assert_eq!(detail["data"]["rows"].as_array().ok_or("detail")?.len(), 5);
    Ok(r)
}

pub(super) async fn exercise(pg: &TestPg19, c: &TenantCtx) -> Check {
    let mut authz = None;
    let root = tempfile::tempdir()?;
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("reader", "chief_accountant")],
        |state| {
            authz = Some(state.authz.clone());
            assert!(
                state
                    .pii_vault
                    .configure_persistent_keyring(
                        root.path().join("keys.json"),
                        &root.path().join("data")
                    )
                    .is_ok()
            );
        },
    )
    .await?;
    let authz = authz.ok_or("PDP")?;
    let ticket = issue(&app).await?;
    let uri = evidence::link(&rpc(&app, evidence::export("2026-03"), 200).await?)?;
    let raw = rpc(&app, evidence::resource(&uri), 200).await?;
    let value: Value = serde_json::from_str(&raw)?;
    let claim: Value = serde_json::from_str(
        value["result"]["contents"][0]["text"]
            .as_str()
            .ok_or("claim")?,
    )?;
    assert_eq!(claim["pinnedWatermark"], "610");
    let blob = claim["uri"].as_str().ok_or("blob")?;
    blob.parse::<aifina_api::mcp::claim_check::ClaimCheckUri>()?;
    let forged = altered_signature(&ticket)?;
    query_report(
        &app,
        &forged,
        403,
        "aifina.analytics.scope_partial_restricted",
    )
    .await?;
    let mut attachment = ticket.clone();
    attachment.filters["attachmentClaim"] = blob.into();
    query_report(
        &app,
        &attachment,
        403,
        "aifina.analytics.scope_partial_restricted",
    )
    .await?;
    authz.with_lock(|s| {
        Ok(s.registry
            .revoke_user_role(&c.org_id, c.actor_id.as_str(), "builtin.chief_accountant"))
    })?;
    query_report(&app, &ticket, 403, "aifina.auth.permission_denied").await?;
    let refusal = rpc(&app, evidence::resource(&uri), 403).await?;
    evidence::error(&refusal, 403, "aifina.auth.permission_denied")?;
    assert!(!refusal.contains(blob));
    authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "asn_restored".into(),
            org_id: c.org_id.clone(),
            user_id: c.actor_id.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "Restore report access".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    issue(&app).await?;
    pool.close().await;
    Ok(())
}
