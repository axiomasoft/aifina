//! J18b HTTP tests: role guard, incomplete vs critical refusal, lost-response recovery, spoofing, and rollback gate.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TaxId, TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{COMPILE_COMMAND, GENERATE_PATH};
use crate::router::{ApiConfig, ApiState, BearerSession, build_router};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct StubReturnBus {
    calls: Arc<AtomicUsize>,
    expected_org: OrgId,
    expected_period: String,
    r1_snapshot: TaxId,
    r1_digest: String,
    r2_snapshot: TaxId,
    r2_digest: String,
}

impl CommandBus for StubReturnBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let calls = Arc::clone(&self.calls);
        let expected_org = self.expected_org.clone();
        let expected_period = self.expected_period.clone();
        let r1_snapshot = self.r1_snapshot.clone();
        let r1_digest = self.r1_digest.clone();
        let r2_snapshot = self.r2_snapshot.clone();
        let r2_digest = self.r2_digest.clone();
        Box::pin(async move {
            assert_eq!(cmd.command_key, COMPILE_COMMAND);
            if let Some(org) = cmd.payload.get("orgId").and_then(Value::as_str)
                && org != ctx.org_id.as_str()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.tenant_mismatch",
                    "return bundle org_id does not match authenticated TenantCtx",
                )
                .with_status(403));
            }
            if ctx.org_id != expected_org {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.tenant_mismatch",
                    "foreign org cannot compile return",
                )
                .with_status(403));
            }
            if cmd.payload.get("taxPeriod").and_then(Value::as_str)
                != Some(expected_period.as_str())
                && cmd.payload.get("period").and_then(Value::as_str)
                    != Some(expected_period.as_str())
            {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.return_binding_mismatch",
                    "requested tax period does not match stored snapshot",
                )
                .with_status(409));
            }
            if cmd.payload.get("incomplete").and_then(Value::as_bool) == Some(true) {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.return_inputs_incomplete",
                    "missing required close_run_id part",
                )
                .with_status(409));
            }
            let op = cmd
                .payload
                .get("operationKind")
                .and_then(Value::as_str)
                .unwrap_or("FRESH");
            if op == "REPLAY" {
                let want_digest = cmd
                    .payload
                    .get("expectedFileSha256")
                    .and_then(Value::as_str);
                if want_digest.is_some_and(|d| d != r1_digest) {
                    return Err(ProblemDetails::from_code(
                        "aifina.tax.return_binding_mismatch",
                        "file digest does not match requested return version",
                    )
                    .with_status(409));
                }
                return Ok(CommandReceipt {
                    cmd_receipt_id: ctx.correlation_id.clone(),
                    status_code: 201,
                    data: json!({
                        "schemaVersion": "2",
                        "origin": "BOUND_V2",
                        "aggregateId": r1_snapshot,
                        "outcome": "REPLAYED",
                        "contentSha256": r1_digest,
                        "inputBundleSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "boundCloseRunIds": {"part_main": "cls_01J00000000000000000000001"}
                    }),
                    idempotency_replayed: false,
                });
            }
            calls.fetch_add(1, Ordering::SeqCst);
            if cmd.payload.get("criticalRefusal").and_then(Value::as_bool) == Some(true) {
                return Ok(CommandReceipt {
                    cmd_receipt_id: ctx.correlation_id.clone(),
                    status_code: 422,
                    data: json!({
                        "aggregateId": TaxId::generate(),
                        "outcome": "CriticalRefused",
                        "controlProtocol": [
                            {
                                "ruleCode": "KS_VAT_S3_L010_NONNEG",
                                "severity": "CRITICAL",
                                "detail": "signed control failed"
                            }
                        ]
                    }),
                    idempotency_replayed: false,
                });
            }
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 201,
                data: json!({
                    "schemaVersion": "2",
                    "origin": "BOUND_V2",
                    "aggregateId": r2_snapshot,
                    "outcome": "READY_FOR_SIGN",
                    "contentSha256": r2_digest,
                    "inputBundleSha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "boundCloseRunIds": {"part_main": "cls_01J00000000000000000000002"},
                    "baseSnapshotId": r1_snapshot,
                    "taxMinor": "102400"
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
            grant_reason: "j18b test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}

fn session(tenant: TenantId, org: OrgId, actor: ActorId, role: PersonaId) -> BearerSession {
    BearerSession {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: 1,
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

fn post_generate(token: &str, key: &str, body: &Value) -> TestResult<Request<Body>> {
    Ok(Request::builder()
        .method("POST")
        .uri(GENERATE_PATH)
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

#[tokio::test]
async fn bfo_routes_require_authentication() -> TestResult {
    let api = build_router(Arc::new(ApiState::new(
        ApiConfig::default(),
        Default::default(),
    )));
    let spec = crate::openapi::build_canonical_openapi_document();
    for path in [
        "/api/v1/tax/bfo/generate",
        "/api/v1/tax/bfo/{snapshotId}/seal-year",
    ] {
        assert!(spec["paths"][path]["post"].is_object());
        let req = Request::post(path.replace("{snapshotId}", TaxId::generate().as_str()))
            .body(Body::empty())?;
        assert_eq!(api.clone().oneshot(req).await?.status(), 401);
    }
    Ok(())
}

#[tokio::test]
async fn compile_return_separates_incomplete_refusal_recovery_spoof_and_rollback() -> TestResult {
    let calls = Arc::new(AtomicUsize::new(0));
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let tenant_a = TenantId::generate();
    let tenant_b = TenantId::generate();
    let chief_actor = ActorId::generate();
    let owner_actor = ActorId::generate();
    let admin_actor = ActorId::generate();
    let auditor_actor = ActorId::generate();
    let foreign_actor = ActorId::generate();
    let r1_snapshot = TaxId::generate();
    let r2_snapshot = TaxId::generate();
    let r1_digest = "1111111111111111111111111111111111111111111111111111111111111111".to_owned();
    let r2_digest = "2222222222222222222222222222222222222222222222222222222222222222".to_owned();

    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = Arc::new(StubReturnBus {
        calls: Arc::clone(&calls),
        expected_org: org_a.clone(),
        expected_period: "2026-12".to_owned(),
        r1_snapshot: r1_snapshot.clone(),
        r1_digest: r1_digest.clone(),
        r2_snapshot: r2_snapshot.clone(),
        r2_digest: r2_digest.clone(),
    });

    grant(
        &state,
        &org_a,
        &chief_actor,
        PersonaId::ChiefAccountant,
        "g-chief",
    )?;
    grant(&state, &org_a, &owner_actor, PersonaId::Owner, "g-owner")?;
    grant(&state, &org_a, &admin_actor, PersonaId::OrgAdmin, "g-adm")?;
    grant(
        &state,
        &org_a,
        &auditor_actor,
        PersonaId::ExternalAuditor,
        "g-aud",
    )?;
    grant(
        &state,
        &org_b,
        &foreign_actor,
        PersonaId::ChiefAccountant,
        "g-for",
    )?;

    // Two distinct sessions for the same chief_accountant to simulate lost response + reconnect.
    state.register_bearer_session(
        "tok-chief-1",
        session(
            tenant_a.clone(),
            org_a.clone(),
            chief_actor.clone(),
            PersonaId::ChiefAccountant,
        ),
    );
    state.register_bearer_session(
        "tok-chief-2",
        session(
            tenant_a.clone(),
            org_a.clone(),
            chief_actor,
            PersonaId::ChiefAccountant,
        ),
    );
    state.register_bearer_session(
        "tok-owner",
        session(
            tenant_a.clone(),
            org_a.clone(),
            owner_actor,
            PersonaId::Owner,
        ),
    );
    state.register_bearer_session(
        "tok-admin",
        session(
            tenant_a.clone(),
            org_a.clone(),
            admin_actor,
            PersonaId::OrgAdmin,
        ),
    );
    state.register_bearer_session(
        "tok-auditor",
        session(
            tenant_a,
            org_a.clone(),
            auditor_actor,
            PersonaId::ExternalAuditor,
        ),
    );
    state.register_bearer_session(
        "tok-foreign",
        session(
            tenant_b,
            org_b.clone(),
            foreign_actor,
            PersonaId::ChiefAccountant,
        ),
    );

    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));
    let base_body = json!({
        "schemaVersion": "2",
        "taxPeriod": "2026-12",
        "formCode": "KND1151001",
        "operationKind": "AMENDMENT",
        "baseSnapshotId": r1_snapshot,
    });

    // 1. Unauthorized roles denied with 0 dispatches.
    for tok in ["tok-owner", "tok-admin", "tok-auditor"] {
        let (st, _, err) = send(
            &app,
            post_generate(tok, "j18b-denied-role-0001", &base_body)?,
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "tok={tok} err={err}");
        assert_eq!(err["code"], "aifina.auth.permission_denied");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 2. Spoofed orgId is blocked at admission boundary (400), and foreign org/period fail before any write.
    let mut bad_org = base_body.clone();
    bad_org["orgId"] = json!(org_b);
    let (st_org, _, err_org) = send(
        &app,
        post_generate("tok-chief-1", "j18b-spoof-org-0001", &bad_org)?,
    )
    .await?;
    assert_eq!(st_org, StatusCode::BAD_REQUEST, "{err_org}");
    assert_eq!(err_org["code"], "aifina.validation.boundary_arg_forbidden");

    let (st_for_write, _, err_for_write) = send(
        &app,
        post_generate("tok-foreign", "j18b-spoof-org-write-0001", &base_body)?,
    )
    .await?;
    assert_eq!(st_for_write, StatusCode::FORBIDDEN, "{err_for_write}");
    assert_eq!(err_for_write["code"], "aifina.authz.tenant_mismatch");

    let mut bad_period = base_body.clone();
    bad_period["taxPeriod"] = json!("2026-11");
    let (st_per, _, err_per) = send(
        &app,
        post_generate("tok-chief-1", "j18b-spoof-period-0001", &bad_period)?,
    )
    .await?;
    assert_eq!(st_per, StatusCode::CONFLICT, "{err_per}");
    assert_eq!(err_per["code"], "aifina.tax.return_binding_mismatch");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 3. Z173 incomplete slice (409) is distinct from critical control refusal (422).
    let mut incomplete = base_body.clone();
    incomplete["incomplete"] = json!(true);
    let (st_inc, _, err_inc) = send(
        &app,
        post_generate("tok-chief-1", "j18b-incomplete-0001", &incomplete)?,
    )
    .await?;
    assert_eq!(st_inc, StatusCode::CONFLICT, "{err_inc}");
    assert_eq!(err_inc["code"], "aifina.tax.return_inputs_incomplete");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 4. Critical control refusal returns 422 + controlProtocol, no signing access; replay & new-session read preserve it.
    let mut critical = base_body.clone();
    critical["criticalRefusal"] = json!(true);
    let (st_crit, _, err_crit) = send(
        &app,
        post_generate("tok-chief-1", "j18b-critical-0001", &critical)?,
    )
    .await?;
    assert_eq!(st_crit, StatusCode::UNPROCESSABLE_ENTITY, "{err_crit}");
    assert_eq!(err_crit["code"], "aifina.tax.ks_critical_refusal");
    assert_eq!(
        err_crit["controlProtocol"][0]["ruleCode"],
        "KS_VAT_S3_L010_NONNEG"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let (st_crit_rep, crit_replayed, err_crit_rep) = send(
        &app,
        post_generate("tok-chief-2", "j18b-critical-0001", &critical)?,
    )
    .await?;
    assert_eq!(
        st_crit_rep,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{err_crit_rep}"
    );
    assert_eq!(crit_replayed.as_deref(), Some("true"));
    assert_eq!(err_crit_rep, err_crit);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let (st_crit_rec, _, crit_rec) =
        send(&app, get_result("tok-chief-2", "j18b-critical-0001")?).await?;
    assert_eq!(st_crit_rec, StatusCode::OK, "{crit_rec}");
    assert_eq!(crit_rec["result"], "rejected_no_effect");
    assert_eq!(crit_rec["signingAllowed"], false);
    assert_eq!(crit_rec["code"], "aifina.tax.ks_critical_refusal");
    assert_eq!(
        crit_rec["controlProtocol"][0]["ruleCode"],
        "KS_VAT_S3_L010_NONNEG"
    );
    assert_eq!(crit_rec["effects"], 1);

    // 5. Valid R2 succeeds once; simulate lost response and recover from a NEW session.
    let (st_ok, replayed_ok, ok) = send(
        &app,
        post_generate("tok-chief-1", "j18b-compile-r2-0001", &base_body)?,
    )
    .await?;
    assert_eq!(st_ok, StatusCode::CREATED, "{ok}");
    assert_ne!(replayed_ok.as_deref(), Some("true"));
    assert_eq!(ok["data"]["aggregateId"], r2_snapshot.as_str());
    assert_eq!(ok["data"]["outcome"], "READY_FOR_SIGN");
    assert_eq!(ok["data"]["contentSha256"], r2_digest);
    assert_eq!(ok["data"]["taxMinor"], "102400");
    let receipt_id = ok["meta"]["cmdReceiptId"]
        .as_str()
        .ok_or("missing cmdReceiptId")?
        .to_owned();
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let t0 = Instant::now();
    let (st_rec, _, rec) = send(&app, get_result("tok-chief-2", "j18b-compile-r2-0001")?).await?;
    let recover_ms = t0.elapsed().as_millis();
    assert!(recover_ms < 5_000, "recovery took too long: {recover_ms}ms");
    assert_eq!(st_rec, StatusCode::OK, "{rec}");
    assert_eq!(rec["receiptId"], receipt_id);
    assert_eq!(rec["objectId"], r2_snapshot.as_str());
    assert_eq!(rec["outcome"], "READY_FOR_SIGN");
    assert_eq!(rec["signingAllowed"], true);
    assert_eq!(rec["contentSha256"], r2_digest);
    assert_eq!(rec["effects"], 1);
    assert_eq!(rec["idempotencyReplayed"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Same key with mutated payload -> 422 fingerprint mismatch.
    let mut mutated = base_body.clone();
    mutated["formCode"] = json!("OTHER_FORM");
    let (st_mut, _, err_mut) = send(
        &app,
        post_generate("tok-chief-2", "j18b-compile-r2-0001", &mutated)?,
    )
    .await?;
    assert_eq!(st_mut, StatusCode::UNPROCESSABLE_ENTITY, "{err_mut}");
    assert_eq!(err_mut["code"], "aifina.idempotency.fingerprint_mismatch");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Foreign org cannot read org A's receipt.
    let (st_for, _, _) = send(&app, get_result("tok-foreign", "j18b-compile-r2-0001")?).await?;
    assert!(matches!(
        st_for,
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));

    // Substituting M1 file digest for R2 replay is rejected.
    let spoof_replay = json!({
        "schemaVersion": "2",
        "taxPeriod": "2026-12",
        "formCode": "KND1151001",
        "operationKind": "REPLAY",
        "baseSnapshotId": r1_snapshot,
        "expectedFileSha256": r2_digest
    });
    let (st_sub, _, err_sub) = send(
        &app,
        post_generate("tok-chief-2", "j18b-spoof-digest-0001", &spoof_replay)?,
    )
    .await?;
    assert_eq!(st_sub, StatusCode::CONFLICT, "{err_sub}");
    assert_eq!(err_sub["code"], "aifina.tax.return_binding_mismatch");

    // 6. Rollback gate: close new creation -> AMENDMENT returns 503, REPLAY and history reads remain open.
    state.return_create_enabled.store(false, Ordering::Release);
    let (st_closed, _, err_closed) = send(
        &app,
        post_generate("tok-chief-2", "j18b-closed-0001", &base_body)?,
    )
    .await?;
    assert_eq!(st_closed, StatusCode::SERVICE_UNAVAILABLE, "{err_closed}");
    assert_eq!(err_closed["code"], "aifina.tax.return_creation_disabled");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let valid_replay = json!({
        "schemaVersion": "2",
        "taxPeriod": "2026-12",
        "formCode": "KND1151001",
        "operationKind": "REPLAY",
        "baseSnapshotId": r1_snapshot,
        "expectedFileSha256": r1_digest
    });
    let (st_rep, _, rep) = send(
        &app,
        post_generate("tok-chief-2", "j18b-replay-r1-0001", &valid_replay)?,
    )
    .await?;
    assert_eq!(st_rep, StatusCode::CREATED, "{rep}");
    assert_eq!(rep["data"]["aggregateId"], r1_snapshot.as_str());
    assert_eq!(rep["data"]["outcome"], "REPLAYED");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let (st_hist, _, hist) = send(&app, get_result("tok-chief-2", "j18b-compile-r2-0001")?).await?;
    assert_eq!(st_hist, StatusCode::OK, "{hist}");
    assert_eq!(hist["objectId"], r2_snapshot.as_str());

    Ok(())
}

struct StubPrepareQuery {
    return_id: TaxId,
}

impl aifina_ports::SemanticQuery for StubPrepareQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        req: aifina_ports::QueryRequest,
    ) -> BoxFuture<'a, Result<aifina_ports::QueryPage, ProblemDetails>> {
        let return_id = self.return_id.clone();
        Box::pin(async move {
            assert_eq!(req.view_key, "ru.tks.prepare");
            Ok(aifina_ports::QueryPage {
                data: json!({
                    "aggregateId": return_id,
                    "formKnd": "1151001",
                    "formVersion": "5.11",
                    "xmlB64": "PHJldHVybi8+",
                    "digestToSign": "0".repeat(64)
                }),
                next_cursor: None,
            })
        })
    }
}

struct StubSubmitBus {
    calls: Arc<AtomicUsize>,
    submission_id: TaxId,
}

impl CommandBus for StubSubmitBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let calls = Arc::clone(&self.calls);
        let sub_id = self.submission_id.clone();
        Box::pin(async move {
            assert_eq!(
                cmd.command_key,
                aifina_store_pg::adapters::ru_tks::submission_orchestrator::SUBMIT
            );
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 201,
                data: json!({
                    "aggregateId": sub_id,
                    "status": "QUEUED"
                }),
                idempotency_replayed: false,
            })
        })
    }
}

#[tokio::test]
async fn submit_verifies_url_body_binding_factor_recovery_and_close() -> TestResult {
    use aifina_authz::TrustedMfaEvidence;
    use aifina_ports::HumanActorProof;
    use aifina_store_pg::adapters::ru_tks::approval;

    let calls = Arc::new(AtomicUsize::new(0));
    let org_a = OrgId::generate();
    let tenant_a = TenantId::generate();
    let actor = ActorId::generate();
    let r2_id = TaxId::generate();
    let other_id = TaxId::generate();
    let s2_id = TaxId::generate();
    let now = jiff::Timestamp::now().as_second();

    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = Arc::new(StubSubmitBus {
        calls: Arc::clone(&calls),
        submission_id: s2_id.clone(),
    });
    state.semantic_query = Arc::new(StubPrepareQuery {
        return_id: r2_id.clone(),
    });
    grant(
        &state,
        &org_a,
        &actor,
        PersonaId::ChiefAccountant,
        "g-chief-sub",
    )?;
    let sess_1 = session(
        tenant_a.clone(),
        org_a.clone(),
        actor.clone(),
        PersonaId::ChiefAccountant,
    );
    let sess_2 = session(
        tenant_a.clone(),
        org_a.clone(),
        actor.clone(),
        PersonaId::ChiefAccountant,
    );
    let ctx_1 = TenantCtx {
        tenant_id: tenant_a.clone(),
        org_id: org_a.clone(),
        actor_id: actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: sess_1.session_id.clone(),
        active_role_id: PersonaId::ChiefAccountant.as_str().into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    state.register_bearer_session("tok-sub-1", sess_1.clone());
    state.register_bearer_session("tok-sub-2", sess_2);

    let url = format!("/api/v1/tax/returns/{r2_id}/submit");
    let body = json!({
        "returnId": r2_id,
        "submissionId": s2_id,
        "authorityCode": "7701",
        "signatureB64": "AwQ="
    });
    let post_submit =
        |tok: &str, key: &str, proof: Option<&str>, payload: &Value| -> TestResult<Request<Body>> {
            let mut b = Request::builder()
                .method("POST")
                .uri(&url)
                .header("Authorization", format!("Bearer {tok}"))
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", key);
            if let Some(p) = proof {
                b = b.header("X-Human-Actor-Proof", p);
            }
            Ok(b.body(Body::from(serde_json::to_vec(payload)?))?)
        };

    let digest = approval::operation(&ctx_1, &body, now)?;
    let valid_token = format!("opk-j21c.{digest}");
    let expired_token = format!("opk-exp.{digest}");
    let bad_suffix_token = format!("opk-bad.{}", "0".repeat(64));

    let register = |st: &ApiState, token: String, issued: i64, max_age: i64| -> TestResult {
        st.register_payment_proof(
            HumanActorProof {
                actor_user_id: actor.clone(),
                session_id: sess_1.session_id.clone(),
                proof_token: token,
                issued_at_epoch_seconds: issued,
                max_age_seconds: max_age,
            },
            TrustedMfaEvidence {
                actor_user_id: actor.clone(),
                session_id: sess_1.session_id.clone(),
                issued_at_epoch_seconds: issued,
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                payment_scope: None,
                bound_operation: Some(approval::ABILITY.into()),
                bound_account: None,
                bound_amount_minor: None,
            },
        )?;
        Ok(())
    };
    register(&state, valid_token.clone(), now, 120)?;
    register(&state, expired_token.clone(), now - 300, 60)?;
    register(&state, bad_suffix_token.clone(), now, 120)?;

    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));

    // 1. Mismatched returnId in URL vs body rejected before factor verification.
    let mut mismatch = body.clone();
    mismatch["returnId"] = json!(other_id);
    let (st_mm, _, err_mm) = send(
        &app,
        post_submit(
            "tok-sub-1",
            "j21c-mismatch-0001",
            Some(&valid_token),
            &mismatch,
        )?,
    )
    .await?;
    assert_eq!(st_mm, StatusCode::BAD_REQUEST, "{err_mm}");
    assert_eq!(err_mm["code"], "aifina.validation.invalid_payload");

    // 2. Missing proof, tampered suffix, and expired factor all fail with 403 and 0 dispatches.
    for (key, tok) in [
        ("j21c-missing-0001", None),
        ("j21c-suffix-0001", Some(bad_suffix_token.as_str())),
        ("j21c-expired-0001", Some(expired_token.as_str())),
    ] {
        let (st_den, _, err_den) = send(&app, post_submit("tok-sub-1", key, tok, &body)?).await?;
        assert_eq!(st_den, StatusCode::FORBIDDEN, "key={key} err={err_den}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 3. Valid registered approval queues S2 once (offline preflight; live SKZI skipped).
    let (st_ok, _, ok) = send(
        &app,
        post_submit(
            "tok-sub-1",
            "Q2-j21c-submit-0001",
            Some(&valid_token),
            &body,
        )?,
    )
    .await?;
    assert_eq!(st_ok, StatusCode::CREATED, "{ok}");
    assert_eq!(ok["data"]["aggregateId"], s2_id.as_str());
    assert_eq!(ok["data"]["status"], "QUEUED");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 4. Mutated body on same Q2 fails without re-dispatch.
    let mut mutated = body.clone();
    mutated["authorityCode"] = json!("7702");
    let (st_mut, _, _) = send(
        &app,
        post_submit(
            "tok-sub-1",
            "Q2-j21c-submit-0001",
            Some(&valid_token),
            &mutated,
        )?,
    )
    .await?;
    assert!(
        matches!(
            st_mut,
            StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "unexpected mutated status: {st_mut}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 5. After lost response and expired MFA factor, NEW session reads Q2 without fresh MFA.
    state.authz.with_lock(|s| {
        s.trusted_mfa.remove(&valid_token);
        Ok(())
    })?;
    let t0 = Instant::now();
    let (st_rec, _, rec) = send(&app, get_result("tok-sub-2", "Q2-j21c-submit-0001")?).await?;
    assert!(t0.elapsed().as_millis() < 5_000);
    assert_eq!(st_rec, StatusCode::OK, "{rec}");
    assert_eq!(rec["result"], "queued");
    assert_eq!(rec["deliveryConfirmed"], false);
    assert_eq!(rec["operatorVerified"], false);
    assert_eq!(rec["submissionId"], s2_id.as_str());
    assert_eq!(rec["effects"], 1);

    // 6. Rollback gate: even with a fresh valid factor, closing submit returns 503 while Q2 lookup stays 200.
    let closed_token = format!("opk-closed.{digest}");
    register(&state, closed_token.clone(), now, 120)?;
    state.return_submit_enabled.store(false, Ordering::Release);
    let (st_cl, _, err_cl) = send(
        &app,
        post_submit(
            "tok-sub-1",
            "Q2-j21c-submit-0002",
            Some(&closed_token),
            &body,
        )?,
    )
    .await?;
    assert_eq!(st_cl, StatusCode::SERVICE_UNAVAILABLE, "{err_cl}");
    assert_eq!(err_cl["code"], "aifina.tax.return_submit_disabled");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let (st_rec2, _, rec2) = send(&app, get_result("tok-sub-2", "Q2-j21c-submit-0001")?).await?;
    assert_eq!(st_rec2, StatusCode::OK, "{rec2}");
    assert_eq!(rec2["submissionId"], s2_id.as_str());

    Ok(())
}
