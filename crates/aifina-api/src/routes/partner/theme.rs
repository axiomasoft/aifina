//! `DTCG 2025.10 oklch` White-Label Theme routes (`GET`/`PUT /api/v1/partner/whitelabel/theme`).

use std::sync::Arc;

use aifina_core::{ActorKind, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_partners::oklch_brand_compiler::OklchBrandCompiler;
use aifina_ports::CommandEnvelope;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::{Router, body::Body};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict};

pub(super) fn theme_router() -> Router<Arc<ApiState>> {
    Router::new().route(
        "/api/v1/partner/whitelabel/theme",
        get(handle_get_whitelabel_theme).put(handle_put_whitelabel_theme),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThemeQueryParams {
    partner_firm_id: Option<String>,
    org_id: Option<String>,
}

async fn handle_get_whitelabel_theme(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<ThemeQueryParams>,
) -> Response<Body> {
    let Some(ref brand_repo) = state.partner_brand_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner brand repository not configured".to_owned())
                .to_problem_details(),
        );
    };

    let bound_firm_id = pctx
        .partner_context
        .as_ref()
        .map(|p| p.partner_firm_id.clone())
        .or_else(|| {
            pctx.partner_binding
                .as_ref()
                .map(|b| b.partner_firm_id.clone())
        });
    let firm_id = q
        .partner_firm_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| bound_firm_id.clone());
    let Some(partner_firm_id) = firm_id else {
        return jcs_problem_response(
            &PartnerError::InvalidBrandToken("partner_firm_id is required".to_owned())
                .to_problem_details(),
        );
    };
    if let Some(ref bound) = bound_firm_id
        && bound != &partner_firm_id
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "cross-firm theme query denied",
            )
            .with_status(403),
        );
    }

    let target_org_id = q
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pctx.tenant_ctx.org_id.as_str());

    if target_org_id != pctx.tenant_ctx.org_id.as_str() {
        let authorized_owner = match brand_repo
            .verify_firm_owner(&partner_firm_id, pctx.tenant_ctx.actor_id.as_str())
            .await
        {
            Ok(ok) => ok,
            Err(e) => return jcs_problem_response(&e.to_problem_details()),
        };
        if !authorized_owner {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "cross-org theme query requires partner firm owner authority",
                )
                .with_status(403),
            );
        }
    }

    match brand_repo
        .get_theme_for_firm_and_org(&partner_firm_id, target_org_id)
        .await
    {
        Ok(Some(jcs)) => {
            let parsed: Value = serde_json::from_str(&jcs).unwrap_or_else(|_| json!({}));
            jcs_json_response(
                StatusCode::OK,
                &json!({
                    "partnerFirmId": partner_firm_id,
                    "orgId": target_org_id,
                    "dtcgBrandTokensJcs": jcs,
                    "tokens": parsed,
                }),
                &[],
            )
        }
        Ok(None) => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.not_found",
                "no active white-label theme for partner_firm_id / org_id pair",
            )
            .with_status(404),
        ),
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutThemeRequest {
    partner_firm_id: String,
    brand_name: String,
    primary_hex: String,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

async fn handle_put_whitelabel_theme(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot mutate partner white-label themes",
            )
            .with_status(403),
        );
    }

    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let req: PutThemeRequest = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid theme payload: {e}"),
            ));
        }
    };
    let Some(ref brand_repo) = state.partner_brand_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner brand repository not configured".to_owned())
                .to_problem_details(),
        );
    };

    // Enforce firm-level owner authority BEFORE CommandBus dispatch and DB mutation.
    match brand_repo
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

    let compiled = match compile_theme(&req) {
        Ok(c) => c,
        Err(response) => return response,
    };

    let idemp_key = crate::idempotency::key_or_receipt(&headers);

    let _receipt = match state
        .command_bus
        .dispatch(
            &pctx.tenant_ctx,
            CommandEnvelope {
                command_key: "partner.whitelabel.theme.update".to_owned(),
                idempotency_key: format!("{idemp_key}:cmd"),
                payload: json!({
                    "partnerFirmId": req.partner_firm_id,
                    "brandName": req.brand_name,
                }),
            },
        )
        .await
    {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };

    if let Err(e) = brand_repo
        .update_brand_tokens_authorized(
            &req.partner_firm_id,
            pctx.tenant_ctx.actor_id.as_str(),
            &compiled.dtcg_brand_tokens_jcs,
        )
        .await
    {
        return jcs_problem_response(&e.to_problem_details());
    }

    jcs_json_response(StatusCode::OK, &compiled, &[])
}

fn compile_theme(
    req: &PutThemeRequest,
) -> Result<aifina_partners::oklch_brand_compiler::CompiledBrandTheme, Response<Body>> {
    OklchBrandCompiler::compile_update(
        &req.partner_firm_id,
        &req.brand_name,
        &req.primary_hex,
        req.extra.keys(),
    )
    .map_err(|e| jcs_problem_response(&e.to_problem_details()))
}

#[cfg(test)]
mod protected_tokens;
