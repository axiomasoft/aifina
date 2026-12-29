//! Authenticated semantic turnover report over the canonical response pipeline.
use crate::{middleware::PipelineRequestContext, router::ApiState, wire::jcs_problem_response};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use aifina_store_pg::adapters::journal::analytics::VIEW;
use aifina_studio::adapters::{
    DraftState, WindowSession,
    spreadsheet::{
        EXTENDED_MAX_ROWS, PasteCapability, PasteColumnSpec, PasteColumnType, PasteRejection,
        TypedCellValue, TypedPasteDocument, TypedPasteRequest,
    },
};
use axum::{
    extract::{Extension, State},
    http::HeaderMap,
    response::Response,
};
use std::sync::Arc;

#[utoipa::path(post,path="/api/v1/analytics/query", operation_id="analytics_query",tag="analytics",
    params(("X-Axioma-Write-Lsn"=Option<String>,Header,description="Minimum replay position")),
    request_body(content=Object,description="QueryRequest for analytics.turnover with period, bookCode and currency filters"),
    responses((status=200,description="Canonical grouped turnovers"),(status=403,description="Incomplete ledger scope")))]
pub(crate) async fn query(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let request = (|| {
        let mut q: QueryRequest =
            serde_json::from_value(c.parsed_body.clone()).map_err(|e| e.to_string())?;
        if q.view_key != VIEW {
            return Err("expected analytics.turnover".to_owned());
        }
        if let Some(lsn) = headers.get("X-Axioma-Write-Lsn") {
            let raw = lsn.to_str().map_err(|e| e.to_string())?;
            if !q.filters.is_object() {
                return Err("expected filters object".into());
            }
            q.filters["minWalLsn"] = raw.into();
        }
        if let Some(v) = q.filters.get("minWalLsn")
            && v.as_str()
                .and_then(aifina_store_pg::placement_router::parse_valid_pg_lsn)
                .is_none()
        {
            return Err("invalid minimum WAL LSN".into());
        }
        Ok(q)
    })();
    match request {
        Ok(q) => super::personas::execute_query(s, c, q).await,
        Err(e) => jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", e).with_status(400),
        ),
    }
}

/// Evaluate AI-free logistics expense variance with exact rational share comparison.
#[utoipa::path(
    post,
    path = "/api/v1/analytics/logistics-variance",
    operation_id = "analytics_logistics_variance",
    tag = "analytics",
    request_body(content = Object, description = "LogisticsVarianceRequest with basePeriod, currentPeriod, basisRef and orgId"),
    responses(
        (status = 200, description = "Authoritative exact rational logistics variance response"),
        (status = 403, description = "Missing report.mgmt.read or organization mismatch"),
        (status = 422, description = "Invalid payload or currency mismatch")
    )
)]
pub(crate) async fn logistics_variance(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let now = crate::middleware::current_epoch_secs(&s);
    let allowed = s
        .authz
        .evaluate_and_record_trace(&c.tenant_ctx, "report.mgmt.read", &Default::default(), now)
        .is_ok_and(|(_, denied)| denied.is_none());
    if !allowed {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Missing report.mgmt.read permission",
            )
            .with_status(403),
        );
    }
    let visible_dirs = c.tenant_ctx.visible_direction_ids.trim();
    if visible_dirs.is_empty() {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Caller has no visible directions for logistics variance",
            )
            .with_status(403),
        );
    }
    let has_inline_periods =
        c.parsed_body.get("basePeriod").is_some() && c.parsed_body.get("currentPeriod").is_some();
    let is_scoped = visible_dirs != "*";
    let has_period_bounds = c.parsed_body.get("baseStart").is_some()
        && c.parsed_body.get("baseEnd").is_some()
        && c.parsed_body.get("currentStart").is_some()
        && c.parsed_body.get("currentEnd").is_some();

    let req: aifina_analytics::reports::logistics_variance::LogisticsVarianceRequest = if is_scoped
        || (!has_inline_periods && has_period_bounds)
    {
        // Never trust client-supplied totals for direction-scoped callers or server-sourced queries:
        // fetch period rows from the store filtered strictly by `visible_direction_ids`.
        let org_id = match c
            .parsed_body
            .get("orgId")
            .and_then(serde_json::Value::as_str)
        {
            Some(raw) => match aifina_core::OrgId::parse(raw) {
                Ok(id) => id,
                Err(_) => {
                    return jcs_problem_response(
                        &ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            "Invalid orgId in logistics variance request",
                        )
                        .with_status(422),
                    );
                }
            },
            None => c.tenant_ctx.org_id.clone(),
        };
        if org_id != c.tenant_ctx.org_id {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Logistics variance organization does not match authenticated context",
                )
                .with_status(403),
            );
        }
        let base_start = c
            .parsed_body
            .get("baseStart")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                c.parsed_body
                    .get("basePeriod")
                    .and_then(|p| p.get("startDay"))
                    .and_then(serde_json::Value::as_str)
            });
        let base_end = c
            .parsed_body
            .get("baseEnd")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                c.parsed_body
                    .get("basePeriod")
                    .and_then(|p| p.get("endDay"))
                    .and_then(serde_json::Value::as_str)
            });
        let current_start = c
            .parsed_body
            .get("currentStart")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                c.parsed_body
                    .get("currentPeriod")
                    .and_then(|p| p.get("startDay"))
                    .and_then(serde_json::Value::as_str)
            });
        let current_end = c
            .parsed_body
            .get("currentEnd")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                c.parsed_body
                    .get("currentPeriod")
                    .and_then(|p| p.get("endDay"))
                    .and_then(serde_json::Value::as_str)
            });
        let (Some(bs), Some(be), Some(cs), Some(ce)) =
            (base_start, base_end, current_start, current_end)
        else {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.analytics.logistics_source_unavailable",
                    "Logistics source breakdown for the requested period is not connected yet",
                )
                .with_status(404),
            );
        };
        let currency = c
            .parsed_body
            .get("currency")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("RUB");
        let category_key = c
            .parsed_body
            .get("categoryKey")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("logistics");
        let revenue_category_key = c
            .parsed_body
            .get("revenueCategoryKey")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("revenue");
        let book_code = c
            .parsed_body
            .get("bookCode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("MGMT");
        let query_filters = serde_json::json!({
            "baseStart": bs,
            "baseEnd": be,
            "currentStart": cs,
            "currentEnd": ce,
            "currency": currency,
            "categoryKey": category_key,
            "revenueCategoryKey": revenue_category_key,
            "bookCode": book_code,
        });
        let page = match s
            .semantic_query
            .execute(
                &c.tenant_ctx,
                QueryRequest {
                    view_key: "analytics.logistics_variance.rows".into(),
                    filters: query_filters,
                    cursor: None,
                    limit: 500,
                },
            )
            .await
        {
            Ok(p) => p,
            Err(e) => {
                return jcs_problem_response(
                    &e.with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
                );
            }
        };
        let merged = serde_json::json!({
            "id": c.parsed_body.get("id").and_then(serde_json::Value::as_str).unwrap_or("logistics-variance"),
            "orgId": org_id,
            "basisRef": c.parsed_body.get("basisRef").and_then(serde_json::Value::as_str).unwrap_or("ledger.pnl.logistics"),
            "categoryKey": category_key,
            "currency": currency,
            "title": c.parsed_body.get("title").and_then(serde_json::Value::as_str).unwrap_or("Изменение расходов на логистику"),
            "basePeriod": page.data["basePeriod"],
            "currentPeriod": page.data["currentPeriod"],
            "expectedPeriod": {
                "baseStart": bs,
                "baseEnd": be,
                "currentStart": cs,
                "currentEnd": ce,
            }
        });
        match serde_json::from_value(merged) {
            Ok(v) => v,
            Err(e) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                        .with_status(422),
                );
            }
        }
    } else if !has_inline_periods {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.analytics.logistics_source_unavailable",
                "Logistics source breakdown for the requested period is not connected yet",
            )
            .with_status(404),
        );
    } else {
        match serde_json::from_value(c.parsed_body.clone()) {
            Ok(v) => v,
            Err(e) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                        .with_status(422),
                );
            }
        }
    };
    match aifina_analytics::reports::logistics_variance::evaluate_logistics_variance(
        &c.tenant_ctx.org_id,
        req,
    ) {
        Ok(resp) => crate::wire::jcs_json_response(axum::http::StatusCode::OK, &resp, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}

type SessionOwner = (
    aifina_core::TenantId,
    aifina_core::OrgId,
    aifina_core::ActorId,
    aifina_core::SessionId,
);

pub(crate) type GridSessions = OwnerSessions<WindowSession>;

/// Per-router form session registry supporting both legacy owner-scoped drafts
/// and isolated `(tenant, org, actor, session, documentId, instanceId)` instances.
#[derive(Default)]
pub(crate) struct FormSessions {
    legacy: OwnerSessions<DraftState>,
    scoped: std::sync::Mutex<ScopedFormRegistry>,
}

type ScopedInstanceKey = (SessionOwner, String, String);
type AttemptOutcomeKey = (
    aifina_core::TenantId,
    aifina_core::OrgId,
    aifina_core::ActorId,
    String,
    aifina_core::PrefixedUlid,
);

const MAX_SCOPED_INSTANCES: usize = 1024;

#[derive(Default)]
struct ScopedFormRegistry {
    instances: std::collections::BTreeMap<ScopedInstanceKey, ScopedDocumentForm>,
    doc_owners: std::collections::BTreeMap<String, (aifina_core::TenantId, aifina_core::OrgId)>,
    doc_schemas: std::collections::BTreeMap<String, (String, aifina_core::CurrencyCode)>,
    row_owners:
        std::collections::BTreeMap<(aifina_core::TenantId, aifina_core::OrgId, String), String>,
    /// Session-independent committed operation receipts for cross-session recovery reconciliation.
    op_outcomes: std::collections::BTreeMap<AttemptOutcomeKey, (u64, u64, serde_json::Value)>,
}

fn record_attempt_outcome(
    reg: &mut ScopedFormRegistry,
    ctx: &aifina_core::TenantCtx,
    document_id: &str,
    op: &aifina_core::PrefixedUlid,
    receipt: &serde_json::Value,
) {
    let mut stored = receipt.clone();
    if let Some(obj) = stored.as_object_mut() {
        obj.insert("status".to_owned(), serde_json::json!("applied"));
    }
    reg.op_outcomes.insert(
        (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            ctx.actor_id.clone(),
            document_id.to_owned(),
            op.clone(),
        ),
        (ctx.policy_epoch, ctx.staff_epoch, stored),
    );
}

enum FormHandleError {
    Problem(Box<ProblemDetails>),
    PasteRejection(Box<PasteRejection>),
}

impl From<ProblemDetails> for FormHandleError {
    fn from(value: ProblemDetails) -> Self {
        Self::Problem(Box::new(value))
    }
}

struct ScopedDocumentForm {
    schema_id: String,
    currency: aifina_core::CurrencyCode,
    sequence: u64,
    revision: u32,
    latest_op: Option<aifina_core::PrefixedUlid>,
    /// Addressed money cells keyed by `(row_id, field)` so `price` never overwrites `amount`.
    cells: std::collections::BTreeMap<(String, String), i64>,
    refs: std::collections::BTreeMap<(String, String), serde_json::Value>,
    range_keys: Vec<aifina_core::PrefixedUlid>,
    paste_doc: Option<TypedPasteDocument>,
    paste_total: Option<aifina_core::Money>,
    paste_rows:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, serde_json::Value>>,
}

fn format_qty_scaled_11(value: aifina_core::QtyScaled11) -> String {
    let raw = value.0;
    let sign = if raw < 0 { "-" } else { "" };
    let abs = raw.unsigned_abs();
    let scale = aifina_core::QtyScaled11::SCALE.unsigned_abs();
    let whole = abs / scale;
    let frac = abs % scale;
    if frac == 0 {
        return format!("{sign}{whole}");
    }
    let mut frac_str = format!("{frac:011}");
    while frac_str.ends_with('0') {
        frac_str.pop();
    }
    format!("{sign}{whole}.{frac_str}")
}

fn authoritative_paste_column(name: &str) -> Result<PasteColumnSpec, ProblemDetails> {
    let kind = match name {
        "qty" | "quantity" => PasteColumnType::Quantity,
        "price" | "amount" | "unitPrice" | "lineTotal" => PasteColumnType::Money,
        _ => {
            return Err(ProblemDetails::from_code(
                "aifina.studio.unknown_column",
                format!("column '{name}' is not allowed for spreadsheet paste"),
            )
            .with_status(422));
        }
    };
    Ok(PasteColumnSpec {
        name: name.to_owned(),
        kind,
        editable: true,
    })
}

fn authoritative_paste_schema(schema_id: &str) -> Vec<PasteColumnSpec> {
    let _ = schema_id;
    vec![
        PasteColumnSpec {
            name: "qty".to_owned(),
            kind: PasteColumnType::Quantity,
            editable: true,
        },
        PasteColumnSpec {
            name: "quantity".to_owned(),
            kind: PasteColumnType::Quantity,
            editable: true,
        },
        PasteColumnSpec {
            name: "price".to_owned(),
            kind: PasteColumnType::Money,
            editable: true,
        },
        PasteColumnSpec {
            name: "amount".to_owned(),
            kind: PasteColumnType::Money,
            editable: true,
        },
        PasteColumnSpec {
            name: "unitPrice".to_owned(),
            kind: PasteColumnType::Money,
            editable: true,
        },
        PasteColumnSpec {
            name: "lineTotal".to_owned(),
            kind: PasteColumnType::Money,
            editable: true,
        },
    ]
}

fn parse_expected_revision(raw: Option<&serde_json::Value>) -> Result<Option<u32>, ProblemDetails> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if let Some(n) = val.as_u64() {
        let rev = u32::try_from(n).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "expectedRevision out of range",
            )
            .with_status(422)
        })?;
        return Ok(Some(rev));
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        let digits = trimmed.strip_prefix("rev_").unwrap_or(trimmed);
        let rev = digits.parse::<u32>().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid expectedRevision",
            )
            .with_status(422)
        })?;
        return Ok(Some(rev));
    }
    Err(ProblemDetails::from_code(
        "aifina.validation.invalid_payload",
        "invalid expectedRevision",
    )
    .with_status(422))
}

fn typed_cell_to_json(val: TypedCellValue) -> serde_json::Value {
    match val {
        TypedCellValue::Quantity(q) => serde_json::Value::String(format_qty_scaled_11(q)),
        TypedCellValue::Money(m) => serde_json::json!({
            "minor": m.minor.to_string(),
            "currency": m.currency.as_str(),
        }),
    }
}

impl ScopedDocumentForm {
    fn new(schema_id: String, currency: aifina_core::CurrencyCode) -> Self {
        Self {
            schema_id,
            currency,
            sequence: 0,
            revision: 0,
            latest_op: None,
            cells: std::collections::BTreeMap::new(),
            refs: std::collections::BTreeMap::new(),
            range_keys: Vec::new(),
            paste_doc: None,
            paste_total: None,
            paste_rows: std::collections::BTreeMap::new(),
        }
    }

    fn compute_total(&self) -> Result<aifina_core::Money, ProblemDetails> {
        if let Some(total) = self.paste_total {
            return Ok(total);
        }
        let mut total: i64 = 0;
        for ((_, field), minor) in &self.cells {
            if field == "amount" {
                total = total.checked_add(*minor).ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.studio.invalid_edit",
                        "document total overflow",
                    )
                    .with_status(422)
                })?;
            }
        }
        Ok(aifina_core::Money {
            minor: total,
            currency: self.currency,
        })
    }

    fn snapshot(
        &self,
        document_id: &str,
        instance_id: &str,
    ) -> Result<serde_json::Value, ProblemDetails> {
        let total = self.compute_total()?;
        let mut rows = serde_json::Map::new();
        let mut cells_map = serde_json::Map::new();
        let mut row_fields: std::collections::BTreeMap<
            String,
            serde_json::Map<String, serde_json::Value>,
        > = std::collections::BTreeMap::new();
        let mut row_key_set = std::collections::BTreeSet::new();
        for ((row_id, field), minor) in &self.cells {
            let money_json = serde_json::json!({
                "minor": minor.to_string(),
                "currency": self.currency.as_str(),
            });
            cells_map.insert(format!("{row_id}:{field}"), money_json.clone());
            row_fields
                .entry(row_id.clone())
                .or_default()
                .insert(field.clone(), money_json.clone());
            row_key_set.insert(row_id.clone());
            if field == "amount" {
                rows.insert(row_id.clone(), money_json);
            }
        }
        let mut refs = serde_json::Map::new();
        for ((row_id, field), val) in &self.refs {
            refs.insert(format!("{row_id}:{field}"), val.clone());
            row_fields
                .entry(row_id.clone())
                .or_default()
                .insert(field.clone(), val.clone());
            row_key_set.insert(row_id.clone());
        }
        let mut row_fields_json = serde_json::Map::new();
        for (row_id, fields) in row_fields {
            row_fields_json.insert(row_id, serde_json::Value::Object(fields));
        }
        let mut paste_rows = serde_json::Map::new();
        for (row_id, cells) in &self.paste_rows {
            let mut obj = serde_json::Map::new();
            for (k, v) in cells {
                obj.insert(k.clone(), v.clone());
            }
            paste_rows.insert(row_id.clone(), serde_json::Value::Object(obj));
        }
        let row_keys: Vec<String> = if !self.range_keys.is_empty() {
            self.range_keys.iter().map(ToString::to_string).collect()
        } else {
            row_key_set.into_iter().collect()
        };
        Ok(serde_json::json!({
            "documentId": document_id,
            "instanceId": instance_id,
            "schemaId": self.schema_id,
            "sequence": self.sequence,
            "revision": self.revision,
            "currency": self.currency.as_str(),
            "rows": rows,
            "cells": cells_map,
            "rowFields": row_fields_json,
            "pasteRows": paste_rows,
            "refs": refs,
            "rowKeys": row_keys,
            "total": {
                "minor": total.minor.to_string(),
                "currency": total.currency.as_str(),
            },
        }))
    }
}

fn ensure_registered_document(
    reg: &ScopedFormRegistry,
    ctx: &aifina_core::TenantCtx,
    document_id: &str,
) -> Result<(String, aifina_core::CurrencyCode), ProblemDetails> {
    let Some((owner_tenant, owner_org)) = reg.doc_owners.get(document_id) else {
        return Err(ProblemDetails::from_code(
            "aifina.studio.document_not_found",
            "document is not registered in form owner registry",
        )
        .with_status(404));
    };
    if owner_tenant != &ctx.tenant_id || owner_org != &ctx.org_id {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "document belongs to another organization or tenant",
        )
        .with_status(403));
    }
    let meta = reg.doc_schemas.get(document_id).cloned().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.studio.document_not_found",
            "document schema metadata missing",
        )
        .with_status(404)
    })?;
    Ok(meta)
}

fn verify_owned_row(
    reg: &ScopedFormRegistry,
    ctx: &aifina_core::TenantCtx,
    document_id: &str,
    row_id: &str,
) -> Result<(), ProblemDetails> {
    let row_owner_key = (ctx.tenant_id.clone(), ctx.org_id.clone(), row_id.to_owned());
    let Some(owning_doc) = reg.row_owners.get(&row_owner_key) else {
        return Err(ProblemDetails::from_code(
            "aifina.studio.unknown_row_key",
            "row key is not registered for this document",
        )
        .with_status(422)
        .with_hint("Allocate or register the document row keys before applying edits."));
    };
    if owning_doc != document_id {
        return Err(ProblemDetails::from_code(
            "aifina.studio.foreign_row_key",
            "row key belongs to another document",
        )
        .with_status(422)
        .with_hint(
            "Reload the target document instance from its latest revision and retry with a row owned by this document.",
        ));
    }
    Ok(())
}

impl FormSessions {
    fn handle(
        &self,
        ctx: &aifina_core::TenantCtx,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, FormHandleError> {
        let has_doc = body.get("documentId").is_some();
        let has_inst = body.get("instanceId").is_some();
        if !has_doc && !has_inst {
            // Preserve the legacy owner-scoped DraftState adapter unchanged.
            let receipt = self.legacy.session(ctx)?.edit(body)?;
            return serde_json::to_value(receipt).map_err(|e| {
                FormHandleError::Problem(Box::new(
                    ProblemDetails::from_code("aifina.studio.invalid_session", e.to_string())
                        .with_status(500),
                ))
            });
        }
        let invalid = |msg: &str| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
        };
        let document_id = body
            .get("documentId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty documentId"))?
            .to_owned();
        let instance_id = body
            .get("instanceId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty instanceId"))?
            .to_owned();
        let owner: SessionOwner = (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            ctx.actor_id.clone(),
            ctx.session_id.clone(),
        );
        let key = (owner, document_id.clone(), instance_id.clone());
        let mut reg = self.scoped.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "form lock poisoned")
                .with_status(500)
        })?;
        // Enforce tenant/org ownership of the document before reading or mutating any state.
        if let Some((owner_tenant, owner_org)) = reg.doc_owners.get(&document_id)
            && (owner_tenant != &ctx.tenant_id || owner_org != &ctx.org_id)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "document belongs to another organization or tenant",
            )
            .with_status(403)
            .into());
        }
        let kind = body.get("kind").and_then(serde_json::Value::as_str);
        if kind == Some("RegisterDocument") {
            let schema_id = body
                .get("schemaId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("docs.goods_receipt")
                .to_owned();
            if schema_id != "docs.goods_receipt" && schema_id != "ledger.manual_memo" {
                return Err(
                    ProblemDetails::from_code("aifina.studio.unknown_schema", schema_id)
                        .with_status(422)
                        .into(),
                );
            }
            let currency_raw = body
                .get("currency")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("RUB");
            let currency: aifina_core::CurrencyCode =
                serde_json::from_value(serde_json::Value::String(currency_raw.to_owned()))
                    .map_err(|e| invalid(&e.to_string()))?;
            let raw_rows = body
                .get("rows")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| invalid("missing rows"))?;
            let mut parsed_rows = Vec::with_capacity(raw_rows.len());
            for item in raw_rows {
                let s = item.as_str().ok_or_else(|| invalid("invalid row key"))?;
                parsed_rows.push(
                    aifina_core::PrefixedUlid::parse(s)
                        .map_err(|e| invalid(&e.to_string()))?
                        .to_string(),
                );
            }
            // Reject conflicting ownership of any row BEFORE mutating registry state.
            for rid in &parsed_rows {
                let row_key = (ctx.tenant_id.clone(), ctx.org_id.clone(), rid.clone());
                if let Some(existing_doc) = reg.row_owners.get(&row_key)
                    && existing_doc != &document_id
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.foreign_row_key",
                        "row key already belongs to another document",
                    )
                    .with_status(422)
                    .into());
                }
            }
            if let Some((existing_schema, existing_cur)) = reg.doc_schemas.get(&document_id)
                && (existing_schema != &schema_id || existing_cur != &currency)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.schema_mismatch",
                    "document already registered with different schema or currency",
                )
                .with_status(422)
                .into());
            }
            reg.doc_owners
                .entry(document_id.clone())
                .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
            reg.doc_schemas
                .entry(document_id.clone())
                .or_insert_with(|| (schema_id.clone(), currency));
            for rid in &parsed_rows {
                reg.row_owners.insert(
                    (ctx.tenant_id.clone(), ctx.org_id.clone(), rid.clone()),
                    document_id.clone(),
                );
            }
            return Ok(serde_json::json!({
                "documentId": document_id,
                "instanceId": instance_id,
                "schemaId": schema_id,
                "currency": currency.as_str(),
                "registeredRows": parsed_rows,
            }));
        }
        if kind == Some("CloseInstance") {
            let removed = reg.instances.remove(&key).is_some();
            if !removed {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.instance_not_found",
                    "form instance not found",
                )
                .with_status(404)
                .into());
            }
            return Ok(serde_json::json!({
                "closed": true,
                "documentId": document_id,
                "instanceId": instance_id,
                "activeInstances": reg.instances.len(),
            }));
        }
        if kind == Some("ReadInstance") {
            let form = reg.instances.get(&key).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.studio.instance_not_found",
                    "form instance not found",
                )
                .with_status(404)
            })?;
            return Ok(form.snapshot(&document_id, &instance_id)?);
        }
        if kind == Some("QueryAttemptOutcome") {
            ensure_registered_document(&reg, ctx, &document_id)?;
            let op_str = body
                .get("clientOpId")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid("missing operation"))?;
            let op =
                aifina_core::PrefixedUlid::parse(op_str).map_err(|e| invalid(&e.to_string()))?;
            let outcome_key = (
                ctx.tenant_id.clone(),
                ctx.org_id.clone(),
                ctx.actor_id.clone(),
                document_id.clone(),
                op.clone(),
            );
            let Some((policy_epoch, staff_epoch, receipt)) = reg.op_outcomes.get(&outcome_key)
            else {
                return Ok(serde_json::json!({
                    "status": "unknown",
                    "ackClientOpId": op.to_string(),
                    "documentId": document_id,
                }));
            };
            if *policy_epoch != ctx.policy_epoch || *staff_epoch != ctx.staff_epoch {
                return Err(aifina_studio::adapters::pending_recovery::safe_access_denied().into());
            }
            return Ok(receipt.clone());
        }
        if kind == Some("ResolveRangeKeys") {
            let schema_id = body
                .get("schemaId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("docs.goods_receipt")
                .to_owned();
            if schema_id != "docs.goods_receipt" && schema_id != "ledger.manual_memo" {
                return Err(
                    ProblemDetails::from_code("aifina.studio.unknown_schema", schema_id)
                        .with_status(422)
                        .into(),
                );
            }
            let count = body
                .get("count")
                .and_then(serde_json::Value::as_u64)
                .map(|c| c as usize)
                .ok_or_else(|| invalid("missing count"))?;
            if count == 0 || count > EXTENDED_MAX_ROWS {
                return Err(invalid("count out of supported range").into());
            }
            let start_offset = body
                .get("startOffset")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
            let allocate = body
                .get("allocate")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let currency_raw = body
                .get("currency")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("RUB");
            let currency: aifina_core::CurrencyCode =
                serde_json::from_value(serde_json::Value::String(currency_raw.to_owned()))
                    .map_err(|e| invalid(&e.to_string()))?;
            if !reg.instances.contains_key(&key) && reg.instances.len() >= MAX_SCOPED_INSTANCES {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.grid_busy",
                    "too many active form instances",
                )
                .with_status(503)
                .into());
            }
            let needed = start_offset.saturating_add(count).min(EXTENDED_MAX_ROWS);
            let form = reg
                .instances
                .entry(key)
                .or_insert_with(|| ScopedDocumentForm::new(schema_id.clone(), currency));
            if allocate {
                use sha2::Digest;
                let mut hasher = sha2::Sha256::new();
                hasher.update(ctx.tenant_id.as_prefixed().to_string().as_bytes());
                hasher.update(b"\0");
                hasher.update(ctx.org_id.as_prefixed().to_string().as_bytes());
                hasher.update(b"\0");
                hasher.update(document_id.as_bytes());
                let digest = hasher.finalize();
                let bytes = digest.as_slice();
                let rand_hi = u16::from_le_bytes([bytes[0], bytes[1]]);
                let base_lo = u64::from_le_bytes([
                    bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
                ]) & !0xFFFF;
                while form.range_keys.len() < needed {
                    let next_idx = form.range_keys.len() as u64 + 1;
                    let row_ulid = aifina_core::PrefixedUlid::from_parts(
                        "row",
                        0,
                        rand_hi,
                        base_lo | next_idx,
                    )
                    .map_err(|e| invalid(&e.to_string()))?;
                    form.range_keys.push(row_ulid);
                }
            }
            let row_keys: Vec<String> = form
                .range_keys
                .iter()
                .skip(start_offset)
                .take(count)
                .map(ToString::to_string)
                .collect();
            let revision = form.revision;
            reg.doc_owners
                .entry(document_id.clone())
                .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
            reg.doc_schemas
                .entry(document_id.clone())
                .or_insert_with(|| (schema_id.clone(), currency));
            for rk in &row_keys {
                reg.row_owners.insert(
                    (ctx.tenant_id.clone(), ctx.org_id.clone(), rk.clone()),
                    document_id.clone(),
                );
            }
            return Ok(serde_json::json!({
                "documentId": document_id,
                "instanceId": instance_id,
                "schemaId": schema_id,
                "revision": revision,
                "rowKeys": row_keys,
            }));
        }
        if kind == Some("PasteTsvRange") {
            let (doc_schema, doc_currency) = ensure_registered_document(&reg, ctx, &document_id)?;
            let schema_id = body
                .get("schemaId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&doc_schema)
                .to_owned();
            if schema_id != doc_schema {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.schema_mismatch",
                    "instance schema mismatch",
                )
                .with_status(422)
                .into());
            }
            let doc_ulid = aifina_core::PrefixedUlid::parse(&document_id)
                .map_err(|e| invalid(&e.to_string()))?;
            let op_str = body
                .get("clientOpId")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid("missing operation"))?;
            let op =
                aifina_core::PrefixedUlid::parse(op_str).map_err(|e| invalid(&e.to_string()))?;
            let currency: aifina_core::CurrencyCode = serde_json::from_value(
                body.get("currency")
                    .cloned()
                    .ok_or_else(|| invalid("missing currency"))?,
            )
            .map_err(|e| invalid(&e.to_string()))?;
            if currency != doc_currency {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.currency_mismatch",
                    "instance currency mismatch",
                )
                .with_status(422)
                .into());
            }
            let tsv = body
                .get("tsv")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid("missing tsv"))?;
            let raw_rows = body
                .get("rows")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| invalid("missing rows"))?;
            let mut row_ids = Vec::with_capacity(raw_rows.len());
            for item in raw_rows {
                let s = item.as_str().ok_or_else(|| invalid("invalid row key"))?;
                row_ids.push(
                    aifina_core::PrefixedUlid::parse(s).map_err(|e| invalid(&e.to_string()))?,
                );
            }
            let raw_cols = body
                .get("columns")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| invalid("missing columns"))?;
            let mut col_specs = Vec::with_capacity(raw_cols.len());
            for item in raw_cols {
                let s = item.as_str().ok_or_else(|| invalid("invalid column"))?;
                col_specs.push(authoritative_paste_column(s)?);
            }
            let expected_revision = parse_expected_revision(body.get("expectedRevision"))?;
            let capability = match body.get("capability").and_then(serde_json::Value::as_str) {
                Some("legacy") => PasteCapability::Legacy,
                _ => PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
            };
            // Verify trusted ownership of every target row key BEFORE mutating state.
            for rid in &row_ids {
                verify_owned_row(&reg, ctx, &document_id, rid.as_str())?;
            }
            if !reg.instances.contains_key(&key) && reg.instances.len() >= MAX_SCOPED_INSTANCES {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.grid_busy",
                    "too many active form instances",
                )
                .with_status(503)
                .into());
            }
            let owned_doc_rows: Vec<aifina_core::PrefixedUlid> = reg
                .row_owners
                .iter()
                .filter(|((t, o, _), doc)| {
                    t == &ctx.tenant_id && o == &ctx.org_id && doc.as_str() == document_id.as_str()
                })
                .filter_map(|((_, _, rid), _)| aifina_core::PrefixedUlid::parse(rid).ok())
                .collect();
            let form = reg
                .instances
                .entry(key)
                .or_insert_with(|| ScopedDocumentForm::new(schema_id.clone(), currency));
            let prev_rev = form.revision;
            let paste_doc = form.paste_doc.get_or_insert_with(|| {
                TypedPasteDocument::new(doc_ulid.clone(), currency)
                    .with_schema(authoritative_paste_schema(&schema_id))
                    .with_max_rows(EXTENDED_MAX_ROWS)
            });
            paste_doc.set_allowed_rows(owned_doc_rows);
            let req = TypedPasteRequest {
                document_id: &doc_ulid,
                client_op_id: op.clone(),
                currency,
                capability,
                rows: &row_ids,
                columns: &col_specs,
                tsv,
            };
            let outcome = match expected_revision {
                Some(exp) => paste_doc.apply_paste_versioned(exp, req),
                None => paste_doc.apply_paste(req),
            }
            .map_err(|mut rej| {
                if let Some(rest) = rej.problem.code.strip_prefix("axioma.") {
                    rej.problem.code = format!("aifina.{rest}");
                }
                FormHandleError::PasteRejection(Box::new(rej))
            })?;

            let mut patch = Vec::with_capacity(row_ids.len() * col_specs.len());
            for rid in &row_ids {
                let rid_str = rid.to_string();
                let entry = form.paste_rows.entry(rid_str.clone()).or_default();
                for col in &col_specs {
                    if let Some(cell) = paste_doc.cell(rid, &col.name) {
                        let json_val = typed_cell_to_json(cell);
                        entry.insert(col.name.clone(), json_val.clone());
                        if let TypedCellValue::Money(m) = cell {
                            form.cells
                                .insert((rid_str.clone(), col.name.clone()), m.minor);
                        }
                        patch.push(serde_json::json!({
                            "op": "replace",
                            "path": format!("/rows/{rid_str}/{}", col.name),
                            "value": json_val,
                        }));
                    }
                }
            }
            let replayed = outcome.revision == prev_rev;
            form.revision = outcome.revision;
            if !replayed {
                form.sequence += 1;
                form.latest_op = Some(op.clone());
            }
            if let Some(total) = outcome.total_amount {
                form.paste_total = Some(total);
            }
            let sequence = form.sequence;
            let total = form.compute_total()?;
            let receipt = serde_json::json!({
                "ackClientOpId": outcome.client_op_id.to_string(),
                "documentId": document_id,
                "instanceId": instance_id,
                "schemaId": schema_id,
                "sequence": sequence,
                "revision": outcome.revision,
                "appliedRows": outcome.applied_rows,
                "replayed": replayed,
                "cascadeGen": sequence,
                "patch": patch,
                "total": {
                    "minor": total.minor.to_string(),
                    "currency": total.currency.as_str(),
                },
            });
            record_attempt_outcome(&mut reg, ctx, &document_id, &outcome.client_op_id, &receipt);
            return Ok(receipt);
        }
        // Single-cell edit: enforce trusted document owner, schema contract, field kind, and row owner.
        let (doc_schema, doc_currency) = ensure_registered_document(&reg, ctx, &document_id)?;
        let schema_id = body
            .get("schemaId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&doc_schema)
            .to_owned();
        if schema_id != doc_schema {
            return Err(ProblemDetails::from_code(
                "aifina.studio.schema_mismatch",
                "instance schema mismatch",
            )
            .with_status(422)
            .into());
        }
        let row_id_str = body
            .get("rowId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty rowId"))?
            .to_owned();
        let row_id =
            aifina_core::PrefixedUlid::parse(&row_id_str).map_err(|e| invalid(&e.to_string()))?;
        let op_str = body
            .get("clientOpId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("missing operation"))?;
        let op = aifina_core::PrefixedUlid::parse(op_str).map_err(|e| invalid(&e.to_string()))?;
        let field = body
            .get("field")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("missing field binding"))?;
        let field_kind =
            aifina_studio::adapters::receipt_profile::validate_edit_field(&schema_id, field)?;
        // Verify trusted row ownership BEFORE calculation or advancing sequence/latest_op.
        verify_owned_row(&reg, ctx, &document_id, row_id.as_str())?;
        let raw_value = body
            .get("value")
            .cloned()
            .ok_or_else(|| invalid("missing value"))?;
        if field_kind == "ref" {
            let ref_id = raw_value
                .get("ref")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(|| invalid("invalid ref identifier"))?;
            let ref_label = raw_value
                .get("label")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(ref_id)
                .to_owned();
            if let Some(existing) = reg.instances.get(&key) {
                if existing
                    .latest_op
                    .as_ref()
                    .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.stale_edit",
                        "operation already superseded",
                    )
                    .with_status(409)
                    .into());
                }
            } else if reg.instances.len() >= MAX_SCOPED_INSTANCES {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.grid_busy",
                    "too many active form instances",
                )
                .with_status(503)
                .into());
            }
            let form = reg
                .instances
                .entry(key)
                .or_insert_with(|| ScopedDocumentForm::new(schema_id.clone(), doc_currency));
            let stored = serde_json::json!({ "ref": ref_id, "label": ref_label });
            form.refs
                .insert((row_id.to_string(), field.to_owned()), stored.clone());
            form.sequence += 1;
            form.latest_op = Some(op.clone());
            let total = form.compute_total()?;
            let receipt = serde_json::json!({
                "ackClientOpId": op.to_string(),
                "documentId": document_id,
                "instanceId": instance_id,
                "schemaId": form.schema_id,
                "sequence": form.sequence,
                "revision": form.revision,
                "cascadeGen": form.sequence,
                "patch": [{
                    "op": "replace",
                    "path": format!("/rows/{row_id}/{field}"),
                    "value": stored,
                }],
                "total": {
                    "minor": total.minor.to_string(),
                    "currency": total.currency.as_str(),
                },
            });
            record_attempt_outcome(&mut reg, ctx, &document_id, &op, &receipt);
            return Ok(receipt);
        }
        if field_kind != "money" {
            return Err(invalid("unsupported value kind for single-cell edit").into());
        }
        let money: aifina_core::Money =
            serde_json::from_value(raw_value).map_err(|e| invalid(&e.to_string()))?;
        if money.currency != doc_currency {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "instance currency mismatch",
            )
            .with_status(422)
            .into());
        }
        if let Some(existing) = reg.instances.get(&key) {
            if existing
                .latest_op
                .as_ref()
                .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "operation already superseded",
                )
                .with_status(409)
                .into());
            }
        } else if reg.instances.len() >= MAX_SCOPED_INSTANCES {
            return Err(ProblemDetails::from_code(
                "aifina.studio.grid_busy",
                "too many active form instances",
            )
            .with_status(503)
            .into());
        }
        // Compute updated total before mutating state so overflow leaves the instance untouched.
        let mut next_cells = reg
            .instances
            .get(&key)
            .map(|f| f.cells.clone())
            .unwrap_or_default();
        next_cells.insert((row_id.to_string(), field.to_owned()), money.minor);
        let mut total: i64 = 0;
        for ((_, col), minor) in &next_cells {
            if col == "amount" {
                total = total.checked_add(*minor).ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.studio.invalid_edit",
                        "document total overflow",
                    )
                    .with_status(422)
                })?;
            }
        }
        let form = reg
            .instances
            .entry(key)
            .or_insert_with(|| ScopedDocumentForm::new(schema_id.clone(), doc_currency));
        form.cells = next_cells;
        if field == "amount" {
            form.paste_total = None;
        }
        form.sequence += 1;
        form.latest_op = Some(op.clone());
        let final_total = form.compute_total().unwrap_or(aifina_core::Money {
            minor: total,
            currency: money.currency,
        });
        let receipt = serde_json::json!({
            "ackClientOpId": op.to_string(),
            "documentId": document_id,
            "instanceId": instance_id,
            "schemaId": form.schema_id,
            "sequence": form.sequence,
            "revision": form.revision,
            "cascadeGen": form.sequence,
            "patch": [{
                "op": "replace",
                "path": format!("/rows/{row_id}/{field}"),
                "value": {
                    "minor": money.minor.to_string(),
                    "currency": money.currency.as_str(),
                },
            }],
            "total": {
                "minor": final_total.minor.to_string(),
                "currency": final_total.currency.as_str(),
            },
        });
        record_attempt_outcome(&mut reg, ctx, &document_id, &op, &receipt);
        Ok(receipt)
    }
}

/// Per-router LRU. Never evict an owner while a request holds its session.
#[derive(Default)]
pub(crate) struct OwnerSessions<T>(
    std::sync::Mutex<std::collections::VecDeque<(SessionOwner, Arc<T>)>>,
);

impl<T: Default> OwnerSessions<T> {
    fn session(&self, c: &aifina_core::TenantCtx) -> Result<Arc<T>, ProblemDetails> {
        let owner = (
            c.tenant_id.clone(),
            c.org_id.clone(),
            c.actor_id.clone(),
            c.session_id.clone(),
        );
        let mut sessions = self.0.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "session lock poisoned")
                .with_status(500)
        })?;
        let session = sessions
            .iter()
            .position(|(key, _)| key == &owner)
            .and_then(|i| sessions.remove(i))
            .map(|(_, s)| s)
            .unwrap_or_default();
        if sessions.len() >= 1024 {
            let idle = sessions
                .iter()
                .position(|(_, s)| Arc::strong_count(s) == 1)
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.studio.grid_busy", "too many active sessions")
                        .with_status(503)
                })?;
            sessions.remove(idle);
        }
        sessions.push_back((owner, session.clone()));
        Ok(session)
    }
}

#[utoipa::path(post,path="/api/v1/analytics/grid-window",tag="analytics",
    request_body(content=Object,description="queryEpoch, account filters, optional composite cursor and limit (80–200)"),
    responses((status=200,description="Canonical grid window with pinned footer"),(status=403,description="Report scope denied"),(status=422,description="Invalid window")))]
pub(crate) async fn grid_window(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(grids): Extension<Arc<GridSessions>>,
) -> Response {
    use aifina_studio::adapters::grid_window::WindowRequest;
    let request: WindowRequest = match serde_json::from_value(c.parsed_body.clone()) {
        Ok(request) => request,
        Err(e) => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422),
            );
        }
    };
    let session = match grids.session(&c.tenant_ctx) {
        Ok(session) => session,
        Err(e) => return jcs_problem_response(&e),
    };
    match session
        .fetch(s.semantic_query.as_ref(), &c.tenant_ctx, request)
        .await
    {
        Ok(window) => crate::wire::jcs_json_response(axum::http::StatusCode::OK, &window, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}

/// Compute a transient draft patch before a document is submitted to CommandBus.
#[utoipa::path(post,path="/api/v1/ui/form-preview",tag="studio",request_body(content=Object,description="Direct-entry row, field, currency, minor and clientOpId"),
responses((status=200,description="Acknowledged field patch"),(status=409,description="Superseded operation"),(status=422,description="Invalid edit")))]
pub(crate) async fn form_preview(
    Extension(c): Extension<PipelineRequestContext>,
    Extension(forms): Extension<Arc<FormSessions>>,
) -> Response {
    match forms.handle(&c.tenant_ctx, c.parsed_body) {
        Ok(receipt) => crate::wire::jcs_json_response(axum::http::StatusCode::OK, &receipt, &[]),
        Err(FormHandleError::Problem(e)) => jcs_problem_response(e.as_ref()),
        Err(FormHandleError::PasteRejection(rej)) => {
            let status = axum::http::StatusCode::from_u16(rej.problem.status)
                .unwrap_or(axum::http::StatusCode::UNPROCESSABLE_ENTITY);
            crate::wire::jcs_json_response(status, rej.as_ref(), &[])
        }
    }
}

/// Serve the shared built-in screen through the authenticated pipeline.
#[utoipa::path(get,path="/api/v1/ui/screens/ledger.manual_memo",tag="studio",responses((status=200,description="Managed form schema")))]
pub(crate) async fn account_screen(Extension(c): Extension<PipelineRequestContext>) -> Response {
    use aifina_ports::UiSchemaProvider;
    match aifina_studio::adapters::AccountCard
        .get_ui_schema(&c.tenant_ctx, "ledger.manual_memo")
        .await
    {
        Ok(doc) => {
            crate::wire::jcs_json_response(axum::http::StatusCode::OK, &doc.schema_json, &[])
        }
        Err(e) => jcs_problem_response(&e),
    }
}

#[cfg(test)]
#[path = "../../tests/support/copilot_preview.rs"]
mod copilot_preview;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApiConfig, BearerSession, build_router};
    use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_core::{
        ActorId, ActorKind, JournalEntryId, OrgId, SessionId, TenantId, canonicalize_jcs_bytes,
    };
    use aifina_store_pg::{
        PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
        PlacementRouter, PodRoute, PodTierKind,
    };
    use aifina_testkit::journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    };
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    fn seeded_router(
        seed: impl FnOnce(&rusqlite::Connection, &OrgId) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<(tempfile::TempDir, axum::Router), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ledger.sqlite");
        let org = OrgId::generate();
        let tenant_id = TenantId::generate();
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
        db.execute_batch(include_str!(
            "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','DE','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",rusqlite::params![org.as_str(),tenant_id.as_str()])?;
        seed(&db, &org)?;
        db.execute_batch("COMMIT")?;
        let pool = PgPool::connect_lazy("postgres://unused@localhost/unused")?;
        let router = Arc::new(PlacementRouter::new_empty());
        router.register_sqlite_pod("local", path, None);
        router.seed_l1_route(PodRoute {
            org_id: org.to_string(),
            pod_id: "local".into(),
            db_name: "ledger".into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool,
        });
        let state = ApiState::with_inner_cqrs(
            ApiConfig::default(),
            Arc::new(PgCommandBus::new(
                router.clone(),
                Arc::new(PerOrgTokenBucket::new()),
            )),
            Arc::new(PgSemanticQuery::new(router)),
            Default::default(),
        );
        let persona = PersonaId::ChiefAccountant;
        let actor = ActorId::generate();
        state.authz.grant_role(
            UserRoleAssignment {
                id: "fixture".into(),
                org_id: org.clone(),
                user_id: actor.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "ledger report".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "reader",
            BearerSession {
                org_id: org.clone(),
                tenant_id: tenant_id.clone(),
                actor_id: actor.clone(),
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: persona.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        let other_org = OrgId::generate();
        let other_actor = ActorId::generate();
        state.authz.grant_role(
            UserRoleAssignment {
                id: "fixture-other-org".into(),
                org_id: other_org.clone(),
                user_id: other_actor.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "cross-org isolation check".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "other_org",
            BearerSession {
                org_id: other_org,
                tenant_id,
                actor_id: other_actor,
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: persona.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        Ok((dir, build_router(Arc::new(state))))
    }

    #[tokio::test]
    async fn placed_grid_denies_another_tenant_even_with_matching_epoch()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = seeded_router(|db, org| {
            db.execute_batch(&aifina_testkit::journal_grid::seed(org)?)?;
            let changed = db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                rusqlite::params![org.as_str(), TenantId::generate().as_str()],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })?;
        let req = Request::post("/api/v1/analytics/grid-window")
            .header("Authorization", "Bearer reader")
            .header("Content-Type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(
                &aifina_testkit::journal_grid::request(200),
            )?))?;
        let reply = app.oneshot(req).await?;
        assert_eq!(reply.status(), 403);
        let bytes = reply.into_body().collect().await?.to_bytes();
        let problem: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(problem["code"], "aifina.authz.access_denied");
        assert!(problem.get("rows").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn grid_window_smoke_http() -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = seeded_router(|db, org| {
            db.execute_batch(&aifina_testkit::journal_grid::seed(org)?)?;
            Ok(())
        })?;
        let url = "/api/v1/analytics/grid-window";
        let denied = app
            .clone()
            .oneshot(Request::post(url).body(Body::empty())?)
            .await?;
        assert_eq!(denied.status(), 401);
        let post = async |url: &str, q: Value| -> Result<_, Box<dyn std::error::Error>> {
            let req = Request::post(url)
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&q)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
            Ok((status, value))
        };
        for limit in [79, 201] {
            assert_eq!(
                post(url, aifina_testkit::journal_grid::request(limit))
                    .await?
                    .0,
                422
            );
        }
        assert_eq!(
            post(url, aifina_testkit::journal_grid::request(200))
                .await?
                .0,
            200
        );
        aifina_testkit::journal_grid::verify(async |q| {
            let (status, value) = post(url, q).await?;
            assert_eq!(status, 200, "{value}");
            Ok(value)
        })
        .await?;
        Ok(())
    }

    fn report_router(
        statutory: bool,
    ) -> Result<(tempfile::TempDir, axum::Router), Box<dyn std::error::Error>> {
        seeded_router(|db, org| {
            db.execute_batch(&cash_and_receivable_accounts(org.as_str(), "EUR"))?;
            let entry = JournalEntryId::generate();
            let mut f = JournalFixture::new(
                org.as_str(),
                "operator",
                entry.as_str(),
                "2026-03-06",
                CASH_VERSION,
                RECEIVABLE_VERSION,
            );
            f.statutory = statutory;
            f.amount = 51;
            f.currency = "EUR";
            db.execute_batch(&f.sql()?.complete())?;
            Ok(())
        })
    }

    #[tokio::test]
    async fn copilot_osv_http_preview_preserves_the_ledger()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(true)?;
        let filters = json!({"bookCode":"RSBU","currency":"EUR","period":{"start":"2026-03-01","end":"2026-03-31"}});
        copilot_preview::copilot_preview(&app, "reader", filters).await?;
        Ok(())
    }

    #[tokio::test]
    async fn analytics_smoke_report_smoke_http_dispatch_and_canonical_money()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let body = json!({"viewKey":VIEW,"limit":10,"filters":{"bookCode":"MGMT","currency":"EUR","period":{"start":"2026-03-01","end":"2026-03-31"}}});
        let request = Request::post("/api/v1/analytics/query")
            .header("Authorization", "Bearer reader")
            .header("Content-Type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
        let reply = app.clone().oneshot(request).await?;
        let status = reply.status();
        let bytes = reply.into_body().collect().await?.to_bytes();
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, 200, "{v}");
        assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&v)?);
        assert_eq!(
            v["data"]["rows"][3]["turnoverDr"],
            json!({"minor":"51","currency":"EUR"})
        );
        let mut report = body.clone();
        report["viewKey"] = "reports.osv".into();
        let http = |path: &str,
                    body: &Value,
                    range: bool|
         -> Result<Request<Body>, Box<dyn std::error::Error>> {
            let mut r = Request::post(path)
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "report-export-001");
            if range {
                r = r.header("Range", "bytes=0-15");
            }
            Ok(r.body(Body::from(canonicalize_jcs_bytes(body)?))?)
        };
        let res = app
            .clone()
            .oneshot(http("/api/v1/reports/query", &report, false)?)
            .await?;
        let status = res.status();
        let page: Value = serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["data"]["rows"][0]["turnoverDr"]["minor"], "51");
        report["filters"]["pinnedWatermark"] = page["data"]["pinnedWatermark"].clone();
        let url = "/api/v1/reports/export/xlsx";
        let res = app.clone().oneshot(http(url, &report, false)?).await?;
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["X-Pinned-Watermark"], "1");
        let sum = res.headers()["X-Artifact-Sha256"].clone();
        let full = res.into_body().collect().await?.to_bytes();
        assert!(full.starts_with(b"PK"));
        let res = app.clone().oneshot(http(url, &report, true)?).await?;
        assert_eq!(res.status(), 206);
        assert_eq!(res.headers()["X-Artifact-Sha256"], sum);
        assert_eq!(res.headers()["X-Idempotency-Replayed"], "true");
        assert_eq!(
            res.into_body().collect().await?.to_bytes().as_ref(),
            &full[..16]
        );
        let legacy = Request::get(
            "/api/v1/metadata/views/fin.trial_balance?filters=%7B%22currency%22%3A%22EUR%22%7D",
        )
        .header("Authorization", "Bearer reader")
        .body(Body::empty())?;
        let reply = app.oneshot(legacy).await?;
        assert_eq!(reply.status(), 200);
        let v: Value = serde_json::from_slice(&reply.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            v["data"][0]["turnoverDr"],
            json!({"minor":"51","currency":"EUR"})
        );
        Ok(())
    }

    #[tokio::test]
    async fn scoped_form_instances_isolate_documents_and_reject_foreign_row_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let post_as = async |token: &str,
                             path: &str,
                             body: Value|
               -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > {
            let req = Request::post(path)
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
            Ok((status, value))
        };
        let post = async |path: &str,
                          body: Value|
               -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > { post_as("reader", path, body).await };
        let url = "/api/v1/ui/form-preview";
        let op = |n: u64| format!("cmd_{n:026}");
        let doc_a = "doc_01J0000000000000000000000A";
        let doc_b = "doc_01J0000000000000000000000B";
        let a1 = "row_01J000000000000000000000A1";
        let a2 = "row_01J000000000000000000000A2";
        let b1 = "row_01J000000000000000000000B1";
        let b2 = "row_01J000000000000000000000B2";

        let edit_field = |doc: &str, inst: &str, row: &str, field: &str, n: u64, minor: &str| {
            json!({
                "documentId": doc,
                "instanceId": inst,
                "schemaId": "docs.goods_receipt",
                "rowId": row,
                "field": field,
                "clientOpId": op(n),
                "value": {"minor": minor, "currency": "RUB"},
            })
        };
        let edit = |doc: &str, inst: &str, row: &str, n: u64, minor: &str| {
            edit_field(doc, inst, row, "amount", n, minor)
        };

        // T04a-01: Unregistered document edit is rejected without claiming ownership.
        let (st, err) = post(url, edit(doc_a, "tab-a", a1, 1, "10000")).await?;
        assert_eq!(st, 404);
        assert_eq!(err["code"], "aifina.studio.document_not_found");

        // Register trusted ownership of A (a1, a2) and B (b1, b2) for reader's org.
        let (st, _) = post(
            url,
            json!({
                "kind": "RegisterDocument",
                "documentId": doc_a,
                "instanceId": "tab-a",
                "schemaId": "docs.goods_receipt",
                "currency": "RUB",
                "rows": [a1, a2],
            }),
        )
        .await?;
        assert_eq!(st, 200);
        let (st, _) = post(
            url,
            json!({
                "kind": "RegisterDocument",
                "documentId": doc_b,
                "instanceId": "tab-b",
                "schemaId": "docs.goods_receipt",
                "currency": "RUB",
                "rows": [b1, b2],
            }),
        )
        .await?;
        assert_eq!(st, 200);

        // T04a-01: Competing registration from another org or claiming b2 into A fails without mutation.
        let (st, err) = post_as(
            "other_org",
            url,
            json!({
                "kind": "RegisterDocument",
                "documentId": doc_a,
                "instanceId": "tab-x",
                "schemaId": "docs.goods_receipt",
                "currency": "RUB",
                "rows": ["row_01J000000000000000000000X1"],
            }),
        )
        .await?;
        assert_eq!(st, 403);
        assert_eq!(err["code"], "aifina.auth.permission_denied");

        let (st, err) = post(
            url,
            json!({
                "kind": "RegisterDocument",
                "documentId": doc_a,
                "instanceId": "tab-a",
                "schemaId": "docs.goods_receipt",
                "currency": "RUB",
                "rows": [b2],
            }),
        )
        .await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.foreign_row_key");

        // T04a-01: Reverse-order O7 — send b2 into A BEFORE B ever edits b2!
        let (st, err) = post(url, edit(doc_a, "tab-a", b2, 1, "99999")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.foreign_row_key");

        // Unregistered row key is rejected without claiming it.
        let unknown_row = "row_01J000000000000000000000Z9";
        let (st, err) = post(url, edit(doc_a, "tab-a", unknown_row, 1, "100")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.unknown_row_key");

        // Seed A (a1=100.00, a2=240.00 RUB) and B (b1=7.00, b2=8.00 RUB) on the same schema.
        assert_eq!(
            post(url, edit(doc_a, "tab-a", a1, 1, "10000")).await?.0,
            200
        );
        let (st, v) = post(url, edit(doc_a, "tab-a", a2, 2, "24000")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "34000", "currency": "RUB"}));
        assert_eq!(post(url, edit(doc_b, "tab-b", b1, 1, "700")).await?.0, 200);
        let (st, v) = post(url, edit(doc_b, "tab-b", b2, 2, "800")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "1500", "currency": "RUB"}));

        // O7: Update a2 to 240.50 -> A=340.50; update b2 to 9.00 -> B=16.00.
        let (st, v) = post(url, edit(doc_a, "tab-a", a2, 3, "24050")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "34050", "currency": "RUB"}));
        let (st, v) = post(url, edit(doc_b, "tab-b", b2, 3, "900")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "1600", "currency": "RUB"}));

        // T04a-02: Editing price on row a2 keeps amount=24050 and total=34050 intact!
        let (st, v) = post(url, edit_field(doc_a, "tab-a", a2, "price", 4, "12345")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "34050", "currency": "RUB"}));

        // T04a-02: Unknown field and unknown schema are rejected before mutation.
        let (st, err) = post(url, edit_field(doc_a, "tab-a", a2, "hacked_col", 5, "1")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.unknown_column");
        let (st, err) = post(
            url,
            json!({
                "documentId": doc_a,
                "instanceId": "tab-a",
                "schemaId": "docs.unknown_schema",
                "rowId": a2,
                "field": "amount",
                "clientOpId": op(5),
                "value": {"minor": "1", "currency": "RUB"},
            }),
        )
        .await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.schema_mismatch");

        // Negative: substituting b2 into doc A is rejected BEFORE calculation without advancing seq.
        let (st, err) = post(url, edit(doc_a, "tab-a", b2, 5, "99999")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.foreign_row_key");

        // T04a-04: Cross-org isolation check through the REAL HTTP router!
        let (st, err) = post_as("other_org", url, edit(doc_a, "tab-a", a1, 1, "200")).await?;
        assert_eq!(st, 403);
        assert_eq!(err["code"], "aifina.auth.permission_denied");
        let (st, err) = post_as(
            "other_org",
            url,
            json!({"kind": "ReadInstance", "documentId": doc_a, "instanceId": "tab-a"}),
        )
        .await?;
        assert_eq!(st, 403);
        assert_eq!(err["code"], "aifina.auth.permission_denied");

        // Re-read both tabs and confirm exact preserved state & independent price/amount cells.
        let (st, snap_a) = post(
            url,
            json!({"kind": "ReadInstance", "documentId": doc_a, "instanceId": "tab-a"}),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_a["sequence"], 4);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(snap_a["rows"][a2]["minor"], "24050");
        assert_eq!(snap_a["rowFields"][a2]["amount"]["minor"], "24050");
        assert_eq!(snap_a["rowFields"][a2]["price"]["minor"], "12345");
        assert_eq!(snap_a["cells"][format!("{a2}:price")]["minor"], "12345");
        assert!(snap_a["rows"].get(b2).is_none());

        let (st, snap_b) = post(
            url,
            json!({"kind": "ReadInstance", "documentId": doc_b, "instanceId": "tab-b"}),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_b["sequence"], 3);
        assert_eq!(snap_b["total"], json!({"minor": "1600", "currency": "RUB"}));
        assert_eq!(snap_b["rows"][b2]["minor"], "900");

        // Retry with valid op(5) on doc A succeeds because rejected calls did not advance latest_op.
        let (st, retried) = post(url, edit(doc_a, "tab-a", a2, 5, "24050")).await?;
        assert_eq!(st, 200);
        assert_eq!(retried["sequence"], 5);

        // Compatibility/rollback parity check: same input on legacy vs scoped ledger.manual_memo.
        let compat_row = "row_00000000000000000000000001";
        let compat_doc = "doc_01J0000000000000000000000C";
        let (st, legacy) = post(
            url,
            json!({
                "rowId": compat_row,
                "field": "amount",
                "clientOpId": op(1),
                "value": {"minor": "17", "currency": "USD"},
            }),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(legacy["sequence"], 1);
        assert_eq!(
            legacy["patch"][0]["value"],
            json!({"minor": "17", "currency": "USD"})
        );
        let (st, _) = post(
            url,
            json!({
                "kind": "RegisterDocument",
                "documentId": compat_doc,
                "instanceId": "tab-compat",
                "schemaId": "ledger.manual_memo",
                "currency": "USD",
                "rows": [compat_row],
            }),
        )
        .await?;
        assert_eq!(st, 200);
        let (st, scoped_compat) = post(
            url,
            json!({
                "documentId": compat_doc,
                "instanceId": "tab-compat",
                "schemaId": "ledger.manual_memo",
                "rowId": compat_row,
                "field": "amount",
                "clientOpId": op(1),
                "value": {"minor": "17", "currency": "USD"},
            }),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(scoped_compat["sequence"], legacy["sequence"]);
        assert_eq!(
            scoped_compat["patch"][0]["value"],
            legacy["patch"][0]["value"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn scoped_form_instances_enforce_1024_limit_and_reclaim_on_close()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let post = async |body: Value| -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > {
            let req = Request::post("/api/v1/ui/form-preview")
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            Ok((status, value))
        };
        let doc_a = "doc_01J0000000000000000000000A";
        let a1 = "row_01J000000000000000000000A1";
        let (st, _) = post(json!({
            "kind": "RegisterDocument",
            "documentId": doc_a,
            "instanceId": "inst-0",
            "schemaId": "docs.goods_receipt",
            "currency": "RUB",
            "rows": [a1],
        }))
        .await?;
        assert_eq!(st, 200);
        let op = "cmd_00000000000000000000000001";
        for i in 0..MAX_SCOPED_INSTANCES {
            let (st, v) = post(json!({
                "documentId": doc_a,
                "instanceId": format!("inst-{i}"),
                "schemaId": "docs.goods_receipt",
                "rowId": a1,
                "field": "amount",
                "clientOpId": op,
                "value": {"minor": "100", "currency": "RUB"},
            }))
            .await?;
            assert_eq!(st, 200, "inst-{i}: {v}");
        }
        // 1025th instance receives 503 grid_busy.
        let (st, busy) = post(json!({
            "documentId": doc_a,
            "instanceId": "inst-overflow",
            "schemaId": "docs.goods_receipt",
            "rowId": a1,
            "field": "amount",
            "clientOpId": op,
            "value": {"minor": "100", "currency": "RUB"},
        }))
        .await?;
        assert_eq!(st, 503);
        assert_eq!(busy["code"], "aifina.studio.grid_busy");

        // Closing one tab frees capacity without damaging active inst-1.
        let (st, closed) = post(json!({
            "kind": "CloseInstance",
            "documentId": doc_a,
            "instanceId": "inst-0",
        }))
        .await?;
        assert_eq!(st, 200);
        assert_eq!(closed["closed"], true);
        assert_eq!(closed["activeInstances"], MAX_SCOPED_INSTANCES - 1);

        // Opening inst-overflow now succeeds, and active inst-1 remains untouched.
        let (st, _) = post(json!({
            "documentId": doc_a,
            "instanceId": "inst-overflow",
            "schemaId": "docs.goods_receipt",
            "rowId": a1,
            "field": "amount",
            "clientOpId": op,
            "value": {"minor": "250", "currency": "RUB"},
        }))
        .await?;
        assert_eq!(st, 200);
        let (st, snap1) = post(json!({
            "kind": "ReadInstance",
            "documentId": doc_a,
            "instanceId": "inst-1",
        }))
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap1["total"], json!({"minor": "100", "currency": "RUB"}));
        Ok(())
    }

    #[tokio::test]
    async fn scoped_form_instances_support_extended_paste_and_ref_selection()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let post = async |body: Value| -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > {
            let req = Request::post("/api/v1/ui/form-preview")
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
            Ok((status, value))
        };
        let op = |n: u64| format!("cmd_{n:026}");
        let doc_a = "doc_01J0000000000000000000000A";
        let doc_b = "doc_01J0000000000000000000000B";

        // Allocate 200 distinct stable row keys for doc A and doc B without enlarging viewport.
        let (st, keys_a) = post(json!({
            "kind": "ResolveRangeKeys",
            "documentId": doc_a,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "currency": "RUB",
            "count": 200,
            "allocate": true,
        }))
        .await?;
        assert_eq!(st, 200);
        let rows_a: Vec<String> = serde_json::from_value(keys_a["rowKeys"].clone())?;
        assert_eq!(rows_a.len(), 200);

        let (st, keys_b) = post(json!({
            "kind": "ResolveRangeKeys",
            "documentId": doc_b,
            "instanceId": "tab-b",
            "schemaId": "docs.goods_receipt",
            "currency": "RUB",
            "count": 200,
            "allocate": true,
        }))
        .await?;
        assert_eq!(st, 200);
        let rows_b: Vec<String> = serde_json::from_value(keys_b["rowKeys"].clone())?;
        assert_eq!(rows_b.len(), 200);
        assert_ne!(rows_a[0], rows_b[0]);

        let make_tsv = |bad_147: Option<&str>| {
            (0..200)
                .map(|i| {
                    let qty = if i == 146 {
                        bad_147.unwrap_or("1")
                    } else {
                        "1"
                    };
                    format!("{qty}\t100,00")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Bad row 147 returns HTTP 422 PasteRejection with appliedRows=0, revision=0, and full rawTsv.
        let bad_tsv = make_tsv(Some("12,x"));
        let (st, rej) = post(json!({
            "kind": "PasteTsvRange",
            "documentId": doc_a,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "clientOpId": op(1),
            "currency": "RUB",
            "expectedRevision": 0,
            "rows": rows_a,
            "columns": ["qty", "price"],
            "tsv": bad_tsv,
        }))
        .await?;
        assert_eq!(st, 422);
        assert_eq!(rej["rowIndex"], 147);
        assert_eq!(rej["column"], "qty");
        assert_eq!(rej["appliedRows"], 0);
        assert_eq!(rej["revision"], 0);
        assert_eq!(rej["rawTsv"], bad_tsv);

        // Fixed 200-row TSV commits atomically (revision 0 -> 1, total 20000.00 RUB).
        let good_tsv = make_tsv(None);
        let paste_body = json!({
            "kind": "PasteTsvRange",
            "documentId": doc_a,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "clientOpId": op(2),
            "currency": "RUB",
            "expectedRevision": 0,
            "rows": rows_a,
            "columns": ["qty", "price"],
            "tsv": good_tsv,
        });
        let (st, ok) = post(paste_body.clone()).await?;
        assert_eq!(st, 200);
        assert_eq!(ok["revision"], 1);
        assert_eq!(ok["appliedRows"], 200);
        assert_eq!(ok["replayed"], false);
        assert_eq!(ok["total"], json!({"minor": "2000000", "currency": "RUB"}));

        // Idempotent replay with same clientOpId, payload, and expectedRevision returns original result.
        let (st, replay) = post(paste_body).await?;
        assert_eq!(st, 200);
        assert_eq!(replay["revision"], 1);
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            replay["total"],
            json!({"minor": "2000000", "currency": "RUB"})
        );

        // Reusing op(2) with a different payload fails with 409 idempotency_conflict.
        let (st, conflict) = post(json!({
            "kind": "PasteTsvRange",
            "documentId": doc_a,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "clientOpId": op(2),
            "currency": "RUB",
            "expectedRevision": 0,
            "rows": rows_a,
            "columns": ["qty", "price"],
            "tsv": make_tsv(Some("2")),
        }))
        .await?;
        assert_eq!(st, 409);
        assert_eq!(
            conflict["problem"]["code"],
            "aifina.studio.idempotency_conflict"
        );

        // Foreign row key from doc A pasted into doc B is rejected with 422 foreign_row_key.
        let (st, foreign) = post(json!({
            "kind": "PasteTsvRange",
            "documentId": doc_b,
            "instanceId": "tab-b",
            "schemaId": "docs.goods_receipt",
            "clientOpId": op(3),
            "currency": "RUB",
            "expectedRevision": 0,
            "rows": rows_a,
            "columns": ["qty", "price"],
            "tsv": good_tsv,
        }))
        .await?;
        assert_eq!(st, 422);
        assert_eq!(foreign["code"], "aifina.studio.foreign_row_key");

        // Ref selection persists stable warehouse ID and label.
        let (st, ref_ack) = post(json!({
            "documentId": doc_a,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "rowId": rows_a[0],
            "field": "warehouse",
            "clientOpId": op(4),
            "value": {"ref": "wh_1", "label": "Краснодар склад"},
        }))
        .await?;
        assert_eq!(st, 200);
        assert_eq!(
            ref_ack["patch"][0]["value"],
            json!({"ref": "wh_1", "label": "Краснодар склад"})
        );

        // Re-reading doc A verifies 200 rows, total 2000000 RUB, revision 1, and ref selection.
        let (st, snap_a) = post(json!({
            "kind": "ReadInstance",
            "documentId": doc_a,
            "instanceId": "tab-a",
        }))
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_a["revision"], 1);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "2000000", "currency": "RUB"})
        );
        assert_eq!(snap_a["pasteRows"].as_object().map(|m| m.len()), Some(200));
        assert_eq!(
            snap_a["refs"][format!("{}:warehouse", rows_a[0])],
            json!({"ref": "wh_1", "label": "Краснодар склад"})
        );
        Ok(())
    }

    #[test]
    fn query_attempt_outcome_recovers_across_sessions_and_isolates_revocation()
    -> Result<(), Box<dyn std::error::Error>> {
        use aifina_core::{
            ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
        };
        let forms = FormSessions::default();
        let tenant = TenantId::generate();
        let org_a = OrgId::generate();
        let org_b = OrgId::generate();
        let actor_a = ActorId::generate();
        let actor_other = ActorId::generate();
        let mk_ctx = |org: OrgId, actor: ActorId, policy_epoch: u64, staff_epoch: u64| TenantCtx {
            tenant_id: tenant.clone(),
            org_id: org,
            actor_id: actor,
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch,
            staff_epoch,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: std::collections::BTreeMap::new(),
        };
        let ctx_s1 = mk_ctx(org_a.clone(), actor_a.clone(), 3, 1);
        let ctx_s2 = mk_ctx(org_a.clone(), actor_a.clone(), 3, 1);
        let ctx_org_b = mk_ctx(org_b, actor_a, 3, 1);
        let ctx_other_actor = mk_ctx(org_a.clone(), actor_other, 3, 1);
        let ctx_revoked = mk_ctx(org_a, ctx_s1.actor_id.clone(), 4, 1);
        let doc = "doc_01J0000000000000000000000A";
        let row = "row_01J000000000000000000000A1";
        let op1 = "cmd_00000000000000000000000001";
        let op2 = "cmd_00000000000000000000000002";
        let op_missing = "cmd_00000000000000000000000099";

        forms
            .handle(
                &ctx_s1,
                json!({
                    "kind": "RegisterDocument",
                    "documentId": doc,
                    "instanceId": "tab-a",
                    "schemaId": "docs.goods_receipt",
                    "currency": "RUB",
                    "rows": [row],
                }),
            )
            .map_err(|_| "register failed")?;

        let r1 = forms
            .handle(
                &ctx_s1,
                json!({
                    "documentId": doc,
                    "instanceId": "tab-a",
                    "schemaId": "docs.goods_receipt",
                    "rowId": row,
                    "field": "amount",
                    "clientOpId": op1,
                    "value": { "minor": "24050", "currency": "RUB" },
                }),
            )
            .map_err(|_| "edit 1 failed")?;
        assert_eq!(r1["sequence"], 1);
        assert_eq!(r1["cascadeGen"], 1);

        let r2 = forms
            .handle(
                &ctx_s1,
                json!({
                    "documentId": doc,
                    "instanceId": "tab-a",
                    "schemaId": "docs.goods_receipt",
                    "rowId": row,
                    "field": "amount",
                    "clientOpId": op2,
                    "value": { "minor": "30000", "currency": "RUB" },
                }),
            )
            .map_err(|_| "edit 2 failed")?;
        assert_eq!(r2["sequence"], 2);
        assert_eq!(r2["cascadeGen"], 2);

        // Session 2 gets 404 reading Session 1's instance, proving session isolation stays intact.
        match forms.handle(
            &ctx_s2,
            json!({ "kind": "ReadInstance", "documentId": doc, "instanceId": "tab-a" }),
        ) {
            Err(FormHandleError::Problem(p)) => assert_eq!(p.status, 404),
            _ => return Err("expected 404 from ReadInstance across sessions".into()),
        }

        // Session 2 reconciles op1 & op2 via session-independent QueryAttemptOutcome (cascadeGen == sequence).
        let q1 = forms
            .handle(
                &ctx_s2,
                json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-new", "clientOpId": op1 }),
            )
            .map_err(|_| "query op1 failed")?;
        assert_eq!(q1["status"], "applied");
        assert_eq!(q1["sequence"], 1);
        assert_eq!(q1["cascadeGen"], 1);
        assert_eq!(q1["patch"][0]["value"]["minor"], "24050");

        let q2 = forms
            .handle(
                &ctx_s2,
                json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-new", "clientOpId": op2 }),
            )
            .map_err(|_| "query op2 failed")?;
        assert_eq!(q2["status"], "applied");
        assert_eq!(q2["sequence"], 2);
        assert_eq!(q2["cascadeGen"], 2);

        // Missing receipt stays unknown (never guessed not_applied).
        let qm = forms
            .handle(
                &ctx_s2,
                json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-new", "clientOpId": op_missing }),
            )
            .map_err(|_| "query missing failed")?;
        assert_eq!(qm["status"], "unknown");

        // Foreign org gets 403; other actor in same org sees unknown; revoked policy epoch gets 403 with decisionRef.
        match forms.handle(
            &ctx_org_b,
            json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-b", "clientOpId": op1 }),
        ) {
            Err(FormHandleError::Problem(p)) => assert_eq!(p.status, 403),
            _ => return Err("expected 403 for foreign org".into()),
        }
        let other = forms
            .handle(
                &ctx_other_actor,
                json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-a", "clientOpId": op1 }),
            )
            .map_err(|_| "other actor query failed")?;
        assert_eq!(other["status"], "unknown");
        match forms.handle(
            &ctx_revoked,
            json!({ "kind": "QueryAttemptOutcome", "documentId": doc, "instanceId": "tab-a", "clientOpId": op1 }),
        ) {
            Err(FormHandleError::Problem(p)) => {
                assert_eq!(p.status, 403);
                assert!(p.decision_ref.as_deref().is_some_and(|s| s.starts_with("dec_")));
            }
            _ => return Err("expected 403 for revoked epoch".into()),
        }

        // Duplicate send of op1 on Session 1's instance fails with 409 (no duplicate effect).
        match forms.handle(
            &ctx_s1,
            json!({
                "documentId": doc,
                "instanceId": "tab-a",
                "schemaId": "docs.goods_receipt",
                "rowId": row,
                "field": "amount",
                "clientOpId": op1,
                "value": { "minor": "24050", "currency": "RUB" },
            }),
        ) {
            Err(FormHandleError::Problem(p)) => assert_eq!(p.status, 409),
            _ => return Err("expected 409 on replay".into()),
        }
        Ok(())
    }

    #[tokio::test]
    async fn logistics_variance_denies_direction_scoped_caller()
    -> Result<(), Box<dyn std::error::Error>> {
        let org = OrgId::generate();
        let actor = ActorId::generate();
        let tenant = TenantId::generate();
        let router = Arc::new(PlacementRouter::new_empty());
        let state = Arc::new(ApiState::with_inner_cqrs(
            ApiConfig::default(),
            Arc::new(PgCommandBus::new(
                router.clone(),
                Arc::new(PerOrgTokenBucket::new()),
            )),
            Arc::new(PgSemanticQuery::new(router)),
            Default::default(),
        ));
        state.authz.grant_role(
            UserRoleAssignment {
                id: "owner-logistics".into(),
                org_id: org.clone(),
                user_id: actor.to_string(),
                role_id: PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "logistics variance check".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        let body = json!({
            "id": "log-1",
            "orgId": org,
            "basisRef": "basis-w50",
            "currency": "RUB",
            "basePeriod": {
                "id": "w49", "label": "Week 49",
                "startDay": "2026-12-07", "endDay": "2026-12-13",
                "expense": {"minor": "2000000", "currency": "RUB"},
                "revenue": {"minor": "20000000", "currency": "RUB"},
                "rows": []
            },
            "currentPeriod": {
                "id": "w50", "label": "Week 50",
                "startDay": "2026-12-14", "endDay": "2026-12-20",
                "expense": {"minor": "3000000", "currency": "RUB"},
                "revenue": {"minor": "30000000", "currency": "RUB"},
                "rows": []
            }
        });
        let make_ctx =
            |directions: &str| -> Result<PipelineRequestContext, Box<dyn std::error::Error>> {
                let tctx = aifina_core::TenantCtx {
                    org_id: org.clone(),
                    tenant_id: tenant.clone(),
                    actor_id: actor.clone(),
                    actor_kind: ActorKind::Human,
                    session_id: SessionId::generate(),
                    active_role_id: PersonaId::Owner.as_str().into(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    correlation_id: aifina_core::CommandReceiptId::generate(),
                    visible_direction_ids: directions.into(),
                    read_sensitive: false,
                    operational_unit_id: None,
                    scope_attrs: Default::default(),
                };
                Ok(PipelineRequestContext {
                    rls_prologue:
                        crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
                            &tctx, false, 1,
                        )?,
                    tenant_ctx: tctx,
                    parsed_body: body.clone(),
                    traceparent: "00-00000000000000000000000000000001-0000000000000001-01".into(),
                    idempotency_claim: None,
                    human_actor_proof: None,
                    held_shared_pod_permit: false,
                    partner_binding: None,
                    partner_context: None,
                    distributed_epochs: None,
                })
            };
        let empty_scope = logistics_variance(State(state.clone()), Extension(make_ctx("")?)).await;
        assert_eq!(empty_scope.status(), axum::http::StatusCode::FORBIDDEN);
        // Without a connected store, a direction-scoped caller fails closed (503) rather than
        // echoing client-supplied inline totals.
        let scoped_unavailable = logistics_variance(
            State(state.clone()),
            Extension(make_ctx("dir_01J00000000000000000000001")?),
        )
        .await;
        assert_eq!(
            scoped_unavailable.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let allowed = logistics_variance(State(state), Extension(make_ctx("*")?)).await;
        assert_eq!(allowed.status(), axum::http::StatusCode::OK);
        Ok(())
    }
}
