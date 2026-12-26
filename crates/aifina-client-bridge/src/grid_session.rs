//! Native session ownership, form-instance isolation, and snapshot fencing.
//! No lock is held across a storage read.
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{
    api::{FormSession, GridSession, ProblemDetailsDto},
    core::problem_from_core,
};
use aifina_core::{
    CurrencyCode, Money, PrefixedUlid, ProblemDetails, canonicalize_jcs_string, scan_json_strict,
};
use aifina_studio::adapters::grid_window::WindowRequest;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

static NEXT_INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Tracks trusted document schemas and row ownership across all open form handles inside one `AifinaLocalCore`.
#[derive(Default)]
pub(crate) struct BridgeFormRegistry {
    doc_schemas: BTreeMap<String, (String, CurrencyCode)>,
    row_owners: BTreeMap<String, String>,
}

/// Identity and isolated draft state bound to a single `RustOpaque<FormSession>`.
pub(crate) struct FormInstanceBinding {
    doc_type: String,
    /// Immutable once set at open time or on the first valid scoped operation.
    bound_doc_id: Mutex<Option<String>>,
    instance_id: String,
    registry: Arc<Mutex<BridgeFormRegistry>>,
    scoped: Mutex<Option<BridgeDocumentForm>>,
}

struct BridgeDocumentForm {
    currency: CurrencyCode,
    sequence: u64,
    latest_op: Option<PrefixedUlid>,
    /// Addressed money cells keyed by `(row_id, field)` so `price` never overwrites `amount`.
    cells: BTreeMap<(String, String), i64>,
}

impl FormInstanceBinding {
    fn new(
        registry: Arc<Mutex<BridgeFormRegistry>>,
        doc_type: String,
        doc_id: Option<String>,
    ) -> Self {
        let seq = NEXT_INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
        Self {
            doc_type,
            bound_doc_id: Mutex::new(doc_id),
            instance_id: format!("frm_{seq:026}"),
            registry,
            scoped: Mutex::new(None),
        }
    }

    fn is_bound(&self) -> bool {
        self.bound_doc_id.lock().is_ok_and(|g| g.is_some())
    }

    fn resolve_or_bind_doc_id(
        &self,
        requested_doc: Option<&str>,
        bind_if_unset: bool,
    ) -> Result<String, ProblemDetails> {
        let mut bound_guard = self
            .bound_doc_id
            .lock()
            .map_err(|_| internal_problem("form binding lock poisoned"))?;
        match (bound_guard.as_deref(), requested_doc) {
            (Some(bound), Some(req)) if bound != req => Err(ProblemDetails::from_code(
                "aifina.studio.instance_mismatch",
                "request documentId does not match bound form handle",
            )
            .with_status(422)),
            (Some(bound), _) => Ok(bound.to_owned()),
            (None, Some(req)) if !req.trim().is_empty() => {
                if bind_if_unset {
                    *bound_guard = Some(req.to_owned());
                }
                Ok(req.to_owned())
            }
            _ => Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing or empty documentId",
            )
            .with_status(422)),
        }
    }

    fn snapshot(&self, document_id: &str) -> Result<Value, ProblemDetails> {
        let guard = self
            .scoped
            .lock()
            .map_err(|_| internal_problem("form lock poisoned"))?;
        let form = guard.as_ref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.studio.instance_not_found",
                "form instance not initialized",
            )
            .with_status(404)
        })?;
        let mut total: i64 = 0;
        let mut rows = serde_json::Map::new();
        let mut cells_map = serde_json::Map::new();
        let mut row_fields: BTreeMap<String, serde_json::Map<String, Value>> = BTreeMap::new();
        for ((row_id, field), minor) in &form.cells {
            let money_json = json!({
                "minor": minor.to_string(),
                "currency": form.currency.as_str(),
            });
            cells_map.insert(format!("{row_id}:{field}"), money_json.clone());
            row_fields
                .entry(row_id.clone())
                .or_default()
                .insert(field.clone(), money_json.clone());
            if field == "amount" {
                total = total.checked_add(*minor).ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.studio.invalid_edit",
                        "document total overflow",
                    )
                    .with_status(422)
                })?;
                rows.insert(row_id.clone(), money_json);
            }
        }
        let mut row_fields_json = serde_json::Map::new();
        for (row_id, fields) in row_fields {
            row_fields_json.insert(row_id, Value::Object(fields));
        }
        Ok(json!({
            "documentId": document_id,
            "instanceId": self.instance_id,
            "schemaId": self.doc_type,
            "sequence": form.sequence,
            "currency": form.currency.as_str(),
            "rows": rows,
            "cells": cells_map,
            "rowFields": row_fields_json,
            "total": {
                "minor": total.to_string(),
                "currency": form.currency.as_str(),
            },
        }))
    }

    fn edit_scoped(&self, input: &Value) -> Result<Value, ProblemDetails> {
        let invalid_payload = |msg: &str| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
        };
        let requested_doc = input.get("documentId").and_then(Value::as_str);
        if let Some(req_inst) = input.get("instanceId").and_then(Value::as_str)
            && req_inst != self.instance_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.instance_mismatch",
                "request instanceId does not match bound form handle",
            )
            .with_status(422));
        }
        if let Some(schema_id) = input.get("schemaId").and_then(Value::as_str)
            && schema_id != self.doc_type
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.schema_mismatch",
                "request schemaId does not match bound form type",
            )
            .with_status(422));
        }
        let kind = input.get("kind").and_then(Value::as_str);
        if kind == Some("ReadInstance") {
            let document_id = self.resolve_or_bind_doc_id(requested_doc, false)?;
            return self.snapshot(&document_id);
        }
        if kind == Some("RegisterDocument") {
            let document_id = self.resolve_or_bind_doc_id(requested_doc, false)?;
            if self.doc_type != "docs.goods_receipt" && self.doc_type != "ledger.manual_memo" {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.unknown_schema",
                    &self.doc_type,
                )
                .with_status(422));
            }
            let currency_raw = input
                .get("currency")
                .and_then(Value::as_str)
                .unwrap_or("RUB");
            let currency: CurrencyCode =
                serde_json::from_value(Value::String(currency_raw.to_owned()))
                    .map_err(|e| invalid_payload(&e.to_string()))?;
            let raw_rows = input
                .get("rows")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_payload("missing rows"))?;
            let mut parsed_rows = Vec::with_capacity(raw_rows.len());
            for item in raw_rows {
                let s = item
                    .as_str()
                    .ok_or_else(|| invalid_payload("invalid row key"))?;
                parsed_rows.push(
                    PrefixedUlid::parse(s)
                        .map_err(|e| invalid_payload(&e.to_string()))?
                        .to_string(),
                );
            }
            let mut reg = self
                .registry
                .lock()
                .map_err(|_| internal_problem("form registry lock poisoned"))?;
            for rid in &parsed_rows {
                if let Some(existing_doc) = reg.row_owners.get(rid)
                    && existing_doc != &document_id
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.studio.foreign_row_key",
                        "row key already belongs to another document",
                    )
                    .with_status(422));
                }
            }
            if let Some((existing_schema, existing_cur)) = reg.doc_schemas.get(&document_id)
                && (existing_schema != &self.doc_type || existing_cur != &currency)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.schema_mismatch",
                    "document already registered with different schema or currency",
                )
                .with_status(422));
            }
            reg.doc_schemas
                .entry(document_id.clone())
                .or_insert_with(|| (self.doc_type.clone(), currency));
            for rid in &parsed_rows {
                reg.row_owners.insert(rid.clone(), document_id.clone());
            }
            // Pin unbound handles only after registration succeeds.
            let _ = self.resolve_or_bind_doc_id(requested_doc, true)?;
            return Ok(json!({
                "documentId": document_id,
                "instanceId": self.instance_id,
                "schemaId": self.doc_type,
                "currency": currency.as_str(),
                "registeredRows": parsed_rows,
            }));
        }
        let document_id = self.resolve_or_bind_doc_id(requested_doc, false)?;
        let row_id_str = input
            .get("rowId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid_payload("missing or empty rowId"))?;
        let row_id =
            PrefixedUlid::parse(row_id_str).map_err(|e| invalid_payload(&e.to_string()))?;
        let op_str = input
            .get("clientOpId")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_payload("missing operation"))?;
        let op = PrefixedUlid::parse(op_str).map_err(|e| invalid_payload(&e.to_string()))?;
        let field = input
            .get("field")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_payload("missing field binding"))?;
        let field_kind =
            aifina_studio::adapters::receipt_profile::validate_edit_field(&self.doc_type, field)?;
        if field_kind != "money" {
            return Err(invalid_payload("unsupported value kind for bridge edit"));
        }
        let money: Money = serde_json::from_value(
            input
                .get("value")
                .cloned()
                .ok_or_else(|| invalid_payload("missing money value"))?,
        )
        .map_err(|e| invalid_payload(&e.to_string()))?;

        // Check trusted document registration and row ownership BEFORE mutating or binding.
        let reg = self
            .registry
            .lock()
            .map_err(|_| internal_problem("form registry lock poisoned"))?;
        let Some((doc_schema, doc_currency)) = reg.doc_schemas.get(&document_id) else {
            return Err(ProblemDetails::from_code(
                "aifina.studio.document_not_found",
                "document is not registered in form owner registry",
            )
            .with_status(404));
        };
        if doc_schema != &self.doc_type {
            return Err(ProblemDetails::from_code(
                "aifina.studio.schema_mismatch",
                "request schemaId does not match registered document schema",
            )
            .with_status(422));
        }
        if *doc_currency != money.currency {
            return Err(ProblemDetails::from_code(
                "aifina.studio.currency_mismatch",
                "instance currency mismatch",
            )
            .with_status(422));
        }
        let Some(owning_doc) = reg.row_owners.get(row_id.as_str()) else {
            return Err(ProblemDetails::from_code(
                "aifina.studio.unknown_row_key",
                "row key is not registered for this document",
            )
            .with_status(422)
            .with_hint("Register the document row keys before applying edits."));
        };
        if owning_doc != &document_id {
            return Err(ProblemDetails::from_code(
                "aifina.studio.foreign_row_key",
                "row key belongs to another document",
            )
            .with_status(422)
            .with_hint(
                "Reload the target document instance from its latest revision and retry with a row owned by this document.",
            ));
        }
        let mut slot = self
            .scoped
            .lock()
            .map_err(|_| internal_problem("form lock poisoned"))?;
        if let Some(existing) = slot.as_ref()
            && existing
                .latest_op
                .as_ref()
                .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_edit",
                "operation already superseded",
            )
            .with_status(409));
        }
        let mut next_cells = slot.as_ref().map(|f| f.cells.clone()).unwrap_or_default();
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
        // Permanently bind an initially-unbound handle on its first valid scoped edit.
        let _ = self.resolve_or_bind_doc_id(requested_doc, true)?;
        let form = slot.get_or_insert_with(|| BridgeDocumentForm {
            currency: money.currency,
            sequence: 0,
            latest_op: None,
            cells: BTreeMap::new(),
        });
        form.cells = next_cells;
        form.sequence += 1;
        form.latest_op = Some(op.clone());
        Ok(json!({
            "ackClientOpId": op.to_string(),
            "documentId": document_id,
            "instanceId": self.instance_id,
            "schemaId": self.doc_type,
            "sequence": form.sequence,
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

fn internal_problem(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.invalid_session", detail).with_status(500)
}

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.studio.invalid_session", detail.to_string())
            .with_status(422),
    )
}
fn decode<T: DeserializeOwned>(raw: &str) -> Result<T, ProblemDetailsDto> {
    scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    serde_json::from_str(raw).map_err(invalid)
}
pub(crate) async fn window(session: &GridSession, raw: &str) -> Result<String, ProblemDetailsDto> {
    let request: WindowRequest = decode(raw)?;
    if request.limit != 80 {
        return Err(invalid("native window must be 80 rows"));
    }
    let window = session.engine.grid_window(&session.state, request).await?;
    canonicalize_jcs_string(&window).map_err(invalid)
}
pub(crate) fn edit(session: &FormSession, raw: &str) -> Result<String, ProblemDetailsDto> {
    scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    let parsed: Value = serde_json::from_str(raw).map_err(invalid)?;
    let use_scoped = session.binding.is_bound()
        || parsed.get("documentId").is_some()
        || parsed.get("instanceId").is_some()
        || parsed.get("kind").and_then(Value::as_str) == Some("ReadInstance")
        || parsed.get("kind").and_then(Value::as_str) == Some("RegisterDocument");
    if use_scoped {
        let receipt = session
            .binding
            .edit_scoped(&parsed)
            .map_err(problem_from_core)?;
        return canonicalize_jcs_string(&receipt).map_err(invalid);
    }
    let receipt = session
        .state
        .edit(&mut serde_json::Deserializer::from_str(raw))
        .map_err(problem_from_core)?;
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

pub(crate) fn open_grid(
    core: &crate::api::AifinaLocalCore,
    view_key: String,
) -> Result<crate::frb_generated::RustOpaque<GridSession>, ProblemDetailsDto> {
    if view_key != "reports.card" {
        return Err(crate::grid_session::invalid("unsupported grid view"));
    }
    Ok(crate::frb_generated::RustOpaque::new(GridSession {
        engine: core.engine.clone(),
        state: Default::default(),
    }))
}

pub(crate) fn open_form(
    registry: Arc<Mutex<BridgeFormRegistry>>,
    doc_type: String,
    doc_id: Option<String>,
) -> Result<crate::frb_generated::RustOpaque<FormSession>, ProblemDetailsDto> {
    if doc_type.is_empty() || doc_id.as_ref().is_some_and(String::is_empty) {
        return Err(crate::grid_session::invalid("invalid form binding"));
    }
    Ok(crate::frb_generated::RustOpaque::new(FormSession {
        state: Default::default(),
        binding: FormInstanceBinding::new(registry, doc_type, doc_id),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_session(
        registry: Arc<Mutex<BridgeFormRegistry>>,
        doc_type: &str,
        doc_id: Option<&str>,
    ) -> FormSession {
        FormSession {
            state: Default::default(),
            binding: FormInstanceBinding::new(registry, doc_type.into(), doc_id.map(str::to_owned)),
        }
    }

    fn call(session: &FormSession, payload: Value) -> Result<Value, ProblemDetailsDto> {
        let raw = canonicalize_jcs_string(&payload).expect("jcs");
        let reply = edit(session, &raw)?;
        Ok(serde_json::from_str(&reply).expect("json"))
    }

    #[test]
    fn interleaved_bridge_form_sessions_isolate_documents_and_reject_foreign_keys() {
        let registry = Arc::new(Mutex::new(BridgeFormRegistry::default()));
        let form_a = make_session(
            registry.clone(),
            "docs.goods_receipt",
            Some("doc_01J0000000000000000000000A"),
        );
        let form_b = make_session(
            registry.clone(),
            "docs.goods_receipt",
            Some("doc_01J0000000000000000000000B"),
        );
        assert_ne!(form_a.binding.instance_id, form_b.binding.instance_id);

        let op = |n: u64| format!("cmd_{n:026}");
        let doc_a = "doc_01J0000000000000000000000A";
        let doc_b = "doc_01J0000000000000000000000B";
        let a1 = "row_01J000000000000000000000A1";
        let a2 = "row_01J000000000000000000000A2";
        let b1 = "row_01J000000000000000000000B1";
        let b2 = "row_01J000000000000000000000B2";

        let edit_field = |row: &str, field: &str, n: u64, minor: &str| {
            json!({
                "rowId": row,
                "field": field,
                "clientOpId": op(n),
                "value": {"minor": minor, "currency": "RUB"},
            })
        };
        let edit_row = |row: &str, n: u64, minor: &str| edit_field(row, "amount", n, minor);

        // T04b-02: Unregistered document edit is rejected without claiming ownership.
        let missing_doc = call(&form_a, edit_row(a1, 1, "10000")).expect_err("unregistered doc");
        assert_eq!(missing_doc.status, 404);
        assert_eq!(missing_doc.code, "aifina.studio.document_not_found");

        // Register trusted ownership of A and B.
        call(
            &form_a,
            json!({"kind": "RegisterDocument", "documentId": doc_a, "currency": "RUB", "rows": [a1, a2]}),
        )
        .expect("register A");
        call(
            &form_b,
            json!({"kind": "RegisterDocument", "documentId": doc_b, "currency": "RUB", "rows": [b1, b2]}),
        )
        .expect("register B");

        // T04b-02: Reverse-order O7 — b2 into A BEFORE B ever edits b2 is rejected!
        let rev_foreign = call(&form_a, edit_row(b2, 1, "99999")).expect_err("reverse foreign");
        assert_eq!(rev_foreign.status, 422);
        assert_eq!(rev_foreign.code, "aifina.studio.foreign_row_key");

        // Unregistered row is rejected without claiming it.
        let unknown_row = call(&form_a, edit_row("row_01J000000000000000000000Z9", 1, "1"))
            .expect_err("unknown row");
        assert_eq!(unknown_row.status, 422);
        assert_eq!(unknown_row.code, "aifina.studio.unknown_row_key");

        // Interleave A and B edits across the two handles.
        assert!(call(&form_a, edit_row(a1, 1, "10000")).is_ok());
        assert!(call(&form_b, edit_row(b1, 1, "700")).is_ok());
        let r_a = call(&form_a, edit_row(a2, 2, "24000")).expect("a2");
        assert_eq!(r_a["total"], json!({"minor": "34000", "currency": "RUB"}));
        let r_b = call(&form_b, edit_row(b2, 2, "800")).expect("b2");
        assert_eq!(r_b["total"], json!({"minor": "1500", "currency": "RUB"}));

        // O7: Update A.a2 to 240.50 and B.b2 to 9.00.
        let r_a = call(&form_a, edit_row(a2, 3, "24050")).expect("a2 update");
        assert_eq!(r_a["total"], json!({"minor": "34050", "currency": "RUB"}));
        let r_b = call(&form_b, edit_row(b2, 3, "900")).expect("b2 update");
        assert_eq!(r_b["total"], json!({"minor": "1600", "currency": "RUB"}));

        // T04b-03: price edit keeps amount=24050 and total=34050 intact; unknown field rejected.
        let p_a = call(&form_a, edit_field(a2, "price", 4, "12345")).expect("price");
        assert_eq!(p_a["total"], json!({"minor": "34050", "currency": "RUB"}));
        let bad_col =
            call(&form_a, edit_field(a2, "hacked_col", 5, "1")).expect_err("unknown field");
        assert_eq!(bad_col.status, 422);
        assert_eq!(bad_col.code, "aifina.studio.unknown_column");

        // Negative: substituting b2 into form_a is rejected BEFORE mutating A.
        let foreign = call(&form_a, edit_row(b2, 5, "99999")).expect_err("foreign row");
        assert_eq!(foreign.status, 422);
        assert_eq!(foreign.code, "aifina.studio.foreign_row_key");

        // Negative: attempting to redirect form_a to doc B is rejected.
        let redirect = call(
            &form_a,
            json!({
                "documentId": doc_b,
                "rowId": a2,
                "field": "amount",
                "clientOpId": op(5),
                "value": {"minor": "1", "currency": "RUB"},
            }),
        )
        .expect_err("redirected handle");
        assert_eq!(redirect.status, 422);
        assert_eq!(redirect.code, "aifina.studio.instance_mismatch");

        // T04b-01: Initially unbound handle (doc_id=None) becomes permanently bound on first valid op.
        let unbound = make_session(registry, "docs.goods_receipt", None);
        call(
            &unbound,
            edit_row(a1, 1, "10000")
                .as_object()
                .cloned()
                .map(|mut m| {
                    m.insert("documentId".into(), json!(doc_a));
                    Value::Object(m)
                })
                .expect("payload"),
        )
        .expect("first scoped edit binds doc_a");
        let switched_read = call(
            &unbound,
            json!({"kind": "ReadInstance", "documentId": doc_b}),
        )
        .expect_err("switching read to doc_b on bound handle must fail");
        assert_eq!(switched_read.status, 422);
        assert_eq!(switched_read.code, "aifina.studio.instance_mismatch");
        let switched_write = call(
            &unbound,
            json!({
                "documentId": doc_b,
                "rowId": b1,
                "field": "amount",
                "clientOpId": op(2),
                "value": {"minor": "500", "currency": "RUB"},
            }),
        )
        .expect_err("switching write to doc_b on bound handle must fail");
        assert_eq!(switched_write.status, 422);
        assert_eq!(switched_write.code, "aifina.studio.instance_mismatch");

        // Updating B to 16.00 (and re-reading both) never changes A's row a2 or total 340.50.
        let snap_a = call(&form_a, json!({"kind": "ReadInstance"})).expect("read a");
        assert_eq!(snap_a["sequence"], 4);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(snap_a["rows"][a2]["minor"], "24050");
        assert_eq!(snap_a["rowFields"][a2]["amount"]["minor"], "24050");
        assert_eq!(snap_a["rowFields"][a2]["price"]["minor"], "12345");
        assert!(snap_a["rows"].get(b2).is_none());

        let snap_b = call(&form_b, json!({"kind": "ReadInstance"})).expect("read b");
        assert_eq!(snap_b["sequence"], 3);
        assert_eq!(snap_b["total"], json!({"minor": "1600", "currency": "RUB"}));
        assert_eq!(snap_b["rows"][b2]["minor"], "900");

        // Valid retry with op(5) on form_a succeeds because rejected calls did not advance latest_op.
        let retried = call(&form_a, edit_row(a2, 5, "24050")).expect("retry");
        assert_eq!(retried["sequence"], 5);

        // Compatibility/rollback check: handle opened without doc_id keeps legacy DraftState path.
        let legacy = make_session(
            Arc::new(Mutex::new(BridgeFormRegistry::default())),
            "ledger.manual_memo",
            None,
        );
        let legacy_reply = call(
            &legacy,
            json!({
                "rowId": "row_00000000000000000000000001",
                "field": "amount",
                "clientOpId": op(1),
                "value": {"minor": "17", "currency": "USD"},
            }),
        )
        .expect("legacy");
        assert_eq!(legacy_reply["sequence"], 1);
        assert_eq!(
            legacy_reply["patch"][0]["value"],
            json!({"minor": "17", "currency": "USD"})
        );
    }
}
