//! Partner Client Radar route (`GET /api/v1/partner/radar`, `0` pod SQL, `limit <= 500`).

use std::sync::Arc;

use aifina_core::{IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::radar_projector::{PartnerRadarRow, RadarProjector};
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
use axum::response::Response;
use axum::routing::get;
use axum::{Router, body::Body};
use serde::{Deserialize, Serialize};

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{JSON_CONTENT_TYPE, jcs_problem_response};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RadarBoardResponse<'a> {
    partner_firm_id: &'a str,
    limit: i64,
    count: usize,
    items: Vec<PartnerRadarRow>,
}

fn jcs_radar_board_response(resp: &RadarBoardResponse<'_>) -> Response<Body> {
    for row in &resp.items {
        if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(&row.ens_free_saldo_minor)
            || !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(&row.signal_seq)
        {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "radar row integer exceeds I-JSON safe range",
                )
                .with_status(500),
            );
        }
    }
    match serde_json_canonicalizer::to_vec(resp) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, HeaderValue::from_static(JSON_CONTENT_TYPE))
            .body(Body::from(bytes))
            .unwrap_or_else(|_| {
                jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "failed to construct radar HTTP response",
                    )
                    .with_status(500),
                )
            }),
        Err(e) => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("radar JCS serialization failed: {e}"),
            )
            .with_status(500),
        ),
    }
}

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

    let bound_firm_id = pctx
        .partner_context
        .as_ref()
        .map(|p| p.partner_firm_id.clone())
        .or_else(|| {
            pctx.partner_binding
                .as_ref()
                .map(|b| b.partner_firm_id.clone())
        });

    let requested_firm_id = q
        .partner_firm_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let (Some(bound), Some(requested)) = (&bound_firm_id, &requested_firm_id)
        && bound != requested
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                format!(
                    "cross-firm radar access denied: bound firm `{bound}` != requested `{requested}`"
                ),
            )
            .with_status(403),
        );
    }

    let Some(firm_id) = requested_firm_id.or(bound_firm_id) else {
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
        Ok((normalized_limit, rows)) => {
            let resp = RadarBoardResponse {
                partner_firm_id: &firm_id,
                limit: normalized_limit,
                count: rows.len(),
                items: rows,
            };
            jcs_radar_board_response(&resp)
        }
        Err(e) => jcs_problem_response(&e.to_problem_details()),
    }
}
