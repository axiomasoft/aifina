use super::{ApiState, dispatch_idempotent_command};
use crate::mcp::{McpJsonRpcRequest, dispatch_versioned, stateless_handler};
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::openapi::{
    HealthResponseDto, ReadinessResponseDto, WsTicketResponseDto, build_canonical_openapi_document,
};
use crate::wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response};
use crate::ws::{WS_INTENTS_SUBPROTOCOL, handle_ws_intents_upgrade};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, State, WebSocketUpgrade};
use axum::http::{HeaderMap, Response, StatusCode, Uri};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) async fn handle_healthz() -> Response<Body> {
    jcs_json_response(
        StatusCode::OK,
        &HealthResponseDto {
            status: "ok".to_owned(),
            service: "aifina-server".to_owned(),
        },
        &[],
    )
}

pub(super) async fn handle_readyz(State(state): State<Arc<ApiState>>) -> Response<Body> {
    if state.ready_flag() && state.requires_persistent_sdk_storage() {
        if !state.verifying_keys_ready() {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "verifying keys not loaded",
                )
                .with_status(503),
            );
        }
        if !state.sdk_runtime.is_relay_coverage_ready() {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.storage.outbox_relay_unconfigured",
                    "dedicated SDK outbox relay pools missing or incomplete",
                )
                .with_status(503),
            );
        }
        if let Err(problem) = state.verify_sdk_storage_ready().await {
            return jcs_problem_response(&problem);
        }
    }
    if state.is_ready() {
        jcs_json_response(
            StatusCode::OK,
            &ReadinessResponseDto {
                ready: true,
                enable_migrations: state.config.enable_migrations,
                wasm_ready: true,
            },
            &[],
        )
    } else {
        jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "server is shutting down or not ready",
            )
            .with_status(503),
        )
    }
}

pub(super) async fn handle_openapi_json() -> Response<Body> {
    let doc = build_canonical_openapi_document();
    jcs_json_response(StatusCode::OK, &doc, &[])
}

pub(crate) async fn handle_mcp_v1(
    headers: HeaderMap,
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let req: McpJsonRpcRequest = match serde_json::from_value(pctx.parsed_body) {
        Ok(r) => r,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid JSON-RPC 2.0 MCP payload: {e}"),
            ));
        }
    };
    if let Some(resp) = crate::middleware::killswitch_guard::check_mcp_killswitch(
        &state,
        &headers,
        &req,
        &pctx.tenant_ctx,
    ) {
        return resp;
    }
    let now_secs = current_epoch_secs(&state);
    // Authentication verifies this token in preference to Bearer on /mcp/v1.
    let legacy = match stateless_handler::validate(&headers, &req, now_secs) {
        Ok(v) => v,
        Err((code, message)) => {
            return stateless_handler::rpc_error(req.id.unwrap_or(Value::Null), code, message);
        }
    };
    let call = dispatch_versioned(
        &state,
        &pctx.tenant_ctx,
        req,
        now_secs,
        crate::middleware::has_sibling_token_header(&headers),
        legacy,
        headers.get("idempotency-key").and_then(|v| v.to_str().ok()),
    );
    aifina_store_pg::with_pg_custody_context(
        pctx.tenant_ctx.clone(),
        pctx.held_shared_pod_permit,
        call,
    )
    .await
}

pub(super) async fn handle_issue_ws_ticket(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let now = current_epoch_secs(&state);
    let ctx = &pctx.tenant_ctx;
    let partner_mandate = pctx
        .partner_context
        .as_ref()
        .map(|pc| crate::ws::WsPartnerMandate {
            partner_firm_id: pc.partner_firm_id.clone(),
            staff_epoch: pc.staff_epoch,
            assignment_epoch: pc.assignment_epoch,
            engagement_epoch: pc.engagement_epoch,
            lane_role: pc.lane_role,
            assertion_expires_at_secs: pc.assertion_expires_at_secs,
        })
        .or_else(|| {
            pctx.partner_binding
                .as_ref()
                .map(|b| crate::ws::WsPartnerMandate {
                    partner_firm_id: b.partner_firm_id.clone(),
                    staff_epoch: i64::try_from(ctx.staff_epoch).unwrap_or(i64::MAX),
                    assignment_epoch: b.assignment_epoch,
                    engagement_epoch: b.engagement_epoch,
                    lane_role: b.lane_role,
                    assertion_expires_at_secs: None,
                })
        });
    match state.ws_hub.issue_ticket_with_partner(
        ctx.org_id.clone(),
        ctx.actor_id.clone(),
        ctx.session_id.clone(),
        ctx.staff_epoch,
        now,
        partner_mandate,
    ) {
        Ok((ticket, expires_at)) => {
            if let Some(ep) = pctx.distributed_epochs {
                state.ws_hub.bind_distributed_epochs(&ticket, ep);
            }
            if state
                .authz
                .evaluate_and_record_trace(ctx, "studio.package.read", &Default::default(), now)
                .is_ok_and(|(_, denial)| denial.is_none())
            {
                state.ws_hub.bind_studio(
                    &ticket,
                    ctx.tenant_id.to_string(),
                    state.is_session_sandbox(&ctx.session_id),
                );
            }
            let env = SuccessEnvelope {
                data: WsTicketResponseDto {
                    ticket,
                    expires_at_epoch_seconds: expires_at,
                    subprotocol: WS_INTENTS_SUBPROTOCOL.to_owned(),
                },
                meta: ResponseMeta {
                    request_id: ctx.correlation_id.to_string(),
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            jcs_json_response(StatusCode::CREATED, &env, &[])
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

pub(super) async fn handle_ws_intents(
    State(state): State<Arc<ApiState>>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response<Body> {
    let now = current_epoch_secs(&state);
    let state_for_epoch = Arc::clone(&state);
    let state_for_clock = Arc::clone(&state);
    let rctx = crate::ws::WsRevocationContext {
        hub: Arc::clone(&state.ws_hub),
        check_local_epoch: Arc::new(move |actor| state_for_epoch.current_staff_epoch(actor)),
        clock_fn: Arc::new(move || current_epoch_secs(&state_for_clock)),
        partner_epoch_cache: Some(Arc::clone(&state.partner_epoch_cache)),
        partner_epoch_repo: state.partner_epoch_repo.clone(),
        partner_signal_delivery_paused: Some(Arc::clone(&state.partner_signal_delivery_paused)),
        auth_epochs: Some(Arc::clone(&state.auth_epochs)),
    };
    handle_ws_intents_upgrade(&uri, &headers, ws, rctx, now).await
}

pub(super) async fn handle_org_current(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let min_wal_lsn = headers
        .get("X-Min-Wal-Lsn")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let filters = match min_wal_lsn {
        Some(lsn) => json!({ "minWalLsn": lsn }),
        None => json!({}),
    };
    let query = QueryRequest {
        view_key: "org.current".to_owned(),
        filters,
        cursor: None,
        limit: 1,
    };
    match state.semantic_query.execute(&pctx.tenant_ctx, query).await {
        Ok(page) => {
            let mut extra_headers: Vec<(&'static str, String)> = Vec::new();
            if let Some(route) = page.data.get("readRoute").and_then(Value::as_str) {
                extra_headers.push(("X-Read-Route", route.to_owned()));
            }
            if let Some(lsn) = page.data.get("walLsn").and_then(Value::as_str) {
                extra_headers.push(("X-Wal-Lsn", lsn.to_owned()));
            }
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
            jcs_json_response(StatusCode::OK, &env, &extra_headers)
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

pub(super) async fn handle_org_switch(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(state, pctx, "org.switch", StatusCode::OK, |body| {
        json!({
            "switched": true,
            "targetOrgId": body.get("orgId").or_else(|| body.get("org_id")).cloned().unwrap_or(Value::Null),
        })
    })
    .await
}

pub(super) async fn handle_post_manual_memo(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(
        state,
        pctx,
        "ledger.post_manual_memo",
        StatusCode::CREATED,
        |_| Value::Null,
    )
    .await
}

pub(super) async fn handle_red_storno(
    State(state): State<Arc<ApiState>>,
    AxumPath(entry_id): AxumPath<String>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if aifina_core::JournalEntryId::parse(&entry_id).is_err()
        || !pctx.parsed_body.is_object()
        || pctx
            .parsed_body
            .get("entryId")
            .is_some_and(|id| id.as_str() != Some(entry_id.as_str()))
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid or conflicting journal entry ID",
            )
            .with_status(422),
        );
    }
    pctx.parsed_body["entryId"] = Value::String(entry_id);
    dispatch_idempotent_command(
        state,
        pctx,
        "ledger.red_storno",
        StatusCode::CREATED,
        |_| Value::Null,
    )
    .await
}
