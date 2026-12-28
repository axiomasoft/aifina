//! Thin HTTP adapter for `POST /api/v1/ledger/fx/revalue` (`ledger.fx.revalue`).

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::post,
};

use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};

/// Mounts the FX revaluation HTTP command route onto `aifina-api`.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new().route("/api/v1/ledger/fx/revalue", post(handle_fx_revalue))
}

async fn handle_fx_revalue(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(
        state,
        ctx,
        "ledger.fx.revalue",
        StatusCode::CREATED,
        Clone::clone,
    )
    .await
}
