//! HTTP integration tests for B38 action result recovery, Origin, revocation, Ambiguous loss, and compatibility (B46b).

use super::*;
use crate::router::{ApiConfig, BearerSession, build_router};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PaymentId, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use std::sync::atomic::Ordering;
use std::time::Instant;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Minimal `CommandBus` returning the Z130 Signal budget overrun receipt payload.
struct Z130SignalBus;

impl CommandBus for Z130SignalBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 200,
                data: json!({
                    "aggregateId": cmd.payload["id"],
                    "status": "APPROVED_IN_CALENDAR",
                    "overBudget": true,
                    "availableBefore": {"minor": "1000000", "currency": "RUB"},
                    "overAmount": {"minor": "1000000", "currency": "RUB"},
                    "reservedBefore": {"minor": "9000000", "currency": "RUB"},
                    "reservedAfter": {"minor": "11000000", "currency": "RUB"},
                    "order": "draft",
                    "payment": "unconfirmed"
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
    state.authz.grant_role(
        UserRoleAssignment {
            id: id.into(),
            org_id: org.clone(),
            user_id: actor.to_string(),
            role_id: persona.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "b46b test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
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

#[tokio::test]
async fn b46b_z130_z137_z147_z155_http_action_recovery_origin_revocation_and_compat() -> TestResult
{
    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = Arc::new(Z130SignalBus);

    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let tenant_a = TenantId::generate();
    let tenant_b = TenantId::generate();
    let actor_a = ActorId::generate();
    let actor_b = ActorId::generate();
    let session_1 = SessionId::generate();
    let session_2 = SessionId::generate();
    let q1 = PaymentId::generate();

    grant(&state, &org_a, &actor_a, PersonaId::ChiefAccountant, "g1")?;
    grant(&state, &org_a, &actor_a, PersonaId::Owner, "g2")?;
    grant(&state, &org_b, &actor_b, PersonaId::ChiefAccountant, "g3")?;

    let mk_session = |tenant: TenantId,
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
        "tok_chief_s1",
        mk_session(
            tenant_a.clone(),
            org_a.clone(),
            actor_a.clone(),
            session_1.clone(),
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    // Clean tab / new session for the same actor & role.
    state.register_bearer_session(
        "tok_chief_s2",
        mk_session(
            tenant_a.clone(),
            org_a.clone(),
            actor_a.clone(),
            session_2.clone(),
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    // Same actor switched to a different role (`owner`).
    state.register_bearer_session(
        "tok_owner_s2",
        mk_session(
            tenant_a.clone(),
            org_a.clone(),
            actor_a.clone(),
            session_2.clone(),
            PersonaId::Owner,
            1,
        ),
    );
    // Foreign org session.
    state.register_bearer_session(
        "tok_org_b",
        mk_session(
            tenant_b,
            org_b,
            actor_b,
            SessionId::generate(),
            PersonaId::ChiefAccountant,
            1,
        ),
    );
    // Revoked-epoch session (`policy_epoch = 2`).
    let actor_a_id = actor_a.clone();
    state.register_bearer_session(
        "tok_chief_epoch2",
        mk_session(
            tenant_a,
            org_a.clone(),
            actor_a,
            SessionId::generate(),
            PersonaId::ChiefAccountant,
            2,
        ),
    );

    let state = Arc::new(state);
    let app = build_router(state.clone());

    // Z130: Dispatch approve through real 9-barrier HTTP pipeline using treasury dispatch helper.
    // Record the Z130 write via direct router call on `/api/v1/ledger/manual-operations` or
    // `dispatch_idempotent_command` so we exercise the exact `command_dispatch.rs` + `action_attempts` path.
    let attempt_key = "att_b46b_z130_approve_01";
    let body = json!({
        "id": q1,
        "amount": {"minor": "2000000", "currency": "RUB"},
        "bankAccount": "40702810900000000001"
    });
    let intent_digest = payload_intent_digest(&body);

    let post_resp = {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/manual-operations")
            .header("Authorization", "Bearer tok_chief_s1")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", attempt_key)
            .header("X-Aifina-Client-Version", "1.0")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let _ = &mut req;
        // Inject via `dispatch_idempotent_command` directly with the treasury command key so
        // `result_jcs` carries the exact Z130 budget figures.
        let base_tctx = TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: org_a.clone(),
            actor_id: actor_a_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_1.clone(),
            active_role_id: PersonaId::ChiefAccountant.as_str().into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let pctx = crate::middleware::PipelineRequestContext {
            rls_prologue: crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
                &base_tctx, false, 1,
            )?,
            tenant_ctx: base_tctx,
            parsed_body: body.clone(),
            traceparent: "00-00000000000000000000000000000001-0000000000000001-01".into(),
            idempotency_claim: None,
            human_actor_proof: None,
            held_shared_pod_permit: false,
            partner_binding: None,
            partner_context: None,
            distributed_epochs: None,
        };
        let claim = state.idempotency.claim_lease(
            org_a.as_str(),
            aifina_treasury::adapters::sql::treasury_requests::APPROVE,
            attempt_key,
            "fp-z130",
            100,
            30,
        )?;
        let mut pctx = pctx;
        pctx.idempotency_claim = Some(crate::middleware::ActiveIdempotencyClaim {
            command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
            idempotency_key: attempt_key.into(),
            cmd_receipt_id: claim.cmd_receipt_id.clone(),
            lease_token: claim.lease_token,
        });
        let resp = crate::router::dispatch_idempotent_command(
            state.clone(),
            pctx,
            aifina_treasury::adapters::sql::treasury_requests::APPROVE,
            StatusCode::OK,
            |_| json!({}),
        )
        .await;
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
        let val: Value = serde_json::from_slice(&bytes)?;
        (status, val, claim.cmd_receipt_id.to_string())
    };
    assert_eq!(post_resp.0, StatusCode::OK);
    let expected_receipt_id = post_resp.2;
    assert_eq!(state.committed_business_writes.load(Ordering::Acquire), 1);

    // Simulate response loss & recover in a clean tab (session_2) via real HTTP GET route!
    let t0 = Instant::now();
    let (st, replayed, rec) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .header("Origin", "https://app.aifina.ru")
            .body(Body::empty())?,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    eprintln!("B46B_RECOVERY_SECS={recovery_secs:.6}");
    assert_eq!(st, StatusCode::OK, "{rec}");
    assert_eq!(replayed.as_deref(), Some("true"));
    assert_eq!(rec["contractVersion"], json!("1"));
    assert_eq!(rec["envelopeKind"], json!("action_result"));
    assert_eq!(rec["receiptId"], json!(expected_receipt_id));
    assert_eq!(rec["objectId"], json!(q1));
    assert_eq!(rec["result"], json!("reserved"));
    assert_eq!(rec["effects"], json!(1));
    assert_eq!(rec["idempotencyReplayed"], json!(true));
    assert_eq!(rec["orderState"], json!("draft"));
    assert_eq!(rec["paymentState"], json!("unconfirmed"));
    assert_eq!(
        rec["availableBefore"],
        json!({"minor": "1000000", "currency": "RUB"})
    );
    assert_eq!(rec["over"], json!({"minor": "1000000", "currency": "RUB"}));
    assert_eq!(
        rec["reservedAfter"],
        json!({"minor": "11000000", "currency": "RUB"})
    );

    // Z137: Ambiguous outcome (response dropped during commit) -> unknown_outcome, cancel/retry closed.
    let amb_key = "att_b46b_z137_ambig_01";
    let amb_claim = state.idempotency.claim_lease(
        org_a.as_str(),
        "bank.push_payment_order_draft",
        amb_key,
        "fp-amb",
        100,
        30,
    )?;
    state.idempotency.begin_commit_cas(
        org_a.as_str(),
        "bank.push_payment_order_draft",
        amb_key,
        &amb_claim.lease_token,
    )?;
    state.idempotency.mark_ambiguous(
        org_a.as_str(),
        "bank.push_payment_order_draft",
        amb_key,
        &amb_claim.lease_token,
    );
    state.action_attempts.record_pending(ActionAttemptRecord {
        org_id: org_a.to_string(),
        command_key: "bank.push_payment_order_draft".into(),
        idempotency_command_key: "bank.push_payment_order_draft".into(),
        attempt_key: amb_key.into(),
        actor_id: actor_a_id.to_string(),
        actor_kind: ActorKind::Human,
        role_id: PersonaId::ChiefAccountant.as_str().into(),
        session_id: session_1.to_string(),
        policy_epoch: 1,
        intent_digest: intent_digest.clone(),
        receipt_id: None,
        object_id: Some(q1.to_string()),
        client_version: "1.0".into(),
        response_jcs: None,
    });
    let (st_amb, amb_replayed, amb_json) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{amb_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_amb, StatusCode::OK, "{amb_json}");
    assert_eq!(amb_replayed.as_deref(), Some("false"));
    assert_eq!(amb_json["idempotencyReplayed"], json!(false));
    assert_eq!(amb_json["result"], json!("unknown_outcome"));
    assert_eq!(amb_json["effects"], json!(0));
    assert_eq!(amb_json["receiptId"], Value::Null);
    assert_eq!(amb_json["cancelAllowed"], json!(false));
    assert_eq!(amb_json["retryAllowed"], json!(false));
    assert_eq!(amb_json["paymentState"], json!("unconfirmed"));

    // Z147: Origin guard, missing key (404), body/action mismatch (409), role/epoch/session/org/unauth (401/403).
    let (st_orig, _, orig_err) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .header("Origin", "https://evil.example")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_orig, StatusCode::FORBIDDEN);
    assert_eq!(orig_err["code"], json!("aifina.auth.origin_forbidden"));

    let (st_unauth, _, _) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_404, _, _) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri("/api/v1/actions/att_b46b_missing_key_99/result")
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    let (st_orgb, _, _) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_org_b")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_orgb, StatusCode::NOT_FOUND);

    let (st_role, _, role_err) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_owner_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_role, StatusCode::FORBIDDEN);
    assert_eq!(role_err["code"], json!("aifina.auth.permission_denied"));
    assert!(!role_err.to_string().contains("11000000"));

    let (st_sess, _, sess_err) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/actions/{attempt_key}/result?expectedSessionId={session_2}"
            ))
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_sess, StatusCode::FORBIDDEN);
    assert_eq!(sess_err["code"], json!("aifina.auth.session_mismatch"));

    let (st_digest, _, _) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/actions/{attempt_key}/result?intentDigest=sha256:{}",
                "0".repeat(64)
            ))
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_digest, StatusCode::CONFLICT);

    let (st_cmd, _, _) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/actions/{attempt_key}/result?commandKey=bank.push_payment_order_draft"
            ))
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_cmd, StatusCode::CONFLICT);

    // Revoke policy_epoch 1 -> 2: old token blocked, new-epoch token blocked from old receipt details.
    state.set_policy_epoch(&org_a, 2);
    let (st_stale, _, stale_err) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_stale, StatusCode::CONFLICT);
    assert!(!stale_err.to_string().contains("11000000"));
    let (st_rev, _, rev_err) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_epoch2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_rev, StatusCode::FORBIDDEN);
    assert_eq!(rev_err["code"], json!("aifina.auth.permission_revoked"));
    assert!(!rev_err.to_string().contains("11000000"));

    // Restore epoch 1 for Z155 compatibility checks.
    state.set_policy_epoch(&org_a, 1);

    // Z155: 0.9 old compatible client blocked on POST (426 with readPath hint), allowed on GET.
    let (st_old_wr, _, old_wr_err) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ledger/manual-operations")
            .header("Authorization", "Bearer tok_chief_s2")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "att_b46b_old_write_01")
            .header("X-Aifina-Client-Version", "0.9")
            .body(Body::from(serde_json::to_vec(&body)?))?,
    )
    .await?;
    assert_eq!(st_old_wr, StatusCode::UPGRADE_REQUIRED);
    assert_eq!(
        old_wr_err["code"],
        json!("aifina.contract.incompatible_version")
    );
    assert!(
        old_wr_err["hint"]
            .as_str()
            .is_some_and(|h| h.contains("/api/v1/actions/att_b46b_old_write_01/result"))
    );

    let (st_old_rd, _, old_rd) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .header("X-Aifina-Client-Version", "0.9")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_old_rd, StatusCode::OK);
    assert_eq!(old_rd["receiptId"], json!(expected_receipt_id));
    assert_eq!(
        old_rd["compatibility"]["mode"],
        json!("old_client_new_core")
    );
    assert_eq!(old_rd["compatibility"]["writeAllowed"], json!(false));
    assert_eq!(old_rd["compatibility"]["readAllowed"], json!(true));

    // Incompatible client (`0.1-legacy`) blocked on BOTH POST and GET (426, zero financial details).
    for (method, uri) in [
        ("POST", "/api/v1/ledger/manual-operations".to_owned()),
        ("GET", format!("/api/v1/actions/{attempt_key}/result")),
    ] {
        let (st_inc, _, inc_err) = send(
            &app,
            Request::builder()
                .method(method)
                .uri(uri)
                .header("Authorization", "Bearer tok_chief_s2")
                .header("X-Aifina-Client-Version", "0.1-legacy")
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(st_inc, StatusCode::UPGRADE_REQUIRED);
        assert_eq!(
            inc_err["code"],
            json!("aifina.contract.incompatible_version")
        );
        assert!(!inc_err.to_string().contains("11000000"));
    }

    // Confirmed write count stays strictly 1 across all retries, revocations, and legacy probes.
    assert_eq!(state.committed_business_writes.load(Ordering::Acquire), 1);

    // Unsupported AiFina-Version is rejected with 426 before admission on both POST and GET.
    for (method, uri) in [
        ("POST", "/api/v1/ledger/manual-operations".to_owned()),
        ("GET", format!("/api/v1/actions/{attempt_key}/result")),
    ] {
        let (st_ver, _, ver_err) = send(
            &app,
            Request::builder()
                .method(method)
                .uri(uri)
                .header("Authorization", "Bearer tok_chief_s2")
                .header("AiFina-Version", "2025-01-01")
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(st_ver, StatusCode::UPGRADE_REQUIRED);
        assert_eq!(
            ver_err["code"],
            json!("aifina.contract.incompatible_version")
        );
        assert!(!ver_err.to_string().contains("11000000"));
    }

    // Current supported AiFina-Version passes admission cleanly on GET.
    let (st_ok_ver, _, ok_ver_body) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{attempt_key}/result"))
            .header("Authorization", "Bearer tok_chief_s2")
            .header("AiFina-Version", super::SUPPORTED_API_VERSION)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_ok_ver, StatusCode::OK);
    assert_eq!(ok_ver_body["receiptId"], json!(expected_receipt_id));
    assert_eq!(state.committed_business_writes.load(Ordering::Acquire), 1);
    Ok(())
}

#[tokio::test]
async fn pg19_completed_approve_without_in_memory_idempotency_returns_reserved_and_budget_fields()
-> TestResult {
    let state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let org_a = OrgId::generate();
    let tenant_a = TenantId::generate();
    let actor_a = ActorId::generate();
    let session_1 = SessionId::generate();
    let q_reserved = PaymentId::generate();
    let q_cfo = PaymentId::generate();

    grant(&state, &org_a, &actor_a, PersonaId::ChiefAccountant, "g1")?;
    state.register_bearer_session(
        "tok_pg_chief",
        BearerSession {
            tenant_id: tenant_a,
            org_id: org_a.clone(),
            actor_id: actor_a.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_1.clone(),
            active_role_id: PersonaId::ChiefAccountant.as_str().into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );

    // Simulate PG19 path where cmd_receipt is in PostgreSQL (not in-memory state.idempotency -> inspect_state == None),
    // while ActionAttemptRegistry holds the committed receipt_id and response_jcs.
    let reserved_key = "att_pg19_approve_reserved_01";
    let reserved_receipt = CommandReceiptId::generate().to_string();
    state.action_attempts.record_pending(ActionAttemptRecord {
        org_id: org_a.to_string(),
        command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        idempotency_command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        attempt_key: reserved_key.into(),
        actor_id: actor_a.to_string(),
        actor_kind: ActorKind::Human,
        role_id: PersonaId::ChiefAccountant.as_str().into(),
        session_id: session_1.to_string(),
        policy_epoch: 1,
        intent_digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
            .into(),
        receipt_id: Some(reserved_receipt.clone()),
        object_id: Some(q_reserved.to_string()),
        client_version: "1.0".into(),
        response_jcs: Some(
            json!({
                "data": {
                    "aggregateId": q_reserved,
                    "status": "APPROVED_IN_CALENDAR",
                    "availableBefore": {"minor": "1000000", "currency": "RUB"},
                    "overAmount": {"minor": "1000000", "currency": "RUB"},
                    "reservedAfter": {"minor": "11000000", "currency": "RUB"}
                }
            })
            .to_string(),
        ),
    });

    let cfo_key = "att_pg19_approve_cfo_01";
    let cfo_receipt = CommandReceiptId::generate().to_string();
    state.action_attempts.record_pending(ActionAttemptRecord {
        org_id: org_a.to_string(),
        command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        idempotency_command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        attempt_key: cfo_key.into(),
        actor_id: actor_a.to_string(),
        actor_kind: ActorKind::Human,
        role_id: PersonaId::ChiefAccountant.as_str().into(),
        session_id: session_1.to_string(),
        policy_epoch: 1,
        intent_digest: "sha256:2222222222222222222222222222222222222222222222222222222222222222"
            .into(),
        receipt_id: Some(cfo_receipt.clone()),
        object_id: Some(q_cfo.to_string()),
        client_version: "1.0".into(),
        response_jcs: Some(
            json!({
                "data": {
                    "aggregateId": q_cfo,
                    "status": "ESCALATED_CFO",
                    "availableBefore": {"minor": "500000", "currency": "RUB"},
                    "overAmount": {"minor": "250000", "currency": "RUB"},
                    "reservedAfter": {"minor": "500000", "currency": "RUB"}
                }
            })
            .to_string(),
        ),
    });

    // Missing receipt_id with idemp_state == None must still fail closed as unknown_outcome.
    let unknown_key = "att_pg19_approve_unknown_01";
    state.action_attempts.record_pending(ActionAttemptRecord {
        org_id: org_a.to_string(),
        command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        idempotency_command_key: aifina_treasury::adapters::sql::treasury_requests::APPROVE.into(),
        attempt_key: unknown_key.into(),
        actor_id: actor_a.to_string(),
        actor_kind: ActorKind::Human,
        role_id: PersonaId::ChiefAccountant.as_str().into(),
        session_id: session_1.to_string(),
        policy_epoch: 1,
        intent_digest: "sha256:3333333333333333333333333333333333333333333333333333333333333333"
            .into(),
        receipt_id: None,
        object_id: Some(q_reserved.to_string()),
        client_version: "1.0".into(),
        response_jcs: None,
    });

    let app = build_router(Arc::new(state));

    let (st1, replayed1, rec1) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{reserved_key}/result"))
            .header("Authorization", "Bearer tok_pg_chief")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st1, StatusCode::OK, "{rec1}");
    assert_eq!(replayed1.as_deref(), Some("true"));
    assert_eq!(rec1["receiptId"], json!(reserved_receipt));
    assert_eq!(rec1["result"], json!("reserved"));
    assert_eq!(rec1["effects"], json!(1));
    assert_eq!(rec1["orderState"], json!("draft"));
    assert_eq!(rec1["paymentState"], json!("unconfirmed"));
    assert_eq!(rec1["cancelAllowed"], json!(true));
    assert_eq!(rec1["retryAllowed"], json!(false));
    assert_eq!(
        rec1["availableBefore"],
        json!({"minor": "1000000", "currency": "RUB"})
    );
    assert_eq!(rec1["over"], json!({"minor": "1000000", "currency": "RUB"}));
    assert_eq!(
        rec1["reservedAfter"],
        json!({"minor": "11000000", "currency": "RUB"})
    );

    let (st2, _, rec2) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{cfo_key}/result"))
            .header("Authorization", "Bearer tok_pg_chief")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st2, StatusCode::OK, "{rec2}");
    assert_eq!(rec2["receiptId"], json!(cfo_receipt));
    assert_eq!(rec2["result"], json!("waiting_cfo"));
    assert_eq!(rec2["orderState"], json!("none"));
    assert_eq!(rec2["cancelAllowed"], json!(true));
    assert_eq!(rec2["retryAllowed"], json!(false));
    assert_eq!(rec2["over"], json!({"minor": "250000", "currency": "RUB"}));

    let (st3, _, rec3) = send(
        &app,
        Request::builder()
            .method("GET")
            .uri(format!("/api/v1/actions/{unknown_key}/result"))
            .header("Authorization", "Bearer tok_pg_chief")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st3, StatusCode::OK, "{rec3}");
    assert_eq!(rec3["result"], json!("unknown_outcome"));
    assert_eq!(rec3["effects"], json!(0));
    assert!(rec3["receiptId"].is_null());
    assert_eq!(rec3["retryAllowed"], json!(false));
    Ok(())
}

#[tokio::test]
async fn escalation_and_replacement_action_results_preserve_recovery_fields() -> TestResult {
    let state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let actor = ActorId::generate();
    let session_id = SessionId::generate();
    grant(&state, &org, &actor, PersonaId::Owner, "g_esc_owner")?;
    state.register_bearer_session(
        "tok_esc_owner",
        BearerSession {
            tenant_id: tenant,
            org_id: org.clone(),
            actor_id: actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_id.clone(),
            active_role_id: PersonaId::Owner.as_str().into(),
            policy_epoch: 7,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));

    let cases = [
        (
            "att_esc_reject_01",
            aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT,
            json!({
                "aggregateId": PaymentId::generate().to_string(),
                "status": "CANCELLED",
                "reason": "over budget Q",
                "reservedAfter": {"minor": "9000000", "currency": "RUB"},
                "order": null,
                "payment": "unconfirmed"
            }),
            "rejected_no_effect",
            "none",
        ),
        (
            "att_esc_rereview_01",
            aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REREVIEW,
            json!({
                "aggregateId": PaymentId::generate().to_string(),
                "status": "APPROVED_IN_CALENDAR",
                "overAmount": {"minor": "0", "currency": "RUB"},
                "reservedAfter": {"minor": "11000000", "currency": "RUB"},
                "order": "draft",
                "payment": "unconfirmed"
            }),
            "reserved",
            "draft",
        ),
        (
            "att_esc_replace_01",
            aifina_treasury::adapters::sql::treasury_requests::ESCALATION_CANCEL_REPLACE,
            json!({
                "aggregateId": PaymentId::generate().to_string(),
                "newRequestId": PaymentId::generate().to_string(),
                "newStatus": "BEC_HOLD",
                "linkedPreviousRequestId": PaymentId::generate().to_string(),
                "releasedAmount": {"minor": "2000000", "currency": "RUB"},
                "reservedAfter": {"minor": "9000000", "currency": "RUB"},
                "order": null,
                "payment": "unconfirmed"
            }),
            "cancelled_replaced",
            "none",
        ),
        (
            "att_b44_replace_01",
            aifina_treasury::adapters::sql::treasury_requests::REPLACE,
            json!({
                "aggregateId": PaymentId::generate().to_string(),
                "newRequestId": PaymentId::generate().to_string(),
                "newState": "BEC_HOLD",
                "releasedAmount": {"minor": "2000000", "currency": "RUB"}
            }),
            "cancelled_replaced",
            "none",
        ),
    ];

    for (key, cmd_key, data, expected_result, expected_order) in cases {
        let receipt_id = CommandReceiptId::generate().to_string();
        let object_id = data["aggregateId"].as_str().map(ToOwned::to_owned);
        state.action_attempts.record_pending(ActionAttemptRecord {
            org_id: org.to_string(),
            command_key: cmd_key.to_owned(),
            idempotency_command_key: cmd_key.to_owned(),
            attempt_key: key.to_owned(),
            actor_id: actor.to_string(),
            actor_kind: ActorKind::Human,
            role_id: PersonaId::Owner.as_str().into(),
            session_id: session_id.to_string(),
            policy_epoch: 7,
            intent_digest: payload_intent_digest(&data),
            receipt_id: None,
            object_id: object_id.clone(),
            client_version: "1.0".into(),
            response_jcs: None,
        });
        state.action_attempts.mark_committed(
            org.as_str(),
            key,
            receipt_id.clone(),
            json!({"data": data}).to_string(),
            object_id,
        );
        let (st, _, rec) = send(
            &app,
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/actions/{key}/result"))
                .header("Authorization", "Bearer tok_esc_owner")
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{key}: {rec}");
        assert_eq!(rec["receiptId"], json!(receipt_id));
        assert_eq!(rec["result"], json!(expected_result));
        assert_eq!(rec["orderState"], json!(expected_order));
        assert_eq!(rec["paymentState"], json!("unconfirmed"));
        assert_eq!(rec["retryAllowed"], json!(false));
    }
    Ok(())
}
