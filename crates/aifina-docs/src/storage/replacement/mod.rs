//! Resuming interrupted receipt replacement (F17a) from F16 storno + F17c stock compensation.
mod ops;
mod resume;
mod types;

pub(crate) use ops::complete;
pub(crate) use resume::resume;
pub use types::{
    CompleteReplacementRequest, ReceiptReplacementReceipt, RecoveredStornoGroup,
    ReplacementLineResult, ReplacementResumeState,
};

use super::{
    compensation::{StockCompensationReceipt, is_register_period_open, load_movements},
    field, integer, visible,
};
use crate::invalid;
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PrefixedUlid,
    ProblemDetails, TenantCtx,
};
use aifina_tax::ports::TaxStorePort;
use serde_json::Value;
use std::collections::BTreeSet;

/// Command key for completing an interrupted receipt replacement with a separate idempotency key.
pub const COMPLETE_REPLACEMENT: &str = "docs.complete_receipt_replacement";
/// Read-only query key for recovering F16 + F17c + existing F17a state by storno or replacement key.
pub const REPLACEMENT_RESUME: &str = "docs.receipt_replacement.resume";

pub(super) enum ReplacementKeyLookup {
    NotFound,
    Visible(Box<ReceiptReplacementReceipt>),
    HiddenDirection,
}

/// Org-wide lookup of an already-committed replacement by its replacement idempotency key.
pub(super) async fn find_replacement_by_key(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
) -> Result<ReplacementKeyLookup, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT direction_id,CAST(ext AS TEXT) AS ext FROM doc_header \
             WHERE org_id=$1 AND doc_type='PRIMARY_DOCUMENT' \
               AND status IN ('POSTED','REVERSED','SUPERSEDED_BY_ADJUSTMENT') \
             ORDER BY posted_at DESC, id DESC",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
    for row in rows {
        let dir = row.get("direction_id").map_or("", String::as_str);
        let ext: Value = serde_json::from_str(field(&row, "ext")?).map_err(invalid)?;
        if let Some(raw) = ext.get("receiptReplacement") {
            let receipt: ReceiptReplacementReceipt =
                serde_json::from_value(raw.clone()).map_err(invalid)?;
            if receipt.idempotency_key == key && receipt.org_id == ctx.org_id {
                return if visible(ctx, dir) {
                    Ok(ReplacementKeyLookup::Visible(Box::new(receipt)))
                } else {
                    Ok(ReplacementKeyLookup::HiddenDirection)
                };
            }
        }
    }
    Ok(ReplacementKeyLookup::NotFound)
}

/// Find an already-committed replacement document targeting `original_doc_id` (org-wide).
pub(super) async fn find_replacement_for_original(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    original_doc_id: &DocumentId,
) -> Result<Option<ReceiptReplacementReceipt>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT direction_id,CAST(ext AS TEXT) AS ext FROM doc_header \
             WHERE org_id=$1 AND doc_type='PRIMARY_DOCUMENT' \
               AND status IN ('POSTED','REVERSED','SUPERSEDED_BY_ADJUSTMENT') \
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
        if let Some(raw) = ext.get("receiptReplacement") {
            let receipt: ReceiptReplacementReceipt =
                serde_json::from_value(raw.clone()).map_err(invalid)?;
            if receipt.org_id == ctx.org_id && receipt.original_doc_id == *original_doc_id {
                return Ok(Some(receipt));
            }
        }
    }
    Ok(None)
}

/// Recover live F16 original + red-storno journal groups by F16 storno idempotency key,
/// enforcing direction visibility on the linked original receipt before returning any data.
pub(super) async fn recover_f16_storno_group(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    storno_idempotency_key: &str,
) -> Result<Option<(RecoveredStornoGroup, bool)>, ProblemDetails> {
    let storno_rows = db
        .rows(
            "SELECT e.id AS storno_entry_id, e.posting_group_id AS storno_group_id, \
                    e.book_code, e.occurred_on AS storno_occurred_on, e.posted_by AS storno_author, \
                    e.functional_currency, e.reversal_of_id, e.description AS storno_desc, \
                    orig.posting_group_id AS orig_group_id, \
                    COALESCE(orig.document_id, '') AS document_id, \
                    orig.posted_by AS orig_author, \
                    orig.occurred_on AS orig_occurred_on \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id \
             JOIN fin_journal_entry orig ON orig.org_id = e.org_id AND orig.id = e.reversal_of_id \
             JOIN fin_entry_seal os ON os.org_id = orig.org_id AND os.entry_id = orig.id \
             WHERE e.org_id = $1 \
               AND e.idempotency_key = $2 \
               AND e.storno_mode = 'red_negative' \
               AND e.storno_scope = 'full' \
               AND e.reversal_of_id IS NOT NULL \
             ORDER BY e.book_code ASC, e.id ASC",
            vec![
                ctx.org_id.as_str().into(),
                storno_idempotency_key.into(),
            ],
        )
        .await?;
    let Some(first) = storno_rows.first() else {
        return Ok(None);
    };

    let doc_id_raw = field(first, "document_id")?;
    if doc_id_raw.is_empty() {
        return Ok(None);
    }
    let original_doc_id = DocumentId::parse(doc_id_raw).map_err(invalid)?;

    // Check original document existence and direction visibility BEFORE exposing any journal IDs.
    let doc_rows = db
        .rows(
            "SELECT direction_id, COALESCE(number, '') AS number, \
                    CAST(draft_revision AS TEXT) AS revision, economic_date, currency \
             FROM doc_header WHERE org_id=$1 AND id=$2",
            vec![ctx.org_id.as_str().into(), original_doc_id.as_str().into()],
        )
        .await?;
    let Some(doc_row) = doc_rows
        .first()
        .filter(|r| visible(ctx, r.get("direction_id").map_or("", String::as_str)))
    else {
        return Ok(None);
    };

    let direction_id = PrefixedUlid::parse(field(doc_row, "direction_id")?).map_err(invalid)?;
    let original_doc_number = field(doc_row, "number")?.to_owned();
    let source_draft_revision = integer(doc_row, "revision")?;
    let original_economic_date =
        BusinessDate::parse(field(doc_row, "economic_date")?).map_err(invalid)?;
    let currency = CurrencyCode::parse(field(doc_row, "currency")?).map_err(invalid)?;

    let original_entry_id =
        JournalEntryId::parse(field(first, "reversal_of_id")?).map_err(invalid)?;
    let original_posting_group_id =
        JournalEntryId::parse(field(first, "orig_group_id")?).map_err(invalid)?;
    let storno_entry_id =
        JournalEntryId::parse(field(first, "storno_entry_id")?).map_err(invalid)?;
    let storno_posting_group_id =
        JournalEntryId::parse(field(first, "storno_group_id")?).map_err(invalid)?;
    let original_author = field(first, "orig_author")?.to_owned();
    let storno_author = field(first, "storno_author")?.to_owned();
    let storno_occurred_on =
        BusinessDate::parse(field(first, "storno_occurred_on")?).map_err(invalid)?;
    let reason = extract_storno_reason(db, &ctx.org_id, &storno_posting_group_id)
        .await?
        .unwrap_or_else(|| field(first, "storno_desc").unwrap_or("").to_owned());

    // Verify all books in original_posting_group_id are covered and net to 0 on both debit & credit.
    let mut books = BTreeSet::new();
    let mut currency_ok = true;
    for row in &storno_rows {
        books.insert(field(row, "book_code")?.to_owned());
        if field(row, "functional_currency")? != currency.as_str() {
            currency_ok = false;
        }
    }

    let orig_group_rows = db
        .rows(
            "SELECT e.id, e.book_code, e.functional_currency \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id \
             WHERE e.org_id=$1 AND e.posting_group_id=$2",
            vec![
                ctx.org_id.as_str().into(),
                original_posting_group_id.as_str().into(),
            ],
        )
        .await?;
    let mut orig_books = BTreeSet::new();
    for row in &orig_group_rows {
        orig_books.insert(field(row, "book_code")?.to_owned());
        if field(row, "functional_currency")? != currency.as_str() {
            currency_ok = false;
        }
    }

    // Sum debit and credit across BOTH posting groups (original + storno) per book.
    let line_rows = db
        .rows(
            "SELECT e.posting_group_id, e.book_code, l.side, \
                    CAST(l.base_amount_minor AS TEXT) AS base_amount_minor \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id \
             JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id \
             WHERE e.org_id=$1 AND e.posting_group_id IN ($2, $3)",
            vec![
                ctx.org_id.as_str().into(),
                original_posting_group_id.as_str().into(),
                storno_posting_group_id.as_str().into(),
            ],
        )
        .await?;

    let (mut orig_dr, mut orig_cr, mut storno_dr, mut storno_cr) = (0_i128, 0_i128, 0_i128, 0_i128);
    let mut per_book_net: std::collections::BTreeMap<String, (i128, i128)> =
        std::collections::BTreeMap::new();
    for row in &line_rows {
        let gid = field(row, "posting_group_id")?;
        let book = field(row, "book_code")?;
        let side = field(row, "side")?;
        let base = i128::from(integer(row, "base_amount_minor")?);
        let entry = per_book_net.entry(book.to_owned()).or_insert((0, 0));
        match side {
            "debit" => {
                entry.0 += base;
                if gid == original_posting_group_id.as_str() {
                    orig_dr += base;
                } else {
                    storno_dr += base;
                }
            }
            "credit" => {
                entry.1 += base;
                if gid == original_posting_group_id.as_str() {
                    orig_cr += base;
                } else {
                    storno_cr += base;
                }
            }
            _ => currency_ok = false,
        }
    }

    let net_dr_wide = orig_dr + storno_dr;
    let net_cr_wide = orig_cr + storno_cr;
    let all_books_zero =
        !per_book_net.is_empty() && per_book_net.values().all(|&(dr, cr)| dr == 0 && cr == 0);
    let ledger_reconciled = currency_ok
        && !orig_books.is_empty()
        && orig_books == books
        && orig_dr > 0
        && orig_cr > 0
        && orig_dr == orig_cr
        && storno_dr < 0
        && storno_cr < 0
        && net_dr_wide == 0
        && net_cr_wide == 0
        && all_books_zero;

    let net_debit =
        Money::new(i64::try_from(net_dr_wide).unwrap_or(i64::MAX), currency).map_err(invalid)?;
    let net_credit =
        Money::new(i64::try_from(net_cr_wide).unwrap_or(i64::MAX), currency).map_err(invalid)?;

    let recovered = RecoveredStornoGroup {
        storno_idempotency_key: storno_idempotency_key.to_owned(),
        original_doc_id,
        original_doc_number,
        source_draft_revision,
        direction_id,
        currency,
        original_entry_id,
        original_posting_group_id,
        storno_entry_id,
        storno_posting_group_id,
        books: books.into_iter().collect(),
        original_author,
        storno_author,
        original_economic_date,
        storno_occurred_on,
        reason,
        net_debit,
        net_credit,
    };
    Ok(Some((recovered, ledger_reconciled)))
}

async fn extract_storno_reason(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    storno_group_id: &JournalEntryId,
) -> Result<Option<String>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT CAST(payload AS TEXT) AS payload FROM fin_posting_group WHERE org_id=$1 AND id=$2",
            vec![org_id.as_str().into(), storno_group_id.as_str().into()],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(field(row, "payload")?).map_err(invalid)?;
    Ok(payload
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned))
}

/// Independently verify F17c per-line stock compensation against live `accum_generic_movement`.
pub(super) async fn verify_compensation_reconciled(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    comp: &StockCompensationReceipt,
) -> Result<bool, ProblemDetails> {
    let orig = load_movements(db, org_id, &comp.original_doc_id, 1, false).await?;
    let rev = load_movements(db, org_id, &comp.reversal_doc_id, -1, true).await?;
    Ok(!comp.lines.is_empty()
        && orig.len() == comp.lines.len()
        && rev.len() == comp.lines.len()
        && comp.lines.iter().all(|line| {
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
        }))
}

/// Check that every ledger book in `books` has an `OPEN` period for `date`.
pub(super) async fn are_ledger_periods_open(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    books: &[String],
    date: BusinessDate,
) -> Result<bool, ProblemDetails> {
    let period = date.to_string();
    let period_ym = &period[..7];
    for book in books {
        let rows = db
            .rows(
                "SELECT lock_status,CAST(lock_epoch AS TEXT) AS lock_epoch \
                 FROM fin_period_lock WHERE org_id=$1 AND book_code=$2 AND period_id=$3",
                vec![
                    org_id.as_str().into(),
                    book.as_str().into(),
                    period_ym.into(),
                ],
            )
            .await?;
        let open = rows.first().is_some_and(|r| {
            r.get("lock_status").map(String::as_str) == Some("OPEN")
                && integer(r, "lock_epoch").is_ok_and(|e| e > 0)
        });
        if !open {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) async fn is_register_open(
    db: &mut impl TaxStorePort,
    org_id: &OrgId,
    date: BusinessDate,
) -> Result<bool, ProblemDetails> {
    is_register_period_open(db, org_id, date).await
}

pub(super) fn is_human_write_authorized(ctx: &TenantCtx) -> bool {
    ctx.actor_kind == aifina_core::ActorKind::Human
        && (ctx.active_role_id == "standalone_owner"
            || aifina_tax::adapters::dispatch::authorize(ctx, Some("doc.primary.post"), false)
                .is_ok())
}
