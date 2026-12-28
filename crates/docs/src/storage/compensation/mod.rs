//! Single-shot transactional stock receipt compensation, preflight check, and post-drop recovery.
mod ops;
mod types;

pub(crate) use ops::{compensate, preflight, recover};
pub use types::{
    CompensateStockRequest, CompensatedLineResult, LedgerStornoLink, PreflightPosition,
    StockCompensationPreflight, StockCompensationReceipt, StockCompensationRecovery,
};

use super::{field, hidden, integer, visible};
use crate::{invalid, model::PrimaryDocument};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::domain::balance::{Resource, ScopeKind, exact_micro};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use aifina_tax::ports::TaxStorePort;

/// Command key for single-shot transactional compensation of stock receipt movements.
pub const COMPENSATE_STOCK: &str = "docs.compensate_receipt_stock";
/// Read-only preflight check before confirming full receipt correction.
pub const COMPENSATION_PREFLIGHT: &str = "docs.receipt_compensation.preflight";
/// Post-drop recovery by idempotency key with live register/period/book/authz reconciliation.
pub const COMPENSATION_RECOVER: &str = "docs.receipt_compensation.recover";
/// Methodologist-approved compensation method for full receipt reversal.
pub const APPROVED_COMPENSATION_METHOD: &str = "RED_STORNO_FULL_RECEIPT_COMPENSATION";

pub(crate) struct StoredHeader {
    pub status: String,
    pub direction_id: PrefixedUlid,
    pub draft_revision: i64,
    pub economic_date: BusinessDate,
    pub currency: CurrencyCode,
    pub ext: Value,
}

pub(crate) struct StoredMovement {
    pub id: PrefixedUlid,
    pub scope_kind: String,
    pub warehouse_id: PrefixedUlid,
    pub item_variant_id: PrefixedUlid,
    pub movement_sign: i64,
    pub qty_micro: i64,
    pub amount_minor: i64,
    pub currency: CurrencyCode,
}

pub(super) struct ExpectedLine<'a> {
    pub line_id: &'a PrefixedUlid,
    pub resource: &'a Resource,
    pub qty_micro: i64,
    pub amount_minor: i64,
    pub original_movement_id: PrefixedUlid,
}

pub(crate) enum KeyLookup {
    NotFound,
    Visible(Box<StockCompensationReceipt>),
    HiddenDirection,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn blocked(code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail).with_status(409)
}

pub(crate) async fn load_header(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<StoredHeader, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT status,direction_id,CAST(draft_revision AS TEXT) AS revision,economic_date,currency,CAST(ext AS TEXT) AS ext \
             FROM doc_header WHERE org_id=$1 AND id=$2",
            vec![ctx.org_id.as_str().into(), doc_id.as_str().into()],
        )
        .await?;
    let row = rows
        .first()
        .filter(|r| visible(ctx, r.get("direction_id").map_or("", String::as_str)))
        .ok_or_else(hidden)?;
    Ok(StoredHeader {
        status: field(row, "status")?.to_owned(),
        direction_id: PrefixedUlid::parse(field(row, "direction_id")?).map_err(invalid)?,
        draft_revision: integer(row, "revision")?,
        economic_date: BusinessDate::parse(field(row, "economic_date")?).map_err(invalid)?,
        currency: CurrencyCode::parse(field(row, "currency")?).map_err(invalid)?,
        ext: serde_json::from_str(field(row, "ext")?).map_err(invalid)?,
    })
}

pub(crate) async fn load_movements(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    doc_id: &DocumentId,
    sign: i64,
    red_storno: bool,
) -> Result<Vec<StoredMovement>, ProblemDetails> {
    let flag = if red_storno { "TRUE" } else { "FALSE" };
    let sql = format!(
        "SELECT id,scope_kind,warehouse_id,item_variant_id,CAST(movement_sign AS TEXT) AS movement_sign,\
         CAST(qty_micro AS TEXT) AS qty_micro,CAST(amount_minor AS TEXT) AS amount_minor,currency \
         FROM accum_generic_movement \
         WHERE org_id=$1 AND recorder_doc_id=$2 AND movement_sign=$3 AND is_red_storno={flag} \
         ORDER BY seq ASC"
    );
    let rows = db
        .rows(
            &sql,
            vec![org_id.as_str().into(), doc_id.as_str().into(), sign.into()],
        )
        .await?;
    rows.iter()
        .map(|r| {
            Ok(StoredMovement {
                id: PrefixedUlid::parse(field(r, "id")?).map_err(invalid)?,
                scope_kind: field(r, "scope_kind")?.to_owned(),
                warehouse_id: PrefixedUlid::parse(field(r, "warehouse_id")?).map_err(invalid)?,
                item_variant_id: PrefixedUlid::parse(field(r, "item_variant_id")?)
                    .map_err(invalid)?,
                movement_sign: integer(r, "movement_sign")?,
                qty_micro: integer(r, "qty_micro")?,
                amount_minor: integer(r, "amount_minor")?,
                currency: CurrencyCode::parse(field(r, "currency")?).map_err(invalid)?,
            })
        })
        .collect()
}

pub(crate) async fn is_register_period_open(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    date: BusinessDate,
) -> Result<bool, ProblemDetails> {
    let period = date.to_string();
    let rows = db
        .rows(
            "SELECT lock_status,CAST(lock_epoch AS TEXT) AS lock_epoch \
             FROM fin_period_lock WHERE org_id=$1 AND book_code='REGISTER' AND period_id=$2",
            vec![org_id.as_str().into(), period[..7].into()],
        )
        .await?;
    Ok(rows.first().is_some_and(|r| {
        r.get("lock_status").map(String::as_str) == Some("OPEN")
            && integer(r, "lock_epoch").is_ok_and(|e| e > 0)
    }))
}

pub(super) async fn available_balance(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    resource: &Resource,
) -> Result<i64, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT CAST(COALESCE(SUM(available_qty_micro),0) AS TEXT) AS available \
             FROM inv_availability_slot \
             WHERE org_id=$1 AND scope_kind=$2 AND warehouse_id=$3 AND item_variant_id=$4",
            vec![
                org_id.as_str().into(),
                resource.scope_kind.key().into(),
                resource.warehouse_id.as_str().into(),
                resource.item_variant_id.as_str().into(),
            ],
        )
        .await?;
    rows.first().map_or(Ok(0), |r| integer(r, "available"))
}

pub(super) fn stored_resources(
    ext: &Value,
) -> Result<BTreeMap<PrefixedUlid, Resource>, ProblemDetails> {
    let val = ext.get("resources").ok_or_else(|| {
        blocked(
            "aifina.docs.missing_posted_resources",
            "stored posting resources missing",
        )
    })?;
    serde_json::from_value(val.clone()).map_err(invalid)
}

/// Org-wide idempotency key lookup distinguishing visible receipts from hidden-direction collisions.
pub(crate) async fn find_compensation_by_key(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
) -> Result<KeyLookup, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT direction_id,CAST(ext AS TEXT) AS ext FROM doc_header \
             WHERE org_id=$1 AND corrects_doc_id IS NOT NULL AND status='POSTED' \
             ORDER BY posted_at DESC, id DESC",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
    for row in rows {
        let dir = row.get("direction_id").map_or("", String::as_str);
        let ext: Value = serde_json::from_str(field(&row, "ext")?).map_err(invalid)?;
        if let Some(raw) = ext.get("stockCompensation") {
            let receipt: StockCompensationReceipt =
                serde_json::from_value(raw.clone()).map_err(invalid)?;
            if receipt.idempotency_key == key && receipt.org_id == ctx.org_id {
                return if visible(ctx, dir) {
                    Ok(KeyLookup::Visible(Box::new(receipt)))
                } else {
                    Ok(KeyLookup::HiddenDirection)
                };
            }
        }
    }
    Ok(KeyLookup::NotFound)
}

pub(crate) async fn find_compensation_for_original(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    original_doc_id: &DocumentId,
) -> Result<Option<StockCompensationReceipt>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT direction_id,CAST(ext AS TEXT) AS ext FROM doc_header \
             WHERE org_id=$1 AND corrects_doc_id=$2 AND status='POSTED' \
             ORDER BY posted_at DESC, id DESC",
            vec![ctx.org_id.as_str().into(), original_doc_id.as_str().into()],
        )
        .await?;
    for row in rows {
        let dir = row.get("direction_id").map_or("", String::as_str);
        if !visible(ctx, dir) {
            continue;
        }
        let ext: Value = serde_json::from_str(field(&row, "ext")?).map_err(invalid)?;
        if let Some(raw) = ext.get("stockCompensation") {
            let receipt: StockCompensationReceipt =
                serde_json::from_value(raw.clone()).map_err(invalid)?;
            if receipt.org_id == ctx.org_id && receipt.original_doc_id == *original_doc_id {
                return Ok(Some(receipt));
            }
        }
    }
    Ok(None)
}

pub(super) async fn has_existing_reversal(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    original_doc_id: &DocumentId,
) -> Result<Option<DocumentId>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT id FROM doc_header WHERE org_id=$1 AND corrects_doc_id=$2",
            vec![org_id.as_str().into(), original_doc_id.as_str().into()],
        )
        .await?;
    rows.first()
        .map(|r| DocumentId::parse(field(r, "id")?).map_err(invalid))
        .transpose()
}

/// Verify F16 book storno linkage against live sealed journal tables when `local_book_fixture == false`.
pub(super) async fn verify_ledger_storno_link(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    doc_id: &DocumentId,
    currency: CurrencyCode,
    link: &LedgerStornoLink,
) -> Result<bool, ProblemDetails> {
    if link.net_debit.minor != 0
        || link.net_credit.minor != 0
        || link.net_debit.currency != currency
        || link.net_credit.currency != currency
    {
        return Ok(false);
    }
    if link.local_book_fixture {
        return Ok(true);
    }
    if link.original_entry_id == link.storno_entry_id {
        return Ok(false);
    }

    let orig_rows = db
        .rows(
            "SELECT e.posting_group_id, COALESCE(e.document_id, '') AS document_id, e.functional_currency \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id \
             WHERE e.org_id=$1 AND e.id=$2",
            vec![org_id.as_str().into(), link.original_entry_id.as_str().into()],
        )
        .await?;
    let Some(orig) = orig_rows.first() else {
        return Ok(false);
    };
    if field(orig, "posting_group_id")? != link.original_posting_group_id.as_str()
        || field(orig, "document_id")? != doc_id.as_str()
        || field(orig, "functional_currency")? != currency.as_str()
    {
        return Ok(false);
    }

    let storno_rows = db
        .rows(
            "SELECT e.posting_group_id, COALESCE(e.reversal_of_id, '') AS reversal_of_id, \
                    COALESCE(e.storno_mode, '') AS storno_mode, COALESCE(e.storno_scope, '') AS storno_scope, \
                    e.functional_currency \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id \
             WHERE e.org_id=$1 AND e.id=$2",
            vec![org_id.as_str().into(), link.storno_entry_id.as_str().into()],
        )
        .await?;
    let Some(storno) = storno_rows.first() else {
        return Ok(false);
    };
    if field(storno, "posting_group_id")? != link.storno_posting_group_id.as_str()
        || field(storno, "reversal_of_id")? != link.original_entry_id.as_str()
        || field(storno, "storno_mode")? != "red_negative"
        || field(storno, "storno_scope")? != "full"
        || field(storno, "functional_currency")? != currency.as_str()
    {
        return Ok(false);
    }

    let line_rows = db
        .rows(
            "SELECT l.entry_id, l.side, CAST(l.base_amount_minor AS TEXT) AS base_amount_minor \
             FROM fin_journal_line l \
             WHERE l.org_id=$1 AND l.entry_id IN ($2, $3)",
            vec![
                org_id.as_str().into(),
                link.original_entry_id.as_str().into(),
                link.storno_entry_id.as_str().into(),
            ],
        )
        .await?;
    let (mut orig_count, mut storno_count) = (0_usize, 0_usize);
    let (mut orig_dr, mut orig_cr, mut storno_dr, mut storno_cr) = (0_i128, 0_i128, 0_i128, 0_i128);
    for row in &line_rows {
        let eid = field(row, "entry_id")?;
        let side = field(row, "side")?;
        let base = i128::from(integer(row, "base_amount_minor")?);
        if eid == link.original_entry_id.as_str() {
            orig_count += 1;
            match side {
                "debit" => orig_dr += base,
                "credit" => orig_cr += base,
                _ => return Ok(false),
            }
        } else if eid == link.storno_entry_id.as_str() {
            storno_count += 1;
            match side {
                "debit" => storno_dr += base,
                "credit" => storno_cr += base,
                _ => return Ok(false),
            }
        }
    }
    Ok(orig_count >= 2
        && storno_count >= 2
        && orig_dr > 0
        && orig_cr > 0
        && orig_dr == orig_cr
        && storno_dr < 0
        && storno_cr < 0
        && orig_dr + storno_dr == 0
        && orig_cr + storno_cr == 0)
}

pub(super) fn match_original_lines<'a>(
    doc: &'a PrimaryDocument,
    resources: &'a BTreeMap<PrefixedUlid, Resource>,
    orig_movements: &[StoredMovement],
) -> Result<Vec<ExpectedLine<'a>>, ProblemDetails> {
    let currency = doc.header.totals.net.currency;
    let mut used = vec![false; orig_movements.len()];
    let mut matched = Vec::with_capacity(doc.lines.len());
    for line in &doc.lines {
        let resource = resources.get(&line.id).ok_or_else(|| {
            blocked(
                "aifina.docs.compensation_resource_mismatch",
                format!("missing stored resource for line {}", line.id),
            )
        })?;
        if resource.scope_kind != ScopeKind::StockSku {
            return Err(blocked(
                "aifina.docs.stock_compensation_blocked",
                "only STOCK_SKU receipt lines support stock compensation",
            ));
        }
        let qty_scaled = line.accepted_qty_scaled_11.unwrap_or(line.qty_scaled_11);
        let qty_micro = exact_micro(qty_scaled)?.raw();
        if qty_micro <= 0 {
            continue;
        }
        let amount_minor = line
            .amounts_for(qty_scaled, currency, doc.header.minor_exponent)
            .map_err(invalid)?
            .net
            .minor;
        let idx = orig_movements
            .iter()
            .enumerate()
            .position(|(i, m)| {
                !used[i]
                    && m.scope_kind == ScopeKind::StockSku.key()
                    && m.warehouse_id == resource.warehouse_id
                    && m.item_variant_id == resource.item_variant_id
                    && m.movement_sign == 1
                    && m.qty_micro == qty_micro
                    && m.amount_minor == amount_minor
                    && m.currency == currency
            })
            .ok_or_else(|| {
                blocked(
                    "aifina.docs.original_movement_mismatch",
                    format!(
                        "original register movement missing or mismatched for line {}",
                        line.id
                    ),
                )
            })?;
        used[idx] = true;
        matched.push(ExpectedLine {
            line_id: &line.id,
            resource,
            qty_micro,
            amount_minor,
            original_movement_id: orig_movements[idx].id.clone(),
        });
    }
    if matched.is_empty() || used.iter().any(|u| !*u) {
        return Err(blocked(
            "aifina.docs.original_movement_mismatch",
            "original stock movements do not match accepted receipt lines 1:1",
        ));
    }
    Ok(matched)
}
