//! Single-shot transactional stock receipt compensation, preflight check, and post-drop recovery.
use super::{TYPE, field, hidden, integer, load, visible};
use crate::{invalid, model::PrimaryDocument, transaction::PrimaryTransaction};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PrefixedUlid,
    ProblemDetails, QtyMicro, TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::domain::{
    balance::{Movement, Resource, ScopeKind, aggregate, exact_micro},
    documents::Correction,
};
use aifina_ports::{DualDbSqlTx, QueryPage};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Command key for single-shot transactional compensation of stock receipt movements.
pub const COMPENSATE_STOCK: &str = "docs.compensate_receipt_stock";
/// Read-only preflight check before confirming full receipt correction.
pub const COMPENSATION_PREFLIGHT: &str = "docs.receipt_compensation.preflight";
/// Post-drop recovery by idempotency key with live register/period reconciliation.
pub const COMPENSATION_RECOVER: &str = "docs.receipt_compensation.recover";
/// Methodologist-approved compensation method for full receipt reversal.
pub const APPROVED_COMPENSATION_METHOD: &str = "RED_STORNO_FULL_RECEIPT_COMPENSATION";

/// Verified ledger storno linkage (from F16 or explicitly marked local book fixture).
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerStornoLink {
    /// Original journal entry ID reversed by F16.
    pub original_entry_id: JournalEntryId,
    /// Original posting group ID reversed by F16.
    pub original_posting_group_id: JournalEntryId,
    /// Reversal journal entry ID created by F16.
    pub storno_entry_id: JournalEntryId,
    /// Reversal posting group ID created by F16.
    pub storno_posting_group_id: JournalEntryId,
    /// Net debit turnover across original + reversal on the target book (must be 0).
    pub net_debit: Money,
    /// Net credit turnover across original + reversal on the target book (must be 0).
    pub net_credit: Money,
    /// `true` when supplied as a local book fixture; `false` when from live F16.
    #[serde(default)]
    pub local_book_fixture: bool,
}

/// Request payload for `docs.compensate_receipt_stock`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompensateStockRequest {
    /// Posted primary receipt document ID being compensated.
    pub doc_id: DocumentId,
    /// Expected draft revision from F05/F06 protecting against stale edits.
    pub expected_draft_revision: i64,
    /// Economic date for the reversal movements and period gate.
    pub occurred_on: BusinessDate,
    /// Mandatory audit reason for the full correction.
    pub reason: String,
    /// Methodologist-approved compensation method identifier.
    pub compensation_method: String,
    /// Expected line-to-resource map (warehouse/SKU) checked against stored posting resources.
    pub resources: BTreeMap<PrefixedUlid, Resource>,
    /// Ledger storno linkage from F16 (or marked local book fixture).
    pub ledger_storno: LedgerStornoLink,
}

/// Per-line original and compensating register movement handed off to F17a.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompensatedLineResult {
    /// Primary document line ID.
    pub line_id: PrefixedUlid,
    /// Warehouse dimension.
    pub warehouse_id: PrefixedUlid,
    /// Item variant / lot dimension.
    pub item_variant_id: PrefixedUlid,
    /// Original positive `accum_generic_movement` ID.
    pub original_movement_id: PrefixedUlid,
    /// Compensating red-storno `accum_generic_movement` ID.
    pub reversal_movement_id: PrefixedUlid,
    /// Original receipt quantity in micro-units (`+10^6` per unit).
    pub original_qty_micro: QtyMicro,
    /// Compensating quantity in micro-units (`-10^6` per unit).
    pub reversal_qty_micro: QtyMicro,
    /// Net quantity across original + reversal (`0`).
    pub net_qty_micro: QtyMicro,
    /// Original valuation in document currency.
    pub original_amount: Money,
    /// Compensating valuation (negative) in document currency.
    pub reversal_amount: Money,
    /// Net valuation across original + reversal (`0`).
    pub net_amount: Money,
}

/// Durable receipt persisted in the WORM-locked reversal `doc_header.ext`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockCompensationReceipt {
    /// Aggregate ID for outbox indexing (equals `original_doc_id`).
    pub aggregate_id: DocumentId,
    /// Client idempotency key for once-only compensation.
    pub idempotency_key: String,
    /// Owning organization.
    pub org_id: OrgId,
    /// Owning direction.
    pub direction_id: PrefixedUlid,
    /// Original receipt document ID (transitioned to `REVERSED`).
    pub original_doc_id: DocumentId,
    /// Reversal document ID (`corrects_doc_id = original_doc_id`, `POSTED`).
    pub reversal_doc_id: DocumentId,
    /// Allocated gapless document number of the reversal document.
    pub reversal_doc_number: String,
    /// Verified `draft_revision` of the original document.
    pub source_draft_revision: i64,
    /// Economic date of compensation.
    pub occurred_on: BusinessDate,
    /// Stored audit reason.
    pub reason: String,
    /// Approved compensation method.
    pub compensation_method: String,
    /// SHA-256 hex digest of the canonical JCS request payload.
    pub payload_sha256: String,
    /// Verified F16 ledger storno linkage.
    pub ledger_storno: LedgerStornoLink,
    /// Per-line register compensation results for F17a handoff.
    pub lines: Vec<CompensatedLineResult>,
    /// Total compensating quantity across all lines (e.g. `-2000000`).
    pub total_reversal_qty_micro: QtyMicro,
    /// Total compensating amount across all lines (e.g. `-34050` RUB).
    pub total_reversal_amount: Money,
    /// Net quantity across original + reversal (`0`).
    pub net_qty_micro: QtyMicro,
    /// Net amount across original + reversal (`0`).
    pub net_amount: Money,
    /// `true` when returned from an already-committed compensation by idempotency key.
    pub replayed: bool,
}

/// Per-line preflight verification fact for Step 1 before confirming correction.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreflightPosition {
    /// Primary document line ID.
    pub line_id: PrefixedUlid,
    /// Warehouse ID.
    pub warehouse_id: PrefixedUlid,
    /// Item variant / lot ID.
    pub item_variant_id: PrefixedUlid,
    /// Original positive movement ID.
    pub original_movement_id: PrefixedUlid,
    /// Required compensating quantity in micro-units (positive magnitude).
    pub qty_micro: QtyMicro,
    /// Original line net valuation.
    pub amount: Money,
    /// Live available quantity in `inv_availability_slot`.
    pub available_qty_micro: QtyMicro,
    /// Whether live balance is sufficient for full compensation.
    pub lot_available: bool,
}

/// Result of `docs.receipt_compensation.preflight`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockCompensationPreflight {
    /// Owning organization.
    pub org_id: OrgId,
    /// Owning direction.
    pub direction_id: PrefixedUlid,
    /// Target receipt document ID.
    pub doc_id: DocumentId,
    /// Current `doc_header.status`.
    pub status: String,
    /// Current `doc_header.draft_revision`.
    pub draft_revision: i64,
    /// Document economic date.
    pub economic_date: BusinessDate,
    /// Document currency.
    pub currency: CurrencyCode,
    /// Whether `REGISTER` period is currently `OPEN`.
    pub period_open: bool,
    /// Whether a reversal document already exists for this receipt.
    pub already_compensated: bool,
    /// Whether full stock compensation is currently eligible.
    pub eligible: bool,
    /// Reason blocking compensation when `eligible == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    /// Owner to escalate blocked cases to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalate_to: Option<String>,
    /// Per-position verification facts.
    pub positions: Vec<PreflightPosition>,
}

/// Result of `docs.receipt_compensation.recover` (K18 post-drop recovery).
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockCompensationRecovery {
    /// `"committed"` or `"not_found"`.
    pub status: String,
    /// Persisted compensation receipt when found (`replayed = true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<StockCompensationReceipt>,
    /// Live DB verification that every line's original + reversal register net is 0.
    pub register_reconciled: bool,
    /// Ledger storno link verification (`net_debit == 0 && net_credit == 0`).
    pub ledger_reconciled: bool,
    /// Live `REGISTER` period status for replacement admission.
    pub period_open: bool,
    /// Whether F17a "Завершить исправление" is allowed right now.
    pub can_complete_replacement: bool,
    /// Reason blocking replacement when `can_complete_replacement == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    /// Responsible owner when blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalate_to: Option<String>,
}

struct StoredHeader {
    status: String,
    direction_id: PrefixedUlid,
    draft_revision: i64,
    economic_date: BusinessDate,
    currency: CurrencyCode,
    ext: Value,
}

struct StoredMovement {
    id: PrefixedUlid,
    scope_kind: String,
    warehouse_id: PrefixedUlid,
    item_variant_id: PrefixedUlid,
    movement_sign: i64,
    qty_micro: i64,
    amount_minor: i64,
    currency: CurrencyCode,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn blocked(code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail).with_status(409)
}

async fn load_header(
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

async fn load_movements(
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

async fn is_register_period_open(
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

async fn available_balance(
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

fn stored_resources(ext: &Value) -> Result<BTreeMap<PrefixedUlid, Resource>, ProblemDetails> {
    let val = ext.get("resources").ok_or_else(|| {
        blocked(
            "aifina.docs.missing_posted_resources",
            "stored posting resources missing",
        )
    })?;
    serde_json::from_value(val.clone()).map_err(invalid)
}

async fn find_compensation_by_key(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
) -> Result<Option<StockCompensationReceipt>, ProblemDetails> {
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
        if !visible(ctx, dir) {
            continue;
        }
        let ext: Value = serde_json::from_str(field(&row, "ext")?).map_err(invalid)?;
        if let Some(raw) = ext.get("stockCompensation") {
            let receipt: StockCompensationReceipt =
                serde_json::from_value(raw.clone()).map_err(invalid)?;
            if receipt.idempotency_key == key && receipt.org_id == ctx.org_id {
                return Ok(Some(receipt));
            }
        }
    }
    Ok(None)
}

async fn has_existing_reversal(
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

struct ExpectedLine<'a> {
    line_id: &'a PrefixedUlid,
    resource: &'a Resource,
    qty_micro: i64,
    amount_minor: i64,
    original_movement_id: PrefixedUlid,
}

fn match_original_lines<'a>(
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

/// Step 1: Read-only preflight check before confirming full receipt correction.
pub(crate) async fn preflight(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let header = load_header(db, ctx, doc_id).await?;
    let doc = load(db, ctx, doc_id).await?;
    let resources = stored_resources(&header.ext)?;
    let orig_movements = load_movements(db, &ctx.org_id, doc_id, 1, false).await?;
    let matched = match_original_lines(&doc, &resources, &orig_movements)?;
    let period_open = is_register_period_open(db, &ctx.org_id, header.economic_date).await?;
    let already_compensated = has_existing_reversal(db, &ctx.org_id, doc_id)
        .await?
        .is_some();

    let mut positions = Vec::with_capacity(matched.len());
    let mut all_available = true;
    for item in matched {
        let avail = available_balance(db, &ctx.org_id, item.resource).await?;
        let lot_available = avail >= item.qty_micro;
        if !lot_available {
            all_available = false;
        }
        positions.push(PreflightPosition {
            line_id: item.line_id.clone(),
            warehouse_id: item.resource.warehouse_id.clone(),
            item_variant_id: item.resource.item_variant_id.clone(),
            original_movement_id: item.original_movement_id,
            qty_micro: QtyMicro(item.qty_micro),
            amount: Money::new(item.amount_minor, header.currency).map_err(invalid)?,
            available_qty_micro: QtyMicro(avail),
            lot_available,
        });
    }

    let (block_reason, escalate_to) = if already_compensated || header.status != "POSTED" {
        (
            Some(format!(
                "document status is '{}' or already compensated",
                header.status
            )),
            Some("methodologist".to_owned()),
        )
    } else if !period_open {
        (
            Some("register period is closed for full compensation".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else if !all_available {
        (
            Some("stock lot already consumed; full receipt compensation blocked".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else {
        (None, None)
    };

    let result = StockCompensationPreflight {
        org_id: ctx.org_id.clone(),
        direction_id: header.direction_id,
        doc_id: doc_id.clone(),
        status: header.status,
        draft_revision: header.draft_revision,
        economic_date: header.economic_date,
        currency: header.currency,
        period_open,
        already_compensated,
        eligible: block_reason.is_none(),
        block_reason,
        escalate_to,
        positions,
    };
    Ok(QueryPage {
        data: serde_json::to_value(result).map_err(invalid)?,
        next_cursor: None,
    })
}

/// Step 2: Single-shot transactional compensation of all receipt stock movements.
pub(crate) async fn compensate<T: PrimaryTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    raw_payload: &str,
    idempotency_key: &str,
) -> Result<String, ProblemDetails> {
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let req: CompensateStockRequest = serde_json::from_str(raw_payload).map_err(invalid)?;
    if req.reason.trim().is_empty() {
        return Err(invalid("compensation reason is required"));
    }
    let payload_sha256 = sha256_hex(canonicalize_jcs_string(&req).map_err(invalid)?.as_bytes());
    verify_org(&mut tx.data(), ctx).await?;

    // 1. Idempotent lookup by key FIRST (returns accepted receipt even if period later closed).
    if let Some(mut existing) = find_compensation_by_key(&mut tx.data(), ctx, key).await? {
        if existing.payload_sha256 != payload_sha256 || existing.original_doc_id != req.doc_id {
            return Err(blocked(
                "aifina.idempotency.payload_mismatch",
                "idempotency key already used for a different stock compensation payload",
            ));
        }
        existing.replayed = true;
        return canonicalize_jcs_string(&existing).map_err(invalid);
    }

    // 2. Methodologist-approved compensation method check.
    if req.compensation_method.trim() != APPROVED_COMPENSATION_METHOD {
        return Err(blocked(
            "aifina.docs.compensation_method_unapproved",
            "compensation method must be approved by methodologist",
        ));
    }

    // 3. Reject competing compensation under a second key / second author.
    if let Some(existing_rev) =
        has_existing_reversal(&mut tx.data(), &ctx.org_id, &req.doc_id).await?
    {
        return Err(blocked(
            "aifina.docs.stock_already_compensated",
            format!("receipt already compensated by reversal document {existing_rev}"),
        ));
    }

    // 4. Verify document ownership, status, F06 draft_revision, resources, and F16 ledger link.
    let header = load_header(&mut tx.data(), ctx, &req.doc_id).await?;
    if header.status != "POSTED" {
        return Err(blocked(
            "aifina.docs.invalid_status_for_compensation",
            format!("expected POSTED document, found {}", header.status),
        ));
    }
    if header.draft_revision != req.expected_draft_revision {
        return Err(blocked(
            "aifina.ledger.draft_revision_conflict",
            format!(
                "expected draft revision {}, found {}",
                req.expected_draft_revision, header.draft_revision
            ),
        ));
    }
    if req.ledger_storno.net_debit.minor != 0
        || req.ledger_storno.net_credit.minor != 0
        || req.ledger_storno.net_debit.currency != header.currency
        || req.ledger_storno.net_credit.currency != header.currency
    {
        return Err(blocked(
            "aifina.docs.ledger_storno_unreconciled",
            "F16 ledger storno must reconcile debit and credit to 0 in document currency",
        ));
    }
    let stored_res = stored_resources(&header.ext)?;
    if req.resources != stored_res {
        return Err(blocked(
            "aifina.docs.compensation_resource_mismatch",
            "requested line resources do not match posted receipt dimensions",
        ));
    }

    // 5. Period gate under transaction lock.
    tx.check_period(req.occurred_on).await?;

    // 6. Load primary document & original movements, match 1:1.
    let doc = load(&mut tx.data(), ctx, &req.doc_id).await?;
    let orig_movements = load_movements(&mut tx.data(), &ctx.org_id, &req.doc_id, 1, false).await?;
    let matched = match_original_lines(&doc, &stored_res, &orig_movements)?;

    let mut moves = Vec::with_capacity(matched.len());
    for item in &matched {
        let neg_qty = item
            .qty_micro
            .checked_neg()
            .ok_or_else(|| invalid("quantity negation overflow"))?;
        let neg_amt = item
            .amount_minor
            .checked_neg()
            .ok_or_else(|| invalid("amount negation overflow"))?;
        moves.push(Movement {
            resource: item.resource.clone(),
            delta: QtyMicro(neg_qty),
            amount: neg_amt,
        });
    }

    // 7. Create reversal doc_header (unique index on (org_id, corrects_doc_id) prevents races).
    let reversal_doc_id = DocumentId::generate();
    tx.reversal_draft(&Correction {
        doc_id: reversal_doc_id.clone(),
        original: req.doc_id.clone(),
        date: req.occurred_on,
    })
    .await?;

    // 8. Deduct available stock under transaction lock (fails with 409 if late consumption occurred).
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        tx.adjust(&resource, delta, key).await?;
    }

    // 9. Allocate reversal number and write all red-storno movements atomically.
    let node = tx.writer_node()?;
    let reversal_doc_number = tx
        .next_number(TYPE, req.occurred_on.inner().year(), &node)
        .await?;
    for movement in &moves {
        tx.record(&reversal_doc_id, req.occurred_on, movement)
            .await?;
    }

    // 10. Read back persisted reversal movements inside the same transaction and verify 0 net.
    let rev_movements =
        load_movements(&mut tx.data(), &ctx.org_id, &reversal_doc_id, -1, true).await?;
    if rev_movements.len() != matched.len() {
        return Err(blocked(
            "aifina.docs.compensation_incomplete",
            "persisted reversal movement count does not match original lines",
        ));
    }
    let mut lines = Vec::with_capacity(matched.len());
    let mut total_rev_qty = 0_i64;
    let mut total_rev_amt = 0_i64;
    for (item, rev) in matched.iter().zip(&rev_movements) {
        let signed_rev_qty = rev
            .movement_sign
            .checked_mul(rev.qty_micro)
            .ok_or_else(|| invalid("reversal qty overflow"))?;
        let net_qty = item
            .qty_micro
            .checked_add(signed_rev_qty)
            .ok_or_else(|| invalid("net qty overflow"))?;
        let net_amt = item
            .amount_minor
            .checked_add(rev.amount_minor)
            .ok_or_else(|| invalid("net amount overflow"))?;
        if rev.warehouse_id != item.resource.warehouse_id
            || rev.item_variant_id != item.resource.item_variant_id
            || net_qty != 0
            || net_amt != 0
        {
            return Err(blocked(
                "aifina.docs.compensation_reconciliation_failed",
                format!("non-zero net register balance on line {}", item.line_id),
            ));
        }
        total_rev_qty = total_rev_qty
            .checked_add(signed_rev_qty)
            .ok_or_else(|| invalid("total reversal qty overflow"))?;
        total_rev_amt = total_rev_amt
            .checked_add(rev.amount_minor)
            .ok_or_else(|| invalid("total reversal amount overflow"))?;
        lines.push(CompensatedLineResult {
            line_id: item.line_id.clone(),
            warehouse_id: item.resource.warehouse_id.clone(),
            item_variant_id: item.resource.item_variant_id.clone(),
            original_movement_id: item.original_movement_id.clone(),
            reversal_movement_id: rev.id.clone(),
            original_qty_micro: QtyMicro(item.qty_micro),
            reversal_qty_micro: QtyMicro(signed_rev_qty),
            net_qty_micro: QtyMicro(net_qty),
            original_amount: Money::new(item.amount_minor, header.currency).map_err(invalid)?,
            reversal_amount: Money::new(rev.amount_minor, header.currency).map_err(invalid)?,
            net_amount: Money::new(net_amt, header.currency).map_err(invalid)?,
        });
    }

    let receipt = StockCompensationReceipt {
        aggregate_id: req.doc_id.clone(),
        idempotency_key: key.to_owned(),
        org_id: ctx.org_id.clone(),
        direction_id: header.direction_id,
        original_doc_id: req.doc_id.clone(),
        reversal_doc_id: reversal_doc_id.clone(),
        reversal_doc_number: reversal_doc_number.clone(),
        source_draft_revision: header.draft_revision,
        occurred_on: req.occurred_on,
        reason: req.reason.trim().to_owned(),
        compensation_method: req.compensation_method.trim().to_owned(),
        payload_sha256,
        ledger_storno: req.ledger_storno,
        lines,
        total_reversal_qty_micro: QtyMicro(total_rev_qty),
        total_reversal_amount: Money::new(total_rev_amt, header.currency).map_err(invalid)?,
        net_qty_micro: QtyMicro(0),
        net_amount: Money::zero(header.currency),
        replayed: false,
    };

    // 11. Persist receipt in reversal doc_header.ext BEFORE sealing (WORM-locked upon seal).
    let ext_jcs =
        canonicalize_jcs_string(&json!({ "stockCompensation": &receipt })).map_err(invalid)?;
    let updated = tx
        .data()
        .execute(
            "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![
                Param::from(ctx.org_id.as_str()),
                Param::from(reversal_doc_id.as_str()),
                Param::from(ext_jcs),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(blocked(
            "aifina.docs.compensation_seal_failed",
            "failed to attach compensation receipt before sealing",
        ));
    }

    // 12. Seal reversal document and mark original document REVERSED atomically.
    tx.seal(&reversal_doc_id, &reversal_doc_number, 0).await?;
    tx.mark_reversed(&req.doc_id).await?;
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

/// Step 3 (K18): Recover committed stock compensation by idempotency key and re-verify live state.
pub(crate) async fn recover(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    idempotency_key: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let Some(mut receipt) = find_compensation_by_key(db, ctx, key).await? else {
        let not_found = StockCompensationRecovery {
            status: "not_found".to_owned(),
            receipt: None,
            register_reconciled: false,
            ledger_reconciled: false,
            period_open: false,
            can_complete_replacement: false,
            block_reason: Some(
                "no committed stock compensation found for idempotency key".to_owned(),
            ),
            escalate_to: Some("owner".to_owned()),
        };
        return Ok(QueryPage {
            data: serde_json::to_value(not_found).map_err(invalid)?,
            next_cursor: None,
        });
    };

    // Independently re-read original and reversal movements from live DB.
    let orig = load_movements(db, &ctx.org_id, &receipt.original_doc_id, 1, false).await?;
    let rev = load_movements(db, &ctx.org_id, &receipt.reversal_doc_id, -1, true).await?;
    let register_reconciled = !receipt.lines.is_empty()
        && orig.len() == receipt.lines.len()
        && rev.len() == receipt.lines.len()
        && receipt.lines.iter().all(|line| {
            let o = orig.iter().find(|m| m.id == line.original_movement_id);
            let r = rev.iter().find(|m| m.id == line.reversal_movement_id);
            match (o, r) {
                (Some(o), Some(r)) => {
                    let o_qty = o.movement_sign.saturating_mul(o.qty_micro);
                    let r_qty = r.movement_sign.saturating_mul(r.qty_micro);
                    o.warehouse_id == line.warehouse_id
                        && r.warehouse_id == line.warehouse_id
                        && o.item_variant_id == line.item_variant_id
                        && r.item_variant_id == line.item_variant_id
                        && o_qty.checked_add(r_qty) == Some(0)
                        && o.amount_minor.checked_add(r.amount_minor) == Some(0)
                }
                _ => false,
            }
        });
    let ledger_reconciled =
        receipt.ledger_storno.net_debit.minor == 0 && receipt.ledger_storno.net_credit.minor == 0;
    let period_open = is_register_period_open(db, &ctx.org_id, receipt.occurred_on).await?;

    let (block_reason, escalate_to) = if !register_reconciled {
        (
            Some(
                "register movements do not reconcile to 0 across original and reversal".to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else if !ledger_reconciled {
        (
            Some("ledger storno group is not reconciled to 0".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else if !period_open {
        (
            Some(
                "register period closed between compensation and replacement; keep both groups and escalate without new storno"
                    .to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else {
        (None, None)
    };

    receipt.replayed = true;
    let out = StockCompensationRecovery {
        status: "committed".to_owned(),
        receipt: Some(receipt),
        register_reconciled,
        ledger_reconciled,
        period_open,
        can_complete_replacement: block_reason.is_none(),
        block_reason,
        escalate_to,
    };
    Ok(QueryPage {
        data: serde_json::to_value(out).map_err(invalid)?,
        next_cursor: None,
    })
}
