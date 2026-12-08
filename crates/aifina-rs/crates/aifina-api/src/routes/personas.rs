//! P2.4 Active Persona, Adaptive SoD Approvals, Decision Explain, Role Clone/Grant,
//! and Sensitive FLS Report HTTP routes (`/api/v1/personas/*`, `/api/v1/authz/*`,
//! `/api/v1/reports/*`, and unsigned draft egress).

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_ports::{CommandEnvelope, QueryRequest};

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response};

/// Builds the P2.4 persona, authz, approval, FLS, and unsigned draft router.
pub fn personas_router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/personas/available", get(handle_personas_available))
        .route("/api/v1/personas/activate", post(handle_personas_activate))
        .route(
            "/api/v1/personas/effective-abilities",
            get(handle_effective_abilities),
        )
        .route("/api/v1/personas/approvals", get(handle_list_approvals))
        .route(
            "/api/v1/personas/approvals/{approvalId}/decide",
            post(handle_approval_decide),
        )
        .route(
            "/api/v1/personas/decisions/{decisionRef}/explain",
            get(handle_decision_explain),
        )
        .route("/api/v1/authz/roles/clone", post(handle_clone_role))
        .route("/api/v1/authz/roles/grant", post(handle_grant_role))
        .route(
            "/api/v1/reports/fls-ledger",
            get(handle_fls_ledger_get).post(handle_fls_ledger_post),
        )
        .route(
            "/api/v1/reports/export/stream",
            get(handle_export_stream_get),
        )
        .route(
            "/api/v1/bank/payment-orders/{orderId}/push-unsigned",
            post(handle_push_unsigned_draft),
        )
}

pub(super) async fn execute_query_view(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    view_key: &str,
    filters: Value,
) -> Response<Body> {
    let query = QueryRequest {
        view_key: view_key.to_owned(),
        filters,
        cursor: None,
        limit: 100,
    };
    match state.semantic_query.execute(&pctx.tenant_ctx, query).await {
        Ok(page) => {
            let env = SuccessEnvelope {
                data: page.data,
                meta: ResponseMeta {
                    request_id: pctx.tenant_ctx.correlation_id.to_string(),
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: page.next_cursor,
                },
            };
            jcs_json_response(StatusCode::OK, &env, &[])
        }
        Err(prob) => jcs_problem_response(
            &prob.with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
        ),
    }
}

async fn execute_command_route(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    command_key: &str,
    payload: Value,
    on_success_status: Option<StatusCode>,
) -> Response<Body> {
    let idem_key = pctx.idempotency_claim.as_ref().map_or_else(
        || format!("idem_{command_key}"),
        |c| c.idempotency_key.clone(),
    );

    let cmd = CommandEnvelope {
        command_key: command_key.to_owned(),
        idempotency_key: idem_key,
        payload,
    };

    let receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
    )
    .await
    {
        Ok(r) => r,
        Err(prob) => {
            if let Some(claim) = &pctx.idempotency_claim
                && let Some(router) = &state.placement_router
            {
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
            return jcs_problem_response(
                &prob.with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
            );
        }
    };

    if command_key == "personas.activate"
        && let Some(active) = receipt.data.get("activePersona").and_then(Value::as_str)
    {
        let rs = receipt
            .data
            .get("readSensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        state.update_session_active_persona(&pctx.tenant_ctx.session_id, active, rs);
    }

    let status = on_success_status
        .unwrap_or_else(|| StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::OK));
    let env = SuccessEnvelope {
        data: receipt.data,
        meta: ResponseMeta {
            request_id: pctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            idempotency_replayed: receipt.idempotency_replayed,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };

    if let Some(claim) = &pctx.idempotency_claim
        && let Ok(jcs_body) = canonicalize_jcs_string(&env)
    {
        if let Some(router) = &state.placement_router {
            let _ = router
                .complete_idempotency_tx2_cas(
                    &pctx.tenant_ctx,
                    &state.admission_control,
                    pctx.held_shared_pod_permit,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    i32::from(status.as_u16()),
                    &jcs_body,
                )
                .await;
        } else if state
            .idempotency
            .begin_commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .is_ok()
        {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                crate::idempotency::StoredReceiptOutcome::UnaryJson {
                    status_code: status.as_u16(),
                    cached_response_jcs: jcs_body,
                },
            );
        }
    }

    jcs_json_response(status, &env, &[])
}

async fn handle_personas_available(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    execute_query_view(state, pctx, "personas.available", json!({})).await
}

async fn handle_personas_activate(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let payload = pctx.parsed_body.clone();
    execute_command_route(
        state,
        pctx,
        "personas.activate",
        payload,
        Some(StatusCode::OK),
    )
    .await
}

async fn handle_effective_abilities(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    execute_query_view(state, pctx, "personas.effective_abilities", json!({})).await
}

async fn handle_list_approvals(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    execute_query_view(state, pctx, "personas.approvals", json!({})).await
}

async fn handle_approval_decide(
    State(state): State<Arc<ApiState>>,
    AxumPath(approval_id): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let mut payload = pctx.parsed_body.clone();
    if let Some(obj) = payload.as_object_mut() {
        obj.entry("approvalId".to_owned())
            .or_insert_with(|| json!(approval_id));
    } else {
        payload = json!({ "approvalId": approval_id });
    }
    execute_command_route(
        state,
        pctx,
        "personas.approvals.decide",
        payload,
        Some(StatusCode::OK),
    )
    .await
}

async fn handle_decision_explain(
    State(state): State<Arc<ApiState>>,
    AxumPath(decision_ref): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    execute_query_view(
        state,
        pctx,
        "personas.decisions.explain",
        json!({ "decisionRef": decision_ref }),
    )
    .await
}

async fn handle_clone_role(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let payload = pctx.parsed_body.clone();
    execute_command_route(state, pctx, "authz.roles.clone", payload, None).await
}

async fn handle_grant_role(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let payload = pctx.parsed_body.clone();
    execute_command_route(state, pctx, "authz.roles.grant", payload, None).await
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct FlsQueryParams {
    is_sandbox: Option<bool>,
    drilldown_sensitive: Option<bool>,
    drilldown_executive: Option<bool>,
    executive_resource_id: Option<String>,
    resource_id: Option<String>,
}

async fn handle_fls_ledger_get(
    State(state): State<Arc<ApiState>>,
    Query(params): Query<FlsQueryParams>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let mut filters = json!({
        "isSandbox": params.is_sandbox.unwrap_or(false),
        "drilldownSensitive": params.drilldown_sensitive.unwrap_or(false),
        "drilldownExecutive": params.drilldown_executive.unwrap_or(false),
        "resourceId": params.resource_id.unwrap_or_else(|| "rpt_ledger".to_owned()),
    });
    if let Some(exec_rid) = params.executive_resource_id
        && let Some(obj) = filters.as_object_mut()
    {
        obj.insert("executiveResourceId".to_owned(), Value::String(exec_rid));
    }
    execute_query_view(state, pctx, "reports.fls_ledger", filters).await
}

async fn handle_fls_ledger_post(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let filters = pctx.parsed_body.clone();
    execute_query_view(state, pctx, "reports.fls_ledger", filters).await
}

async fn handle_export_stream_get(
    State(state): State<Arc<ApiState>>,
    Query(params): Query<FlsQueryParams>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    // Δ1 Fail-closed AuditRead: SemanticQuery derives sensitivity strictly server-side from
    // returned rows and commits `authz_read_audit` in the SAME transaction BEFORE releasing the
    // first export byte! On insert or commit failure, zero bytes are streamed.
    let mut filters = json!({
        "isExport": true,
        "isSandbox": params.is_sandbox.unwrap_or(false),
        "drilldownSensitive": params.drilldown_sensitive.unwrap_or(false),
        "drilldownExecutive": params.drilldown_executive.unwrap_or(false),
        "resourceType": "export_stream",
        "resourceId": params.resource_id.unwrap_or_else(|| "exp_ledger".to_owned()),
    });
    if let Some(exec_rid) = params.executive_resource_id
        && let Some(obj) = filters.as_object_mut()
    {
        obj.insert("executiveResourceId".to_owned(), Value::String(exec_rid));
    }
    let query = QueryRequest {
        view_key: "reports.export_stream".to_owned(),
        filters,
        cursor: None,
        limit: 1000,
    };
    match state.semantic_query.execute(&pctx.tenant_ctx, query).await {
        Ok(page) => {
            let jcs = match canonicalize_jcs_string(&page.data) {
                Ok(s) => s,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        format!("export serialization failed: {e}"),
                    ));
                }
            };
            Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", crate::wire::JSON_CONTENT_TYPE)
                .body(Body::from(jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        Err(prob) => jcs_problem_response(
            &prob.with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
        ),
    }
}

async fn handle_push_unsigned_draft(
    State(state): State<Arc<ApiState>>,
    AxumPath(order_id): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let _ = current_epoch_secs(&state);
    let mut payload = pctx.parsed_body.clone();
    if let Some(obj) = payload.as_object_mut() {
        obj.entry("resourceId".to_owned())
            .or_insert_with(|| json!(order_id));
    } else {
        payload = json!({ "resourceId": order_id });
    }
    execute_command_route(
        state,
        pctx,
        "bank.draft.push_unsigned",
        payload,
        Some(StatusCode::CREATED),
    )
    .await
}
