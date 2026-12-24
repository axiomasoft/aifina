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

/// Tracks row ownership across all open form handles inside one `AifinaLocalCore`.
#[derive(Default)]
pub(crate) struct BridgeFormRegistry {
    row_owners: BTreeMap<String, String>,
}

/// Identity and isolated draft state bound to a single `RustOpaque<FormSession>`.
pub(crate) struct FormInstanceBinding {
    doc_type: String,
    doc_id: Option<String>,
    instance_id: String,
    registry: Arc<Mutex<BridgeFormRegistry>>,
    scoped: Mutex<Option<BridgeDocumentForm>>,
}

struct BridgeDocumentForm {
    currency: CurrencyCode,
    sequence: u64,
    latest_op: Option<PrefixedUlid>,
    rows: BTreeMap<String, i64>,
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
            doc_id,
            instance_id: format!("frm_{seq:026}"),
            registry,
            scoped: Mutex::new(None),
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
        for (row_id, minor) in &form.rows {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
            rows.insert(
                row_id.clone(),
                json!({
                    "minor": minor.to_string(),
                    "currency": form.currency.as_str(),
                }),
            );
        }
        Ok(json!({
            "documentId": document_id,
            "instanceId": self.instance_id,
            "schemaId": self.doc_type,
            "sequence": form.sequence,
            "currency": form.currency.as_str(),
            "rows": rows,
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
        let document_id = match (self.doc_id.as_deref(), requested_doc) {
            (Some(bound), Some(req)) if bound != req => {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.instance_mismatch",
                    "request documentId does not match bound form handle",
                )
                .with_status(422));
            }
            (Some(bound), _) => bound,
            (None, Some(req)) if !req.trim().is_empty() => req,
            _ => return Err(invalid_payload("missing or empty documentId")),
        };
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
        if input.get("kind").and_then(Value::as_str) == Some("ReadInstance") {
            return self.snapshot(document_id);
        }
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
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            .ok_or_else(|| invalid_payload("invalid field binding"))?;
        let money: Money = serde_json::from_value(
            input
                .get("value")
                .cloned()
                .ok_or_else(|| invalid_payload("missing money value"))?,
        )
        .map_err(|e| invalid_payload(&e.to_string()))?;

        // Check cross-document row ownership BEFORE calculation or advancing sequence/latest_op.
        let mut reg = self
            .registry
            .lock()
            .map_err(|_| internal_problem("form registry lock poisoned"))?;
        if let Some(owning_doc) = reg.row_owners.get(row_id.as_str())
            && owning_doc != document_id
        {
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
        if let Some(existing) = slot.as_ref() {
            if existing.currency != money.currency {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.currency_mismatch",
                    "instance currency mismatch",
                )
                .with_status(422));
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
                .with_status(409));
            }
        }
        let mut next_rows = slot.as_ref().map(|f| f.rows.clone()).unwrap_or_default();
        next_rows.insert(row_id.to_string(), money.minor);
        let mut total: i64 = 0;
        for minor in next_rows.values() {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
        }
        reg.row_owners
            .insert(row_id.to_string(), document_id.to_owned());
        let form = slot.get_or_insert_with(|| BridgeDocumentForm {
            currency: money.currency,
            sequence: 0,
            latest_op: None,
            rows: BTreeMap::new(),
        });
        form.rows = next_rows;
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
    let use_scoped = session.binding.doc_id.is_some()
        || parsed.get("documentId").is_some()
        || parsed.get("instanceId").is_some()
        || parsed.get("kind").and_then(Value::as_str) == Some("ReadInstance");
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
            registry,
            "docs.goods_receipt",
            Some("doc_01J0000000000000000000000B"),
        );
        assert_ne!(form_a.binding.instance_id, form_b.binding.instance_id);

        let op = |n: u64| format!("cmd_{n:026}");
        let a1 = "row_01J000000000000000000000A1";
        let a2 = "row_01J000000000000000000000A2";
        let b1 = "row_01J000000000000000000000B1";
        let b2 = "row_01J000000000000000000000B2";

        let edit_row = |row: &str, n: u64, minor: &str| {
            json!({
                "rowId": row,
                "field": "amount",
                "clientOpId": op(n),
                "value": {"minor": minor, "currency": "RUB"},
            })
        };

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

        // Negative: substituting b2 into form_a is rejected BEFORE mutating A.
        let foreign = call(&form_a, edit_row(b2, 4, "99999")).expect_err("foreign row");
        assert_eq!(foreign.status, 422);
        assert_eq!(foreign.code, "aifina.studio.foreign_row_key");

        // Negative: attempting to redirect form_a to doc B is rejected.
        let redirect = call(
            &form_a,
            json!({
                "documentId": "doc_01J0000000000000000000000B",
                "rowId": a2,
                "field": "amount",
                "clientOpId": op(4),
                "value": {"minor": "1", "currency": "RUB"},
            }),
        )
        .expect_err("redirected handle");
        assert_eq!(redirect.status, 422);
        assert_eq!(redirect.code, "aifina.studio.instance_mismatch");

        // Updating B to 16.00 (and re-reading both) never changes A's row a2 or total 340.50.
        let snap_a = call(&form_a, json!({"kind": "ReadInstance"})).expect("read a");
        assert_eq!(snap_a["sequence"], 3);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(snap_a["rows"][a2]["minor"], "24050");
        assert!(snap_a["rows"].get(b2).is_none());

        let snap_b = call(&form_b, json!({"kind": "ReadInstance"})).expect("read b");
        assert_eq!(snap_b["sequence"], 3);
        assert_eq!(snap_b["total"], json!({"minor": "1600", "currency": "RUB"}));
        assert_eq!(snap_b["rows"][b2]["minor"], "900");

        // Valid retry with op(4) on form_a succeeds because rejected calls did not advance latest_op.
        let retried = call(&form_a, edit_row(a2, 4, "24050")).expect("retry");
        assert_eq!(retried["sequence"], 4);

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
