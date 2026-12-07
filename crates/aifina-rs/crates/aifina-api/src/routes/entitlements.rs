//! Entitlement diagnostics (`GET /api/v1/org/entitlements`) and signed `.axlic` activation
//! (`POST /api/v1/org/entitlements/activate-axlic`) routes (`ai_forbidden = true`, `HumanActorProof`).

use std::sync::Arc;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails};
use aifina_ports::{CommandEnvelope, EntitlementMode};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Router, body::Body};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

/// Mounts `/api/v1/org/entitlements` routes onto `aifina-api` router.
pub fn entitlements_router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/org/entitlements", get(handle_get_entitlements))
        .route(
            "/api/v1/org/entitlements/activate-axlic",
            post(handle_activate_axlic),
        )
}

async fn handle_get_entitlements(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if let Some(ref store) = state.entitlement_store {
        let now_secs = jiff::Timestamp::now().as_second();
        match store.diagnose_for_org(&pctx.tenant_ctx, now_secs).await {
            Ok(diag) => return jcs_json_response(StatusCode::OK, &diag, &[]),
            Err(prob) => return jcs_problem_response(&prob),
        }
    }
    let mode = state.entitlement_mode_for(&pctx.tenant_ctx.org_id);
    let fallback = json!({
        "orgId": pctx.tenant_ctx.org_id.as_str(),
        "planeAState": if mode == EntitlementMode::Active { "VALID" } else { "READ_ONLY_EXPIRED" },
        "mode": mode,
        "reasonCode": "IN_MEMORY_UNIT_STATE",
    });
    jcs_json_response(StatusCode::OK, &fallback, &[])
}

async fn handle_activate_axlic(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot activate or override .axlic license envelopes",
            )
            .with_status(403),
        );
    }

    let parsed: Value = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let idemp_key = headers
        .get("Idempotency-Key")
        .or_else(|| headers.get("idempotency-key"))
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned());

    let receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(
            &pctx.tenant_ctx,
            CommandEnvelope {
                command_key: "lic.envelope.override".to_owned(),
                idempotency_key: idemp_key,
                payload: parsed,
            },
        ),
    )
    .await
    {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let payload = json!({
        "cmdReceiptId": receipt.cmd_receipt_id.as_str(),
        "idempotentNoop": receipt.idempotency_replayed,
        "entitlement": receipt.data,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}
