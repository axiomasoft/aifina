//! Lease recognition, servicing and the scoped schedule projection.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use axum::{
    Router,
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(super) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/leases", get(list_leases).post(recognize_lease))
        .route("/api/v1/leases/{id}/accrue", post(accrue_lease))
        .route("/api/v1/leases/{id}/modify", post(modify_lease))
        .route("/api/v1/leases/{id}/terminate", post(terminate_lease))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filter {
    contract_id: Option<aifina_core::PrefixedUlid>,
}

#[utoipa::path(get,path="/leases",tag="assets",params(("contractId"=Option<String>,Query,description="Include the schedule of one contract")),responses((status=200,description="Lease balances and service periods")))]
async fn list_leases(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<Filter>,
) -> Response {
    execute_query_view(s, c, "leases.list", json!({"contractId":q.contract_id})).await
}

#[utoipa::path(post,path="/leases",tag="assets",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Recognize contractId and assetId at effectiveOn with terms (start, installments of until/net/vat, timing, mode, discount and rounding). Money uses decimal-string minor and ISO currency."),responses((status=201,description="Committed lease receipt"),(status=409,description="Locked period or lease conflict")))]
async fn recognize_lease(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "leases.recognize",
        StatusCode::CREATED,
        |v| json!({"aggregateId":v["contractId"]}),
    )
    .await
}

#[utoipa::path(post,path="/leases/{id}/accrue",tag="assets",params(("id"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Post the installment ending on effectiveOn. Optionally compare expectedVersion."),responses((status=200,description="Committed lease receipt"),(status=409,description="Locked period or lease conflict")))]
async fn accrue_lease(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "leases.accrue",
        StatusCode::OK,
        |v| json!({"aggregateId":v["contractId"]}),
    )
    .await
}

#[utoipa::path(post,path="/leases/{id}/modify",tag="assets",params(("id"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Replace the future terms from effectiveOn. Optionally compare expectedVersion."),responses((status=200,description="Committed lease receipt"),(status=409,description="Locked period or lease conflict")))]
async fn modify_lease(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "leases.modify",
        StatusCode::OK,
        |v| json!({"aggregateId":v["contractId"]}),
    )
    .await
}

#[utoipa::path(post,path="/leases/{id}/terminate",tag="assets",params(("id"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Derecognize the lease at effectiveOn. Optionally compare expectedVersion."),responses((status=200,description="Committed lease receipt"),(status=409,description="Locked period or lease conflict")))]
async fn terminate_lease(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "leases.terminate",
        StatusCode::OK,
        |v| json!({"aggregateId":v["contractId"]}),
    )
    .await
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(
    list_leases,
    recognize_lease,
    accrue_lease,
    modify_lease,
    terminate_lease
))]
pub(crate) struct LeaseApi;
