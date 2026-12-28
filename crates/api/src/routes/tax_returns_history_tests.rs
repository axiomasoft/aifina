//! HTTP tests for `GET /api/v1/tax/returns/history` (`J26b`: Z175, Z176, Z177, Z182).

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::router::{ApiConfig, ApiState, BearerSession, build_router};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct NoopCommandBus(Arc<AtomicUsize>);
impl CommandBus for NoopCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.0.fetch_add(1, SeqCst);
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "unexpected.command",
                "read must not write",
            ))
        })
    }
}

struct HistoryQueryStub {
    calls: Arc<AtomicUsize>,
    org_a: OrgId,
}

impl SemanticQuery for HistoryQueryStub {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let calls = Arc::clone(&self.calls);
        let org_a = self.org_a.clone();
        Box::pin(async move {
            calls.fetch_add(1, SeqCst);
            if req.view_key != "ru.tks.history" {
                return Err(ProblemDetails::from_code("unexpected.view", req.view_key));
            }
            if ctx.org_id != org_a {
                return Err(ProblemDetails::from_code(
                    "aifina.tks.submission_not_found",
                    "no submission history found",
                )
                .with_status(404));
            }
            let sub = req.filters.get("submissionId").and_then(Value::as_str);
            let ret = req.filters.get("returnId").and_then(Value::as_str);
            let key = req.filters.get("attemptKey").and_then(Value::as_str);
            if sub.is_none() && ret.is_none() && key.is_none() {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.invalid_input",
                    "selector required",
                )
                .with_status(422));
            }
            if sub == Some("tax_01J000000000000000000000S2")
                && ret == Some("tax_01J000000000000000000000R3")
            {
                return Err(ProblemDetails::from_code(
                    "aifina.tks.binding_mismatch",
                    "submissionId belongs to a different returnId",
                )
                .with_status(409));
            }
            Ok(QueryPage {
                data: json!({
                    "items": [{
                        "attemptKey": "Q2-key",
                        "submissionId": "tax_01J000000000000000000000S2",
                        "returnId": "tax_01J000000000000000000000R2",
                        "rawState": "REJECTED",
                        "confirmedTerminalStage": "REJECTED",
                        "evidenceStatus": "CONFIRMED_EVIDENCE",
                        "needsReconciliation": false,
                        "events": [
                            {"stage": "DELIVERED_OPERATOR", "reasonCode": null},
                            {"stage": "RECEIVED_FNS", "reasonCode": null},
                            {"stage": "CLARIFICATION_REQUESTED", "reasonCode": null},
                            {"stage": "REJECTED", "reasonCode": "ERR_CONTROL_SUM"}
                        ],
                        "discrepancies": [{"discrepancyKind": "CONFLICTING_TERMINAL"}]
                    }],
                    "checkedAtMs": 1_700_000_099_000i64,
                    "outboundTriggered": false,
                    "signingRequired": false
                }),
                next_cursor: None,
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
    state.authz.grant_role(
        UserRoleAssignment {
            id: id.into(),
            org_id: org.clone(),
            user_id: actor.to_string(),
            role_id: persona.builtin_role_key().into(),
            valid_from_secs: if persona == PersonaId::ExternalAuditor {
                now - 60
            } else {
                0
            },
            valid_to_secs: if persona == PersonaId::ExternalAuditor {
                Some(now + 3600)
            } else {
                None
            },
            granted_by: "owner".into(),
            grant_reason: "history read test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}

fn session(
    tenant_id: TenantId,
    org_id: OrgId,
    actor_id: ActorId,
    role: PersonaId,
    epoch: u64,
) -> BearerSession {
    BearerSession {
        tenant_id,
        org_id,
        actor_id,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
    }
}

async fn get_history(app: &Router, token: &str, qs: &str) -> TestResult<(StatusCode, Value)> {
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/tax/returns/history{qs}"))
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn history_route_reads_without_mfa_or_outbound_wake_and_guards_scope() -> TestResult {
    let cmd_calls = Arc::new(AtomicUsize::new(0));
    let query_calls = Arc::new(AtomicUsize::new(0));
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let tenant_a = TenantId::generate();
    let tenant_b = TenantId::generate();
    let chief = ActorId::generate();
    let successor = ActorId::generate();
    let admin = ActorId::generate();
    let foreign = ActorId::generate();

    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    // Outbound return submit is CLOSED; history reading must remain open with zero MFA.
    state
        .return_submit_enabled
        .store(false, std::sync::atomic::Ordering::Release);
    state.command_bus = Arc::new(NoopCommandBus(Arc::clone(&cmd_calls)));
    state.semantic_query = Arc::new(HistoryQueryStub {
        calls: Arc::clone(&query_calls),
        org_a: org_a.clone(),
    });

    grant(
        &state,
        &org_a,
        &chief,
        PersonaId::ChiefAccountant,
        "g-chief",
    )?;
    grant(
        &state,
        &org_a,
        &successor,
        PersonaId::ExternalAuditor,
        "g-succ",
    )?;
    grant(&state, &org_a, &admin, PersonaId::OrgAdmin, "g-adm")?;
    grant(
        &state,
        &org_b,
        &foreign,
        PersonaId::ChiefAccountant,
        "g-for",
    )?;

    state.register_bearer_session(
        "tok-chief",
        session(
            tenant_a.clone(),
            org_a.clone(),
            chief,
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-succ",
        session(
            tenant_a.clone(),
            org_a.clone(),
            successor,
            PersonaId::ExternalAuditor,
            1,
        ),
    );
    state.register_bearer_session(
        "tok-admin",
        session(tenant_a, org_a, admin, PersonaId::OrgAdmin, 1),
    );
    state.register_bearer_session(
        "tok-foreign",
        session(tenant_b, org_b, foreign, PersonaId::ChiefAccountant, 1),
    );

    let app = build_router(Arc::new(state));

    // 1. Authorized read with NO HumanActorProof/MFA and closed submit gate -> 200, 0 commands.
    let (st, body) = get_history(&app, "tok-chief", "?attemptKey=Q2-key").await?;
    assert_eq!(st, StatusCode::OK);
    let data = &body["data"];
    assert_eq!(data["outboundTriggered"], json!(false));
    assert_eq!(data["signingRequired"], json!(false));
    assert_eq!(data["items"][0]["confirmedTerminalStage"], "REJECTED");
    assert_eq!(data["items"][0]["events"].as_array().unwrap().len(), 4);

    // 2. Authorized successor reads S2 cleanly without re-signing.
    let (st_succ, _) = get_history(
        &app,
        "tok-succ",
        "?submissionId=tax_01J000000000000000000000S2",
    )
    .await?;
    assert_eq!(st_succ, StatusCode::OK);

    // 3. Mismatched selectors -> 409; empty selectors -> 422.
    let (st_mis, err_mis) = get_history(
        &app,
        "tok-chief",
        "?submissionId=tax_01J000000000000000000000S2&returnId=tax_01J000000000000000000000R3",
    )
    .await?;
    assert_eq!(st_mis, StatusCode::CONFLICT);
    assert_eq!(err_mis["code"], "aifina.tks.binding_mismatch");
    let (st_empty, _) = get_history(&app, "tok-chief", "").await?;
    assert_eq!(st_empty, StatusCode::UNPROCESSABLE_ENTITY);

    // 4. OrgAdmin lacks tax.register.read -> 403 before hitting SemanticQuery.
    let before = query_calls.load(SeqCst);
    let (st_adm, _) = get_history(&app, "tok-admin", "?attemptKey=Q2-key").await?;
    assert_eq!(st_adm, StatusCode::FORBIDDEN);
    assert_eq!(query_calls.load(SeqCst), before);

    // 5. Foreign org cannot read S2 -> 404 (no existence leak).
    let (st_for, _) = get_history(
        &app,
        "tok-foreign",
        "?submissionId=tax_01J000000000000000000000S2",
    )
    .await?;
    assert_eq!(st_for, StatusCode::NOT_FOUND);

    // Zero CommandBus dispatches across the entire test.
    assert_eq!(cmd_calls.load(SeqCst), 0);
    Ok(())
}
