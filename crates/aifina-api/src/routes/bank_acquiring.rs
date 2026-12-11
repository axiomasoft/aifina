//! Acquiring reconciliation and its tenant-scoped batch projection.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use aifina_core::PaymentId;
use aifina_store_sqlite::engines::bank::acquiring;
use axum::{
    Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;
pub(crate) const RECONCILE: &str = "/api/v1/bank/acquiring/reconcile";
pub(crate) const BATCH: &str = "/api/v1/bank/acquiring/batches/{batchId}";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(RECONCILE, post(reconcile))
        .route(BATCH, get(batch))
}
#[utoipa::path(post,path="/api/v1/bank/acquiring/reconcile",tag="bank",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="accountId and settlementTxId identify a settled credit. Supply fiscal receipts (id, shiftId, closedOn, gross, expectedNet, networkId), then file (format CSV/XLS/XLSX, fileBase64). Register columns: settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp. Optional adjustments are money objects; feeDocuments maps taxable slip IDs to filingUnitId and sourceDocId."),responses((status=200,description="Batch identity, reconciliation status, journal and exact money")))]
pub(crate) async fn reconcile(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, acquiring::RECONCILE, StatusCode::OK, |_| json!({})).await
}
#[utoipa::path(get,path="/api/v1/bank/acquiring/batches/{batchId}",tag="bank",params(("batchId"=String,Path)),responses((status=200,description="Persistent reconciliation result")))]
pub(crate) async fn batch(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    execute_query_view(s, c, acquiring::VIEW, json!({"batchId":id})).await
}
