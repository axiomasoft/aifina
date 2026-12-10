use super::{ApiState, dispatch_idempotent_command};
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::tenancy::{TaxHygieneAdvisorySignal, TreasurerSessionObservation};
use crate::wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response};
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
        return jcs_problem_response(&crate::routes::bank_runtime::unavailable());
    };
    let approval = pctx.human_actor_proof.clone().and_then(|proof| {
        let evidence = state
            .authz
            .with_lock(|st| Ok(st.trusted_mfa.get(&proof.proof_token).cloned()))
            .ok()??;
        Some(aifina_pack_ru_bank::proxyma::Approval {
            proof,
            evidence,
            registry_dir: runtime.preflight_dir.clone(),
        })
    });
    let mut resp = aifina_pack_ru_bank::proxyma::DRAFT_APPROVAL
        .scope(
            approval,
            crate::routes::bank_connections::enqueue(
                state,
                pctx,
                aifina_pack_ru_bank::storage::DRAFT,
            ),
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

pub(super) async fn handle_flexcrm_deal_invoices(
    AxumPath(deal_uuid): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let env = SuccessEnvelope {
        data: json!({
            "dealUuid": deal_uuid,
            "orgId": pctx.tenant_ctx.org_id.to_string(),
            "role": pctx.tenant_ctx.active_role_id,
            "invoices": [],
        }),
        meta: ResponseMeta {
            request_id: pctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: None,
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    jcs_json_response(StatusCode::OK, &env, &[])
}
