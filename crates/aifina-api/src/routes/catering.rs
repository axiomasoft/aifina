//! Signed fiscal, stock and tax decision endpoints.
use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_bridges::sibling::{deal::invalid, unavailable};
use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::adapters::catering::{self, Admission};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::Signer;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
pub(crate) const PREFIX: &str = "/api/v1/seams/catering/";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/seams/catering/shifts", post(shifts))
        .route("/api/v1/seams/catering/kitchen-consumption", post(kitchen))
        .route("/api/v1/seams/catering/inventory-sheets", post(inventory))
        .route("/api/v1/seams/catering/valuations", post(valuate))
        .route("/api/v1/seams/catering/tax-delta", get(delta))
        .route(
            "/api/v1/seams/catering/status/{external_doc_ref}",
            get(status),
        )
}
macro_rules! ingress{
    ($name:ident,$path:literal,$key:expr)=>{
        #[utoipa::path(post,path=$path,tag="catering",security(("wireSignature"=[])),params(("Idempotency-Key"=String,Header)),request_body(content=Object),responses((status=200,description="Original committed result"),(status=202,description="Pending stock valuation"),(status=402,description="Catering slot required"),(status=409,description="Conflicting source digest")))]
        pub(crate) async fn $name(State(s):State<Arc<ApiState>>,Extension(c):Extension<PipelineRequestContext>,Extension(a):Extension<Admission>,h:HeaderMap)->Response{super::attendance::import(State(s),Extension(c),Extension(a),h).await}
    }
}
ingress!(shifts, "/api/v1/seams/catering/shifts", catering::SHIFT);
ingress!(
    kitchen,
    "/api/v1/seams/catering/kitchen-consumption",
    catering::KITCHEN
);
ingress!(
    inventory,
    "/api/v1/seams/catering/inventory-sheets",
    catering::INVENTORY
);
ingress!(
    valuate,
    "/api/v1/seams/catering/valuations",
    catering::VALUATE
);
async fn execute_catering_query(
    s: &ApiState,
    ctx: &aifina_core::TenantCtx,
    view_key: &str,
    filters: Value,
    now: i64,
) -> Result<Value, aifina_core::ProblemDetails> {
    let q = QueryRequest {
        view_key: view_key.into(),
        filters,
        cursor: None,
        limit: 1,
    };
    let page = if s.placement_router.is_none()
        && let Some((host, _)) = &s.sibling.catering.bindings.local
    {
        aifina_store_sqlite::adapters::sibling::deals::LocalDeals(host, now.saturating_mul(1000))
            .execute(ctx, q)
            .await?
    } else {
        s.semantic_query.execute(ctx, q).await?
    };
    Ok(page.data)
}

#[derive(Deserialize)]
pub(crate) struct Year {
    year: Option<i16>,
}
#[utoipa::path(get,path="/api/v1/seams/catering/tax-delta",tag="catering",security(("wireSignature"=[])),params(("year"=Option<i16>,Query)),responses((status=200,description="Recorded decision and signed confirmed switch"),(status=402,description="Catering slot required")))]
pub(crate) async fn delta(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(_admission): Extension<Admission>,
    year: ResultQuery,
) -> Response {
    let result = async {
        let now = current_epoch_secs(&s);
        let year = year.map_err(invalid)?.year.unwrap_or(
            jiff::Timestamp::from_second(now)
                .map_err(invalid)?
                .to_zoned(jiff::tz::TimeZone::UTC)
                .year(),
        );
        let mut data = execute_catering_query(
            &s,
            &c.tenant_ctx,
            catering::DELTA,
            json!({"year": year}),
            now,
        )
        .await?;
        if !data["command"].is_null() {
            let (kid, key) = s
                .sibling
                .catering
                .signer
                .as_ref()
                .ok_or_else(|| unavailable("missing outbound signer"))?;
            data["signature"] = json!({
                "kid": kid,
                "ed25519": URL_SAFE_NO_PAD.encode(
                    key.sign(&canonicalize_jcs_bytes(&data["command"]).map_err(invalid)?)
                        .to_bytes()
                )
            });
        }
        Ok(data)
    }
    .await;
    match result {
        Ok(data) => jcs_json_response(StatusCode::OK, &data, &[]),
        Err(p) => jcs_problem_response(&p),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusQuery {
    event_kind: Option<String>,
}

/// Read current stock valuation and posting status by external document reference.
#[utoipa::path(
    get,
    path = "/api/v1/seams/catering/status/{external_doc_ref}",
    operation_id = "catering_doc_status",
    tag = "catering",
    security(("wireSignature" = [])),
    params(
        ("external_doc_ref" = String, Path, description = "External catering document reference"),
        ("eventKind" = Option<String>, Query, description = "Optional schema discriminator when the same externalDocRef is shared across event kinds")
    ),
    responses(
        (status = 200, description = "Recorded catering stock document valuation status"),
        (status = 402, description = "Catering slot required"),
        (status = 404, description = "Catering document not found"),
        (status = 409, description = "Ambiguous externalDocRef across event kinds")
    )
)]
pub(crate) async fn status(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(_admission): Extension<Admission>,
    Path(external_doc_ref): Path<String>,
    query: ResultStatusQuery,
) -> Response {
    let result = async {
        let now = current_epoch_secs(&s);
        let q = query.map_err(invalid)?.0;
        let filters = json!({
            "externalDocRef": external_doc_ref,
            "eventKind": q.event_kind,
        });
        execute_catering_query(&s, &c.tenant_ctx, catering::STATUS, filters, now).await
    }
    .await;
    match result {
        Ok(data) => jcs_json_response(StatusCode::OK, &data, &[]),
        Err(p) => jcs_problem_response(&p),
    }
}

type ResultQuery = std::result::Result<Query<Year>, axum::extract::rejection::QueryRejection>;
type ResultStatusQuery =
    std::result::Result<Query<StatusQuery>, axum::extract::rejection::QueryRejection>;
