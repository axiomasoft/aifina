use super::{ApiState, dispatch_idempotent_command};
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::tenancy::{TaxHygieneAdvisorySignal, TreasurerSessionObservation};
use crate::wire::jcs_problem_response;
use aifina_core::{ActorKind, ProblemDetails, canonicalize_jcs_string};
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

fn extract_client_fingerprint(headers: &HeaderMap, body: &Value) -> Option<String> {
    for hdr in [
        "X-Client-Fingerprint",
        "X-Device-Fingerprint",
        "X-Forwarded-For",
    ] {
        if let Some(val) = headers
            .get(hdr)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_owned());
        }
    }
    body.get("clientFingerprint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn attach_tax_hygiene_advisory_headers(
    resp: &mut Response<Body>,
    signal: &TaxHygieneAdvisorySignal,
) {
    if let Ok(hv) = HeaderValue::from_str(&signal.signal_code) {
        resp.headers_mut().insert("X-Tax-Hygiene-Advisory", hv);
    }
    if let Ok(jcs) = canonicalize_jcs_string(signal)
        && let Ok(hv) = HeaderValue::from_str(&jcs)
    {
        resp.headers_mut().insert("X-Tax-Hygiene-Advisory-Json", hv);
    }
}

async fn release_pre_dispatch_lease(state: &ApiState, pctx: &PipelineRequestContext) {
    let Some(claim) = &pctx.idempotency_claim else {
        return;
    };
    state.idempotency.release_lease(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    );
    if let Some(router) = &state.placement_router {
        let _ = router
            .release_idempotency_lease_tx1(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .await;
    }
}

/// Push unsigned payment order draft to bank (`POST /api/v1/bank/payment-orders/{orderId}/push-draft`, `ai_forbidden = true`).
#[utoipa::path(
    post,
    path = "/api/v1/bank/payment-orders/{orderId}/push-draft",
    operation_id = "openapi_push_payment_draft",
    tag = "bank",
    params(("orderId" = String, Path, description = "Payment order prefixed ULID (`pay_...`)")),
    request_body(content = Object, description = "Human proof token for the saved order, organization, amount and payee account"),
    responses(
        (status = 202, description = "Unsigned payment order queued for draft upload"),
        (status = 403, description = "AI execution forbidden (`ai_forbidden = true`)", body = crate::openapi::ProblemDetailsDto)
    )
)]
pub(crate) async fn handle_push_payment_draft(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    AxumPath(order_id): AxumPath<String>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let now_secs = current_epoch_secs(&state);
    let valid_human_proof = pctx.tenant_ctx.actor_kind == ActorKind::Human
        && pctx.human_actor_proof.as_ref().is_some_and(|proof| {
            proof.actor_user_id == pctx.tenant_ctx.actor_id
                && proof.session_id == pctx.tenant_ctx.session_id
                && proof.is_valid_at(now_secs)
        });
    if !valid_human_proof {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "bank.push_payment_order_draft requires a fresh, session-bound HumanActorProof from a human actor",
            )
            .with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
        );
    }
    if aifina_core::PrefixedUlid::parse_with_prefix("pay", &order_id).is_err() {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "payment order requires a pay_ prefixed ULID",
            )
            .with_status(422),
        );
    }
    let Some(fields) = pctx.parsed_body.as_object_mut() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "payment draft body must be an object",
            )
            .with_status(422),
        );
    };
    if fields
        .get("orderId")
        .is_some_and(|id| id.as_str() != Some(&order_id))
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "orderId must match the payment order in the URL",
            )
            .with_status(422),
        );
    }
    fields.insert("orderId".into(), Value::String(order_id.clone()));
    let fingerprint = extract_client_fingerprint(&headers, &pctx.parsed_body);
    let org_id = pctx.tenant_ctx.org_id.clone();
    let inn = pctx
        .parsed_body
        .get("inn")
        .and_then(Value::as_str)
        .or_else(|| {
            pctx.parsed_body
                .get("targets")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|t| t.get("inn"))
                .and_then(Value::as_str)
        })
        .unwrap_or(org_id.as_str())
        .to_owned();
    let holding_perimeter_id = pctx
        .parsed_body
        .get("holdingPerimeterId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_l0_gateway =
        pctx.parsed_body.get("egressMode").and_then(Value::as_str) == Some("partner_l0_gateway");
    let state_for_hygiene = Arc::clone(&state);

    let Some(runtime) = &state.bank else {
        release_pre_dispatch_lease(&state, &pctx).await;
        return jcs_problem_response(&crate::routes::bank_runtime::unavailable());
    };
    let parsed_order_id = match aifina_core::PaymentId::parse(&order_id) {
        Ok(id) => id,
        Err(_) => {
            release_pre_dispatch_lease(&state, &pctx).await;
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "payment order requires a pay_ prefixed ULID",
                )
                .with_status(422),
            );
        }
    };
    let saved_order: Option<aifina_ports::ValidatedPaymentOrder58n> = state
        .semantic_query
        .execute(
            &pctx.tenant_ctx,
            aifina_ports::QueryRequest {
                view_key: aifina_treasury::adapters::bank::payment_orders::VIEW.into(),
                filters: json!({"orderId": parsed_order_id}),
                cursor: None,
                limit: 1,
            },
        )
        .await
        .ok()
        .and_then(|page| serde_json::from_value(page.data["form"].clone()).ok());
    let attempt_key = pctx
        .idempotency_claim
        .as_ref()
        .map(|c| c.idempotency_key.clone());
    let requested_version = pctx.parsed_body.get("orderVersion").and_then(Value::as_i64);
    let tenant_ctx_for_record = pctx.tenant_ctx.clone();
    if let (Some(order), Some(key)) = (saved_order.as_ref(), attempt_key.as_deref()) {
        use crate::routes::bank_payment_orders::handoff::PreEnqueueDecision;
        let decision = match state.draft_handoffs.lock() {
            Ok(mut guard) => guard.pre_enqueue_authorize(
                &pctx.tenant_ctx,
                order,
                key,
                requested_version,
                now_secs.saturating_mul(1000),
            ),
            Err(_) => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)),
        };
        match decision {
            Ok(
                PreEnqueueDecision::ProceedUngoverned
                | PreEnqueueDecision::ProceedToEnqueue
                | PreEnqueueDecision::AlreadyQueued,
            ) => {}
            Ok(PreEnqueueDecision::StoppedAfterReserve) => {
                release_pre_dispatch_lease(&state, &pctx).await;
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.bank.handoff_paused_after_reserve",
                        "Execution limit reserved; stopped before queue enqueue for verification",
                    )
                    .with_status(503)
                    .with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
                );
            }
            Err(prob) => {
                release_pre_dispatch_lease(&state, &pctx).await;
                return jcs_problem_response(
                    &prob.with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
                );
            }
        }
    }
    let approval = pctx.human_actor_proof.clone().and_then(|proof| {
        let evidence = state
            .authz
            .with_lock(|st| Ok(st.trusted_mfa.get(&proof.proof_token).cloned()))
            .ok()??;
        Some(aifina_store_sqlite::engines::bank::proxyma::Approval {
            proof,
            evidence,
            registry_dir: runtime.preflight_dir.clone(),
        })
    });
    let correlation_id = pctx.tenant_ctx.correlation_id.to_string();
    let mut resp = aifina_store_sqlite::engines::bank::proxyma::DRAFT_APPROVAL
        .scope(
            approval,
            crate::routes::bank_connections::enqueue(
                Arc::clone(&state),
                pctx,
                aifina_treasury::adapters::bank::DRAFT,
            ),
        )
        .await;

    if resp.status().is_success()
        && let (Some(order), Some(key)) = (saved_order.as_ref(), attempt_key.as_deref())
    {
        use crate::routes::bank_payment_orders::handoff::EnqueueOutcome;
        let recorded = match state.draft_handoffs.lock() {
            Ok(mut guard) => guard.record_enqueued(
                &tenant_ctx_for_record,
                &parsed_order_id,
                key,
                &order_id,
                order,
            ),
            Err(_) => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)),
        };
        match recorded {
            Ok(EnqueueOutcome::Queued) => {}
            Ok(EnqueueOutcome::ResponseDropped) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.bank.queue_response_dropped",
                        "Queue response dropped after admission; outcome is unknown, reconcile before retry or cancel",
                    )
                    .with_status(502)
                    .with_correlation_id(correlation_id),
                );
            }
            Err(prob) => {
                return jcs_problem_response(&prob.with_correlation_id(correlation_id));
            }
        }
    }

    if resp.status().is_success()
        && let Some(fp) = fingerprint
    {
        let has_active_partner_grant = is_l0_gateway
            || state_for_hygiene
                .has_active_partner_grant_for_org(&org_id)
                .await;
        if let Some(signal) =
            state_for_hygiene.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
                client_fingerprint: fp,
                org_id,
                inn,
                has_active_partner_grant,
                holding_perimeter_id,
            })
        {
            attach_tax_hygiene_advisory_headers(&mut resp, &signal);
        }
    }
    resp
}

pub(super) async fn handle_batch_sign_payments(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let target_count = pctx
        .parsed_body
        .get("targets")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let fingerprint = extract_client_fingerprint(&headers, &pctx.parsed_body);
    let org_id = pctx.tenant_ctx.org_id.clone();
    let inn = pctx
        .parsed_body
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|t| t.get("inn"))
        .and_then(Value::as_str)
        .unwrap_or(org_id.as_str())
        .to_owned();
    let holding_perimeter_id = pctx
        .parsed_body
        .get("holdingPerimeterId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_l0_gateway =
        pctx.parsed_body.get("egressMode").and_then(Value::as_str) == Some("partner_l0_gateway");
    let state_for_hygiene = Arc::clone(&state);

    let mut resp = dispatch_idempotent_command(
        state,
        pctx,
        "bank.batch_sign_payment_orders",
        StatusCode::CREATED,
        move |_body| {
            json!({
                "batchSigned": true,
                "targetCount": target_count,
                "autoDebit": false,
            })
        },
    )
    .await;

    if resp.status().is_success()
        && let Some(fp) = fingerprint
    {
        let has_active_partner_grant = is_l0_gateway
            || state_for_hygiene
                .has_active_partner_grant_for_org(&org_id)
                .await;
        if let Some(signal) =
            state_for_hygiene.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
                client_fingerprint: fp,
                org_id,
                inn,
                has_active_partner_grant,
                holding_perimeter_id,
            })
        {
            attach_tax_hygiene_advisory_headers(&mut resp, &signal);
        }
    }
    resp
}

pub(super) async fn handle_submit_statutory_report(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let declaration_code = pctx
        .parsed_body
        .get("declarationCode")
        .and_then(Value::as_str)
        .unwrap_or("KND_1151001")
        .to_owned();
    dispatch_idempotent_command(
        state,
        pctx,
        "statutory.submit_report",
        StatusCode::CREATED,
        move |_body| {
            json!({
                "submitted": true,
                "declarationCode": declaration_code,
            })
        },
    )
    .await
}

pub(super) async fn handle_finbridge_wakeup(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Extension(subscription): Extension<Arc<crate::workers::finbridge::Subscription>>,
) -> Response<Body> {
    let response = subscription
        .service
        .with_wakeup(dispatch_idempotent_command(
            state,
            pctx,
            aifina_store_sqlite::adapters::finbridge::service::WAKEUP,
            StatusCode::ACCEPTED,
            |_| json!({"status":"QUEUED"}),
        ))
        .await;
    if response.status() == StatusCode::ACCEPTED {
        subscription.wake.notify_one();
    }
    response
}
