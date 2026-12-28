//! DTOs for resuming an interrupted receipt replacement (F17a) and committing the replacement group.
use crate::{model::PrimaryDocument, storage::compensation::StockCompensationReceipt};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PrefixedUlid, QtyMicro,
};
use aifina_ledger::domain::balance::Resource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Request payload for `docs.complete_receipt_replacement`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteReplacementRequest {
    /// F16 full red-storno idempotency key linking original and reversal journal groups.
    pub storno_idempotency_key: String,
    /// F17c stock compensation idempotency key linking per-line register cancellation.
    pub compensation_idempotency_key: String,
    /// Original posted/reversed receipt document ID.
    pub original_doc_id: DocumentId,
    /// Expected `draft_revision` of the original document (F06 version guard).
    pub expected_source_draft_revision: i64,
    /// Mandatory audit reason for the correction/replacement.
    pub reason: String,
    /// New replacement primary receipt document (e.g. 335,50 RUB).
    pub replacement_document: PrimaryDocument,
    /// Scoped stock resources for every line of `replacement_document`.
    pub resources: BTreeMap<PrefixedUlid, Resource>,
    /// Optional preview token when `policy.require_posting_preview` is enabled.
    #[serde(default)]
    pub preview_token: Option<String>,
}

/// Recovered F16 original + red-storno journal group metadata from live DB.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveredStornoGroup {
    /// F16 storno idempotency key.
    pub storno_idempotency_key: String,
    /// Original receipt document ID.
    pub original_doc_id: DocumentId,
    /// Original receipt gapless document number.
    pub original_doc_number: String,
    /// Original receipt `draft_revision`.
    pub source_draft_revision: i64,
    /// Owning direction of the original receipt.
    pub direction_id: PrefixedUlid,
    /// Functional / document currency.
    pub currency: CurrencyCode,
    /// Original sealed journal entry ID (first book in group).
    pub original_entry_id: JournalEntryId,
    /// Original sealed posting group ID.
    pub original_posting_group_id: JournalEntryId,
    /// Red-storno sealed journal entry ID (first book in group).
    pub storno_entry_id: JournalEntryId,
    /// Red-storno sealed posting group ID.
    pub storno_posting_group_id: JournalEntryId,
    /// Books present in the original + storno pair (e.g. `["MGMT", "RSBU"]`).
    pub books: Vec<String>,
    /// Author of the original journal entry.
    pub original_author: String,
    /// Author of the F16 storno journal entry.
    pub storno_author: String,
    /// Economic date of the original receipt.
    pub original_economic_date: BusinessDate,
    /// Economic date of the F16 storno.
    pub storno_occurred_on: BusinessDate,
    /// Audit reason stored with the F16 storno group.
    pub reason: String,
    /// Net debit across original + storno across all books (must be 0 to continue).
    pub net_debit: Money,
    /// Net credit across original + storno across all books (must be 0 to continue).
    pub net_credit: Money,
}

/// Per-line movement fact recorded by the replacement receipt.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplacementLineResult {
    /// Replacement document line ID.
    pub line_id: PrefixedUlid,
    /// Warehouse dimension.
    pub warehouse_id: PrefixedUlid,
    /// Item variant / lot dimension.
    pub item_variant_id: PrefixedUlid,
    /// Recorded positive `accum_generic_movement` ID on the replacement document.
    pub movement_id: PrefixedUlid,
    /// Recorded quantity in micro-units (`+10^6` per unit).
    pub qty_micro: QtyMicro,
    /// Recorded net valuation in document currency.
    pub amount: Money,
}

/// Durable receipt persisted in the WORM-locked replacement `doc_header.ext`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptReplacementReceipt {
    /// Aggregate ID for outbox indexing (equals `replacement_doc_id`).
    pub aggregate_id: DocumentId,
    /// Separate idempotency key for the replacement step.
    pub idempotency_key: String,
    /// F16 storno idempotency key.
    pub storno_idempotency_key: String,
    /// F17c stock compensation idempotency key.
    pub compensation_idempotency_key: String,
    /// Owning organization.
    pub org_id: OrgId,
    /// Owning direction.
    pub direction_id: PrefixedUlid,
    /// Original receipt document ID (`REVERSED`).
    pub original_doc_id: DocumentId,
    /// Original receipt gapless document number.
    pub original_doc_number: String,
    /// Verified `draft_revision` of the original document.
    pub source_draft_revision: i64,
    /// F17c reversal document ID.
    pub reversal_doc_id: DocumentId,
    /// F17c reversal document number.
    pub reversal_doc_number: String,
    /// New replacement receipt document ID (`POSTED`).
    pub replacement_doc_id: DocumentId,
    /// Allocated gapless document number of the replacement document.
    pub replacement_doc_number: String,
    /// Original sealed journal entry ID.
    pub original_entry_id: JournalEntryId,
    /// Original sealed posting group ID.
    pub original_posting_group_id: JournalEntryId,
    /// F16 storno sealed journal entry ID.
    pub storno_entry_id: JournalEntryId,
    /// F16 storno sealed posting group ID.
    pub storno_posting_group_id: JournalEntryId,
    /// New replacement sealed posting group ID (present when posted with accounting books).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement_posting_group_id: Option<JournalEntryId>,
    /// New replacement sealed journal entry IDs across books.
    pub replacement_entry_ids: Vec<JournalEntryId>,
    /// Author of the original journal entry.
    pub original_author: String,
    /// Author of the F16 storno entry.
    pub storno_author: String,
    /// Author who committed the replacement document.
    pub replacement_author: String,
    /// Economic date of the original receipt.
    pub original_economic_date: BusinessDate,
    /// Economic date of the F16 storno.
    pub storno_occurred_on: BusinessDate,
    /// Economic date of the replacement receipt.
    pub replacement_occurred_on: BusinessDate,
    /// Audit reason linking the correction chain.
    pub reason: String,
    /// SHA-256 hex digest of the canonical JCS replacement request payload.
    pub payload_sha256: String,
    /// Per-line register movements created for the replacement receipt.
    pub lines: Vec<ReplacementLineResult>,
    /// Total replacement quantity in micro-units (e.g. `2000000`).
    pub total_qty_micro: QtyMicro,
    /// Total replacement amount in document currency (e.g. `33550` RUB).
    pub total_amount: Money,
    /// `true` when returned from an already-committed replacement by idempotency key.
    pub replayed: bool,
}

/// Result of `docs.receipt_replacement.resume` (K18/K19 recovery and admission inspection).
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplacementResumeState {
    /// `"not_found"`, `"ready_for_replacement"`, `"blocked"`, or `"replacement_committed"`.
    pub status: String,
    /// Recovered F16 original + storno group facts when found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storno: Option<RecoveredStornoGroup>,
    /// Recovered F17c stock compensation receipt when found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compensation: Option<StockCompensationReceipt>,
    /// Already-committed F17a replacement receipt when present (open it, do not create a new one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement: Option<ReceiptReplacementReceipt>,
    /// Live DB verification that original + storno journal lines net to 0 on all books.
    pub ledger_reconciled: bool,
    /// Live DB verification that F17c cancelled every original stock line to 0 qty & 0 valuation.
    pub register_reconciled: bool,
    /// Live `REGISTER` period status for replacement admission.
    pub register_period_open: bool,
    /// Live ledger book period status across all books in the storno group.
    pub ledger_periods_open: bool,
    /// Current caller authorization (`ActorKind::Human` + `doc.primary.post`).
    pub write_authorized: bool,
    /// Whether `docs.complete_receipt_replacement` is currently allowed.
    pub can_complete_replacement: bool,
    /// Reason blocking replacement when `can_complete_replacement == false` and not yet committed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    /// Responsible owner when blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalate_to: Option<String>,
}
