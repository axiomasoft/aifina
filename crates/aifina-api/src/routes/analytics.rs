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

#[derive(Default)]
struct ScopedFormRegistry {
    instances: std::collections::BTreeMap<ScopedInstanceKey, ScopedDocumentForm>,
    doc_owners: std::collections::BTreeMap<String, (aifina_core::TenantId, aifina_core::OrgId)>,
    row_owners:
        std::collections::BTreeMap<(aifina_core::TenantId, aifina_core::OrgId, String), String>,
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
    rows: std::collections::BTreeMap<String, i64>,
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
    fn compute_total(&self) -> Result<aifina_core::Money, ProblemDetails> {
        if let Some(total) = self.paste_total {
            return Ok(total);
        }
        let mut total: i64 = 0;
        for minor in self.rows.values() {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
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
        for (row_id, minor) in &self.rows {
            rows.insert(
                row_id.clone(),
                serde_json::json!({
                    "minor": minor.to_string(),
                    "currency": self.currency.as_str(),
                }),
            );
        }
        let mut refs = serde_json::Map::new();
        for ((row_id, field), val) in &self.refs {
            refs.insert(format!("{row_id}:{field}"), val.clone());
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
            self.rows.keys().cloned().collect()
        };
        Ok(serde_json::json!({
            "documentId": document_id,
            "instanceId": instance_id,
            "schemaId": self.schema_id,
            "sequence": self.sequence,
            "revision": self.revision,
            "currency": self.currency.as_str(),
            "rows": rows,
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
        if kind == Some("ResolveRangeKeys") {
            let schema_id = body
                .get("schemaId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("docs.goods_receipt")
                .to_owned();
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
            if !reg.instances.contains_key(&key) && reg.instances.len() >= 1024 {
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
                .or_insert_with(|| ScopedDocumentForm {
                    schema_id: schema_id.clone(),
                    currency,
                    sequence: 0,
                    revision: 0,
                    latest_op: None,
                    rows: std::collections::BTreeMap::new(),
                    refs: std::collections::BTreeMap::new(),
                    range_keys: Vec::new(),
                    paste_doc: None,
                    paste_total: None,
                    paste_rows: std::collections::BTreeMap::new(),
                });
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
            let schema_id = body
                .get("schemaId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("docs.goods_receipt")
                .to_owned();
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
            // Verify ownership of every target row key BEFORE mutating state.
            for rid in &row_ids {
                let row_owner_key = (ctx.tenant_id.clone(), ctx.org_id.clone(), rid.to_string());
                if let Some(owning_doc) = reg.row_owners.get(&row_owner_key)
                    && owning_doc != &document_id
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.foreign_row_key",
                        "row key belongs to another document",
                    )
                    .with_status(422)
                    .with_hint(
                        "Reload the target document instance from its latest revision and retry with rows owned by this document.",
                    )
                    .into());
                }
            }
            if let Some(existing) = reg.instances.get(&key) {
                if existing.schema_id != schema_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.schema_mismatch",
                        "instance schema mismatch",
                    )
                    .with_status(422)
                    .into());
                }
                if existing.currency != currency {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.currency_mismatch",
                        "instance currency mismatch",
                    )
                    .with_status(422)
                    .into());
                }
            } else if reg.instances.len() >= 1024 {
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
                .or_insert_with(|| ScopedDocumentForm {
                    schema_id: schema_id.clone(),
                    currency,
                    sequence: 0,
                    revision: 0,
                    latest_op: None,
                    rows: std::collections::BTreeMap::new(),
                    refs: std::collections::BTreeMap::new(),
                    range_keys: Vec::new(),
                    paste_doc: None,
                    paste_total: None,
                    paste_rows: std::collections::BTreeMap::new(),
                });
            let prev_rev = form.revision;
            let paste_doc = form.paste_doc.get_or_insert_with(|| {
                TypedPasteDocument::new(doc_ulid.clone(), currency)
                    .with_schema(authoritative_paste_schema(&schema_id))
                    .with_max_rows(EXTENDED_MAX_ROWS)
            });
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
            .map_err(|rej| FormHandleError::PasteRejection(Box::new(rej)))?;

            let mut patch = Vec::with_capacity(row_ids.len() * col_specs.len());
            for rid in &row_ids {
                let rid_str = rid.to_string();
                let entry = form.paste_rows.entry(rid_str.clone()).or_default();
                for col in &col_specs {
                    if let Some(cell) = paste_doc.cell(rid, &col.name) {
                        let json_val = typed_cell_to_json(cell);
                        entry.insert(col.name.clone(), json_val.clone());
                        if let TypedCellValue::Money(m) = cell
                            && (col.name == "amount" || col.name == "price")
                        {
                            form.rows.insert(rid_str.clone(), m.minor);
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
            reg.doc_owners
                .entry(document_id.clone())
                .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
            for rid in &row_ids {
                reg.row_owners.insert(
                    (ctx.tenant_id.clone(), ctx.org_id.clone(), rid.to_string()),
                    document_id.clone(),
                );
            }
            return Ok(serde_json::json!({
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
            }));
        }
        let schema_id = body
            .get("schemaId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("docs.goods_receipt")
            .to_owned();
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
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            .ok_or_else(|| invalid("invalid field binding"))?;
        // Verify row ownership BEFORE calculation or advancing sequence/latest_op.
        let row_owner_key = (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            row_id.to_string(),
        );
        if let Some(owning_doc) = reg.row_owners.get(&row_owner_key)
            && owning_doc != &document_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.foreign_row_key",
                "row key belongs to another document",
            )
            .with_status(422)
            .with_hint(
                "Reload the target document instance from its latest revision and retry with a row owned by this document.",
            )
            .into());
        }
        let raw_value = body
            .get("value")
            .cloned()
            .ok_or_else(|| invalid("missing value"))?;
        // Support addressed lookup/reference selection (`{ "ref": "wh_1", "label": "..." }`).
        if let Some(ref_id) = raw_value.get("ref").and_then(serde_json::Value::as_str) {
            let ref_id = ref_id.trim();
            if ref_id.is_empty() || ref_id.len() > 128 {
                return Err(invalid("invalid ref identifier").into());
            }
            let ref_label = raw_value
                .get("label")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(ref_id)
                .to_owned();
            if let Some(existing) = reg.instances.get(&key) {
                if existing.schema_id != schema_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.schema_mismatch",
                        "instance schema mismatch",
                    )
                    .with_status(422)
                    .into());
                }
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
            } else if reg.instances.len() >= 1024 {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.grid_busy",
                    "too many active form instances",
                )
                .with_status(503)
                .into());
            }
            let default_currency = aifina_core::CurrencyCode::RUB;
            reg.doc_owners
                .entry(document_id.clone())
                .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
            reg.row_owners.insert(row_owner_key, document_id.clone());
            let form = reg
                .instances
                .entry(key)
                .or_insert_with(|| ScopedDocumentForm {
                    schema_id: schema_id.clone(),
                    currency: default_currency,
                    sequence: 0,
                    revision: 0,
                    latest_op: None,
                    rows: std::collections::BTreeMap::new(),
                    refs: std::collections::BTreeMap::new(),
                    range_keys: Vec::new(),
                    paste_doc: None,
                    paste_total: None,
                    paste_rows: std::collections::BTreeMap::new(),
                });
            let stored = serde_json::json!({ "ref": ref_id, "label": ref_label });
            form.refs
                .insert((row_id.to_string(), field.to_owned()), stored.clone());
            form.sequence += 1;
            form.latest_op = Some(op.clone());
            let total = form.compute_total()?;
            return Ok(serde_json::json!({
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
            }));
        }
        let money: aifina_core::Money =
            serde_json::from_value(raw_value).map_err(|e| invalid(&e.to_string()))?;
        if let Some(existing) = reg.instances.get(&key) {
            if existing.schema_id != schema_id {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.schema_mismatch",
                    "instance schema mismatch",
                )
                .with_status(422)
                .into());
            }
            if existing.currency != money.currency {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.currency_mismatch",
                    "instance currency mismatch",
                )
                .with_status(422)
                .into());
            }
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
        } else if reg.instances.len() >= 1024 {
            return Err(ProblemDetails::from_code(
                "aifina.studio.grid_busy",
                "too many active form instances",
            )
            .with_status(503)
            .into());
        }
        // Compute updated total before mutating state so overflow leaves the instance untouched.
        let mut next_rows = reg
            .instances
            .get(&key)
            .map(|f| f.rows.clone())
            .unwrap_or_default();
        next_rows.insert(row_id.to_string(), money.minor);
        let mut total: i64 = 0;
        for minor in next_rows.values() {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
        }
        reg.doc_owners
            .entry(document_id.clone())
            .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
        reg.row_owners.insert(row_owner_key, document_id.clone());
        let form = reg
            .instances
            .entry(key)
            .or_insert_with(|| ScopedDocumentForm {
                schema_id: schema_id.clone(),
                currency: money.currency,
                sequence: 0,
                revision: 0,
                latest_op: None,
                rows: std::collections::BTreeMap::new(),
                refs: std::collections::BTreeMap::new(),
                range_keys: Vec::new(),
                paste_doc: None,
                paste_total: None,
                paste_rows: std::collections::BTreeMap::new(),
            });
        form.rows = next_rows;
        form.paste_total = None;
        form.sequence += 1;
        form.latest_op = Some(op.clone());
        Ok(serde_json::json!({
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
                "minor": total.to_string(),
                "currency": money.currency.as_str(),
            },
        }))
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
                org_id: org,
                tenant_id,
                actor_id: actor,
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
        let post = async |path: &str,
                          body: Value|
               -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > {
            let req = Request::post(path)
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
        let url = "/api/v1/ui/form-preview";
        let op = |n: u64| format!("cmd_{n:026}");
        let doc_a = "doc_01J0000000000000000000000A";
        let doc_b = "doc_01J0000000000000000000000B";
        let a1 = "row_01J000000000000000000000A1";
        let a2 = "row_01J000000000000000000000A2";
        let b1 = "row_01J000000000000000000000B1";
        let b2 = "row_01J000000000000000000000B2";

        // Seed A (a1=100.00, a2=240.00 RUB) and B (b1=7.00, b2=8.00 RUB) on the same schema.
        let edit = |doc: &str, inst: &str, row: &str, n: u64, minor: &str| {
            json!({
                "documentId": doc,
                "instanceId": inst,
                "schemaId": "docs.goods_receipt",
                "rowId": row,
                "field": "amount",
                "clientOpId": op(n),
                "value": {"minor": minor, "currency": "RUB"},
            })
        };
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

        // Negative: substituting b2 into doc A is rejected BEFORE calculation without advancing seq.
        let (st, err) = post(url, edit(doc_a, "tab-a", b2, 4, "99999")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.foreign_row_key");

        // Re-read both tabs and confirm exact preserved state.
        let (st, snap_a) = post(
            url,
            json!({"kind": "ReadInstance", "documentId": doc_a, "instanceId": "tab-a"}),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_a["sequence"], 3);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(snap_a["rows"][a2]["minor"], "24050");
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

        // Retry with valid op(4) on doc A succeeds because rejected foreign row did not advance latest_op.
        let (st, retried) = post(url, edit(doc_a, "tab-a", a2, 4, "24050")).await?;
        assert_eq!(st, 200);
        assert_eq!(retried["sequence"], 4);

        // Compatibility/rollback check: legacy call without documentId/instanceId still works identically.
        let legacy_row = "row_00000000000000000000000001";
        let (st, legacy) = post(
            url,
            json!({
                "rowId": legacy_row,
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

        // Cross-org/tenant isolation check on the FormSessions registry directly.
        let forms = FormSessions::default();
        let org1_ctx = aifina_core::TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            correlation_id: aifina_core::CommandReceiptId::generate(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let mut org2_ctx = org1_ctx.clone();
        org2_ctx.org_id = OrgId::generate();
        assert!(
            forms
                .handle(&org1_ctx, edit(doc_a, "tab-1", a1, 1, "100"))
                .is_ok()
        );
        let Err(cross_org) = forms.handle(&org2_ctx, edit(doc_a, "tab-1", a1, 1, "200")) else {
            panic!("cross-org access must be rejected");
        };
        match cross_org {
            FormHandleError::Problem(err) => {
                assert_eq!(err.status, 403);
                assert_eq!(err.code, "aifina.auth.permission_denied");
            }
            FormHandleError::PasteRejection(_) => panic!("expected ProblemDetails 403"),
        }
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
}
