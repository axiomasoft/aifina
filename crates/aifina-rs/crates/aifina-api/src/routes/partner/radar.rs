//! Partner Client Radar route (`GET /api/v1/partner/radar`, `0` pod SQL, `limit <= 500`).

use std::sync::Arc;

use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::radar_projector::RadarProjector;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Router, body::Body};
use serde::Deserialize;
use serde_json::json;

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

pub(super) fn radar_router() -> Router<Arc<ApiState>> {
    Router::new().route("/api/v1/partner/radar", get(handle_get_partner_radar))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarQueryParams {
    partner_firm_id: Option<String>,
    lane_role: Option<String>,
    limit: Option<i64>,
}

async fn handle_get_partner_radar(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<RadarQueryParams>,
) -> Response<Body> {
    let Some(ref radar_repo) = state.partner_radar_repo else {
        return jcs_problem_response(
            &PartnerError::Backend("partner radar repository not configured".to_owned())
                .to_problem_details(),
        );
    };

    let partner_firm_id = q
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

    let Some(firm_id) = partner_firm_id else {
        return jcs_problem_response(
            &PartnerError::InvalidAssertion("partner_firm_id is required".to_owned())
                .to_problem_details(),
        );
    };

    let lane_filter = match q.lane_role.as_deref() {
        Some(raw) => match ConveyorRole::parse(raw) {
            Ok(r) => Some(r),
            Err(e) => return jcs_problem_response(&e.to_problem_details()),
        },
        None => None,
    };

    let projector = RadarProjector::new(Arc::clone(radar_repo));
    match projector
        .query_board(
            &firm_id,
            pctx.tenant_ctx.actor_id.as_str(),
            lane_filter,
            q.limit,
        )
        .await
    {
        Ok((normalized_limit, rows)) => jcs_json_response(
            StatusCode::OK,
            &json!({
                "partnerFirmId": firm_id,
                "limit": normalized_limit,
                "count": rows.len(),
                "items": rows,
            }),
            &[],
        ),
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}
