//! HTTP endpoints exposing the dogfooded `aifina-sdk` module, navigation, and UI slot registries.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Router, body::Body};
use aifina_sdk::erp_sdk_ports::{InboxClaimVerdict, InboxPort};
use erp_sdk_authz::PolicySnapshotProvider;
use sha2::{Digest, Sha256};

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/sdk/modules", get(list_modules))
        .route("/api/v1/sdk/metadata", get(get_metadata))
        .route("/api/v1/sdk/ui/navigation", get(get_navigation))
        .route("/api/v1/sdk/ui/slots/{slot_id}", get(get_slot))
        .route(
            "/api/v1/sdk/webhooks/{module_id}/{hook_key}",
            post(handle_inbound_webhook),
        )
}

async fn get_metadata(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    jcs_json_response(StatusCode::OK, &snapshot, &[])
}

async fn list_modules(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let payload = serde_json::json!({
        "modules": s.sdk_runtime.host.health_report(),
        "services": s.sdk_runtime.host.services().diagnostics(),
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_navigation(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let nav = s
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(&ctx.tenant_ctx, &snapshot);
    jcs_json_response(StatusCode::OK, &nav, &[])
}

async fn get_slot(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(slot_id): Path<String>,
) -> Response<Body> {
    if let Err(err) = aifina_core::ui_ext::validate_slot_id(&slot_id) {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", err.detail)
                .with_status(400),
        );
    }
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let contributions =
        s.sdk_runtime
            .host
            .ui_registry()
            .resolve_slot(&slot_id, &ctx.tenant_ctx, &snapshot);
    let payload = serde_json::json!({
        "slotId": slot_id,
        "contributions": contributions,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn handle_inbound_webhook(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((module_id, hook_key)): Path<(String, String)>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response<Body> {
    let Some(handler) = s
        .sdk_runtime
        .host
        .inbound_webhook_handler(&module_id, &hook_key)
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("webhook handler `{module_id}:{hook_key}` not registered"),
            )
            .with_status(404),
        );
    };

    let Some(secret) = s.sdk_runtime.webhook_secret(&module_id, &hook_key) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.invalid_signature",
                "webhook signing secret not configured",
            )
            .with_status(401),
        );
    };

    let sig_hex = headers
        .get("x-aifina-webhook-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !crate::sdk_ecosystem_adapters::verify_webhook_hmac_sha256(&secret, &raw_body, sig_hex) {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.invalid_signature",
                "invalid webhook HMAC-SHA256 signature",
            )
            .with_status(401),
        );
    }

    let delivery_id = headers
        .get("x-aifina-delivery-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(delivery_id) = delivery_id else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing x-aifina-delivery-id header",
            )
            .with_status(400),
        );
    };

    let subscriber_key = format!("webhook:{module_id}:{hook_key}");
    let event_id = aifina_core::EventId::generate();
    let payload_sha256 = hex::encode(Sha256::digest(&raw_body));
    let verdict = match s
        .sdk_runtime
        .inbox
        .claim_once(
            &ctx.tenant_ctx,
            &subscriber_key,
            delivery_id,
            &event_id,
            &payload_sha256,
        )
        .await
    {
        Ok(v) => v,
        Err(err) => return jcs_problem_response(&err),
    };
    match verdict {
        InboxClaimVerdict::DuplicateCompleted | InboxClaimVerdict::DuplicateInProgress => {
            let receipt = aifina_sdk::aifina_sdk_domain::InboundWebhookReceipt {
                delivery_id: delivery_id.to_owned(),
                deduplicated: true,
                response: serde_json::Value::Null,
            };
            return jcs_json_response(StatusCode::OK, &receipt, &[]);
        }
        InboxClaimVerdict::PayloadConflict => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "webhook delivery_id reused with different payload",
                )
                .with_status(409),
            );
        }
        InboxClaimVerdict::Admitted => {}
    }

    let req = aifina_sdk::aifina_sdk_domain::InboundWebhookRequest {
        module_id,
        hook_key,
        delivery_id: delivery_id.to_owned(),
        raw_body: raw_body.to_vec(),
        signature_hex: sig_hex.to_owned(),
    };
    match handler.handle(&ctx.tenant_ctx, &req).await {
        Ok(response) => {
            let _ = s
                .sdk_runtime
                .inbox
                .mark_processed(&ctx.tenant_ctx, &subscriber_key, delivery_id)
                .await;
            let receipt = aifina_sdk::aifina_sdk_domain::InboundWebhookReceipt {
                delivery_id: delivery_id.to_owned(),
                deduplicated: false,
                response,
            };
            jcs_json_response(StatusCode::OK, &receipt, &[])
        }
        Err(err) => jcs_problem_response(&err),
    }
}
