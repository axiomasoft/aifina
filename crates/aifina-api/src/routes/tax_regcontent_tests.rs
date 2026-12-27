//! Role separation, pre-acceptance role change, lost-response recovery, and route close tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{COMMAND, PATH};
use crate::router::{ApiConfig, ApiState, BearerSession, build_router};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct CountingInstallBus {
    calls: Arc<AtomicUsize>,
}

impl CommandBus for CountingInstallBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 201,
                data: json!({
                    "aggregateId": "tpi_01J00000000000000000000001",
                    "outcome": "Activated",
                    "target": cmd.payload["target"],
                    "extendsLicense": false,
                    "confirmsFiling": false
                }),
                idempotency_replayed: false,
            })
        })
    }
}

fn grant(
    state: &ApiState,
    org: &OrgId,
    actor: &ActorId,
    persona: PersonaId,
    id: &str,
) -> TestResult {
    let now = jiff::Timestamp::now().as_second();
    let (valid_from_secs, valid_to_secs) = if persona == PersonaId::ExternalAuditor {
        (now - 60, Some(now + 86_400))
    } else {
        (0, None)
    };
    state.authz.grant_role(
        UserRoleAssignment {
            id: id.into(),
            org_id: org.clone(),
            user_id: actor.to_string(),
            role_id: persona.builtin_role_key().into(),
            valid_from_secs,
            valid_to_secs,
            granted_by: "owner".into(),
            grant_reason: "j16c test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}

fn session(
    tenant: TenantId,
    org: OrgId,
    actor: ActorId,
    role: PersonaId,
    epoch: u64,
) -> BearerSession {
    BearerSession {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
    }
}

async fn send(app: &Router, req: Request<Body>) -> TestResult<(StatusCode, Option<String>, Value)> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let replayed = resp
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let json: Value = serde_json::from_slice(&bytes)?;
    Ok((status, replayed, json))
}

fn post_apply(token: &str, key: &str, body: &Value) -> TestResult<Request<Body>> {
    Ok(Request::builder()
        .method("POST")
        .uri(PATH)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", key)
        .body(Body::from(serde_json::to_vec(body)?))?)
}

fn get_result(token: &str, key: &str) -> TestResult<Request<Body>> {
    Ok(Request::builder()
        .method("GET")
        .uri(format!("/api/v1/actions/{key}/result"))
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())?)
}

#[test]
fn law_watch_route_and_native_command_require_management() -> TestResult {
    let doc = crate::build_canonical_openapi_document();
    assert_eq!(doc["paths"][PATH]["post"]["x-aifina-idempotency"], "unary");
    assert_eq!(
        crate::adapters::metadata::command_ability(COMMAND),
        Some("tax.regcontent.manage")
    );
    assert_eq!(
        crate::adapters::metadata::command_ability("tax.install_pack"),
        Some("studio.package.publish_prod")
    );
    let manage = aifina_authz::lookup_ability("tax.regcontent.manage")
        .ok_or("missing tax.regcontent.manage")?;
    let calc =
        aifina_authz::lookup_ability("tax.calculation.run").ok_or("missing tax.calculation.run")?;
    assert!(
        PersonaId::OrgAdmin
            .spec()
            .ability_mask
            .contains_bit(manage.bit_index)
    );
    assert!(
        !PersonaId::OrgAdmin
            .spec()
            .ability_mask
            .contains_bit(calc.bit_index)
    );
    assert!(
        !PersonaId::ChiefAccountant
            .spec()
            .ability_mask
            .contains_bit(manage.bit_index)
    );
    assert!(
        PersonaId::ChiefAccountant
            .spec()
            .ability_mask
            .contains_bit(calc.bit_index)
    );
    assert!(
        !PersonaId::ExternalAuditor
            .spec()
            .ability_mask
            .contains_bit(manage.bit_index)
    );
    Ok(())
}

#[tokio::test]
async fn apply_bundle_enforces_role_reconciles_lost_response_and_closes_route() -> TestResult {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = Arc::new(CountingInstallBus {
        calls: Arc::clone(&calls),
    });

    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let tenant_a = TenantId::generate();
    let tenant_b = TenantId::generate();
    let admin_actor = ActorId::generate();
    let calc_actor = ActorId::generate();
    let auditor_actor = ActorId::generate();
    let foreign_actor = ActorId::generate();

    grant(&state, &org_a, &admin_actor, PersonaId::OrgAdmin, "g-adm")?;
    grant(
        &state,
        &org_a,
        &admin_actor,
        PersonaId::ChiefAccountant,
        "g-adm-sw",
    )?;
    grant(
        &state,
        &org_a,
        &calc_actor,
        PersonaId::ChiefAccountant,
        "g-calc",
    )?;
    grant(
        &state,
        &org_a,
        &auditor_actor,
        PersonaId::ExternalAuditor,
        "g-aud",
    )?;
    grant(&state, &org_b, &foreign_actor, PersonaId::OrgAdmin, "g-for")?;

    state.register_bearer_session(
        "tok-admin",
        session(
            tenant_a.clone(),
            org_a.clone(),
            admin_actor.clone(),
            PersonaId::OrgAdmin,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-switched",
        session(
            tenant_a.clone(),
            org_a.clone(),
            admin_actor,
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-calc",
        session(
            tenant_a.clone(),
            org_a.clone(),
            calc_actor,
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-auditor",
        session(
            tenant_a,
            org_a,
            auditor_actor,
            PersonaId::ExternalAuditor,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-foreign",
        session(tenant_b, org_b, foreign_actor, PersonaId::OrgAdmin, 1),
    );

    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));
    let bundle = json!({"target": "base-xx/1.1.0", "archive": "AA==", "metadata": {}});

    // 1. Calculator, auditor, and switched role before acceptance are denied with 0 dispatches.
    for token in ["tok-calc", "tok-auditor", "tok-switched"] {
        let (st, _, err) =
            send(&app, post_apply(token, "j16c-denied-bundle-0001", &bundle)?).await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "token={token} body={err}");
        assert_eq!(err["code"], "aifina.auth.permission_denied");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 2. org_admin applies once -> 201 Created, receipt recorded.
    let (st, replayed, ok) = send(
        &app,
        post_apply("tok-admin", "j16c-apply-bundle-0001", &bundle)?,
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED, "{ok}");
    assert_ne!(replayed.as_deref(), Some("true"));
    let receipt_id = ok["meta"]["cmdReceiptId"]
        .as_str()
        .ok_or("missing cmdReceiptId")?
        .to_owned();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 3. Repeat with same key replays without re-dispatching.
    let (st2, replayed2, ok2) = send(
        &app,
        post_apply("tok-admin", "j16c-apply-bundle-0001", &bundle)?,
    )
    .await?;
    assert_eq!(st2, StatusCode::CREATED, "{ok2}");
    assert_eq!(replayed2.as_deref(), Some("true"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 4. Same key with mutated payload fails with 422 idempotency mismatch.
    let mutated = json!({"target": "base-xx/9.9.9", "archive": "AA==", "metadata": {}});
    let (st_mut, _, err_mut) = send(
        &app,
        post_apply("tok-admin", "j16c-apply-bundle-0001", &mutated)?,
    )
    .await?;
    assert_eq!(st_mut, StatusCode::UNPROCESSABLE_ENTITY, "{err_mut}");
    assert_eq!(err_mut["code"], "aifina.idempotency.fingerprint_mismatch");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 5. Simulate lost response -> reconcile via GET /api/v1/actions/{key}/result with 0 re-dispatch.
    let (st_rec, _, rec) = send(&app, get_result("tok-admin", "j16c-apply-bundle-0001")?).await?;
    assert_eq!(st_rec, StatusCode::OK, "{rec}");
    assert_eq!(rec["receiptId"], receipt_id);
    assert_eq!(rec["effects"], 1);
    assert_eq!(rec["idempotencyReplayed"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 6. Foreign org cannot read org A's receipt.
    let (st_for, _, _) = send(&app, get_result("tok-foreign", "j16c-apply-bundle-0001")?).await?;
    assert!(
        matches!(st_for, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
        "unexpected foreign status: {st_for}"
    );

    // 7. Return check: close apply route -> new apply returns 503, journal read stays 200.
    state
        .regcontent_apply_enabled
        .store(false, Ordering::Release);
    let (st_closed, _, err_closed) = send(
        &app,
        post_apply("tok-admin", "j16c-apply-bundle-0002", &bundle)?,
    )
    .await?;
    assert_eq!(st_closed, StatusCode::SERVICE_UNAVAILABLE, "{err_closed}");
    assert_eq!(err_closed["code"], "aifina.tax.regcontent_apply_disabled");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let (st_journal, _, journal) =
        send(&app, get_result("tok-admin", "j16c-apply-bundle-0001")?).await?;
    assert_eq!(st_journal, StatusCode::OK, "{journal}");
    assert_eq!(journal["receiptId"], receipt_id);

    Ok(())
}
