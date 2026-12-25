//! HTTP router tests for `GET /api/v1/ui/shell` contract, error statuses, retry, and legacy parity.
use super::*;
use crate::router::{ApiConfig, BearerSession, PartnerSessionBinding, build_router};
use aifina_authz::{PersonaId, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_bytes};
use axum::{
    body::{Body, to_bytes},
    http::{Request, header::CONTENT_TYPE},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const NOW_SECS: i64 = 1_766_000_000;
const REQUIRED_PROBLEM_FIELDS: [&str; 7] = [
    "type",
    "title",
    "status",
    "detail",
    "code",
    "category",
    "retryable",
];

fn make_session(org_id: &OrgId, actor_id: &ActorId, role: &str, session_seq: u32) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org_id.clone(),
        actor_id: actor_id.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, u64::from(session_seq)),
        active_role_id: role.to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    }
}

fn grant_persona(
    state: &ApiState,
    org_id: &OrgId,
    actor_id: &ActorId,
    id: &str,
    persona: PersonaId,
) {
    state
        .authz
        .with_lock(|authz| {
            authz.registry.grant_role_to_user(
                UserRoleAssignment {
                    id: id.into(),
                    org_id: org_id.clone(),
                    user_id: actor_id.to_string(),
                    role_id: persona.builtin_role_key().into(),
                    valid_from_secs: NOW_SECS - 60,
                    valid_to_secs: Some(NOW_SECS + 3600),
                    granted_by: "owner".into(),
                    grant_reason: "ui_shell_http_test".into(),
                },
                |_| Ok(()),
            )?;
            Ok(())
        })
        .expect("grant persona");
}

async fn get_path(
    app: &Router,
    path: &str,
    bearer: Option<&str>,
) -> (u16, String, Option<String>, Vec<u8>) {
    let mut req = Request::get(path);
    if let Some(tok) = bearer {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).expect("body"))
        .await
        .expect("http response");
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let org_hdr = resp
        .headers()
        .get("x-aifina-org-id")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let body = to_bytes(resp.into_body(), 64 * 1024)
        .await
        .expect("read body")
        .to_vec();
    (status, content_type, org_hdr, body)
}

fn assert_problem_json(
    status: u16,
    content_type: &str,
    body: &[u8],
    expected_status: u16,
) -> Value {
    assert_eq!(status, expected_status);
    assert_eq!(content_type, "application/problem+json; charset=utf-8");
    let val: Value = serde_json::from_slice(body).expect("problem json");
    for field in REQUIRED_PROBLEM_FIELDS {
        assert!(
            val.get(field).is_some(),
            "missing {field} in HTTP {expected_status} problem response: {val}"
        );
    }
    assert_eq!(val["status"], json!(expected_status));
    val
}

#[tokio::test]
async fn ui_shell_http_lifecycle_nullable_active_errors_and_retry() {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state.set_clock_override_epoch_secs(Some(NOW_SECS));
    let org_a = OrgId::from_parts(1, 0, 10);
    let org_b = OrgId::from_parts(1, 0, 20);
    let actor_a = ActorId::from_parts(1, 0, 11);
    let actor_unmapped = ActorId::from_parts(1, 0, 12);
    let actor_partner = ActorId::from_parts(1, 0, 13);

    grant_persona(
        &state,
        &org_a,
        &actor_a,
        "asgn_chief",
        PersonaId::ChiefAccountant,
    );
    grant_persona(&state, &org_a, &actor_a, "asgn_owner", PersonaId::Owner);
    grant_persona(
        &state,
        &org_a,
        &actor_partner,
        "asgn_partner",
        PersonaId::ChiefAccountant,
    );

    state.register_bearer_session(
        "tok-chief",
        make_session(&org_a, &actor_a, "chief_accountant", 1),
    );
    state.register_bearer_session("tok-owner", make_session(&org_a, &actor_a, "owner", 2));
    state.register_bearer_session(
        "tok-unmapped",
        make_session(&org_b, &actor_unmapped, "custom_no_ui_role", 3),
    );
    state.register_bearer_session(
        "tok-partner",
        make_session(&org_a, &actor_partner, "chief_accountant", 4),
    );
    state.register_partner_session_binding(
        "tok-partner",
        PartnerSessionBinding {
            partner_firm_id: "prt_01J00000000000000000000001".to_owned(),
            assignment_epoch: 1,
            engagement_epoch: 1,
            lane_role: None,
        },
    );

    let app = build_router(Arc::clone(&state));

    // 1. Unauthenticated -> 401 application/problem+json (no status override).
    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", None).await;
    assert!(org_hdr.is_none());
    let p401 = assert_problem_json(st, &ct, &body, 401);
    assert_eq!(p401["code"], json!("aifina.auth.unauthenticated"));

    // 2. Partner session without partner_epoch_repo -> real middleware 503 problem+json.
    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", Some("tok-partner")).await;
    assert!(org_hdr.is_none());
    let p503 = assert_problem_json(st, &ct, &body, 503);
    assert_eq!(p503["code"], json!("aifina.infra.upstream_unavailable"));

    // 3. Retry with valid authenticated actor -> 200 JCS + x-aifina-org-id + legacy parity.
    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", Some("tok-chief")).await;
    assert_eq!(st, 200);
    assert_eq!(ct, "application/json; charset=utf-8");
    assert_eq!(org_hdr.as_deref(), Some(org_a.as_str()));
    let val: Value = serde_json::from_slice(&body).expect("shell json");
    assert_eq!(canonicalize_jcs_bytes(&val).expect("jcs"), body);
    let legacy_active =
        serde_json::to_value(destination("chief_accountant").expect("chief")).expect("legacy");
    assert_eq!(val["active"], legacy_active);
    let parsed: UiShellResponseDto = serde_json::from_slice(&body).expect("typed dto");
    assert_eq!(
        parsed.active.as_ref().map(|d| d.role.as_str()),
        Some("chief_accountant")
    );
    assert_eq!(parsed.destinations.len(), 2);

    // 4. Forbidden role transition to owner cockpit -> 403 problem+json; shell retry stays 200.
    let (st, ct, _, body) = get_path(
        &app,
        "/api/v1/ui/screens/studio.owner_cockpit",
        Some("tok-chief"),
    )
    .await;
    let p403 = assert_problem_json(st, &ct, &body, 403);
    assert_eq!(p403["code"], json!("aifina.auth.permission_denied"));

    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", Some("tok-owner")).await;
    assert_eq!(st, 200);
    assert_eq!(ct, "application/json; charset=utf-8");
    assert_eq!(org_hdr.as_deref(), Some(org_a.as_str()));
    let owner_dto: UiShellResponseDto = serde_json::from_slice(&body).expect("owner dto");
    assert_eq!(
        owner_dto.active.as_ref().map(|d| d.role.as_str()),
        Some("owner")
    );

    // 5. Unmapped/ungranted role over HTTP router -> 403 problem+json (Barrier 4 fail-closed).
    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", Some("tok-unmapped")).await;
    assert!(org_hdr.is_none());
    let p403_unmapped = assert_problem_json(st, &ct, &body, 403);
    assert_eq!(
        p403_unmapped["code"],
        json!("aifina.auth.permission_denied")
    );

    // 6. Real `shell` handler with an active role that has no UI destination -> 200 with explicit
    //    `"active": null` JSON key and empty `destinations` array.
    let unmapped_ctx = aifina_core::TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org_b.clone(),
        actor_id: actor_unmapped,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 3),
        active_role_id: "standalone_owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 99),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let null_resp = shell(
        State(Arc::clone(&state)),
        Extension(PipelineRequestContext {
            rls_prologue: crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
                &unmapped_ctx,
                false,
                1,
            )
            .expect("prologue"),
            tenant_ctx: unmapped_ctx,
            parsed_body: Value::Null,
            traceparent: "00-00000000000000000000000000000001-0000000000000001-01".into(),
            idempotency_claim: None,
            human_actor_proof: None,
            held_shared_pod_permit: false,
            partner_binding: None,
            partner_context: None,
            distributed_epochs: None,
        }),
    )
    .await;
    assert_eq!(null_resp.status(), StatusCode::OK);
    assert_eq!(
        null_resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(
        null_resp
            .headers()
            .get("x-aifina-org-id")
            .and_then(|v| v.to_str().ok()),
        Some(org_b.as_str())
    );
    let null_body = to_bytes(null_resp.into_body(), 64 * 1024)
        .await
        .expect("null body")
        .to_vec();
    let empty_val: Value = serde_json::from_slice(&null_body).expect("empty json");
    assert_eq!(canonicalize_jcs_bytes(&empty_val).expect("jcs"), null_body);
    let obj = empty_val.as_object().expect("object");
    assert!(
        obj.contains_key("active"),
        "active key must be serialized explicitly even when null: {empty_val}"
    );
    assert_eq!(empty_val["active"], Value::Null);
    assert_eq!(empty_val["destinations"], json!([]));
    let empty_dto: UiShellResponseDto = serde_json::from_slice(&null_body).expect("empty dto");
    assert_eq!(empty_dto.active, None);
    assert!(empty_dto.destinations.is_empty());
}

#[tokio::test]
async fn ui_shell_http_poisoned_authz_lock_returns_native_502() {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state.set_clock_override_epoch_secs(Some(NOW_SECS));
    let org = OrgId::from_parts(1, 0, 30);
    let actor = ActorId::from_parts(1, 0, 31);
    state.register_bearer_session("tok-live", make_session(&org, &actor, "owner", 1));
    let app = build_router(Arc::clone(&state));

    // Poison AuthzRuntime::inner via a panic inside with_lock on a dedicated thread.
    let poison_state = Arc::clone(&state);
    let join = std::thread::spawn(move || {
        let _ = poison_state
            .authz
            .with_lock::<()>(|_| panic!("simulated authz lock poison"));
    });
    assert!(join.join().is_err(), "poison thread must panic");

    // Real router request hits AuthzRuntime::with_lock and emits catalog 502 without override.
    let (st, ct, org_hdr, body) = get_path(&app, "/api/v1/ui/shell", Some("tok-live")).await;
    assert!(org_hdr.is_none());
    let p502 = assert_problem_json(st, &ct, &body, 502);
    assert_eq!(p502["code"], json!("aifina.infra.upstream_unavailable"));
    assert_eq!(p502["retryable"], json!(true));
}
