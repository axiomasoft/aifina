//! 1-Click Non-Blocking `Client Handover` route (`POST /api/v1/partner/clients/{clientOrgId}/handover`).
//!
//! Security boundary (§3.5 / §6.4 / §6.6 / I38):
//! - Caller MUST be a `Human` (`ActorKind::Human`) with verified `HumanActorProof`.
//! - `client_org_id` MUST equal the authenticated `pctx.tenant_ctx.org_id` (zero cross-tenant takeover).
//! - Partner staff sessions/assertions are STRICTLY forbidden from executing handover.
//! - Personal owner confirmation (`confirmedByOwner = true`, `intent = "TERMINATE_PARTNER_HANDOVER"`)
//!   and optional engagement binding (`expectedPartnerFirmId`, `expectedGrantId`,
//!   `expectedEngagementEpoch`) are validated BEFORE `CommandBus` dispatch; client `isVerifiedEio`
//!   flags are always ignored in favor of authoritative Control Plane verification.
//! - Missing dependencies fail closed with `503` naming `unavailableStep`, `phase: "before_dispatch"`,
//!   and no SLA promise when no support channel is configured.

use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Router, body::Body};
use bytes::Bytes;
use aifina_core::{ActorKind, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{ClientHandoverSaga, HandoverRequest};
use aifina_ports::{BoxFuture, CommandEnvelope};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

#[cfg(test)]
#[path = "handover_tests.rs"]
mod tests;

/// Required explicit intent string for terminating a partner engagement.
pub const HANDOVER_INTENT: &str = "TERMINATE_PARTNER_HANDOVER";

/// Owner confirmation payload bound to the viewed partner engagement.
/// Note: any client-supplied `isVerifiedEio` is intentionally ignored.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HandoverConfirmationInput {
    #[serde(default)]
    pub confirmed_by_owner: bool,
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default)]
    pub expected_partner_firm_id: Option<String>,
    #[serde(default)]
    pub expected_grant_id: Option<String>,
    #[serde(default)]
    pub expected_engagement_epoch: Option<i64>,
}

/// Server-observed active engagement snapshot used to detect drift between preview and confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveEngagementBinding {
    pub partner_firm_id: String,
    pub grant_id: String,
    pub engagement_epoch: i64,
}

/// Runtime switches for handover pause/rollback and support channel reporting.
#[derive(Debug, Clone, Default)]
pub(crate) struct HandoverRuntimeFlags {
    pub paused: bool,
    pub support_channel: Option<String>,
}

impl HandoverRuntimeFlags {
    pub(crate) fn from_env() -> Self {
        Self {
            paused: std::env::var("AIFINA_HANDOVER_PAUSED").is_ok_and(|v| v == "1" || v == "true"),
            support_channel: std::env::var("AIFINA_SUPPORT_CHANNEL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
        }
    }
}

/// Server-authoritative Control Plane read checks required before `CommandBus` dispatch.
pub(crate) trait HandoverControlPlane: Send + Sync {
    fn verify_owner_and_eio<'a>(
        &'a self,
        org_id: &'a str,
        actor_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, PartnerError>>;

    fn active_engagement_binding<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<ActiveEngagementBinding>, PartnerError>>;
}

impl HandoverControlPlane for aifina_store_pg::PgPartnerHandoverRepository {
    fn verify_owner_and_eio<'a>(
        &'a self,
        org_id: &'a str,
        actor_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, PartnerError>> {
        Box::pin(Self::verify_owner_and_eio(self, org_id, actor_id))
    }

    fn active_engagement_binding<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<ActiveEngagementBinding>, PartnerError>> {
        Box::pin(async move {
            Ok(Self::active_engagement_binding(self, org_id)
                .await?
                .map(|row| ActiveEngagementBinding {
                    partner_firm_id: row.partner_firm_id,
                    grant_id: row.grant_id,
                    engagement_epoch: row.engagement_epoch,
                }))
        })
    }
}

/// Control Plane max engagement epoch lookup used to guard against concurrent handover races.
pub(crate) trait EngagementEpochLookup: Send + Sync {
    fn live_max_engagement_epoch<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<i64>, PartnerError>>;
}

impl EngagementEpochLookup for aifina_store_pg::PgPartnerEpochRepository {
    fn live_max_engagement_epoch<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<i64>, PartnerError>> {
        Box::pin(Self::live_max_engagement_epoch(self, org_id))
    }
}

pub(super) fn handover_router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/partner/clients/{clientOrgId}/handover",
            post(handle_client_handover),
        )
        .merge(super::handover_status::handover_status_router())
}

pub(crate) fn json_problem(status: StatusCode, body: &Value) -> Response<Body> {
    let bytes = aifina_core::canonicalize_jcs_bytes(body)
        .unwrap_or_else(|_| serde_json::to_vec(body).unwrap_or_default());
    Response::builder()
        .status(status)
        .header("content-type", "application/problem+json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

pub(crate) fn unavailable_response(
    code: &str,
    unavailable_step: &str,
    support_channel: Option<&str>,
    detail: &str,
) -> (StatusCode, Value) {
    let notice = if support_channel.is_some() {
        "support_channel_available"
    } else {
        "support_unavailable_no_sla"
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "type": format!("https://axiomasoft.dev/problems/{code}"),
            "title": "Service Unavailable",
            "status": 503,
            "code": code,
            "detail": detail,
            "phase": "before_dispatch",
            "commandDispatched": false,
            "unavailableStep": unavailable_step,
            "supportChannel": support_channel,
            "serviceNotice": notice
        }),
    )
}

pub(crate) fn post_dispatch_failure(
    prob: &ProblemDetails,
    idempotency_key: &str,
) -> (StatusCode, Value) {
    let status = StatusCode::from_u16(prob.status).unwrap_or(StatusCode::BAD_GATEWAY);
    (
        status,
        json!({
            "type": prob.problem_type,
            "title": prob.title,
            "status": prob.status,
            "code": prob.code,
            "detail": prob.detail,
            "phase": "after_dispatch",
            "commandDispatched": true,
            "lastConfirmedStep": "command_receipt_registered",
            "idempotencyKey": idempotency_key
        }),
    )
}

/// Validates personal owner confirmation and optional engagement binding before dispatch.
pub(crate) fn validate_confirmation_and_binding(
    body: &[u8],
    active: Option<&ActiveEngagementBinding>,
) -> Result<HandoverConfirmationInput, ProblemDetails> {
    if body.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.partner.handover_confirmation_required",
            "explicit owner confirmation body is required before handover",
        )
        .with_status(403));
    }
    let parsed_val = parse_json_body_strict(body)?;
    let input: HandoverConfirmationInput = serde_json::from_value(parsed_val).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid handover confirmation payload: {e}"),
        )
        .with_status(400)
    })?;
    if !input.confirmed_by_owner {
        return Err(ProblemDetails::from_code(
            "aifina.partner.handover_confirmation_required",
            "owner must explicitly confirm partner handover (confirmedByOwner=true)",
        )
        .with_status(403));
    }
    if let Some(ref intent) = input.intent
        && intent != HANDOVER_INTENT
    {
        return Err(ProblemDetails::from_code(
            "aifina.partner.handover_invalid_intent",
            format!("unexpected handover intent `{intent}`; expected `{HANDOVER_INTENT}`"),
        )
        .with_status(400));
    }
    if let Some(current) = active {
        if let Some(ref firm) = input.expected_partner_firm_id
            && firm != &current.partner_firm_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.partner.handover_binding_stale",
                "partner firm changed between preview and confirmation; review again",
            )
            .with_status(409));
        }
        if let Some(ref grant) = input.expected_grant_id
            && grant != &current.grant_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.partner.handover_binding_stale",
                "partner grant changed between preview and confirmation; review again",
            )
            .with_status(409));
        }
        if let Some(epoch) = input.expected_engagement_epoch
            && epoch != current.engagement_epoch
        {
            return Err(ProblemDetails::from_code(
                "aifina.partner.handover_binding_stale",
                "engagement epoch changed between preview and confirmation; review again",
            )
            .with_status(409));
        }
    }
    Ok(input)
}

async fn handle_client_handover(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Path(client_org_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let flags = HandoverRuntimeFlags::from_env();
    let cp = state
        .partner_handover_repo
        .as_deref()
        .map(|r| r as &dyn HandoverControlPlane);
    let epoch_lookup = state
        .partner_epoch_repo
        .as_deref()
        .map(|r| r as &dyn EngagementEpochLookup);
    let confirmation = match run_pre_dispatch_checks(
        &state,
        &pctx,
        &client_org_id,
        &body,
        cp,
        epoch_lookup,
        &flags,
    )
    .await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let Some(ref handover_repo) = state.partner_handover_repo else {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "handover_repository",
            flags.support_channel.as_deref(),
            "partner handover repository not configured",
        );
        return json_problem(st, &val);
    };
    let Some(ref axlic_issuer) = state.axlic_issuer else {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "axlic_issuer",
            flags.support_channel.as_deref(),
            "AxlicIssuerService not configured for handover",
        );
        return json_problem(st, &val);
    };
    let Some(ref snapshot_provider) = state.partner_handover_snapshot_provider else {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "entitlement_snapshot",
            flags.support_channel.as_deref(),
            "handover Tariffler snapshot provider not configured",
        );
        return json_problem(st, &val);
    };

    let idemp_key = crate::idempotency::key_or_receipt(&headers);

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
                    "intent": confirmation.intent.as_deref().unwrap_or(HANDOVER_INTENT),
                    "expectedPartnerFirmId": confirmation.expected_partner_firm_id,
                    "expectedGrantId": confirmation.expected_grant_id,
                    "expectedEngagementEpoch": confirmation.expected_engagement_epoch,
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
        idempotency_key: idemp_key.clone(),
        now_secs,
    };
    let binding = aifina_store_pg::HandoverIntentBinding {
        expected_partner_firm_id: confirmation.expected_partner_firm_id,
        expected_grant_id: confirmation.expected_grant_id,
        expected_engagement_epoch: confirmation.expected_engagement_epoch,
        intent: Some(
            confirmation
                .intent
                .unwrap_or_else(|| HANDOVER_INTENT.to_owned()),
        ),
    };
    match aifina_store_pg::with_handover_binding(binding, saga.execute(&req)).await {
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
        Err(e) => {
            let (st, val) = post_dispatch_failure(&e.to_problem_details(), &idemp_key);
            json_problem(st, &val)
        }
    }
}

pub(crate) async fn run_pre_dispatch_checks(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    client_org_id: &str,
    body: &Bytes,
    cp: Option<&dyn HandoverControlPlane>,
    epoch_lookup: Option<&dyn EngagementEpochLookup>,
    flags: &HandoverRuntimeFlags,
) -> Result<HandoverConfirmationInput, Response<Body>> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return Err(jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot execute Client Handover",
            )
            .with_status(403),
        ));
    }

    // Strict tenant boundary: caller may ONLY hand over their own authenticated organization.
    if client_org_id != pctx.tenant_ctx.org_id.as_str() {
        return Err(jcs_problem_response(
            &PartnerError::HandoverRejected(format!(
                "cross-tenant handover forbidden: path org `{client_org_id}` != authenticated org `{}`",
                pctx.tenant_ctx.org_id
            ))
            .to_problem_details(),
        ));
    }

    // Outsourcer partner staff may NEVER initiate a client handover.
    if pctx.partner_context.is_some() || pctx.partner_binding.is_some() {
        return Err(jcs_problem_response(
            &PartnerError::HandoverRejected(
                "partner staff sessions cannot initiate Client Handover; client Owner/CEO required"
                    .to_owned(),
            )
            .to_problem_details(),
        ));
    }

    let is_owner_or_ceo = matches!(
        pctx.tenant_ctx.active_role_id.as_str(),
        "owner" | "builtin.owner" | "OWNER" | "CEO" | "OWNER_CEO"
    );
    if !is_owner_or_ceo {
        return Err(jcs_problem_response(
            &PartnerError::HandoverRejected(
                "only verified Client Owner / CEO persona may initiate Client Handover".to_owned(),
            )
            .to_problem_details(),
        ));
    }

    if pctx.human_actor_proof.is_none() {
        return Err(jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.human_confirmation_required",
                "verified HumanActorProof is required before Client Handover",
            )
            .with_status(403),
        ));
    }

    let support = flags.support_channel.as_deref();

    // Rollback kill-switch blocks starting NEW handovers while preserving receipt/support checks.
    if flags.paused {
        let (st, val) = unavailable_response(
            "aifina.partner.handover_paused",
            "handover_paused",
            support,
            "new partner handovers are temporarily paused; inspect existing receipts or support",
        );
        return Err(json_problem(st, &val));
    }

    // First-pass validation of explicit personal confirmation (ignoring any client `isVerifiedEio`).
    let confirmation =
        validate_confirmation_and_binding(body, None).map_err(|p| jcs_problem_response(&p))?;

    let Some(handover_cp) = cp else {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "handover_repository",
            support,
            "partner handover repository not configured",
        );
        return Err(json_problem(st, &val));
    };
    if state.axlic_issuer.is_none() {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "axlic_issuer",
            support,
            "AxlicIssuerService not configured for handover",
        );
        return Err(json_problem(st, &val));
    }
    if state.partner_handover_snapshot_provider.is_none() {
        let (st, val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "entitlement_snapshot",
            support,
            "handover Tariffler snapshot provider not configured",
        );
        return Err(json_problem(st, &val));
    }

    // Server-authoritative Control Plane verification of `cp_tenant_account.owner_identity_id`
    // AND `cp_org_eio_verification.egrul_verified = TRUE` BEFORE dispatching to `CommandBus`.
    match handover_cp
        .verify_owner_and_eio(client_org_id, pctx.tenant_ctx.actor_id.as_str())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(jcs_problem_response(
                &PartnerError::HandoverRejected(
                    "caller is not the authoritative Control Plane org owner with EGRUL-verified EIO"
                        .to_owned(),
                )
                .to_problem_details(),
            ));
        }
        Err(e) => return Err(jcs_problem_response(&e.to_problem_details())),
    }

    // Live active engagement binding check (partner firm, grant id, engagement epoch) BEFORE dispatch.
    let active_binding = handover_cp
        .active_engagement_binding(client_org_id)
        .await
        .map_err(|e| jcs_problem_response(&e.to_problem_details()))?;
    let has_binding_pin = confirmation.expected_partner_firm_id.is_some()
        || confirmation.expected_grant_id.is_some()
        || confirmation.expected_engagement_epoch.is_some();
    let confirmation = match active_binding.as_ref() {
        Some(active) => validate_confirmation_and_binding(body, Some(active))
            .map_err(|p| jcs_problem_response(&p))?,
        None if has_binding_pin => {
            return Err(jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.partner.handover_binding_stale",
                    "no active partner engagement found for confirmation; review again",
                )
                .with_status(409),
            ));
        }
        None => confirmation,
    };

    // Fail-closed live max engagement-epoch check BEFORE CommandBus dispatch when caller pins an epoch.
    if let Some(expected_epoch) = confirmation.expected_engagement_epoch {
        let Some(epoch_repo) = epoch_lookup else {
            let (st, val) = unavailable_response(
                "aifina.partner.service_unavailable",
                "engagement_epoch_repository",
                support,
                "partner engagement epoch repository not configured",
            );
            return Err(json_problem(st, &val));
        };
        match epoch_repo.live_max_engagement_epoch(client_org_id).await {
            Ok(Some(actual_epoch)) if actual_epoch != expected_epoch => {
                return Err(jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.partner.handover_binding_stale",
                        format!(
                            "engagement epoch changed from {expected_epoch} to {actual_epoch}; review again"
                        ),
                    )
                    .with_status(409),
                ));
            }
            Ok(None) => {
                return Err(jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.partner.handover_binding_stale",
                        "no active partner engagement found for confirmation; review again",
                    )
                    .with_status(409),
                ));
            }
            Ok(Some(_)) => {}
            Err(e) => return Err(jcs_problem_response(&e.to_problem_details())),
        }
    }

    Ok(confirmation)
}
