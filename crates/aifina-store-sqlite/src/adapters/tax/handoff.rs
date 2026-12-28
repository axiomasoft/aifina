//! Dual-DB (`TaxStorePort`) persistence for primary-document draft review handoffs (`Z220`).
//!
//! Stores the versioned [`DraftHandoffState`] inside `doc_header.ext["reviewHandoff"]` while
//! preserving all existing extension fields and strictly requiring `status = 'DRAFT'`.
//! Shared identically between SQLite and PostgreSQL 19.

use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_docs::handoff::{self, DraftHandoffState, ReturnRequest, SubmitRequest};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::{Value, json};

fn err(code: &str, msg: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into())
        .with_status(status)
        .with_retryable(false)
}

/// Command ability lookup for draft handoff mutations.
pub(crate) fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        handoff::SUBMIT => Some("doc.primary.draft"),
        handoff::RETURN => Some("doc.primary.post"),
        _ => None,
    }
}

/// Query ability lookup for draft handoff reads.
pub(crate) fn query_ability(key: &str) -> Option<&'static str> {
    (key == handoff::GET).then_some("doc.primary.read")
}

fn parse_doc_id(val: &Value) -> Result<DocumentId, ProblemDetails> {
    let raw = val
        .get("docId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("aifina.validation.invalid_payload", "missing docId", 422))?;
    DocumentId::parse(raw).map_err(|e| err("aifina.validation.invalid_payload", e.to_string(), 422))
}

async fn load_header(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<(String, Value), ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows = db
        .rows(
            "SELECT status, ext FROM doc_header WHERE org_id = $1 AND id = $2",
            vec![ctx.org_id.as_str().into(), doc_id.as_str().into()],
        )
        .await?;
    let row = rows.first().ok_or_else(|| {
        err(
            "aifina.resource.not_found",
            "primary document not found",
            404,
        )
    })?;
    let status = row.get("status").cloned().unwrap_or_default();
    let ext_raw = row.get("ext").map(String::as_str).unwrap_or("{}");
    let ext: Value = serde_json::from_str(ext_raw)
        .map_err(|e| err("aifina.infra.corrupt_row", e.to_string(), 500))?;
    Ok((status, ext))
}

fn parse_existing(ext: &Value) -> Result<Option<DraftHandoffState>, ProblemDetails> {
    match ext.get("reviewHandoff") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| err("aifina.infra.corrupt_row", e.to_string(), 500)),
    }
}

/// Dispatch `docs.handoff.submit` or `docs.handoff.return` inside the caller's transaction.
pub(crate) async fn command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
) -> Result<String, ProblemDetails> {
    let doc_id = parse_doc_id(payload)?;
    let (status, mut ext) = load_header(db, ctx, &doc_id).await?;
    if status != "DRAFT" {
        return Err(err(
            "aifina.docs.handoff_not_draft",
            format!("Handoff requires DRAFT document; current status is `{status}`"),
            409,
        ));
    }
    let existing = parse_existing(&ext)?;
    let mut inner = payload.clone();
    if let Some(obj) = inner.as_object_mut() {
        obj.remove("docId");
    }

    let (next, replayed) = match key {
        handoff::SUBMIT => {
            let req: SubmitRequest = serde_json::from_value(inner)
                .map_err(|e| err("aifina.validation.invalid_payload", e.to_string(), 422))?;
            DraftHandoffState::apply_submit(
                existing,
                ctx.org_id.clone(),
                doc_id.clone(),
                ctx.actor_id.as_str(),
                req,
            )?
        }
        handoff::RETURN => {
            let req: ReturnRequest = serde_json::from_value(inner)
                .map_err(|e| err("aifina.validation.invalid_payload", e.to_string(), 422))?;
            let mut st = existing.ok_or_else(|| {
                err(
                    "aifina.resource.not_found",
                    "no handoff revision exists for this document",
                    404,
                )
            })?;
            st.apply_return(ctx.actor_id.as_str(), req)?;
            (st, false)
        }
        _ => {
            return Err(err(
                "aifina.resource.not_found",
                "unknown handoff command",
                404,
            ));
        }
    };

    if !replayed {
        let obj = ext.as_object_mut().ok_or_else(|| {
            err(
                "aifina.infra.corrupt_row",
                "doc_header.ext must be a JSON object",
                500,
            )
        })?;
        obj.insert(
            "reviewHandoff".to_owned(),
            serde_json::to_value(&next)
                .map_err(|e| err("aifina.infra.corrupt_row", e.to_string(), 500))?,
        );
        let updated_ext = canonicalize_jcs_string(&ext)
            .map_err(|e| err("aifina.infra.corrupt_row", e.to_string(), 500))?;
        db.execute(
            "UPDATE doc_header SET ext = $3 WHERE org_id = $1 AND id = $2 AND status = 'DRAFT'",
            vec![
                ctx.org_id.as_str().into(),
                doc_id.as_str().into(),
                updated_ext.into(),
            ],
        )
        .await?;
    }

    let mut view = next.project_view(None)?;
    if let Some(obj) = view.as_object_mut() {
        obj.insert("aggregateId".to_owned(), json!(doc_id.as_str()));
        obj.insert("replayed".to_owned(), json!(replayed));
    }
    canonicalize_jcs_string(&view).map_err(|e| err("aifina.infra.corrupt_row", e.to_string(), 500))
}

/// Read current or historical handoff state without modifying `doc_header`.
pub(crate) async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    let doc_id = parse_doc_id(filters)?;
    let (_, ext) = load_header(db, ctx, &doc_id).await?;
    let state = parse_existing(&ext)?.ok_or_else(|| {
        err(
            "aifina.resource.not_found",
            "no handoff revision exists for this document",
            404,
        )
    })?;
    let rev = filters.get("revision").and_then(Value::as_i64);
    let data = state.project_view(rev)?;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
