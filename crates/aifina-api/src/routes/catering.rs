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
    extract::{Extension, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::Signer;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
pub(crate) const PREFIX: &str = "/api/v1/seams/catering/";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/seams/catering/shifts", post(shifts))
        .route("/api/v1/seams/catering/kitchen-consumption", post(kitchen))
        .route("/api/v1/seams/catering/inventory-sheets", post(inventory))
        .route("/api/v1/seams/catering/tax-delta", get(delta))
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
    let result=async{
        let now=current_epoch_secs(&s);
        let year=year.map_err(invalid)?.year.unwrap_or(jiff::Timestamp::from_second(now).map_err(invalid)?.to_zoned(jiff::tz::TimeZone::UTC).year());
        let q=QueryRequest{view_key:catering::DELTA.into(),filters:json!({"year":year}),cursor:None,limit:1};
        let mut data=if s.placement_router.is_none() && let Some((host,_))=&s.sibling.catering.bindings.local{
            aifina_store_sqlite::adapters::sibling::deals::LocalDeals(host,now*1000).execute(&c.tenant_ctx,q).await?
        }else{s.semantic_query.execute(&c.tenant_ctx,q).await?}.data;
        if !data["command"].is_null(){
            let (kid,key)=s.sibling.catering.signer.as_ref().ok_or_else(||unavailable("missing outbound signer"))?;
            data["signature"]=json!({"kid":kid,"ed25519":URL_SAFE_NO_PAD.encode(key.sign(&canonicalize_jcs_bytes(&data["command"]).map_err(invalid)?).to_bytes())});
        }
        Ok(data)
    }.await;
    match result {
        Ok(data) => jcs_json_response(StatusCode::OK, &data, &[]),
        Err(p) => jcs_problem_response(&p),
    }
}
type ResultQuery = std::result::Result<Query<Year>, axum::extract::rejection::QueryRejection>;
