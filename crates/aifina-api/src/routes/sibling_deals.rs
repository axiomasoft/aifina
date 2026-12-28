//! Sibling deal invoices use the sibling identity and the admitted data-plane writer.
use crate::{
    ApiState,
    middleware::{
        PipelineRequestContext, authentication::wire::VerifiedF1Read, current_epoch_secs,
    },
    router::dispatch_idempotent_command,
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};
use aifina_bridges::sibling::{
    DELEGATED_READ_PROFILE_V1, deal, delegated_read_operation, denied, uuid_v7,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::adapters::sibling::deals::{LocalCommand, LocalDeals};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
#[derive(Clone)]
pub(crate) struct LocalReceipt {
    pub key: String,
    pub fingerprint: String,
}
#[path = "sibling_deals_attempt.rs"]
pub(crate) mod attempt;
#[path = "sibling_settlement_v2.rs"]
pub(crate) mod settlement_v2;

pub(crate) const PATH: &str = "/api/v1/seams/sibling/deals/{dealUuid}/invoices";
pub(crate) const DETAIL_PATH: &str = "/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}";
pub(crate) const SNAPSHOT_V2_PATH: &str = settlement_v2::SNAPSHOT_V2_PATH;
pub(crate) const BATCH_SNAPSHOT_V2_PATH: &str = settlement_v2::BATCH_SNAPSHOT_V2_PATH;
pub(crate) const SUBSCRIPTION_SNAPSHOT_V1_PATH: &str = settlement_v2::SUBSCRIPTION_SNAPSHOT_V1_PATH;
pub(crate) const SUBSCRIPTION_CHANGES_V1_PATH: &str = settlement_v2::SUBSCRIPTION_CHANGES_V1_PATH;
pub(crate) const HISTORY_V2_PATH: &str = settlement_v2::HISTORY_V2_PATH;
pub(crate) const ATTEMPT_PATH: &str =
    "/api/v1/seams/sibling/deals/{dealUuid}/invoice-attempts/{attemptKey}";
pub(crate) const SCREENS_INVOICE_PATH: &str = "/api/v1/seams/sibling/screens/invoice";
pub(crate) const GRID_WINDOW_PATH: &str = "/api/v1/seams/sibling/invoice/grid-window";
pub(crate) const FORM_PREVIEW_PATH: &str = "/api/v1/seams/sibling/invoice/form-preview";

const F1_GRID_WINDOW_VIEW: &str = deal::GRID_WINDOW_VIEW;
const F1_FORM_PREVIEW_VIEW: &str = deal::FORM_PREVIEW_VIEW;
const F1_MAX_GRID_LIMIT: u32 = deal::F1_MAX_PAGE_LIMIT;
const LINK_ADMIN_ABILITY: &str = "seams.finbridge.manage";

const ALLOWED_GRID_BODY_KEYS: &[&str] =
    &["dealUuid", "snapshot", "filter", "sort", "cursor", "limit"];
const ALLOWED_PREVIEW_BODY_KEYS: &[&str] =
    &["dealUuid", "invoiceId", "snapshot", "revision", "fields"];

const FORBIDDEN_F1_KEYS: &[&str] = &[
    "command",
    "commands",
    "edit",
    "mutation",
    "patch",
    "changes",
    "draft",
    "draftId",
    "formSessionId",
    "sessionId",
    "manualMemo",
    "ledger.manual_memo",
    "operations",
    "op",
    "action",
];

/// Registers the sibling deal seams and F1 read-only seams (`screens/invoice`, `grid-window`, `form-preview`).
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(PATH, get(list).post(create))
        .route(DETAIL_PATH, get(get_invoice))
        .route(SNAPSHOT_V2_PATH, get(settlement_v2::snapshot_v2))
        .route(
            BATCH_SNAPSHOT_V2_PATH,
            post(settlement_v2::batch_snapshot_v2),
        )
        .route(
            SUBSCRIPTION_SNAPSHOT_V1_PATH,
            post(settlement_v2::subscription_snapshot_v1),
        )
        .route(
            SUBSCRIPTION_CHANGES_V1_PATH,
            post(settlement_v2::subscription_changes_v1),
        )
        .route(HISTORY_V2_PATH, get(settlement_v2::history_v2))
        .route(ATTEMPT_PATH, get(attempt::attempt_status))
        .route(SCREENS_INVOICE_PATH, get(screen_invoice))
        .route(GRID_WINDOW_PATH, post(grid_window))
        .route(FORM_PREVIEW_PATH, post(form_preview))
}

fn validate_grid_window_body(
    fields: &serde_json::Map<String, Value>,
) -> Result<(), ProblemDetails> {
    for key in fields.keys() {
        if !ALLOWED_GRID_BODY_KEYS.contains(&key.as_str()) {
            return Err(deal::invalid(format!(
                "field '{key}' is not allowed in invoice.grid_window"
            )));
        }
    }
    if let Some(lim) = fields.get("limit") {
        let ok = lim
            .as_u64()
            .is_some_and(|n| (1..=u64::from(F1_MAX_GRID_LIMIT)).contains(&n));
        if !ok {
            return Err(deal::invalid("limit must be between 1 and 50"));
        }
    }
    if let Some(filter) = fields.get("filter").filter(|v| !v.is_null()) {
        let obj = filter
            .as_object()
            .ok_or_else(|| deal::invalid("grid filter must be a JSON object"))?;
        for (fk, fv) in obj {
            if !deal::ALLOWED_GRID_FILTER_KEYS.contains(&fk.as_str()) {
                return Err(deal::invalid(format!(
                    "grid filter field '{fk}' is not allowed"
                )));
            }
            if !fv.is_null() && !fv.is_string() {
                return Err(deal::invalid(format!(
                    "grid filter '{fk}' must be a string or null"
                )));
            }
        }
    }
    if let Some(sort) = fields.get("sort").filter(|v| !v.is_null()) {
        let obj = sort
            .as_object()
            .ok_or_else(|| deal::invalid("grid sort must be a JSON object with field and dir"))?;
        let field_ok = obj
            .get("field")
            .and_then(Value::as_str)
            .is_some_and(|f| deal::ALLOWED_GRID_SORT_FIELDS.contains(&f));
        let dir_ok = obj
            .get("dir")
            .and_then(Value::as_str)
            .is_some_and(|d| matches!(d, "asc" | "desc"));
        if obj.len() != 2 || !field_ok || !dir_ok {
            return Err(deal::invalid(
                "grid sort must specify an allowlisted field and dir (asc|desc)",
            ));
        }
    }
    Ok(())
}

fn validate_form_preview_body(
    fields: &serde_json::Map<String, Value>,
) -> Result<(), ProblemDetails> {
    for key in fields.keys() {
        if !ALLOWED_PREVIEW_BODY_KEYS.contains(&key.as_str()) {
            return Err(deal::invalid(format!(
                "field '{key}' is not allowed in invoice.form_preview"
            )));
        }
    }
    if let Some(req_fields) = fields.get("fields").filter(|v| !v.is_null()) {
        let arr = req_fields
            .as_array()
            .ok_or_else(|| deal::invalid("fields must be a list of allowlisted field names"))?;
        for item in arr {
            if !item
                .as_str()
                .is_some_and(|s| deal::ALLOWED_INVOICE_FIELDS.contains(&s))
            {
                return Err(deal::invalid(
                    "preview requested a forbidden or unknown field",
                ));
            }
        }
    }
    Ok(())
}

fn build_validated_invoice_screen(
    ctx: &TenantCtx,
) -> Result<deal::InvoiceScreenV2, ProblemDetails> {
    use aifina_core::jcs_sha256_hex;
    use aifina_ports::UiSchemaDocument;
    use aifina_studio::domain::catalog_guard::CatalogGuard;

    let schema_json = json!({
        "schemaVersion": deal::UI_SCHEMA_V2,
        "schemaId": "invoice",
        "revisionId": "cst_01J9Z8K4M2N6P8Q0R2S4T6V8W1",
        "title": "Invoice read view",
        "entityRef": "sibling.invoice",
        "brandOklch": ["0.62", "0.14", "245"],
        "root": {
            "id": "invoice_read_page",
            "component": "AfPage",
            "children": [
                {
                    "id": "invoice_read_form",
                    "component": "AfForm",
                    "children": [
                        {"id": "f_number", "component": "AfField", "bind": "/number", "fieldKind": "text", "label": "Number", "readOnly": true},
                        {"id": "f_date", "component": "AfField", "bind": "/date", "fieldKind": "date", "label": "Date", "readOnly": true},
                        {"id": "f_status", "component": "AfField", "bind": "/status", "fieldKind": "text", "label": "Status", "readOnly": true},
                        {"id": "f_total_gross", "component": "AfField", "bind": "/totalGross", "fieldKind": "money", "label": "Total gross", "readOnly": true},
                        {"id": "f_paid", "component": "AfField", "bind": "/paid", "fieldKind": "money", "label": "Paid", "readOnly": true},
                        {"id": "f_balance", "component": "AfField", "bind": "/balance", "fieldKind": "money", "label": "Balance", "readOnly": true},
                        {
                            "id": "invoice_register_grid",
                            "component": "AfDataGrid",
                            "queryRef": F1_GRID_WINDOW_VIEW,
                            "columns": [
                                {"key": "invoiceId", "title": "Invoice ID", "kind": "text"},
                                {"key": "number", "title": "Number", "kind": "text"},
                                {"key": "date", "title": "Date", "kind": "date"},
                                {"key": "status", "title": "Status", "kind": "text"},
                                {"key": "totalGross", "title": "Total gross", "kind": "money"},
                                {"key": "paid", "title": "Paid", "kind": "money"},
                                {"key": "balance", "title": "Balance", "kind": "money"},
                                {"key": "currency", "title": "Currency", "kind": "text"},
                                {"key": "revision", "title": "Revision", "kind": "text"}
                            ]
                        }
                    ]
                }
            ]
        }
    });
    let invalid =
        |e: String| ProblemDetails::from_code("aifina.studio.invalid_schema", e).with_status(500);
    let digest = jcs_sha256_hex(&schema_json).map_err(|e| invalid(e.to_string()))?;
    let document = UiSchemaDocument {
        form_key: "invoice".to_owned(),
        version: 2,
        schema_sha256: digest.clone(),
        schema_json,
    };
    CatalogGuard::from_schema()
        .map_err(|e| invalid(format!("{e:?}")))?
        .validate_renderer_document(&document)?;

    Ok(deal::InvoiceScreenV2 {
        schema: deal::UI_SCHEMA_V2.to_owned(),
        catalog_version: deal::UI_SCHEMA_V2.to_owned(),
        version: deal::F1_CONTRACT_VERSION.to_owned(),
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        revision: format!("rev_{}", &digest[..16]),
        fields: deal::ALLOWED_INVOICE_FIELDS
            .iter()
            .map(|&s| s.to_owned())
            .collect(),
        allowed_actions: deal::ALLOWED_READ_ACTIONS
            .iter()
            .map(|&s| s.to_owned())
            .collect(),
    })
}

fn reject_f1_mutation_payload(value: &Value) -> Result<(), ProblemDetails> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_F1_KEYS.contains(&k.as_str()) {
                    return Err(denied()
                        .with_hint("F1 delegated read forbids command or form-edit fields."));
                }
                if k == "schemaId" && v.as_str() == Some("ledger.manual_memo") {
                    return Err(denied().with_hint("F1 delegated read forbids ledger.manual_memo."));
                }
                reject_f1_mutation_payload(v)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_f1_mutation_payload(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn execute_deal_query(
    state: &ApiState,
    ctx: &TenantCtx,
    key: &str,
    filters: Value,
    cursor: Option<String>,
    limit: u32,
) -> Result<QueryPage, ProblemDetails> {
    let request = QueryRequest {
        view_key: key.into(),
        filters,
        cursor,
        limit,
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

async fn query(
    state: &ApiState,
    ctx: &TenantCtx,
    key: &str,
    id: &str,
    cursor: Option<String>,
) -> Result<QueryPage, ProblemDetails> {
    execute_deal_query(
        state,
        ctx,
        key,
        json!({"dealUuid":id,"cursor":cursor}),
        cursor,
        F1_MAX_GRID_LIMIT,
    )
    .await
}

fn has_link_admin_ability(state: &ApiState, ctx: &TenantCtx, now: i64) -> bool {
    let Ok(snapshot) = state.authz.compile_snapshot_for_ctx(ctx, now) else {
        return false;
    };
    aifina_authz::lookup_ability(LINK_ADMIN_ABILITY)
        .is_some_and(|spec| snapshot.effective_mask.contains_bit(spec.bit_index))
}
#[expect(
    clippy::too_many_arguments,
    reason = "barrier-5 seam admission validates route template, path, body, and F1 profile"
)]
pub(super) async fn admit(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    template: &str,
    path: &str,
    body: &mut Value,
    now: i64,
    f1_read: Option<&VerifiedF1Read>,
) -> Result<(), ProblemDetails> {
    if let Some(f1) = f1_read {
        if f1.binding.profile != DELEGATED_READ_PROFILE_V1
            || delegated_read_operation(method, path) != Some(f1.operation)
        {
            return Err(denied());
        }
        if template == PATH && method == "POST" {
            return Err(
                denied().with_hint("F1 delegated read profile forbids accounting commands.")
            );
        }
    }
    if matches!(
        template,
        SNAPSHOT_V2_PATH
            | BATCH_SNAPSHOT_V2_PATH
            | HISTORY_V2_PATH
            | SUBSCRIPTION_SNAPSHOT_V1_PATH
            | SUBSCRIPTION_CHANGES_V1_PATH
    ) {
        return settlement_v2::admit_v2(state, ctx, method, template, path, now, f1_read);
    }
    if template == SCREENS_INVOICE_PATH {
        if f1_read.is_none_or(|f1| f1.operation != "screens.invoice") || method != "GET" {
            return Err(denied().with_hint("F1 delegated read seam requires F1 profile."));
        }
        if state
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
            .1
            .is_some()
        {
            return Err(deal::forbidden_invoice_access());
        }
        return Ok(());
    }
    if matches!(template, GRID_WINDOW_PATH | FORM_PREVIEW_PATH) {
        if f1_read.is_none() {
            return Err(denied().with_hint("F1 delegated read seam requires F1 profile."));
        }
        if state
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
            .1
            .is_some()
        {
            return Err(deal::forbidden_invoice_access());
        }
        let fields = body
            .as_object()
            .ok_or_else(|| deal::invalid("expected JSON object body"))?;
        reject_f1_mutation_payload(body)?;
        if let Some(deal_id) = fields.get("dealUuid").and_then(Value::as_str) {
            uuid_v7(deal_id).map_err(|_| deal::hidden())?;
        }
        if template == GRID_WINDOW_PATH {
            validate_grid_window_body(fields)?;
        } else {
            validate_form_preview_body(fields)?;
        }
        return Ok(());
    }
    if template == ATTEMPT_PATH {
        if method != "GET" {
            return Err(denied());
        }
        if state
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
            .1
            .is_some()
        {
            return Err(deal::forbidden_invoice_access());
        }
        let mut segments = path.split('/').rev();
        let attempt_key = segments.next().ok_or_else(deal::hidden)?;
        let _attempts = segments.next().ok_or_else(deal::hidden)?;
        let deal_id = segments.next().ok_or_else(deal::hidden)?;
        uuid_v7(deal_id).map_err(|_| deal::hidden())?;
        attempt::validate_attempt_key(attempt_key)?;
        return Ok(());
    }
    if template == DETAIL_PATH {
        if f1_read.is_none_or(|f1| f1.operation != "deals.invoices.get") || method != "GET" {
            return Err(denied().with_hint("F1 delegated read seam requires F1 profile."));
        }
        if state
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
            .1
            .is_some()
        {
            return Err(deal::forbidden_invoice_access());
        }
        let mut segments = path.split('/').rev();
        let invoice_id = segments.next().ok_or_else(deal::hidden)?;
        let _invoices = segments.next().ok_or_else(deal::hidden)?;
        let deal_id = segments.next().ok_or_else(deal::hidden)?;
        uuid_v7(deal_id).map_err(|_| deal::hidden())?;
        aifina_core::DocumentId::parse(invoice_id).map_err(|_| deal::hidden())?;
        return Ok(());
    }
    if template != PATH {
        return Ok(());
    }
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
        if !create && f1_read.is_some() {
            if has_link_admin_ability(state, ctx, now) {
                let id = path.split('/').rev().nth(1).ok_or_else(deal::hidden)?;
                uuid_v7(id).map_err(|_| deal::hidden())?;
                if query(state, ctx, deal::LINK_STATUS, id, None)
                    .await
                    .is_err_and(|e| e.status == 404)
                {
                    return Err(deal::link_missing());
                }
            }
            return Err(deal::forbidden_invoice_access());
        }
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
#[serde(deny_unknown_fields)]
pub(crate) struct Page {
    cursor: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DetailQuery {
    revision: Option<String>,
    snapshot: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScreenQuery {
    version: Option<String>,
}

#[utoipa::path(get,path="/api/v1/seams/sibling/screens/invoice",operation_id="sibling_f1_screen_invoice",tag="sibling",security(("siblingToken"=[])),params(("version"=Option<String>,Query)),responses((status=200,description="Validated read-only aifina.ui/v2 invoice screen schema with zero write actions"),(status=403,description="Missing doc.primary.read or F1 profile"),(status=422,description="Unsupported schema version")))]
pub(crate) async fn screen_invoice(
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
    query: Result<Query<ScreenQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Some(Extension(_f1)) = f1.filter(|Extension(f)| f.operation == "screens.invoice") else {
        return jcs_problem_response(&denied());
    };
    let query = match query {
        Ok(Query(q)) => q,
        Err(e) => return jcs_problem_response(&deal::invalid(e)),
    };
    if let Some(version) = query.version.as_deref()
        && version != deal::UI_SCHEMA_V2
    {
        return jcs_problem_response(&deal::unsupported_schema_version(format!(
            "unsupported UI schema version '{version}'; expected {}",
            deal::UI_SCHEMA_V2
        )));
    }
    match build_validated_invoice_screen(&c.tenant_ctx) {
        Ok(screen) => jcs_json_response(StatusCode::OK, &screen, &[]),
        Err(prob) => jcs_problem_response(&prob),
    }
}

#[utoipa::path(get,path="/api/v1/seams/sibling/deals/{dealUuid}/invoices",operation_id="sibling_list_deal_invoice",tag="sibling",security(("siblingToken"=[])),params(("dealUuid"=String,Path),("cursor"=Option<String>,Query),("limit"=Option<u32>,Query)),responses((status=200,description="Visible invoice register (legacy or F1 v1 snapshot-bound format)"),(status=403,description="Missing doc.primary.read"),(status=404,description="Unknown deal or missing link for admitted admin"),(status=409,description="Stale cursor or snapshot")))]
pub(crate) async fn list(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
    Path(id): Path<String>,
    page: Result<Query<Page>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let page = match page {
        Ok(Query(page)) => page,
        Err(e) => return jcs_problem_response(&deal::invalid(e)),
    };
    let Some(Extension(f1)) = f1 else {
        if page.limit.is_some() {
            return jcs_problem_response(&deal::invalid("limit is only supported in F1 profile"));
        }
        return super::personas::query_response(
            &c,
            query(&s, &c.tenant_ctx, deal::LIST, &id, page.cursor).await,
        );
    };
    if f1.operation != "deals.invoices.list" {
        return jcs_problem_response(&denied());
    }
    let limit = page.limit.unwrap_or(deal::F1_MAX_PAGE_LIMIT);
    if !(1..=deal::F1_MAX_PAGE_LIMIT).contains(&limit) {
        return jcs_problem_response(&deal::invalid("limit must be between 1 and 50"));
    }
    let filters = json!({
        "dealUuid": id,
        "cursor": page.cursor,
        "limit": limit,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
    });
    super::personas::query_response(
        &c,
        execute_deal_query(
            &s,
            &c.tenant_ctx,
            deal::LIST_V1,
            filters,
            page.cursor,
            limit,
        )
        .await,
    )
}

#[utoipa::path(get,path="/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}",operation_id="sibling_get_deal_invoice",tag="sibling",security(("siblingToken"=[])),params(("dealUuid"=String,Path),("invoiceId"=String,Path),("revision"=Option<String>,Query),("snapshot"=Option<String>,Query)),responses((status=200,description="One deal-linked F1 v1 invoice with accounting date and balance"),(status=403,description="Missing doc.primary.read or F1 profile"),(status=404,description="Unknown or inaccessible deal/invoice"),(status=409,description="Stale document revision or snapshot")))]
pub(crate) async fn get_invoice(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
    Path((deal_uuid, invoice_id)): Path<(String, String)>,
    detail: Result<Query<DetailQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Some(Extension(f1)) = f1.filter(|Extension(f)| f.operation == "deals.invoices.get") else {
        return jcs_problem_response(&denied());
    };
    let detail = match detail {
        Ok(Query(detail)) => detail,
        Err(e) => return jcs_problem_response(&deal::invalid(e)),
    };
    let mut filters = json!({
        "dealUuid": deal_uuid,
        "invoiceId": invoice_id,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
    });
    if let Some(rev) = detail.revision {
        filters["revision"] = json!(rev);
    }
    if let Some(snap) = detail.snapshot {
        filters["snapshot"] = json!(snap);
    }
    if let Err(prob) = s.sibling.write_guard.verify_receipt_read_without_seat(
        &s,
        &c.tenant_ctx,
        f1.aifina_policy_epoch,
        current_epoch_secs(&s),
    ) {
        return jcs_problem_response(&prob);
    }
    super::personas::query_response(
        &c,
        execute_deal_query(&s, &c.tenant_ctx, deal::GET, filters, None, 1).await,
    )
}
#[utoipa::path(post,path="/api/v1/seams/sibling/deals/{dealUuid}/invoices",operation_id="sibling_create_deal_invoice",tag="sibling",security(("siblingToken"=[])),params(("dealUuid"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="Confirmed directionId, primary document and optional renderData"),responses((status=201,description="Deal invoice draft saved with command receipt"),(status=403,description="Missing or invalid write admission or seat lease"),(status=404,description="Unknown deal or direction"),(status=409,description="Stale policy epoch")))]
pub(crate) async fn create(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    headers: axum::http::HeaderMap,
    f1: Option<Extension<VerifiedF1Read>>,
    local: Option<Extension<LocalReceipt>>,
    write_admission: Option<Extension<crate::production::WriteAdmissionRequest>>,
    seat_grant: Option<Extension<aifina_ports::licensing::seat_lease::SeatLeaseGrant>>,
) -> Response {
    use crate::production::sibling_write_guard::{
        missing_admission_refusal, parse_seat_grant_header, parse_write_admission_header,
    };

    if f1.is_some() {
        return jcs_problem_response(
            &denied().with_hint("F1 delegated read profile forbids accounting commands."),
        );
    }
    let live_epoch = s
        .explicit_policy_epoch(&c.tenant_ctx.org_id)
        .unwrap_or(c.tenant_ctx.policy_epoch);
    let admission = match parse_write_admission_header(&headers) {
        Ok(Some(req)) => req,
        Ok(None) => match write_admission {
            Some(Extension(req)) => req,
            None => {
                return jcs_problem_response(&missing_admission_refusal(
                    "aifina.auth.write_admission_required",
                    "Delegated draft write requires explicit write admission (fail-closed).",
                    "entry",
                    live_epoch,
                    "",
                ));
            }
        },
        Err(prob) => return jcs_problem_response(&prob),
    };
    let grant = match parse_seat_grant_header(&headers) {
        Ok(Some(g)) => g,
        Ok(None) => match seat_grant {
            Some(Extension(g)) => g,
            None => {
                return jcs_problem_response(&missing_admission_refusal(
                    "SEAT_LEASE_INVALID",
                    "Active S07 seat lease is required for draft write admission (fail-closed).",
                    "entry",
                    live_epoch,
                    &admission.operation_id,
                ));
            }
        },
        Err(prob) => return jcs_problem_response(&prob),
    };
    let entry_now_secs = current_epoch_secs(&s);
    if let Err(prob) = s.sibling.write_guard.verify_write_admission(
        &s,
        &c.tenant_ctx,
        &admission,
        Some(&grant),
        entry_now_secs,
        "entry",
    ) {
        return jcs_problem_response(&prob);
    }
    let Some(host) = s.sibling.sqlite.as_deref() else {
        // Re-verify immediately before dispatch/commit using live ApiState and current clock.
        let pre_commit_now_secs = current_epoch_secs(&s);
        if let Err(prob) = s.sibling.write_guard.verify_write_admission(
            &s,
            &c.tenant_ctx,
            &admission,
            Some(&grant),
            pre_commit_now_secs,
            "pre_commit",
        ) {
            return jcs_problem_response(&prob);
        }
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
    // Re-verify immediately before commit using live ApiState and fresh timestamp.
    let pre_commit_now_secs = current_epoch_secs(&s);
    if let Err(prob) = s.sibling.write_guard.verify_write_admission(
        &s,
        &c.tenant_ctx,
        &admission,
        Some(&grant),
        pre_commit_now_secs,
        "pre_commit",
    ) {
        return jcs_problem_response(&prob);
    }
    let store = LocalDeals(host, pre_commit_now_secs.saturating_mul(1000));
    let receipt = match LocalCommand(store, &local.fingerprint)
        .dispatch(&c.tenant_ctx, cmd)
        .await
    {
        Ok(r) => r,
        Err(p) => return jcs_problem_response(&p),
    };
    receipt_response(&c.tenant_ctx, receipt)
}

#[utoipa::path(post,path="/api/v1/seams/sibling/invoice/grid-window",operation_id="sibling_f1_invoice_grid_window",tag="sibling",security(("siblingToken"=[])),request_body(content=Object,description="Read-only F1 invoice grid window request (dealUuid, snapshot, filter, sort, cursor, limit <= 50)"),responses((status=200,description="Read-only invoice grid window via SemanticQuery"),(status=403,description="Denied by F1 read-only seam")))]
pub(crate) async fn grid_window(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
) -> Response {
    let Some(Extension(f1)) = f1.filter(|Extension(f)| f.operation == "invoice.grid_window") else {
        return jcs_problem_response(&denied());
    };
    let cursor = c
        .parsed_body
        .get("cursor")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let limit = c
        .parsed_body
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=F1_MAX_GRID_LIMIT).contains(n))
        .unwrap_or(F1_MAX_GRID_LIMIT);
    let request = QueryRequest {
        view_key: F1_GRID_WINDOW_VIEW.into(),
        filters: json!({
            "operation": f1.operation,
            "mappingVersion": f1.binding.mapping_version,
            "assignmentEpoch": f1.binding.assignment_epoch,
            "request": c.parsed_body,
        }),
        cursor,
        limit,
    };
    super::personas::query_response(&c, s.semantic_query.execute(&c.tenant_ctx, request).await)
}

#[utoipa::path(post,path="/api/v1/seams/sibling/invoice/form-preview",operation_id="sibling_f1_invoice_form_preview",tag="sibling",security(("siblingToken"=[])),request_body(content=Object,description="Read-only F1 invoice form preview request (dealUuid, invoiceId, snapshot; no edit or FormSession mutation)"),responses((status=200,description="Read-only invoice form preview via SemanticQuery"),(status=403,description="Denied by F1 read-only seam")))]
pub(crate) async fn form_preview(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
) -> Response {
    let Some(Extension(f1)) = f1.filter(|Extension(f)| f.operation == "invoice.form_preview")
    else {
        return jcs_problem_response(&denied());
    };
    let request = QueryRequest {
        view_key: F1_FORM_PREVIEW_VIEW.into(),
        filters: json!({
            "operation": f1.operation,
            "mappingVersion": f1.binding.mapping_version,
            "assignmentEpoch": f1.binding.assignment_epoch,
            "request": c.parsed_body,
        }),
        cursor: None,
        limit: 1,
    };
    super::personas::query_response(&c, s.semantic_query.execute(&c.tenant_ctx, request).await)
}
#[path = "sibling_deals_v2.rs"]
pub(crate) mod v2;

pub(crate) fn receipt_response(
    ctx: &TenantCtx,
    mut receipt: aifina_ports::CommandReceipt,
) -> Response {
    if let Some(version) = receipt.data.get("schemaVersion") {
        if version.as_str() != Some(v2::RECEIPT_SCHEMA_V2) {
            return jcs_problem_response(&deal::unsupported_schema_version(format!(
                "unsupported sibling receipt schemaVersion; expected {}",
                v2::RECEIPT_SCHEMA_V2
            )));
        }
        if let Err(prob) = v2::validate_and_sync_receipt_v2(&mut receipt) {
            return jcs_problem_response(&prob);
        }
        return emit_command_response(ctx, receipt, true);
    }
    let invoice = match serde_json::from_value::<aifina_core::DocumentId>(
        receipt.data["invoiceId"].clone(),
    ) {
        Ok(id) => id,
        Err(e) => return jcs_problem_response(&aifina_bridges::sibling::unavailable(e)),
    };
    receipt.data = json!({"invoiceId":invoice});
    emit_command_response(ctx, receipt, false)
}
pub(crate) fn command_response(
    ctx: &TenantCtx,
    mut receipt: aifina_ports::CommandReceipt,
) -> Response {
    let is_v2 = receipt
        .data
        .get("schemaVersion")
        .and_then(Value::as_str)
        .is_some_and(|v| v == v2::RECEIPT_SCHEMA_V2);
    if is_v2 && let Err(prob) = v2::validate_and_sync_receipt_v2(&mut receipt) {
        return jcs_problem_response(&prob);
    }
    emit_command_response(ctx, receipt, is_v2)
}
fn emit_command_response(
    ctx: &TenantCtx,
    receipt: aifina_ports::CommandReceipt,
    is_v2: bool,
) -> Response {
    let status =
        StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let meta_replayed = if is_v2 {
        receipt.idempotency_replayed
    } else {
        false
    };
    let env = SuccessEnvelope {
        data: receipt.data,
        meta: ResponseMeta {
            request_id: receipt.cmd_receipt_id.to_string(),
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            policy_epoch: ctx.policy_epoch,
            idempotency_replayed: meta_replayed,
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
