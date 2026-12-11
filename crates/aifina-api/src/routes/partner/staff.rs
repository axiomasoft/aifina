//! Partner staff instant revocation, context-switch assertion issuance, and SOD-08 tax hygiene guard.

use std::collections::BTreeSet;
use std::sync::Arc;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_partners::assertion::{MAX_ASSERTION_TTL_SECS, PartnerContextAssertion};
use aifina_partners::conveyor::{ConveyorAction, ConveyorRole};
use aifina_partners::staff_epoch_revoker::{PartnerEpochRepository, StaffEpochRevoker};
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
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

pub(super) fn staff_router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/partner/staff/{staffId}/revoke-instant",
            post(handle_revoke_staff_instant),
        )
        .route(
            "/api/v1/partner/assertions/issue",
            post(handle_issue_partner_assertion),
        )
        .route(
            "/api/v1/partner/tax/batch-sign",
            post(handle_partner_tax_batch_sign),
        )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeStaffRequest {
    partner_firm_id: String,
    #[serde(default = "default_revoke_reason")]
    reason: String,
}

fn default_revoke_reason() -> String {
    "INSTANT_REVOKE".to_owned()
}

async fn handle_revoke_staff_instant(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Path(staff_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot execute instant partner staff revocation",
            )
            .with_status(403),
        );
    }

    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let req: RevokeStaffRequest = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid revoke-instant payload: {e}"),
            ));
        }
    };

    let Some(ref epoch_repo) = state.partner_epoch_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner epoch repository not configured".to_owned())
                .to_problem_details(),
        );
    };

    // Enforce firm-level authority BEFORE CommandBus dispatch: only the active owner of
    // `req.partner_firm_id` may execute instant revocation for staff in that firm.
    match epoch_repo
        .verify_firm_owner(&req.partner_firm_id, pctx.tenant_ctx.actor_id.as_str())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!(
                        "actor `{}` is not the authorized owner of partner firm `{}`",
                        pctx.tenant_ctx.actor_id, req.partner_firm_id
                    ),
                )
                .with_status(403),
            );
        }
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    }

    let idemp_key = extract_idempotency_key(&headers);
    // Record command receipt through CommandBus for audit/idempotency parity.
    let _receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(
            &pctx.tenant_ctx,
            CommandEnvelope {
                command_key: "partner.staff.revoke_instant".to_owned(),
                idempotency_key: format!("{idemp_key}:cmd"),
                payload: json!({
                    "partnerFirmId": req.partner_firm_id,
                    "staffId": staff_id,
                    "reason": req.reason,
                }),
            },
        ),
    )
    .await
    {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let revoker = StaffEpochRevoker::new(
        Arc::clone(epoch_repo),
        Arc::clone(&state.partner_epoch_cache),
    );
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let rec = match revoker
        .revoke_instant(
            &req.partner_firm_id,
            &staff_id,
            pctx.tenant_ctx.actor_id.as_str(),
            &req.reason,
            now_ms,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };

    if let Ok(actor_id) = aifina_core::ActorId::parse(&rec.staff_identity_id) {
        let ep_u64 = u64::try_from(rec.new_staff_epoch.max(1)).unwrap_or(1);
        state.bump_staff_epoch(&actor_id);
        state.ws_hub.bump_staff_epoch(&actor_id, ep_u64);
    }
    state.ws_hub.notify_partner_invalidation();

    jcs_json_response(StatusCode::OK, &rec, &[])
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueAssertionRequest {
    partner_firm_id: String,
    target_org_id: String,
    lane_role: ConveyorRole,
    #[serde(default = "default_ttl")]
    ttl_seconds: i64,
    mchd_guid: Option<String>,
}

fn default_ttl() -> i64 {
    MAX_ASSERTION_TTL_SECS
}

async fn handle_issue_partner_assertion(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    body: Bytes,
) -> Response<Body> {
    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let req: IssueAssertionRequest = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid assertion issue payload: {e}"),
            ));
        }
    };
    let Some(ref signer) = state.partner_assertion_signer else {
        return jcs_problem_response(
            &PartnerError::Backend("partner assertion signer not configured".to_owned())
                .to_problem_details(),
        );
    };
    let Some(ref epoch_repo) = state.partner_epoch_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner epoch repository not configured".to_owned())
                .to_problem_details(),
        );
    };

    let live = match epoch_repo
        .get_live_epochs(
            &req.partner_firm_id,
            pctx.tenant_ctx.actor_id.as_str(),
            &req.target_org_id,
        )
        .await
    {
        Ok(Some(l)) => l,
        Ok(None) => {
            return jcs_problem_response(
                &PartnerError::Revoked("no active partner binding for target org".to_owned())
                    .to_problem_details(),
            );
        }
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };

    if let Err(e) = live.validate_against(
        live.staff_epoch,
        live.assignment_epoch,
        live.engagement_epoch,
        Some(req.lane_role),
    ) {
        return jcs_problem_response(&e.to_problem_details());
    }

    let now_secs = current_epoch_secs(&state);
    let now_ms = jiff::Timestamp::now().as_millisecond();
    state
        .partner_epoch_cache
        .record_live_observation(&live, now_ms);
    let ttl = req.ttl_seconds.clamp(1, MAX_ASSERTION_TTL_SECS);
    let assertion = PartnerContextAssertion {
        partner_firm_id: req.partner_firm_id,
        staff_id: live.staff_id,
        staff_identity_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        staff_epoch: live.staff_epoch,
        assignment_epoch: live.assignment_epoch,
        engagement_epoch: live.engagement_epoch,
        target_org_id: req.target_org_id,
        lane_role: req.lane_role,
        mchd_guid: req.mchd_guid,
        issued_at: now_secs,
        expires_at: now_secs.saturating_add(ttl),
    };
    match signer.sign(assertion) {
        Ok(signed) => jcs_json_response(StatusCode::OK, &signed, &[]),
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaxBatchSignItem {
    org_id: String,
    inn: String,
    mchd_guid: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaxBatchSignRequest {
    items: Vec<TaxBatchSignItem>,
}

async fn handle_partner_tax_batch_sign(
    State(_state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    body: Bytes,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot sign statutory tax declarations",
            )
            .with_status(403),
        );
    }
    if let Some(lane) = pctx.partner_context.as_ref().and_then(|p| p.lane_role)
        && let Err(e) = lane.authorize_action(ConveyorAction::ReviewTaxPackage)
    {
        return jcs_problem_response(&e.to_problem_details());
    }

    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let req: TaxBatchSignRequest = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid tax batch-sign payload: {e}"),
            ));
        }
    };
    if req.items.is_empty() {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "tax batch-sign items must not be empty",
        ));
    }

    // SOD-08 (`sod.tax_hygiene.no_batch_cross_inn_sign`): reject any batch spanning >1 INN or >1 OrgId.
    let distinct_inns: BTreeSet<&str> = req.items.iter().map(|i| i.inn.trim()).collect();
    let distinct_orgs: BTreeSet<&str> = req.items.iter().map(|i| i.org_id.trim()).collect();
    if distinct_inns.len() > 1 || distinct_orgs.len() > 1 {
        return jcs_problem_response(
            &PartnerError::TaxHygieneCrossInnBan(
                "sod.tax_hygiene.no_batch_cross_inn_sign: batch signing declarations across multiple INNs or organizations is strictly forbidden under Art. 86 NK RF".to_owned(),
            )
            .to_problem_details(),
        );
    }

    // Require MChD 003 binding & HumanActorProof before TaxSubmissionPort handoff.
    if req.items.iter().any(|i| {
        i.mchd_guid
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    }) {
        return jcs_problem_response(
            &aifina_core::problem_from_code(
                "aifina.auth.mchd_required",
                "tax declaration signing requires active MChD 003 mchd_guid",
            )
            .with_status(403),
        );
    }

    let Some(ref _proof) = pctx.human_actor_proof else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.dual_control_required",
                "HumanActorProof is required before TaxSubmissionPort execution",
            )
            .with_status(403),
        );
    };

    jcs_json_response(
        StatusCode::OK,
        &json!({
            "accepted": true,
            "count": req.items.len(),
            "sod08Rule": "sod.tax_hygiene.no_batch_cross_inn_sign",
        }),
        &[],
    )
}

fn extract_idempotency_key(headers: &HeaderMap) -> String {
    headers
        .get("Idempotency-Key")
        .or_else(|| headers.get("idempotency-key"))
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned())
}
