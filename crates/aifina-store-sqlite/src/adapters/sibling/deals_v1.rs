//! Snapshot-bound F1 v1 deal invoice list and single-invoice read projections (`C17a`, `C17b`).
use std::collections::BTreeMap;

use aifina_bridges::sibling::{
    deal::{
        CursorScopeV1, DealInvoicesV1, F1_CONTRACT_VERSION, F1_MAX_PAGE_LIMIT, InvoiceDetailV1,
        InvoicePdfBinding, InvoiceRowV1, decode_cursor_v1, encode_cursor_v1, hidden, invalid,
        pdf_unavailable, snapshot_stale, validate_canonical_vault_blob_ref, validate_pdf_filename,
    },
    unavailable, uuid_v7,
};
use aifina_core::{CurrencyCode, DocumentId, ProblemDetails, TenantCtx, WireMoney};
use aifina_docs::storage;
use aifina_ports::QueryPage;
use aifina_tax::{adapters::storage::failure, ports::TaxStorePort};
use serde_json::Value;
use sha2::{Digest, Sha256};

const SNAPSHOT_SQL: &str = "SELECT d.id,CAST(d.draft_revision AS TEXT) AS rev,d.status,d.currency,COALESCE(d.number,'') AS number,
 (SELECT CAST(COALESCE(-SUM(l.delta_amount_minor),0) AS TEXT)
 FROM fin_open_item i JOIN fin_settlement_leg l ON l.org_id=i.org_id AND l.open_item_id=i.id
 JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
 LEFT JOIN fin_settlement_batch original ON original.org_id=b.org_id AND original.id=b.reversal_of_batch_id
 WHERE i.org_id=d.org_id AND i.source_document_id=d.id AND i.currency=d.currency
 AND i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND COALESCE(original.batch_kind,b.batch_kind)='CLEARING') AS paid
 FROM doc_header d WHERE d.org_id=$1
 AND ($4='*' OR replace(',' || $4 || ',', ',' || d.direction_id || ',', '') <> ',' || $4 || ',')
 AND EXISTS (SELECT 1 FROM ext_identity_link l WHERE l.org_id=d.org_id AND l.internal_id=d.id
 AND l.entity_kind='deal_document' AND l.external_system=$5 AND l.external_id=$2 || '/' || d.id
 AND COALESCE(l.valid_from,l.created_at)<=$3 AND (l.valid_to IS NULL OR l.valid_to>$3))
 ORDER BY d.id";

const ROWS_V1_SQL: &str = "SELECT d.id,COALESCE(d.number,'') AS number,d.status,d.currency,CAST(d.draft_revision AS TEXT) AS rev,
 (SELECT CAST(COALESCE(-SUM(l.delta_amount_minor),0) AS TEXT)
 FROM fin_open_item i JOIN fin_settlement_leg l ON l.org_id=i.org_id AND l.open_item_id=i.id
 JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
 LEFT JOIN fin_settlement_batch original ON original.org_id=b.org_id AND original.id=b.reversal_of_batch_id
 WHERE i.org_id=d.org_id AND i.source_document_id=d.id AND i.currency=d.currency
 AND i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND COALESCE(original.batch_kind,b.batch_kind)='CLEARING') AS paid
 FROM doc_header d WHERE d.org_id=$1 AND d.id>$4
 AND ($5='*' OR replace(',' || $5 || ',', ',' || d.direction_id || ',', '') <> ',' || $5 || ',')
 AND EXISTS (SELECT 1 FROM ext_identity_link l WHERE l.org_id=d.org_id AND l.internal_id=d.id
 AND l.entity_kind='deal_document' AND l.external_system=$6 AND l.external_id=$2 || '/' || d.id
 AND COALESCE(l.valid_from,l.created_at)<=$3 AND (l.valid_to IS NULL OR l.valid_to>$3))
 ORDER BY d.id LIMIT 51";

const GET_V1_SQL: &str = "SELECT d.id,COALESCE(d.number,'') AS number,d.status,d.currency,CAST(d.draft_revision AS TEXT) AS rev,
 (SELECT CAST(COALESCE(-SUM(l.delta_amount_minor),0) AS TEXT)
 FROM fin_open_item i JOIN fin_settlement_leg l ON l.org_id=i.org_id AND l.open_item_id=i.id
 JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
 LEFT JOIN fin_settlement_batch original ON original.org_id=b.org_id AND original.id=b.reversal_of_batch_id
 WHERE i.org_id=d.org_id AND i.source_document_id=d.id AND i.currency=d.currency
 AND i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND COALESCE(original.batch_kind,b.batch_kind)='CLEARING') AS paid,
 (SELECT a.blob_ref FROM doc_archive_artifact a JOIN doc_archive_manifest m ON m.id=a.manifest_id AND m.org_id=a.org_id
 WHERE m.org_id=d.org_id AND m.document_id=d.id AND lower(a.filename) LIKE '%.pdf' ORDER BY a.id DESC LIMIT 1) AS pdf
 FROM doc_header d WHERE d.org_id=$1 AND d.id=$4
 AND ($5='*' OR replace(',' || $5 || ',', ',' || d.direction_id || ',', '') <> ',' || $5 || ',')
 AND EXISTS (SELECT 1 FROM ext_identity_link l WHERE l.org_id=d.org_id AND l.internal_id=d.id
 AND l.entity_kind='deal_document' AND l.external_system=$6 AND l.external_id=$2 || '/' || d.id
 AND COALESCE(l.valid_from,l.created_at)<=$3 AND (l.valid_to IS NULL OR l.valid_to>$3))
 LIMIT 1";

const PDF_DOC_SQL: &str = "SELECT d.id,CAST(d.draft_revision AS TEXT) AS rev
 FROM doc_header d WHERE d.org_id=$1 AND d.id=$4
 AND ($5='*' OR replace(',' || $5 || ',', ',' || d.direction_id || ',', '') <> ',' || $5 || ',')
 AND EXISTS (SELECT 1 FROM ext_identity_link l WHERE l.org_id=d.org_id AND l.internal_id=d.id
 AND l.entity_kind='deal_document' AND l.external_system=$6 AND l.external_id=$2 || '/' || d.id
 AND COALESCE(l.valid_from,l.created_at)<=$3 AND (l.valid_to IS NULL OR l.valid_to>$3))
 LIMIT 1";

const PDF_ARTIFACTS_SQL: &str = "SELECT a.id AS artifact_id,m.document_id AS document_id,a.blob_ref,a.filename,lower(hex(a.artifact_sha256)) AS sha256_hex
 FROM doc_archive_artifact a
 JOIN doc_archive_manifest m ON m.id=a.manifest_id AND m.org_id=a.org_id
 WHERE m.org_id=$1 AND m.document_id=$2 AND lower(a.filename) LIKE '%.pdf'
 ORDER BY a.id DESC LIMIT 2";

pub(super) fn parse_limit(filters: &Value) -> Result<u32, ProblemDetails> {
    let Some(raw) = filters.get("limit") else {
        return Ok(F1_MAX_PAGE_LIMIT);
    };
    if raw.is_null() {
        return Ok(F1_MAX_PAGE_LIMIT);
    }
    let val = raw
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=F1_MAX_PAGE_LIMIT).contains(n))
        .ok_or_else(|| invalid("limit must be between 1 and 50"))?;
    Ok(val)
}

pub(super) fn require_binding_versions(filters: &Value) -> Result<(u64, u64), ProblemDetails> {
    let mapping = filters
        .get("mappingVersion")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .ok_or_else(|| invalid("missing mappingVersion"))?;
    let assignment = filters
        .get("assignmentEpoch")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .ok_or_else(|| invalid("missing assignmentEpoch"))?;
    Ok((mapping, assignment))
}

pub(super) async fn compute_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    deal: &str,
    now: i64,
    mapping_version: u64,
    assignment_epoch: u64,
    external_system: &str,
) -> Result<String, ProblemDetails> {
    let rows = db
        .rows(
            SNAPSHOT_SQL,
            vec![
                ctx.org_id.as_str().into(),
                deal.into(),
                now.into(),
                ctx.visible_direction_ids.as_str().into(),
                external_system.into(),
            ],
        )
        .await?;
    let mut h = Sha256::new();
    h.update(b"aifina:f1:snapshot:v1:");
    for part in [
        ctx.org_id.as_str(),
        deal,
        ctx.active_role_id.as_str(),
        ctx.visible_direction_ids.as_str(),
        external_system,
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(ctx.policy_epoch.to_be_bytes());
    h.update(mapping_version.to_be_bytes());
    h.update(assignment_epoch.to_be_bytes());
    h.update((rows.len() as u64).to_be_bytes());
    for r in &rows {
        for key in ["id", "rev", "status", "currency", "number", "paid"] {
            let val = r.get(key).map_or("", String::as_str);
            h.update((val.len() as u64).to_be_bytes());
            h.update(val.as_bytes());
        }
    }
    let digest = format!("{:x}", h.finalize());
    Ok(format!("v1:{}:{}", ctx.policy_epoch, &digest[..24]))
}

pub(super) async fn load_snapshot_rows(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    deal: &str,
    now: i64,
    external_system: &str,
) -> Result<Vec<InvoiceRowV1>, ProblemDetails> {
    let raw_rows = db
        .rows(
            SNAPSHOT_SQL,
            vec![
                ctx.org_id.as_str().into(),
                deal.into(),
                now.into(),
                ctx.visible_direction_ids.as_str().into(),
                external_system.into(),
            ],
        )
        .await?;
    let mut out = Vec::with_capacity(raw_rows.len());
    for r in &raw_rows {
        let (row, _has_pdf) = build_row_v1(db, ctx, r, now).await?;
        out.push(row);
    }
    Ok(out)
}

pub(super) async fn build_row_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    r: &BTreeMap<String, String>,
    now: i64,
) -> Result<(InvoiceRowV1, bool), ProblemDetails> {
    let field = |k: &str| r.get(k).ok_or_else(|| failure(format!("missing {k}")));
    let id = field("id")?;
    let rev_raw = field("rev")?;
    let rev_num: u64 = rev_raw
        .parse()
        .map_err(|_| unavailable("invalid document revision"))?;
    let doc_currency =
        CurrencyCode::parse(field("currency")?).map_err(|_| unavailable("invalid currency"))?;
    let print = crate::engines::primary_print::query(db, ctx, storage::PRINT, Some(id), now)
        .await?
        .data;
    let header = &print["document"]["header"];
    let date = header["economic_date"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable("missing accounting date"))?
        .to_owned();
    let gross: WireMoney = serde_json::from_value(header["totals"]["gross"].clone())
        .map_err(|_| unavailable("missing gross amount"))?;
    if gross.currency != doc_currency {
        return Err(unavailable("currency mismatch between header and totals"));
    }
    let paid_minor: i64 = field("paid")?
        .parse()
        .map_err(|_| unavailable("invalid paid amount"))?;
    if paid_minor < 0 {
        return Err(unavailable("negative paid amount"));
    }
    let balance_minor = gross
        .minor
        .checked_sub(paid_minor)
        .ok_or_else(|| unavailable("balance overflow"))?;
    let status = match field("status")?.as_str() {
        "POSTED" if paid_minor > 0 && paid_minor >= gross.minor => "PAID",
        "POSTED" if paid_minor > 0 => "PARTIAL",
        s => s,
    };
    let has_pdf = r.get("pdf").is_some_and(|p| !p.is_empty());
    let row = InvoiceRowV1 {
        invoice_id: DocumentId::parse(id).map_err(failure)?,
        number: r.get("number").cloned().unwrap_or_default(),
        date,
        status: status.to_owned(),
        total_gross: gross,
        paid: WireMoney::new(paid_minor, doc_currency),
        balance: WireMoney::new(balance_minor, doc_currency),
        currency: doc_currency,
        revision: rev_num.to_string(),
        version: F1_CONTRACT_VERSION.to_owned(),
    };
    Ok((row, has_pdf))
}

/// Snapshot-bound keyset page of visible F1 v1 invoice rows for a deal.
pub async fn list_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    let deal = super::deals::uuid(filters)?;
    super::deals::require_deal(db, ctx, &deal, now).await?;
    let limit = parse_limit(filters)?;
    let (mapping_version, assignment_epoch) = require_binding_versions(filters)?;
    let external_system = super::external_system();
    let snapshot = compute_snapshot(
        db,
        ctx,
        &deal,
        now,
        mapping_version,
        assignment_epoch,
        &external_system,
    )
    .await?;
    let scope = CursorScopeV1 {
        org_id: ctx.org_id.as_str(),
        deal_uuid: &deal,
        role: ctx.active_role_id.as_str(),
        direction_scope: ctx.visible_direction_ids.as_str(),
        external_system: &external_system,
        policy_epoch: ctx.policy_epoch,
        mapping_version,
        assignment_epoch,
        limit,
        snapshot: &snapshot,
    };
    let cursor = filters["cursor"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|tok| decode_cursor_v1(tok, &scope))
        .transpose()?;
    let mut rows = db
        .rows(
            ROWS_V1_SQL,
            vec![
                ctx.org_id.as_str().into(),
                deal.as_str().into(),
                now.into(),
                cursor.as_ref().map_or("", DocumentId::as_str).into(),
                ctx.visible_direction_ids.as_str().into(),
                external_system.as_str().into(),
            ],
        )
        .await?;
    let limit_usize = usize::try_from(limit).unwrap_or(50);
    let more = rows.len() > limit_usize;
    rows.truncate(limit_usize);
    let mut invoices = Vec::with_capacity(rows.len());
    for r in &rows {
        let (row, _has_pdf) = build_row_v1(db, ctx, r, now).await?;
        invoices.push(row);
    }
    let next_cursor = invoices
        .last()
        .filter(|_| more)
        .map(|r| encode_cursor_v1(&scope, &r.invoice_id));
    let data = DealInvoicesV1 {
        deal_uuid: uuid_v7(&deal)?,
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        snapshot,
        version: F1_CONTRACT_VERSION.to_owned(),
        invoices,
        next_cursor: next_cursor.clone(),
    };
    Ok(QueryPage {
        data: serde_json::to_value(data).map_err(failure)?,
        next_cursor,
    })
}

/// Read one deal-linked invoice in F1 v1 format after enforcing membership, direction, and version.
pub async fn get_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    let deal = super::deals::uuid(filters)?;
    let invoice_id = DocumentId::parse(filters["invoiceId"].as_str().unwrap_or_default())
        .map_err(|_| hidden())?;
    super::deals::require_deal(db, ctx, &deal, now).await?;
    let (mapping_version, assignment_epoch) = require_binding_versions(filters)?;
    let external_system = super::external_system();
    let rows = db
        .rows(
            GET_V1_SQL,
            vec![
                ctx.org_id.as_str().into(),
                deal.as_str().into(),
                now.into(),
                invoice_id.as_str().into(),
                ctx.visible_direction_ids.as_str().into(),
                external_system.as_str().into(),
            ],
        )
        .await?;
    let Some(r) = rows.first() else {
        return Err(hidden());
    };
    let snapshot = compute_snapshot(
        db,
        ctx,
        &deal,
        now,
        mapping_version,
        assignment_epoch,
        &external_system,
    )
    .await?;
    let (row, has_pdf) = build_row_v1(db, ctx, r, now).await?;
    if let Some(expected_rev) = filters.get("revision").and_then(Value::as_str)
        && expected_rev != row.revision
    {
        return Err(snapshot_stale("document revision changed; reload snapshot"));
    }
    if let Some(expected_snap) = filters.get("snapshot").and_then(Value::as_str)
        && expected_snap != snapshot
    {
        return Err(snapshot_stale("deal snapshot changed; reload snapshot"));
    }
    let mut allowed_actions = vec!["view".to_owned(), "open".to_owned()];
    if has_pdf {
        allowed_actions.push("pdf".to_owned());
    }
    let detail = InvoiceDetailV1 {
        deal_uuid: uuid_v7(&deal)?,
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        snapshot,
        invoice_id: row.invoice_id,
        number: row.number,
        date: row.date,
        status: row.status,
        total_gross: row.total_gross,
        paid: row.paid,
        balance: row.balance,
        currency: row.currency,
        revision: row.revision,
        version: row.version,
        allowed_actions,
    };
    Ok(QueryPage {
        data: serde_json::to_value(detail).map_err(failure)?,
        next_cursor: None,
    })
}

/// Resolves the unique, version-bound archive PDF metadata for a deal-linked invoice (`C20a`).
///
/// Enforces deal membership, direction scope, optional `revision`/`snapshot` checks,
/// strict canonical `vault://sha256/<64 hex>` format, digest consistency, and non-ambiguity.
pub async fn pdf_binding_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    let deal = super::deals::uuid(filters)?;
    let invoice_id = DocumentId::parse(filters["invoiceId"].as_str().unwrap_or_default())
        .map_err(|_| hidden())?;
    super::deals::require_deal(db, ctx, &deal, now).await?;
    let (mapping_version, assignment_epoch) = require_binding_versions(filters)?;
    let external_system = super::external_system();
    let docs = db
        .rows(
            PDF_DOC_SQL,
            vec![
                ctx.org_id.as_str().into(),
                deal.as_str().into(),
                now.into(),
                invoice_id.as_str().into(),
                ctx.visible_direction_ids.as_str().into(),
                external_system.as_str().into(),
            ],
        )
        .await?;
    let Some(doc_row) = docs.first() else {
        return Err(hidden());
    };
    let rev_raw = doc_row
        .get("rev")
        .ok_or_else(|| failure("missing document revision"))?;
    let rev_num: u64 = rev_raw
        .parse()
        .map_err(|_| unavailable("invalid document revision"))?;
    let revision = rev_num.to_string();
    let snapshot = compute_snapshot(
        db,
        ctx,
        &deal,
        now,
        mapping_version,
        assignment_epoch,
        &external_system,
    )
    .await?;
    if let Some(expected_rev) = filters.get("revision").and_then(Value::as_str)
        && expected_rev != revision
    {
        return Err(snapshot_stale("document revision changed; reload snapshot"));
    }
    if let Some(expected_snap) = filters.get("snapshot").and_then(Value::as_str)
        && expected_snap != snapshot
    {
        return Err(snapshot_stale("deal snapshot changed; reload snapshot"));
    }
    let artifacts = db
        .rows(
            PDF_ARTIFACTS_SQL,
            vec![ctx.org_id.as_str().into(), invoice_id.as_str().into()],
        )
        .await?;
    if artifacts.is_empty() {
        return Err(hidden());
    }
    if artifacts.len() > 1 {
        return Err(snapshot_stale(
            "ambiguous PDF attachment binding for document",
        ));
    }
    let art = &artifacts[0];
    let bound_doc = art.get("document_id").map(String::as_str).unwrap_or("");
    if bound_doc != invoice_id.as_str() {
        return Err(hidden());
    }
    let blob_ref = art
        .get("blob_ref")
        .ok_or_else(|| pdf_unavailable("missing attachment storage reference"))?;
    let ref_digest = validate_canonical_vault_blob_ref(blob_ref)?;
    let sha256_hex = art
        .get("sha256_hex")
        .ok_or_else(|| pdf_unavailable("missing attachment digest"))?
        .to_ascii_lowercase();
    if sha256_hex.len() != 64 || sha256_hex != ref_digest {
        return Err(pdf_unavailable("attachment integrity binding mismatch"));
    }
    let filename = art
        .get("filename")
        .ok_or_else(|| pdf_unavailable("missing attachment filename"))?;
    validate_pdf_filename(filename)?;
    let artifact_id = art
        .get("artifact_id")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| pdf_unavailable("missing attachment identity"))?;
    let binding = InvoicePdfBinding {
        deal_uuid: uuid_v7(&deal)?,
        org_id: ctx.org_id.clone(),
        snapshot,
        invoice_id,
        revision,
        artifact_id: artifact_id.clone(),
        blob_ref: blob_ref.clone(),
        sha256_hex,
        filename: filename.clone(),
    };
    Ok(QueryPage {
        data: serde_json::to_value(binding).map_err(failure)?,
        next_cursor: None,
    })
}
