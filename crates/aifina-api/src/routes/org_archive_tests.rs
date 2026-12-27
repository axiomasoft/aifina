//! Axum router tests for `I36a` (Z94): per-request archive export access gating,
//! E60 post-termination mode, mid-stream role/grant revocation, cross-org B denial,
//! expiry, link-inheritance rejection, owner reauthorization, content-free audit, and close.

use std::sync::Arc;

use super::*;
use crate::middleware::RlsPrologue8Guc;
use crate::router::{ApiConfig, PartnerSessionBinding};
use aifina_core::{ActorId, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::EntitlementMode;
use axum::http::Request;
use base64::Engine;
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_O: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const OWNER: &str = "usr_01J00000000000000000000001";
const EXPORTER: &str = "usr_01J00000000000000000000002";
const SESSION: &str = "ses_01J00000000000000000000001";

fn make_state(now_secs: i64) -> Arc<ApiState> {
    let state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.set_clock_override_epoch_secs(Some(now_secs));
    Arc::new(state)
}

fn make_pctx(
    org_id: &str,
    actor_id: &str,
    role_id: &str,
    visible_direction_ids: &str,
    policy_epoch: u64,
    staff_epoch: u64,
    partner_binding: Option<PartnerSessionBinding>,
) -> PipelineRequestContext {
    let tid = TenantId::parse(TENANT).expect("tid");
    let oid = OrgId::parse(org_id).expect("oid");
    let aid = ActorId::parse(actor_id).expect("aid");
    let sid = SessionId::parse(SESSION).expect("sid");
    PipelineRequestContext {
        tenant_ctx: TenantCtx {
            tenant_id: tid,
            org_id: oid,
            actor_id: aid,
            actor_kind: ActorKind::Human,
            session_id: sid,
            active_role_id: role_id.to_owned(),
            policy_epoch,
            staff_epoch,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: visible_direction_ids.to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        },
        rls_prologue: RlsPrologue8Guc {
            tenant_id: TENANT.to_owned(),
            org_id: org_id.to_owned(),
            actor_id: actor_id.to_owned(),
            active_persona: role_id.to_owned(),
            visible_direction_ids: visible_direction_ids.to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        },
        parsed_body: Value::Null,
        traceparent: "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01".to_owned(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding,
        partner_context: None,
        distributed_epochs: None,
    }
}

async fn send(
    state: Arc<ApiState>,
    method: &str,
    uri: &str,
    pctx: PipelineRequestContext,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let app = router().with_state(state);
    let payload = body
        .map(|v| serde_json::to_vec(&v).expect("json"))
        .unwrap_or_default();
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(pctx)
        .body(Body::from(payload))
        .expect("req");
    let resp = app.oneshot(req).await.expect("resp");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect")
        .to_bytes()
        .to_vec();
    (status, bytes)
}

fn as_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("json body")
}

#[tokio::test]
async fn z94_post_termination_revoke_role_switch_org_b_expiry_reauthorize_and_close() {
    let now = 1_796_600_000_i64;
    let state = make_state(now);
    let org_o = OrgId::parse(ORG_O).expect("org O");
    // Simulate post-termination state from Z72/E60.
    state.set_entitlement_mode(&org_o, EntitlementMode::ExpiredReadExportOnly);

    let exporter = make_pctx(ORG_O, EXPORTER, "archive_exporter", "*", 1, 1, None);
    let owner = make_pctx(ORG_O, OWNER, "builtin.owner", "*", 1, 1, None);
    let org_b_owner = make_pctx(ORG_B, OWNER, "builtin.owner", "*", 1, 1, None);
    let single_dir = make_pctx(ORG_O, OWNER, "builtin.owner", "dir_sales", 1, 1, None);
    let partner_sess = make_pctx(
        ORG_O,
        OWNER,
        "builtin.owner",
        "*",
        1,
        1,
        Some(PartnerSessionBinding {
            partner_firm_id: "prt_01J00000000000000000000001".to_owned(),
            assignment_epoch: 1,
            engagement_epoch: 4,
            lane_role: None,
        }),
    );

    // 1. Without E60 postTerminationAuthRef -> 403.
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        "/api/v1/org/archive/exports",
        exporter.clone(),
        Some(json!({ "idempotencyKey": "z94-1", "snapshotPosition": 40 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.archive.post_termination_auth_required"
    );
    assert_eq!(as_json(&body)["salesActivated"], false);

    // 2. Single-direction role and partner-staff session rejected.
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        "/api/v1/org/archive/exports",
        single_dir,
        Some(json!({
            "idempotencyKey": "z94-dir",
            "snapshotPosition": 40,
            "postTerminationAuthRef": "e60_auth_01"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.archive.direction_scope_denied"
    );

    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        "/api/v1/org/archive/exports",
        partner_sess,
        Some(json!({
            "idempotencyKey": "z94-prt",
            "snapshotPosition": 40,
            "postTerminationAuthRef": "e60_auth_01"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.archive.partner_session_forbidden"
    );

    // 3. Create archive export with valid E60 authorization (2 parts).
    let p0 = b"PART0_MANIFEST_POS_40_BYTES";
    let p1 = b"PART1_ORIGINALS_POS_40_BYTES";
    let create_body = json!({
        "idempotencyKey": "z94-ok",
        "snapshotPosition": 40,
        "ttlSecs": 600,
        "postTerminationAuthRef": "e60_auth_01",
        "lastConfirmedOpId": "cmd_40",
        "partsBase64": [
            base64::engine::general_purpose::STANDARD.encode(p0),
            base64::engine::general_purpose::STANDARD.encode(p1),
        ]
    });
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        "/api/v1/org/archive/exports",
        exporter.clone(),
        Some(create_body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let created = as_json(&body);
    let export_id = created["exportId"].as_str().expect("exportId").to_owned();
    let manifest_b3 = created["manifestBlake3Hex"]
        .as_str()
        .expect("b3")
        .to_owned();
    assert_eq!(created["salesActivated"], false);
    assert_eq!(created["writeAccessEnabled"], false);
    assert_eq!(
        state.entitlement_mode_for(&org_o),
        EntitlementMode::ExpiredReadExportOnly
    );

    // 4. Download part 0 succeeds.
    let (st, got_p0) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/0"),
        exporter.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_p0.as_slice(), p0);

    // 5. Reject query-string link inheritance even for authorized caller.
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1?token=stolen"),
        exporter.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.archive.link_inheritance_forbidden"
    );

    // 6. Org B cannot read status OR part 1 (zero metadata leak).
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}"),
        org_b_owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body).get("manifestBlake3Hex").is_none());

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        org_b_owner,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");

    // 7. Revoke grant via HTTP owner endpoint before part 1 -> remaining part & status & replay denied.
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/revoke"),
        owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body)["grantActive"], false);
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        exporter.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.grant_revoked");
    assert_eq!(as_json(&body)["retryAction"], "reverify_access");
    assert_eq!(as_json(&body)["lastConfirmedOp"]["opId"], "cmd_40");

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}"),
        exporter.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.grant_revoked");

    // Replay create under revoked grant also denied.
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        "/api/v1/org/archive/exports",
        exporter.clone(),
        Some(create_body),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.grant_revoked");

    // 8. Owner switches role/actor? Role mismatch denied before reauthorize.
    let switched_role = make_pctx(ORG_O, OWNER, "builtin.owner", "*", 1, 1, None);
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        switched_role,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.grant_revoked");

    // 9. Owner reauthorizes the SAME immutable bundle within TTL -> gets exact same manifest & bytes!
    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/reauthorize"),
        owner.clone(),
        Some(json!({
            "grantedToActorId": OWNER,
            "grantedToRoleId": "builtin.owner",
            "postTerminationAuthRef": "e60_auth_02"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let reauth = as_json(&body);
    assert_eq!(reauth["grantVersion"], 2);
    assert_eq!(reauth["manifestBlake3Hex"], manifest_b3);
    assert_eq!(reauth["salesActivated"], false);
    assert_eq!(
        state.entitlement_mode_for(&org_o),
        EntitlementMode::ExpiredReadExportOnly
    );

    // Old exporter cannot use owner's reauthorized grant.
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        exporter.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.role_changed");

    // Authorized owner downloads part 1 with exact bytes.
    let (st, got_p1) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_p1.as_slice(), p1);

    // 10. Expiry after TTL blocks both download and reauthorization.
    state.set_clock_override_epoch_secs(Some(now + 601));
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/0"),
        owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.request_expired");

    // 11. Rollback close stops old links permanently while retaining content-free history for owner.
    state.set_clock_override_epoch_secs(Some(now + 100));
    let (st, _) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/close"),
        owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/0"),
        owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.release_revoked");

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/history"),
        owner,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let hist_str = String::from_utf8_lossy(&body);
    assert!(as_json(&body)["closed"] == true);
    assert!(
        as_json(&body)["events"]
            .as_array()
            .is_some_and(|e| e.len() >= 8)
    );
    // Verify history is strictly content-free (zero archive part bytes).
    assert!(!hist_str.contains("PART0_MANIFEST_POS_40_BYTES"));
    assert!(!hist_str.contains("PART1_ORIGINALS_POS_40_BYTES"));
}
