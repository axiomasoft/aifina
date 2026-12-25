//! HTTP integration tests for `J08a`: month-close v2 consent forwarding through `CommandBus`,
//! `SemanticQuery` preflight/history reads, idempotent replay after lost reply, incompatible body
//! and `intentKey` mismatch refusals, revoked role/epoch action recovery, and rollback write-gate
//! disabling (`Z160`, `Z161`, `Z164`, `Z166`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, OrgId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::router::{ApiConfig, ApiState, BearerSession, build_router};
use crate::routes::action_results::payload_intent_digest;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct RecordingCloseBus {
    calls: AtomicU64,
    active_policy_version: Mutex<String>,
    blocking_present: Mutex<bool>,
    runs: Mutex<Vec<Value>>,
    m1_id: String,
    m2_id: String,
}

impl CommandBus for RecordingCloseBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(cmd.command_key, "ledger.month_close.run");
            if ctx.active_role_id == PersonaId::ChiefAccountant.as_str()
                && cmd
                    .payload
                    .get("requireSoftCloseRole")
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.permission_denied",
                    "soft_close requires cfo/owner role",
                )
                .with_status(403));
            }
            if *self
                .blocking_present
                .lock()
                .unwrap_or_else(|e| e.into_inner())
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.close_blocked",
                    "blocking finding prevents close even with warning ack",
                )
                .with_status(422));
            }
            let expected_pv = cmd
                .payload
                .get("expectedPolicyVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let current_pv = self
                .active_policy_version
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if expected_pv != current_pv {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.policy_version_stale",
                    format!("expected {expected_pv}, active {current_pv}"),
                )
                .with_status(409));
            }
            let n = self.calls.fetch_add(1, Ordering::AcqRel) + 1;
            let run_id = if n == 1 {
                self.m1_id.clone()
            } else {
                self.m2_id.clone()
            };
            let superseded = if n > 1 {
                let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(prev) = runs.first_mut() {
                    prev["status"] = json!("SUPERSEDED");
                }
                Some(self.m1_id.clone())
            } else {
                None
            };
            let plan: i64 = cmd.payload["budget"]["planAmount"]["minor"]
                .as_str()
                .unwrap_or("0")
                .parse()
                .unwrap_or(0);
            let actual: i64 = cmd.payload["budget"]["actualAmount"]["minor"]
                .as_str()
                .unwrap_or("0")
                .parse()
                .unwrap_or(0);
            let variance = actual - plan;
            let outcome = if n == 1 {
                "EXECUTED_FRESH"
            } else {
                "SUPERSEDED_AND_REEXECUTED"
            };
            let run_row = json!({
                "id": run_id,
                "bookCode": cmd.payload["bookCode"],
                "postingPeriod": cmd.payload["postingPeriod"],
                "status": "SUCCEEDED",
                "supersededRunId": superseded,
                "originStatus": "CONFIRMED_V2",
                "budgetVersion": cmd.payload["budget"]["budgetVersion"],
                "budgetVariance": { "minor": variance.to_string(), "currency": "RUB" },
            });
            self.runs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(run_row);
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 201,
                data: json!({
                    "schemaVersion": "2",
                    "closeRunId": run_id,
                    "supersededRunId": superseded,
                    "intentKey": cmd.idempotency_key,
                    "status": "SUCCEEDED",
                    "outcome": outcome,
                    "budgetVariance": { "minor": variance.to_string(), "currency": "RUB" },
                    "emittedEntryIds": [format!("ent_01J0000000000000000000000{n}")],
                }),
                idempotency_replayed: false,
            })
        })
    }
}

struct RecordingCloseQuery {
    bus: Arc<RecordingCloseBus>,
}

impl SemanticQuery for RecordingCloseQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            match req.view_key.as_str() {
                "fin.month_close_preflight" => {
                    let pv = self
                        .bus
                        .active_policy_version
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    Ok(QueryPage {
                        data: json!({
                            "postingPeriod": req.filters["postingPeriod"],
                            "bookCode": req.filters["bookCode"],
                            "policyVersion": pv,
                            "checksEvaluated": 36,
                            "passed": !*self.bus.blocking_present.lock().unwrap_or_else(|e| e.into_inner()),
                        }),
                        next_cursor: None,
                    })
                }
                "fin.month_close_run" => {
                    let period = req.filters["postingPeriod"].as_str().unwrap_or("");
                    let runs: Vec<Value> = self
                        .bus
                        .runs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .filter(|r| r["postingPeriod"].as_str() == Some(period))
                        .map(|r| {
                            if ctx.read_sensitive && ctx.visible_direction_ids == "*" {
                                r.clone()
                            } else {
                                json!({
                                    "id": r["id"],
                                    "bookCode": r["bookCode"],
                                    "postingPeriod": r["postingPeriod"],
                                    "status": r["status"],
                                    "detailAllowed": false,
                                })
                            }
                        })
                        .collect();
                    Ok(QueryPage {
                        data: json!({ "runs": runs }),
                        next_cursor: None,
                    })
                }
                other => Err(ProblemDetails::from_code(
                    "aifina.query.unknown_view",
                    format!("unexpected view {other}"),
                )
                .with_status(404)),
            }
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
    state.authz.grant_role(
        UserRoleAssignment {
            id: id.into(),
            org_id: org.clone(),
            user_id: actor.to_string(),
            role_id: persona.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "j08a test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}

async fn send(
    app: &Router,
    req: Request<Body>,
) -> TestResult<(StatusCode, Option<String>, Vec<u8>, Value)> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let replayed = resp
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?.to_vec();
    let json: Value = serde_json::from_slice(&bytes)?;
    Ok((status, replayed, bytes, json))
}

#[tokio::test]
async fn j08a_z160_z161_z164_z166_http_consent_replay_revocation_and_rollback() -> TestResult {
    let m1_id = PrefixedUlid::from_parts("mcr", 26, 0, 1)?.to_string();
    let m2_id = PrefixedUlid::from_parts("mcr", 26, 0, 2)?.to_string();
    let bus = Arc::new(RecordingCloseBus {
        calls: AtomicU64::new(0),
        active_policy_version: Mutex::new("p7".into()),
        blocking_present: Mutex::new(false),
        runs: Mutex::new(Vec::new()),
        m1_id: m1_id.clone(),
        m2_id: m2_id.clone(),
    });
    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = bus.clone();
    state.semantic_query = Arc::new(RecordingCloseQuery { bus: bus.clone() });

    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let tenant_a = TenantId::generate();
    let tenant_b = TenantId::generate();
    let actor_a = ActorId::generate();
    let actor_b = ActorId::generate();
    let s1 = SessionId::generate();
    let s2 = SessionId::generate();

    grant(&state, &org_a, &actor_a, PersonaId::Cfo, "g1")?;
    grant(&state, &org_a, &actor_a, PersonaId::ChiefAccountant, "g2")?;
    grant(&state, &org_b, &actor_b, PersonaId::Cfo, "g3")?;

    let mk = |tenant: TenantId,
              org: OrgId,
              actor: ActorId,
              session_id: SessionId,
              role: PersonaId,
              epoch: u64| BearerSession {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id,
        active_role_id: role.as_str().into(),
        policy_epoch: epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    state.register_bearer_session(
        "tok_cfo",
        mk(
            tenant_a.clone(),
            org_a.clone(),
            actor_a.clone(),
            s1.clone(),
            PersonaId::Cfo,
            1,
        ),
    );
    state.register_bearer_session(
        "tok_chief",
        mk(
            tenant_a.clone(),
            org_a.clone(),
            actor_a.clone(),
            s2,
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    state.register_bearer_session(
        "tok_cfo_epoch2",
        mk(tenant_a, org_a.clone(), actor_a, s1, PersonaId::Cfo, 2),
    );
    state.register_bearer_session(
        "tok_org_b",
        mk(
            tenant_b,
            org_b,
            actor_b,
            SessionId::generate(),
            PersonaId::Cfo,
            1,
        ),
    );

    let org_a_epoch_ref = org_a.clone();
    let state = Arc::new(state);
    let app = build_router(state.clone());

    // Z160: intentKey mismatch rejected before CommandBus (0 calls).
    let bad_intent = json!({
        "schemaVersion": "2",
        "intentKey": "different-intent-key-01",
        "bookCode": "RSBU",
        "postingPeriod": "2026-12",
        "expectedPolicyVersion": "p7",
        "budget": {
            "budgetVersion": "v1",
            "planAmount": { "minor": "10000000", "currency": "RUB" },
            "actualAmount": { "minor": "6000000", "currency": "RUB" },
        },
    });
    let (st, _, _, j) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c1-0001")
            .body(Body::from(serde_json::to_vec(&bad_intent)?))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(j["code"], json!("aifina.ledger.intent_key_mismatch"));
    assert_eq!(bus.calls.load(Ordering::Acquire), 0);

    // Z160: blocking finding halts run even with warning ack.
    *bus.blocking_present
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = true;
    let blocked_body = json!({
        "schemaVersion": "2",
        "intentKey": "mc-http-intent-blocked-01",
        "bookCode": "RSBU",
        "postingPeriod": "2026-12",
        "expectedPolicyVersion": "p7",
        "budget": {
            "budgetVersion": "v1",
            "planAmount": { "minor": "10000000", "currency": "RUB" },
            "actualAmount": { "minor": "6000000", "currency": "RUB" },
        },
        "warningAcknowledgements": [{ "code": "MC-36", "reason": "reviewed" }],
    });
    let (st, _, _, j) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-blocked-01")
            .body(Body::from(serde_json::to_vec(&blocked_body)?))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(j["code"], json!("aifina.ledger.close_blocked"));
    *bus.blocking_present
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = false;

    // Retrying an ambiguous post-dispatch failure key stays closed (409) until reconciled.
    let (st_amb, _, _, _) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-blocked-01")
            .body(Body::from(serde_json::to_vec(&blocked_body)?))?,
    )
    .await?;
    assert_eq!(st_amb, StatusCode::CONFLICT);
    assert_eq!(bus.calls.load(Ordering::Acquire), 0);

    let c1_body = json!({
        "schemaVersion": "2",
        "intentKey": "mc-http-intent-c1-0001",
        "bookCode": "RSBU",
        "postingPeriod": "2026-12",
        "expectedPolicyVersion": "p7",
        "budget": {
            "budgetVersion": "v1",
            "planAmount": { "minor": "10000000", "currency": "RUB" },
            "actualAmount": { "minor": "6000000", "currency": "RUB" },
        },
        "warningAcknowledgements": [{ "code": "MC-36", "reason": "reviewed" }],
    });

    // Z161: First valid C1 commit returns CloseReceiptV2 (variance -4_000_000).
    let t0 = Instant::now();
    let (st1, rep1, bytes1, j1) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c1-0001")
            .body(Body::from(serde_json::to_vec(&c1_body)?))?,
    )
    .await?;
    assert_eq!(st1, StatusCode::CREATED);
    assert_eq!(rep1.as_deref(), Some("false"));
    assert_eq!(j1["data"]["closeRunId"], json!(m1_id));
    assert_eq!(j1["data"]["outcome"], json!("EXECUTED_FRESH"));
    assert_eq!(
        j1["data"]["budgetVariance"],
        json!({ "minor": "-4000000", "currency": "RUB" })
    );
    assert_eq!(bus.calls.load(Ordering::Acquire), 1);

    // Lost reply replay with same key returns byte-for-byte identical body, 0 extra calls.
    let (st2, rep2, bytes2, _) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c1-0001")
            .body(Body::from(serde_json::to_vec(&c1_body)?))?,
    )
    .await?;
    let replay_secs = t0.elapsed().as_secs_f64();
    eprintln!("J08a http_commit_and_replay_s={replay_secs:.6}");
    assert_eq!(st2, StatusCode::CREATED);
    assert_eq!(rep2.as_deref(), Some("true"));
    assert_eq!(bytes1, bytes2);
    assert_eq!(bus.calls.load(Ordering::Acquire), 1);

    // Z164: Tampered body with same key is rejected before CommandBus.
    let mut tampered = c1_body.clone();
    tampered["budget"]["planAmount"]["minor"] = json!("12000000");
    let (st_t, _, _, j_t) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c1-0001")
            .body(Body::from(serde_json::to_vec(&tampered)?))?,
    )
    .await?;
    assert_eq!(st_t, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        j_t["code"],
        json!("aifina.idempotency.fingerprint_mismatch")
    );
    assert_eq!(bus.calls.load(Ordering::Acquire), 1);

    // B38 action result recovery: original role OK, switched role/foreign org/revoked epoch denied.
    let digest = payload_intent_digest(&c1_body);
    let (st_r, _, _, j_r) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/actions/mc-http-intent-c1-0001/result?intentDigest={digest}"
            ))
            .header("Authorization", "Bearer tok_cfo")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(j_r["result"], json!("accepted"));
    assert_eq!(j_r["objectId"], json!(m1_id));
    assert_eq!(j_r["effects"], json!(1));
    assert_eq!(j_r["idempotencyReplayed"], json!(true));

    for (label, token, expected) in [
        ("switched_role", "tok_chief", StatusCode::FORBIDDEN),
        ("foreign_org", "tok_org_b", StatusCode::NOT_FOUND),
        (
            "stale_epoch_barrier4",
            "tok_cfo_epoch2",
            StatusCode::CONFLICT,
        ),
    ] {
        let (st_d, _, _, _) = send(
            &app,
            Request::builder()
                .method("GET")
                .uri("/api/v1/actions/mc-http-intent-c1-0001/result")
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(st_d, expected, "{label}");
    }

    // After org policy_epoch bumps to 2, Barrier 4 admits tok_cfo_epoch2 and the recovery handler
    // withholds the prior epoch's receipt with 403 aifina.auth.permission_revoked.
    state.set_policy_epoch(&org_a_epoch_ref, 2);
    let (st_rev, _, _, j_rev) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri("/api/v1/actions/mc-http-intent-c1-0001/result")
            .header("Authorization", "Bearer tok_cfo_epoch2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_rev, StatusCode::FORBIDDEN);
    assert_eq!(j_rev["code"], json!("aifina.auth.permission_revoked"));
    // Restore epoch 1 so subsequent checks exercise the active c1 session.
    state.set_policy_epoch(&org_a_epoch_ref, 1);

    // Z160: policy version change p7 -> p8 requires fresh confirmation.
    *bus.active_policy_version
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = "p8".into();
    let mut c2_stale = c1_body.clone();
    c2_stale["intentKey"] = json!("mc-http-intent-c2-stale");
    let (st_pv, _, _, j_pv) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c2-stale")
            .body(Body::from(serde_json::to_vec(&c2_stale)?))?,
    )
    .await?;
    assert_eq!(st_pv, StatusCode::CONFLICT);
    assert_eq!(j_pv["code"], json!("aifina.ledger.policy_version_stale"));

    // Z166 rollback: disable write entry -> new write returns 503, while replay, action result,
    // history list, specific run lookup, and missing-run 404 remain available.
    state
        .month_close_write_enabled
        .store(false, Ordering::Release);
    let mut c2_new = c2_stale.clone();
    c2_new["intentKey"] = json!("mc-http-intent-c2-new");
    c2_new["expectedPolicyVersion"] = json!("p8");
    let (st_dis, _, _, j_dis) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c2-new")
            .body(Body::from(serde_json::to_vec(&c2_new)?))?,
    )
    .await?;
    assert_eq!(st_dis, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(j_dis["code"], json!("aifina.ledger.close_intake_disabled"));

    // Replay of committed C1 still succeeds during rollback!
    let (st_rep_rb, rep_rb, _, _) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/month-close/run")
            .header("Authorization", "Bearer tok_cfo")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "mc-http-intent-c1-0001")
            .body(Body::from(serde_json::to_vec(&c1_body)?))?,
    )
    .await?;
    assert_eq!(st_rep_rb, StatusCode::CREATED);
    assert_eq!(rep_rb.as_deref(), Some("true"));

    // History list + exact run lookup + missing-run 404 (never substitutes active run).
    let (st_h, _, _, j_h) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/ledger/month-close/runs?bookCode=RSBU&postingPeriod=2026-12&closeRunId={m1_id}"
            ))
            .header("Authorization", "Bearer tok_cfo")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_h, StatusCode::OK);
    assert_eq!(j_h["data"]["runs"][0]["id"], json!(m1_id));

    let (st_nf, _, _, j_nf) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/ledger/month-close/runs?bookCode=RSBU&postingPeriod=2026-12&closeRunId={m2_id}"
            ))
            .header("Authorization", "Bearer tok_cfo")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_nf, StatusCode::NOT_FOUND);
    assert_eq!(j_nf["code"], json!("aifina.ledger.close_run_not_found"));

    // Preflight stays readable via SemanticQuery.
    let (st_pf, _, _, j_pf) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri("/api/v1/ledger/periods/2026-12/preflight?bookCode=RSBU")
            .header("Authorization", "Bearer tok_cfo")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_pf, StatusCode::OK);
    assert_eq!(j_pf["data"]["policyVersion"], json!("p8"));

    Ok(())
}
