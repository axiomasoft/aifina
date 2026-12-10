//! Sibling deal invoices use the sibling identity and the admitted data-plane writer.
use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::dispatch_idempotent_command,
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};
use aifina_bridges::sibling::{deal, uuid_v7};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::adapters::sibling::deals::{LocalCommand, LocalDeals};
use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
#[derive(Clone)]
pub(crate) struct LocalReceipt {
    pub key: String,
    pub fingerprint: String,
}
pub(crate) const PATH: &str = "/api/v1/seams/sibling/deals/{dealUuid}/invoices";

async fn query(
    state: &ApiState,
    ctx: &TenantCtx,
    key: &str,
    id: &str,
    cursor: Option<String>,
) -> Result<QueryPage, ProblemDetails> {
    let request = QueryRequest {
        view_key: key.into(),
        filters: json!({"dealUuid":id,"cursor":cursor}),
        cursor,
        limit: 50,
    };
    if let Some(host) = state.sibling.sqlite.as_deref() {
        LocalDeals(host, current_epoch_secs(state).saturating_mul(1000))
            .execute(ctx, request)
            .await
    } else if state.placement_router.is_some() {
        state.semantic_query.execute(ctx, request).await
    } else {
        Err(aifina_bridges::sibling::unavailable("missing deal store"))
    }
}
pub(super) async fn admit(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    path: &str,
    body: &mut Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    let create = method == "POST";
    let ability = if create {
        "doc.primary.draft"
    } else {
        "doc.primary.read"
    };
    if let Some(problem) = state
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
    {
        return Err(problem);
    }
    let id = path.split('/').rev().nth(1).ok_or_else(deal::hidden)?;
    uuid_v7(id).map_err(|_| deal::hidden())?;
    if create {
        query(state, ctx, deal::BIND, id, None).await?;
        let fields = body
            .as_object_mut()
            .ok_or_else(|| deal::invalid("expected document form"))?;
        super::bank_payment_orders::bind_fields(fields, [("dealUuid", json!(id))], || {
            deal::invalid("dealUuid conflicts with path")
        })?;
        let dir = fields
            .get("directionId")
            .and_then(Value::as_str)
            .ok_or_else(|| deal::invalid("missing directionId"))?;
        if ctx.visible_direction_ids != "*"
            && !ctx
                .visible_direction_ids
                .split(',')
                .any(|d| d == dir && !dir.is_empty())
        {
            return Err(deal::hidden());
        }
    }
    Ok(())
}
#[derive(Deserialize)]
pub(crate) struct Page {
    cursor: Option<String>,
}
#[utoipa::path(get,path="/api/v1/seams/sibling/deals/{dealUuid}/invoices",operation_id="sibling_list_deal_invoice",tag="sibling",security(("siblingToken"=[])),params(("dealUuid"=String,Path),("cursor"=Option<String>,Query)),responses((status=200,description="Visible invoice register with exact money and archive references"),(status=404,description="Unknown deal")))]
pub(crate) async fn list(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
    page: Result<Query<Page>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let page = match page {
        Ok(Query(page)) => page,
        Err(e) => return jcs_problem_response(&deal::invalid(e)),
    };
    super::personas::query_response(
        &c,
        query(&s, &c.tenant_ctx, deal::LIST, &id, page.cursor).await,
    )
}
#[utoipa::path(post,path="/api/v1/seams/sibling/deals/{dealUuid}/invoices",operation_id="sibling_create_deal_invoice",tag="sibling",security(("siblingToken"=[])),params(("dealUuid"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Confirmed directionId, primary document and optional renderData"),responses((status=201,description="Deal invoice draft saved with command receipt"),(status=404,description="Unknown deal or direction")))]
pub(crate) async fn create(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    local: Option<Extension<LocalReceipt>>,
) -> Response {
    let Some(host) = s.sibling.sqlite.as_deref() else {
        return dispatch_idempotent_command(s, c, deal::CREATE, StatusCode::CREATED, |_| json!({}))
            .await;
    };
    let Some(Extension(local)) = local else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "missing admitted key",
        ));
    };
    let cmd = CommandEnvelope {
        command_key: deal::CREATE.into(),
        idempotency_key: local.key,
        payload: c.parsed_body,
    };
    let store = LocalDeals(host, current_epoch_secs(&s).saturating_mul(1000));
    let receipt = match LocalCommand(store, &local.fingerprint)
        .dispatch(&c.tenant_ctx, cmd)
        .await
    {
        Ok(r) => r,
        Err(p) => return jcs_problem_response(&p),
    };
    receipt_response(&c.tenant_ctx, receipt)
}
pub(crate) fn receipt_response(
    ctx: &TenantCtx,
    mut receipt: aifina_ports::CommandReceipt,
) -> Response {
    let invoice = match serde_json::from_value::<aifina_core::DocumentId>(
        receipt.data["invoiceId"].clone(),
    ) {
        Ok(id) => id,
        Err(e) => return jcs_problem_response(&aifina_bridges::sibling::unavailable(e)),
    };
    receipt.data = json!({"invoiceId":invoice});
    command_response(ctx, receipt)
}
pub(crate) fn command_response(ctx: &TenantCtx, receipt: aifina_ports::CommandReceipt) -> Response {
    let status =
        StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let env = SuccessEnvelope {
        data: receipt.data,
        meta: ResponseMeta {
            request_id: receipt.cmd_receipt_id.to_string(),
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            policy_epoch: ctx.policy_epoch,
            idempotency_replayed: false,
            next_cursor: None,
        },
    };
    jcs_json_response(
        status,
        &env,
        &[(
            "X-Idempotency-Replayed",
            receipt.idempotency_replayed.to_string(),
        )],
    )
}
