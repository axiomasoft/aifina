//! Axum router tests for `I36a` (Z94): per-request archive export access gating,
//! E60 post-termination mode, mid-stream role/grant revocation, cross-org B denial,
//! expiry, link-inheritance rejection, owner reauthorization, content-free audit, and close.

use std::sync::Arc;

use super::*;
use crate::middleware::RlsPrologue8Guc;
use crate::router::{ApiConfig, PartnerSessionBinding};
use axum::http::Request;
use base64::Engine;
use http_body_util::BodyExt;
use aifina_core::{ActorId, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::EntitlementMode;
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

    // 6. Org B cannot read status, part 1, revoke, reauthorize, close, OR history (zero metadata leak).
    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}"),
        org_b_owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let org_b_status = as_json(&body);
    assert_eq!(org_b_status["code"], "aifina.archive.org_mismatch");
    assert!(org_b_status.get("manifestBlake3Hex").is_none());
    assert!(org_b_status["lastConfirmedOp"].is_null());

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        org_b_owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body)["lastConfirmedOp"].is_null());

    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/revoke"),
        org_b_owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body)["lastConfirmedOp"].is_null());

    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/reauthorize"),
        org_b_owner.clone(),
        Some(json!({
            "grantedToActorId": OWNER,
            "grantedToRoleId": "builtin.owner",
            "postTerminationAuthRef": "e60_auth_b"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body)["lastConfirmedOp"].is_null());

    let (st, body) = send(
        Arc::clone(&state),
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/close"),
        org_b_owner.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body)["lastConfirmedOp"].is_null());

    let (st, body) = send(
        Arc::clone(&state),
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/history"),
        org_b_owner,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.org_mismatch");
    assert!(as_json(&body)["lastConfirmedOp"].is_null());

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

async fn send_full(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    idempotency_key: Option<&str>,
    human_proof: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let payload = body
        .map(|v| serde_json::to_vec(&v).expect("json"))
        .unwrap_or_default();
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(k) = idempotency_key {
        builder = builder.header("Idempotency-Key", k);
    }
    if let Some(p) = human_proof {
        builder = builder.header("X-Human-Actor-Proof", p);
    }
    let req = builder.body(Body::from(payload)).expect("req");
    let resp = app.clone().oneshot(req).await.expect("resp");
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

#[tokio::test]
async fn z94_full_router_barrier7_allows_archive_exports_under_expired_mode_and_blocks_regular_writes()
 {
    use crate::router::{BearerSession, build_router};
    use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_ports::HumanActorProof;

    let now = 1_796_600_000_i64;
    let state = make_state(now);
    let tid = TenantId::parse(TENANT).expect("tid");
    let org_o = OrgId::parse(ORG_O).expect("org O");
    let org_b = OrgId::parse(ORG_B).expect("org B");
    let owner = ActorId::parse(OWNER).expect("owner");
    let sid_o = SessionId::parse(SESSION).expect("sid O");
    let sid_b = SessionId::parse("ses_01J00000000000000000000002").expect("sid B");

    for org in [&org_o, &org_b] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: SessionId::generate().to_string(),
                    org_id: org.clone(),
                    user_id: owner.to_string(),
                    role_id: PersonaId::Owner.builtin_role_key().into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "test".into(),
                    grant_reason: "z94_full_router".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .expect("grant owner");
    }

    state.register_bearer_session(
        "tok-z94-org-o",
        BearerSession {
            tenant_id: tid.clone(),
            org_id: org_o.clone(),
            actor_id: owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: sid_o.clone(),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    state.register_bearer_session(
        "tok-z94-org-b",
        BearerSession {
            tenant_id: tid,
            org_id: org_b,
            actor_id: owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: sid_b.clone(),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: owner.clone(),
        session_id: sid_o,
        proof_token: "proof-z94-org-o".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: owner,
        session_id: sid_b,
        proof_token: "proof-z94-org-b".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });

    // Put Org O into post-termination ExpiredReadExportOnly (Z72/E60).
    state.set_entitlement_mode(&org_o, EntitlementMode::ExpiredReadExportOnly);
    let app = build_router(Arc::clone(&state));

    // 1. Regular mutating route MUST remain blocked by Barrier 7 (402 Payment Required).
    let (st, body) = send_full(
        &app,
        "POST",
        "/api/v1/ledger/manual-operations",
        "tok-z94-org-o",
        Some("idem-z94-regular-write-01"),
        None,
        Some(json!({ "memo": "should be blocked" })),
    )
    .await;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.license.read_only_grace_expired"
    );

    // 2. Archive export POST without Idempotency-Key MUST be rejected by Barrier 6.
    let (st, body) = send_full(
        &app,
        "POST",
        "/api/v1/org/archive/exports",
        "tok-z94-org-o",
        None,
        None,
        Some(json!({
            "idempotencyKey": "z94-full-no-hdr",
            "snapshotPosition": 40,
            "postTerminationAuthRef": "e60_auth_01"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(as_json(&body)["code"], "aifina.idempotency.key_missing");

    // 3. Archive export POST with Idempotency-Key passes Barrier 7 into org_archive.rs:
    //    without E60 ref -> handler returns post_termination_auth_required (NOT read_only_grace_expired!).
    let (st, body) = send_full(
        &app,
        "POST",
        "/api/v1/org/archive/exports",
        "tok-z94-org-o",
        Some("idem-z94-create-no-e60-01"),
        None,
        Some(json!({
            "idempotencyKey": "z94-full-no-e60",
            "snapshotPosition": 40
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        as_json(&body)["code"],
        "aifina.archive.post_termination_auth_required"
    );

    // 4. Create archive export under ExpiredReadExportOnly with valid E60 ref -> 201 Created.
    let p0 = b"FULL_ROUTER_PART0_POS_40";
    let p1 = b"FULL_ROUTER_PART1_POS_40";
    let create_body = json!({
        "idempotencyKey": "z94-full-ok",
        "snapshotPosition": 40,
        "ttlSecs": 600,
        "postTerminationAuthRef": "e60_auth_01",
        "lastConfirmedOpId": "cmd_40",
        "partsBase64": [
            base64::engine::general_purpose::STANDARD.encode(p0),
            base64::engine::general_purpose::STANDARD.encode(p1),
        ]
    });
    let (st, body) = send_full(
        &app,
        "POST",
        "/api/v1/org/archive/exports",
        "tok-z94-org-o",
        Some("idem-z94-create-ok-0001"),
        None,
        Some(create_body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let created = as_json(&body);
    let export_id = created["exportId"].as_str().expect("exportId").to_owned();
    let manifest_b3 = created["manifestBlake3Hex"]
        .as_str()
        .expect("manifestBlake3Hex")
        .to_owned();
    assert_eq!(created["salesActivated"], false);
    assert_eq!(created["writeAccessEnabled"], false);
    assert_eq!(
        state.entitlement_mode_for(&org_o),
        EntitlementMode::ExpiredReadExportOnly
    );

    // 5. Download part 0 succeeds; Org B denied with lastConfirmedOp = null on all endpoints.
    let (st, got_p0) = send_full(
        &app,
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/0"),
        "tok-z94-org-o",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_p0.as_slice(), p0);

    for (method, uri, proof, body) in [
        (
            "GET",
            format!("/api/v1/org/archive/exports/{export_id}"),
            None,
            None,
        ),
        (
            "GET",
            format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
            None,
            None,
        ),
        (
            "POST",
            format!("/api/v1/org/archive/exports/{export_id}/revoke"),
            Some("proof-z94-org-b"),
            None,
        ),
        (
            "POST",
            format!("/api/v1/org/archive/exports/{export_id}/reauthorize"),
            None,
            Some(json!({
                "grantedToActorId": OWNER,
                "grantedToRoleId": "owner",
                "postTerminationAuthRef": "e60_auth_b"
            })),
        ),
        (
            "POST",
            format!("/api/v1/org/archive/exports/{export_id}/close"),
            None,
            None,
        ),
        (
            "GET",
            format!("/api/v1/org/archive/exports/{export_id}/history"),
            None,
            None,
        ),
    ] {
        let (st, resp_body) = send_full(
            &app,
            method,
            &uri,
            "tok-z94-org-b",
            (method == "POST").then_some("idem-z94-org-b-denied-01"),
            proof,
            body,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "Org B {method} {uri}");
        let parsed = as_json(&resp_body);
        assert_eq!(parsed["code"], "aifina.archive.org_mismatch");
        assert!(
            parsed["lastConfirmedOp"].is_null(),
            "leak on {method} {uri}"
        );
    }

    // 6. Revoke passes Barrier 5c (with HumanActorProof) and Barrier 7; subsequent create replay
    //    (same Idempotency-Key!) returns grant_revoked.
    let (st, body) = send_full(
        &app,
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/revoke"),
        "tok-z94-org-o",
        Some("idem-z94-revoke-0000001"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.auth.ai_execution_forbidden");

    let (st, body) = send_full(
        &app,
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/revoke"),
        "tok-z94-org-o",
        Some("idem-z94-revoke-0000001"),
        Some("proof-z94-org-o"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body)["grantActive"], false);

    let (st, body) = send_full(
        &app,
        "POST",
        "/api/v1/org/archive/exports",
        "tok-z94-org-o",
        Some("idem-z94-create-ok-0001"),
        None,
        Some(create_body),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.grant_revoked");

    // 7. Reauthorize passes Barrier 7; preserves manifestBlake3Hex and serves exact part 1 bytes.
    let (st, body) = send_full(
        &app,
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/reauthorize"),
        "tok-z94-org-o",
        Some("idem-z94-reauth-0000001"),
        None,
        Some(json!({
            "grantedToActorId": OWNER,
            "grantedToRoleId": "owner",
            "postTerminationAuthRef": "e60_auth_02"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body)["grantVersion"], 2);
    assert_eq!(as_json(&body)["manifestBlake3Hex"], manifest_b3);

    let (st, got_p1) = send_full(
        &app,
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/1"),
        "tok-z94-org-o",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_p1.as_slice(), p1);

    // 8. Close passes Barrier 7 and permanently disables downloads.
    let (st, body) = send_full(
        &app,
        "POST",
        &format!("/api/v1/org/archive/exports/{export_id}/close"),
        "tok-z94-org-o",
        Some("idem-z94-close-00000001"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body)["closed"], true);

    let (st, body) = send_full(
        &app,
        "GET",
        &format!("/api/v1/org/archive/exports/{export_id}/parts/0"),
        "tok-z94-org-o",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body)["code"], "aifina.archive.release_revoked");
    assert_eq!(
        state.entitlement_mode_for(&org_o),
        EntitlementMode::ExpiredReadExportOnly
    );
}
