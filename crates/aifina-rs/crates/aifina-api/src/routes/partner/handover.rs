//! 1-Click Non-Blocking `Client Handover` route (`POST /api/v1/partner/clients/{clientOrgId}/handover`).

use std::sync::Arc;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{ClientHandoverSaga, HandoverRequest};
use aifina_ports::CommandEnvelope;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Router, body::Body};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::json;

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

pub(super) fn handover_router() -> Router<Arc<ApiState>> {
    Router::new().route(
        "/api/v1/partner/clients/{clientOrgId}/handover",
        post(handle_client_handover),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoverHttpBody {
    #[serde(default)]
    is_verified_eio: bool,
}

async fn handle_client_handover(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Path(client_org_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot execute Client Handover",
            )
            .with_status(403),
        );
    }

    let parsed: HandoverHttpBody = if body.is_empty() {
        HandoverHttpBody {
            is_verified_eio: false,
        }
    } else {
        let parsed_val = match parse_json_body_strict(&body) {
            Ok(v) => v,
            Err(prob) => return jcs_problem_response(&prob),
        };
        match serde_json::from_value(parsed_val) {
            Ok(v) => v,
            Err(e) => {
                return jcs_problem_response(&ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid handover payload: {e}"),
                ));
            }
        }
    };

    let Some(ref handover_repo) = state.partner_handover_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner handover repository not configured".to_owned())
                .to_problem_details(),
        );
    };
    let Some(ref axlic_issuer) = state.axlic_issuer else {
        return jcs_problem_response(
            &PartnerError::Backend("AxlicIssuerService not configured for handover".to_owned())
                .to_problem_details(),
        );
    };
    let Some(ref snapshot_provider) = state.partner_handover_snapshot_provider else {
        return jcs_problem_response(
            &PartnerError::Backend(
                "handover Tariffler snapshot provider not configured".to_owned(),
            )
            .to_problem_details(),
        );
    };

    let idemp_key = headers
        .get("Idempotency-Key")
        .or_else(|| headers.get("idempotency-key"))
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned());

    let is_owner_or_ceo = matches!(
        pctx.tenant_ctx.active_role_id.as_str(),
        "owner" | "builtin.owner" | "OWNER" | "CEO" | "OWNER_CEO"
    );

    // Record command through CommandBus for audit/receipt parity.
    let _receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(
            &pctx.tenant_ctx,
            CommandEnvelope {
                command_key: "partner.client.handover".to_owned(),
                idempotency_key: format!("{idemp_key}:cmd"),
                payload: json!({
                    "clientOrgId": client_org_id,
                    "isVerifiedEio": parsed.is_verified_eio,
                }),
            },
        ),
    )
    .await
    {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let saga = ClientHandoverSaga::new(
        Arc::clone(handover_repo),
        Arc::clone(axlic_issuer),
        Arc::clone(snapshot_provider),
    );
    let now_secs = jiff::Timestamp::now().as_second();
    let req = HandoverRequest {
        org_id: client_org_id,
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        is_verified_eio: parsed.is_verified_eio,
        is_owner_or_ceo,
        idempotency_key: idemp_key,
        now_secs,
    };
    match saga.execute(&req).await {
        Ok(res) => jcs_json_response(StatusCode::OK, &res, &[]),
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}
