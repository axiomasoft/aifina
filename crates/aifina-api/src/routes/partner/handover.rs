//! 1-Click Non-Blocking `Client Handover` route (`POST /api/v1/partner/clients/{clientOrgId}/handover`).
//!
//! Security boundary (§3.5 / §6.4 / §6.6):
//! - Caller MUST be a `Human` (`ActorKind::Human`) with verified `HumanActorProof`.
//! - `client_org_id` MUST equal the authenticated `pctx.tenant_ctx.org_id` (zero cross-tenant takeover).
//! - Partner staff sessions/assertions are STRICTLY forbidden from executing handover.
//! - Owner + EGRUL EIO verification is resolved strictly server-side from Control Plane
//!   (`cp_tenant_account.owner_identity_id` + `cp_org_eio_verification.egrul_verified`) BEFORE
//!   `CommandBus` dispatch; client JSON flags (`isVerifiedEio`) are ignored.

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
use serde_json::json;

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

pub(super) fn handover_router() -> Router<Arc<ApiState>> {
    Router::new().route(
        "/api/v1/partner/clients/{clientOrgId}/handover",
        post(handle_client_handover),
    )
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

    // Strict tenant boundary: caller may ONLY hand over their own authenticated organization.
    if client_org_id != pctx.tenant_ctx.org_id.as_str() {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(format!(
                "cross-tenant handover forbidden: path org `{client_org_id}` != authenticated org `{}`",
                pctx.tenant_ctx.org_id
            ))
            .to_problem_details(),
        );
    }

    // Outsourcer partner staff may NEVER initiate a client handover.
    if pctx.partner_context.is_some() || pctx.partner_binding.is_some() {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(
                "partner staff sessions cannot initiate Client Handover; client Owner/CEO required"
                    .to_owned(),
            )
            .to_problem_details(),
        );
    }

    let is_owner_or_ceo = matches!(
        pctx.tenant_ctx.active_role_id.as_str(),
        "owner" | "builtin.owner" | "OWNER" | "CEO" | "OWNER_CEO"
    );
    if !is_owner_or_ceo {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(
                "only verified Client Owner / CEO persona may initiate Client Handover".to_owned(),
            )
            .to_problem_details(),
        );
    }

    // Validate optional JSON syntax (ignoring any client-supplied `isVerifiedEio` field!).
    if !body.is_empty()
        && let Err(prob) = parse_json_body_strict(&body)
    {
        return jcs_problem_response(&prob);
    }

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

    // Server-authoritative Control Plane verification of `cp_tenant_account.owner_identity_id`
    // AND `cp_org_eio_verification.egrul_verified = TRUE` BEFORE dispatching to `CommandBus`.
    match handover_repo
        .verify_owner_and_eio(&client_org_id, pctx.tenant_ctx.actor_id.as_str())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return jcs_problem_response(
                &PartnerError::HandoverRejected(
                    "caller is not the authoritative Control Plane org owner with EGRUL-verified EIO"
                        .to_owned(),
                )
                .to_problem_details(),
            );
        }
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    }

    let idemp_key = headers
        .get("Idempotency-Key")
        .or_else(|| headers.get("idempotency-key"))
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned());

    // Record command through CommandBus (`partner.client.handover` -> `partner.engagement.handover`).
    let _receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(
            &pctx.tenant_ctx,
            CommandEnvelope {
                command_key: "partner.client.handover".to_owned(),
                idempotency_key: format!("{idemp_key}:cmd"),
                payload: json!({
                    "clientOrgId": client_org_id,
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
    let now_secs = current_epoch_secs(&state);
    let req = HandoverRequest {
        org_id: client_org_id,
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        is_verified_eio: true,
        is_owner_or_ceo: true,
        idempotency_key: idemp_key,
        now_secs,
    };
    match saga.execute(&req).await {
        Ok(res) => {
            let now_ms = jiff::Timestamp::now().as_millisecond();
            state.partner_epoch_cache.apply_handover(
                &res.partner_firm_id,
                &res.org_id,
                res.new_engagement_epoch,
                now_ms,
            );
            state.ws_hub.notify_partner_invalidation();
            jcs_json_response(StatusCode::OK, &res, &[])
        }
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}
