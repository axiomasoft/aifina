//! `DTCG 2025.10 oklch` White-Label Theme routes (`GET`/`PUT /api/v1/partner/whitelabel/theme`).

use std::sync::Arc;

use aifina_core::{CommandReceiptId, ProblemDetails};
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

    let firm_id = q
        .partner_firm_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            pctx.partner_binding
                .as_ref()
                .map(|b| b.partner_firm_id.clone())
        });
    let Some(partner_firm_id) = firm_id else {
        return jcs_problem_response(
            &PartnerError::InvalidBrandToken("partner_firm_id is required".to_owned())
                .to_problem_details(),
        );
    };
    let target_org_id = q
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pctx.tenant_ctx.org_id.as_str());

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
}

async fn handle_put_whitelabel_theme(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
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

    let compiled = match OklchBrandCompiler::compile_from_hex(
        &req.partner_firm_id,
        &req.brand_name,
        &req.primary_hex,
    ) {
        Ok(c) => c,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };

    let idemp_key = headers
        .get("Idempotency-Key")
        .or_else(|| headers.get("idempotency-key"))
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned());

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
        .update_brand_tokens(&req.partner_firm_id, &compiled.dtcg_brand_tokens_jcs)
        .await
    {
        return jcs_problem_response(&e.to_problem_details());
    }

    jcs_json_response(StatusCode::OK, &compiled, &[])
}
