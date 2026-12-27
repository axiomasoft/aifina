//! B2B2C Partner Outsourcer routes (`/api/v1/partner/*`, P2.7) and period soft-close route.
//!
//! Submodules:
//! - `staff`: instant `< 1s` staff revocation (`POST /api/v1/partner/staff/{staffId}/revoke-instant`),
//!   context-switch PureEdDSA assertion issuance (`POST /api/v1/partner/assertions/issue`),
//!   and Art. 86 NK RF `SOD-08` batch tax-sign guard (`POST /api/v1/partner/tax/batch-sign`).
//! - `radar`: zero-fan-out `cp_partner_client_radar` board (`GET /api/v1/partner/radar`).
//! - `handover`: 1-click non-blocking `Client Handover` (`POST /api/v1/partner/clients/{clientOrgId}/handover`).
//! - `theme`: `DTCG 2025.10 oklch` white-label theme (`GET`/`PUT /api/v1/partner/whitelabel/theme`).

pub mod handover;
pub mod handover_status;
pub mod radar;
pub mod staff;
pub mod theme;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use serde_json::json;

use crate::middleware::PipelineRequestContext;
use crate::router::{ApiState, dispatch_idempotent_command};

/// Mounts all `/api/v1/partner/*` routes (and ledger period soft-close route) onto `aifina-api`.
pub fn partner_router() -> Router<Arc<ApiState>> {
    Router::new()
        .merge(staff::staff_router())
        .merge(radar::radar_router())
        .merge(handover::handover_router())
        .merge(theme::theme_router())
        .route(
            "/api/v1/ledger/periods/{periodId}/close",
            post(handle_ledger_period_close),
        )
}

async fn handle_ledger_period_close(
    State(state): State<Arc<ApiState>>,
    Path(period_id): Path<String>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    match &mut pctx.parsed_body {
        serde_json::Value::Object(map) => {
            map.insert(
                "periodId".to_owned(),
                serde_json::Value::String(period_id.clone()),
            );
        }
        _ => {
            pctx.parsed_body = json!({ "periodId": period_id });
        }
    }
    dispatch_idempotent_command(
        state,
        pctx,
        "ledger.period.soft_close",
        StatusCode::OK,
        move |_body| {
            json!({
                "periodId": period_id,
                "status": "SOFT_CLOSED",
            })
        },
    )
    .await
}
