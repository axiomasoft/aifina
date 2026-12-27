//! DTOs for single-shot stock receipt compensation, preflight, and K18 recovery.
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PrefixedUlid, QtyMicro,
};
use aifina_ledger::domain::balance::Resource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Verified ledger storno linkage (from live F16 or explicitly marked local book fixture).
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
    /// `true` when supplied as a local book fixture; `false` when verified against live F16 DB rows.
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
    /// Ledger storno linkage from F16 (or explicitly marked local book fixture).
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
    /// Whether live balance covers the aggregated required quantity for this resource.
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
    /// Live DB verification of F16 book storno link (or explicitly flagged local fixture).
    pub ledger_reconciled: bool,
    /// Live `REGISTER` period status for replacement admission.
    pub period_open: bool,
    /// Current caller authorization (`ActorKind::Human` + `doc.primary.post`) for replacement.
    pub write_authorized: bool,
    /// Whether F17a "Завершить исправление" is allowed right now.
    pub can_complete_replacement: bool,
    /// Reason blocking replacement when `can_complete_replacement == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    /// Responsible owner when blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalate_to: Option<String>,
}
