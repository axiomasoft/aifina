//! Asset register over the authenticated command bus and semantic query.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use aifina_core::{AssetId, PrefixedUlid, ProblemDetails, TenantCtx};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .merge(super::leases::router())
        .route("/api/v1/assets", get(list))
        .route("/api/v1/assets/explain-balance", get(explain_balance))
        .route("/api/v1/assets/{assetId}", get(card))
        .route("/api/v1/assets/commission", post(commission))
        .route("/api/v1/assets/{assetId}/revise", post(revise))
        .route("/api/v1/assets/{assetId}/impair", post(impair))
        .route("/api/v1/assets/{assetId}/dispose", post(dispose))
        .route("/api/v1/assets/{assetId}/depreciate", post(depreciate))
}
pub(crate) fn admit(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    template: &str,
    path: &str,
    body: &mut Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    let lease = template == "/api/v1/leases" || template.starts_with("/api/v1/leases/");
    if !lease && template != "/api/v1/assets" && !template.starts_with("/api/v1/assets/") {
        return Ok(());
    }
    let ability = if method == "GET" {
        "assets.card.read"
    } else {
        "assets.lifecycle.post"
    };
    if let Some(p) = state
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    if template == "/api/v1/assets/explain-balance" {
        if let Some(p) = state
            .authz
            .evaluate_and_record_trace(ctx, "inventory.stock.read", &Default::default(), now)?
            .1
        {
            return Err(p);
        }
        return Ok(());
    }
    aifina_treasury::adapters::bank::full_scope(ctx)?;
    if method == "POST" && (template.contains("{assetId}") || (lease && template.contains("{id}")))
    {
        let field = if lease { "contractId" } else { "assetId" };
        let bad = || {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid or conflicting path {field}"),
            )
            .with_status(422)
        };
        let raw = path.split('/').rev().nth(1).unwrap_or_default();
        let id = if lease {
            let id = PrefixedUlid::parse(raw).map_err(|_| bad())?;
            if id.prefix() != "lse" {
                return Err(bad());
            }
            json!(id)
        } else {
            json!(AssetId::parse(raw).map_err(|_| bad())?)
        };
        if body
            .as_object_mut()
            .ok_or_else(bad)?
            .insert(field.into(), id.clone())
            .is_some_and(|v| v != id)
        {
            return Err(bad());
        }
    }
    Ok(())
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExplainQuery {
    asset_id: Option<String>,
    warehouse_id: Option<String>,
    direction_id: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
}

async fn explain_balance(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<ExplainQuery>,
) -> Response {
    let now = crate::middleware::current_epoch_secs(&s);
    let corr = c.tenant_ctx.correlation_id.to_string();
    let denied = |detail: &str| {
        crate::wire::jcs_problem_response(
            &ProblemDetails::from_code("aifina.auth.permission_denied", detail)
                .with_status(403)
                .with_correlation_id(corr.clone()),
        )
    };
    let Ok(snap_start) = s.authz.compile_snapshot_for_ctx(&c.tenant_ctx, now) else {
        return denied("Assignment expired or revoked");
    };
    if !super::admin_access::permits_live(&s, &c.tenant_ctx, "assets.card.read", now)
        || !super::admin_access::permits_live(&s, &c.tenant_ctx, "inventory.stock.read", now)
    {
        return denied("Missing assets.card.read or inventory.stock.read ability");
    }
    let can_read_basis =
        super::admin_access::permits_live(&s, &c.tenant_ctx, "doc.primary.read", now);
    let mut ctx = c.tenant_ctx.clone();
    ctx.policy_epoch = snap_start.rules_version;
    let query = aifina_ports::QueryRequest {
        view_key: "assets.explain_balance".to_owned(),
        filters: json!({
            "assetId": q.asset_id.unwrap_or_default(),
            "warehouseId": q.warehouse_id.unwrap_or_default(),
            "directionId": q.direction_id.unwrap_or_default(),
            "canReadSourceBasis": can_read_basis,
            "cursor": q.cursor.unwrap_or_default(),
            "limit": q.limit.unwrap_or(50).clamp(1, 100),
        }),
        cursor: None,
        limit: 100,
    };
    match s.semantic_query.execute(&ctx, query).await {
        Ok(page) => {
            let now_end = crate::middleware::current_epoch_secs(&s);
            let Ok(snap_end) = s.authz.compile_snapshot_for_ctx(&c.tenant_ctx, now_end) else {
                return denied("Assignment expired or revoked");
            };
            if snap_end.rules_version != snap_start.rules_version {
                return denied("Assignment changed during read");
            }
            crate::wire::jcs_json_response(
                StatusCode::OK,
                &page.data,
                &[("cache-control", "private, no-store".to_owned())],
            )
        }
        Err(p) => crate::wire::jcs_problem_response(&p.with_correlation_id(corr)),
    }
}

#[utoipa::path(get,path="/assets",tag="assets",responses((status=200,description="Organization asset register")))]
pub(crate) async fn list(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(s, c, "assets.list", json!({})).await
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Slice {
    as_of: Option<aifina_core::BusinessDate>,
    known_at: Option<i64>,
}
#[utoipa::path(get,path="/assets/{assetId}",tag="assets",params(("assetId"=String,Path),("asOf"=Option<String>,Query),("knownAt"=Option<i64>,Query)),responses((status=200,description="Effective revision and posted charges")))]
pub(crate) async fn card(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
    Query(slice): Query<Slice>,
) -> Response {
    execute_query_view(
        s,
        c,
        "assets.card",
        json!({"assetId":id,"asOf":slice.as_of,"knownAt":slice.known_at}),
    )
    .await
}
#[utoipa::path(post,path="/assets/commission",tag="assets",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Commission from posted sourceLineIds using assetId, assetClass, effectiveOn, estimate, lowValueLimit, nuLifeMonths and nuAmortBonusBps"),responses((status=201,description="Committed asset receipt"),(status=409,description="Locked period or conflicting revision")))]
pub(crate) async fn commission(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "assets.commission",
        StatusCode::CREATED,
        |v| json!({"aggregateId":v["assetId"]}),
    )
    .await
}
#[utoipa::path(post,path="/assets/{assetId}/revise",tag="assets",params(("assetId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Apply a prospective estimate"),responses((status=200,description="Committed asset receipt"),(status=409,description="Locked period or conflicting revision")))]
pub(crate) async fn revise(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "assets.revise",
        StatusCode::OK,
        |v| json!({"aggregateId":v["assetId"]}),
    )
    .await
}
#[utoipa::path(post,path="/assets/{assetId}/impair",tag="assets",params(("assetId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Write down to the recoverable amount"),responses((status=200,description="Committed asset receipt"),(status=409,description="Locked period or conflicting revision")))]
pub(crate) async fn impair(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "assets.impair",
        StatusCode::OK,
        |v| json!({"aggregateId":v["assetId"]}),
    )
    .await
}
#[utoipa::path(post,path="/assets/{assetId}/dispose",tag="assets",params(("assetId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Close the asset register and emit disposal"),responses((status=200,description="Committed asset receipt"),(status=409,description="Locked period or conflicting revision")))]
pub(crate) async fn dispose(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "assets.dispose",
        StatusCode::OK,
        |v| json!({"aggregateId":v["assetId"]}),
    )
    .await
}
#[utoipa::path(post,path="/assets/{assetId}/depreciate",tag="assets",params(("assetId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Freeze monthly book and tax charges"),responses((status=200,description="Committed asset receipt"),(status=409,description="Locked period or conflicting revision")))]
pub(crate) async fn depreciate(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "assets.depreciate",
        StatusCode::OK,
        |v| json!({"aggregateId":v["assetId"]}),
    )
    .await
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(list, card, commission, revise, impair, dispose, depreciate))]
pub(crate) struct AssetApi;
