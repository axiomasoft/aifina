//! Strongly typed command, config, and receipt DTOs for `SettlementAllocationEngine`.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid,
    ProblemDetails, RoundingMode,
};
use serde::{Deserialize, Serialize};

use crate::domain::dimensions::ExtraDimTypeCode;
use crate::domain::settlement::{
    AdvanceVatBasis, FxSettlementMode, ReclassPolicy, SettlementAccountMap, SettlementSide,
    VatSheetKind, invalid_settlement,
};

/// Validated operational configuration for [`super::settlement_allocation_engine::SettlementAllocationEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettlementConfig {
    /// Maximum legs allowed per settlement batch (`1..=1000`).
    pub max_legs_per_batch: u16,
    /// Advisory/busy wait budget in milliseconds.
    pub lock_timeout_ms: u64,
}

impl SettlementConfig {
    /// Constructs a validated settlement engine configuration.
    pub fn new(max_legs_per_batch: u16, lock_timeout_ms: u64) -> Result<Self, ProblemDetails> {
        if !(1..=1000).contains(&max_legs_per_batch) {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_config",
                "max_legs_per_batch must be in 1..=1000",
            ));
        }
        if lock_timeout_ms == 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_config",
                "lock_timeout_ms must be > 0",
            ));
        }
        Ok(Self {
            max_legs_per_batch,
            lock_timeout_ms,
        })
    }
}

/// Admin command (`ledger.coa.manage`) binding the organization's authoritative settlement account roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureSettlementAccountsCommand {
    /// Business date on which all bound account versions must be active and postable.
    pub effective_on: BusinessDate,
    /// Complete role-to-code mapping validated against the installed CoA profiles.
    pub accounts: SettlementAccountMap,
}

/// Receipt returned by `settlement.accounts.configure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAccountsReceipt {
    /// Total number of settlement account roles bound.
    pub configured_roles: usize,
    /// Persistence timestamp in Unix ms.
    pub updated_at_ms: i64,
}

/// Command to post an invoice/bill and automatically clear open advances (Mode 2 or Mode 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostSettlementInvoiceCommand {
    /// Source business document ID.
    pub document_id: DocumentId,
    /// AR (customer invoice) or AP (supplier bill).
    pub side: SettlementSide,
    /// Counterparty ID.
    pub party_id: PartyId,
    /// Contract ID.
    pub contract_id: PrefixedUlid,
    /// Optional agency principal isolating commission obligations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agency_principal_party_id: Option<PartyId>,
    /// Business direction ID.
    pub direction_id: PrefixedUlid,
    /// Revenue/expense article ID.
    pub article_id: PrefixedUlid,
    /// Economic date governing FIFO and mode selection.
    pub economic_date: BusinessDate,
    /// Financial posting date.
    pub occurred_on: BusinessDate,
    /// Transaction currency amount.
    pub amount: Money,
    /// Statutory/BU base amount in functional currency.
    pub bu_base: Money,
    /// Tax/NU base amount in functional currency.
    pub nu_base: Money,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
    /// FX settlement mode.
    #[serde(default = "default_fx_none")]
    pub fx_settlement_mode: FxSettlementMode,
    /// Optional explicit advance item to clear first before FIFO remainder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_advance_id: Option<PrefixedUlid>,
    /// Optional extra analytical dimensions `5..N` interned in TX.
    #[serde(default)]
    pub extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    /// Explicit rounding mode (L02).
    pub rounding: RoundingMode,
}

/// Command to post a payment and automatically clear open invoices (Mode 1 `direct_on_pay`)
/// and/or open an advance on the overpayment tail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostSettlementPaymentCommand {
    /// Source business document ID.
    pub document_id: DocumentId,
    /// AR (customer payment) or AP (supplier payment).
    pub side: SettlementSide,
    /// Counterparty ID.
    pub party_id: PartyId,
    /// Contract ID.
    pub contract_id: PrefixedUlid,
    /// Optional agency principal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agency_principal_party_id: Option<PartyId>,
    /// Business direction ID.
    pub direction_id: PrefixedUlid,
    /// Article ID.
    pub article_id: PrefixedUlid,
    /// Economic date governing FIFO and mode selection.
    pub economic_date: BusinessDate,
    /// Financial posting date.
    pub occurred_on: BusinessDate,
    /// Payment transaction amount.
    pub amount: Money,
    /// Payment BU base amount in functional currency.
    pub bu_base: Money,
    /// Payment NU base amount in functional currency.
    pub nu_base: Money,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
    /// FX settlement mode.
    #[serde(default = "default_fx_none")]
    pub fx_settlement_mode: FxSettlementMode,
    /// Optional explicit target invoice/bill ID cleared first before FIFO remainder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_invoice_id: Option<PrefixedUlid>,
    /// Pinned advance VAT basis required whenever an economic advance tail `R > 0` opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_vat_basis: Option<AdvanceVatBasis>,
    /// Optional extra dimensions `5..N` interned in TX.
    #[serde(default)]
    pub extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    /// Explicit rounding mode (L02).
    pub rounding: RoundingMode,
    /// Optional explicit confirmation that a UE payment closes a 1-minor rounding tail.
    #[serde(default)]
    pub is_final_payment: bool,
}

/// Command to unallocate a previously committed settlement batch (prerequisite for storno).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnallocateBatchCommand {
    /// Original batch ID to reverse.
    pub batch_id: PrefixedUlid,
    /// Posting date of the unallocation reversal.
    pub occurred_on: BusinessDate,
    /// Audit reason.
    pub reason: String,
}

/// Command to write off the remaining open balance of a single open item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteOffOpenItemCommand {
    /// Target open item ID.
    pub open_item_id: PrefixedUlid,
    /// Posting date of the write-off.
    pub occurred_on: BusinessDate,
    /// Mandatory non-empty write-off basis/reason.
    pub reason: String,
    /// Business direction ID.
    pub direction_id: PrefixedUlid,
    /// Expense/income article ID.
    pub article_id: PrefixedUlid,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
}

/// One leg input for multi-contract / tripartite netting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NettingLegInput {
    /// Target open item ID.
    pub open_item_id: PrefixedUlid,
    /// Positive amount to clear from this open item.
    pub amount: Money,
}

/// Command for N-ary / tripartite netting across multiple contracts locked in strict C-order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TripartiteNettingCommand {
    /// Source agreement document ID.
    pub document_id: DocumentId,
    /// Posting date.
    pub occurred_on: BusinessDate,
    /// Business direction ID.
    pub direction_id: PrefixedUlid,
    /// Article ID.
    pub article_id: PrefixedUlid,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
    /// Debit obligation items to net.
    pub debit_legs: Vec<NettingLegInput>,
    /// Credit settlement items to net.
    pub credit_legs: Vec<NettingLegInput>,
    /// Explicit rounding mode.
    pub rounding: RoundingMode,
}

/// Typed receipt returned by all settlement commands (0 `serde_json::Value`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementReceipt {
    /// Primary journal entry ID committed by the command.
    pub entry_id: JournalEntryId,
    /// Primary posting group ID committed by the command.
    pub posting_group_id: JournalEntryId,
    /// Primary open item ID created or targeted (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_item_id: Option<PrefixedUlid>,
    /// Secondary open item ID (e.g., advance tail created alongside direct-on-pay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_open_item_id: Option<PrefixedUlid>,
    /// Settlement batch IDs created during this transaction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch_ids: Vec<PrefixedUlid>,
    /// Advance VAT invoice IDs cleared/cancelled during this transaction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_advance_vat_invoice_ids: Vec<PrefixedUlid>,
    /// Selected DRMD policy when retrospective reclassification ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reclass_policy: Option<ReclassPolicy>,
    /// VAT register sheet used for VAT adjustment (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_sheet_kind: Option<VatSheetKind>,
    /// FX revaluation journal entry IDs committed during this settlement (if any).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fx_reval_entry_ids: Vec<JournalEntryId>,
}

fn default_fx_none() -> FxSettlementMode {
    FxSettlementMode::None
}
