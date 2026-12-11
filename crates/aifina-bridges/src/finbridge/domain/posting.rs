//! Accounting inputs pinned by the tenant transaction and effects for a future posting.
use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, DocumentId, Money, OrgId, PartyId, TenantId,
};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_tax::domain::entry_kind::EntryKind;
use thiserror::Error;

use super::{FactError, FactType, SettledAdvance};

/// Ownership of all input dimensions, rates and balances in one read view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingScope {
    /// Tenant supplying the accounting state.
    pub tenant_id: TenantId,
    /// Organization owning the books.
    pub org_id: OrgId,
}

/// Gross-inclusive VAT basis resolved from the signed pack for the fact's tax context.
#[derive(Debug, Clone)]
pub struct VatRule {
    /// Historical rule version, signed package and snapshot digests, rational rate and rounding.
    pub pinned: aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate,
    /// Donor hint codes corresponding to this rule (including historical aliases).
    pub hint_codes: Vec<String>,
}

/// Accepted VAT codes by settled advance (document number, date, optional source reference).
pub type AdvanceVatHints = BTreeMap<(String, BusinessDate, Option<String>), Vec<String>>;

/// Versioned ledger period, supplied by the accounting port.
#[derive(Debug, Clone)]
pub struct Period {
    /// Ledger version used for admission.
    pub lock_epoch: i64,
    /// Inclusive period boundaries.
    pub dates: DateRange,
    /// Admission state at this version.
    pub state: PeriodLockState,
}

/// Source of VAT and gross available for a clearing or its reversal.
#[derive(Debug, Clone)]
pub struct LotBalance {
    /// Source payment identity, preserved across allocations and reversals.
    pub payment_ref: String,
    /// Remaining clearable gross (remaining reversible gross on an allocation).
    pub gross: Money,
    /// Corresponding VAT still available.
    pub vat: Money,
    /// Original advance rule.
    pub rule: VatRule,
}

/// Remaining creditable amounts on a posted invoice, including prior credits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceBalance {
    /// Source fact of the original invoice.
    pub invoice_ref: String,
    /// Gross still available to credit.
    pub gross: Money,
    /// Posted VAT still available to reverse.
    pub vat: Money,
}

/// Basis retrieved under the exact originalFactRef.
#[derive(Debug, Clone)]
pub enum OriginalEffect {
    /// Original shipment and its current source-period lock.
    Invoice {
        /// Original shipment's pinned VAT basis.
        vat: VatRule,
        /// Live gross and VAT balances of the original journal.
        balance: InvoiceBalance,
        /// Unrecognized installments by date, after earlier credits. None for immediate revenue.
        pending_recognition: Option<BTreeMap<BusinessDate, Money>>,
        /// Period containing the original act.
        period: Period,
    },
    /// Unreversed part of a posted allocation.
    Allocation(LotBalance),
    /// Kind of another previously posted fact.
    Fact(FactType),
}

/// Direction established by evidence independent of the discrepancy fact.
#[derive(Debug, Clone, Copy)]
pub enum EvidenceDirection {
    /// Receivable shortage.
    Shortage,
    /// Refundable excess cash.
    Excess,
}

/// Resolved tenant-owned dimensions for a posting.
#[derive(Debug, Clone)]
pub struct PostingDimensions {
    /// Buyer after temporal alias resolution.
    pub buyer: PartyId,
    /// Mapped contract, if present on the fact.
    pub contract: Option<aifina_core::PrefixedUlid>,
    /// Mapped legal document, if present on the fact.
    pub legal_document: Option<DocumentId>,
}

/// Accounting decisions read together for a fresh fact.
#[derive(Debug, Clone)]
pub struct PostingState {
    /// Resolved buyer, contract and legal document.
    pub dimensions: PostingDimensions,
    /// Currency of the posting basis.
    pub currency: CurrencyCode,
    /// Rule for this fact when no historical basis applies.
    pub vat: VatRule,
    /// Open period selected by the ledger, including a closed-quarter redirect.
    pub target_period: Period,
    /// Effective posting date admitted by that period.
    pub posting_date: BusinessDate,
    /// Remaining advance balance selected for this clearing.
    pub lot: Option<LotBalance>,
    /// Bank credit date, required for simplified-tax captures.
    pub bank_credit_date: Option<BusinessDate>,
    /// Whether to plan a simplified-tax income register effect.
    pub simplified_tax: bool,
    /// Buyer is an individual for immediate invoice KVO.
    pub individual_buyer: bool,
    /// Reserve is available for this write-off.
    pub use_reserve: bool,
    /// Independent evidence for a discrepancy.
    pub discrepancy: Option<EvidenceDirection>,
}

/// A balanced pair for one journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movement {
    /// Debit account code.
    pub debit: &'static str,
    /// Credit account code.
    pub credit: &'static str,
    /// Exact signed amount.
    pub amount: Money,
    /// Original account pair with a negative posting.
    pub is_red_storno: bool,
}
impl Movement {
    pub(super) fn new(debit: &'static str, credit: &'static str, amount: Money) -> Self {
        Self {
            debit,
            credit,
            amount,
            is_red_storno: amount.minor < 0,
        }
    }
}

/// VAT register effect in the posting quarter.
#[derive(Debug, PartialEq, Eq)]
pub struct VatEntry {
    /// Universal tax classification.
    pub kind: EntryKind,
    /// Statutory operation code.
    pub kvo: &'static str,
    /// Tax period derived from the admitted posting date.
    pub quarter: String,
    /// VAT for this operation.
    pub amount: Money,
    /// Populate purchase book column 7а for an advance settlement.
    pub column_7a: bool,
}

/// Change to the original payment's lot.
#[derive(Debug, PartialEq, Eq)]
pub struct LotChange {
    /// Identity of the payment that opened the lot.
    pub payment_ref: String,
    /// Signed gross delta.
    pub gross: Money,
    /// Signed VAT delta.
    pub vat: Money,
}

/// Independent off-balance journal and retention obligation.
#[derive(Debug)]
pub struct Observation {
    /// Off-balance pair (excluded from balance-sheet movements).
    pub movement: Movement,
    /// Observation period starting at write-off.
    pub years: u8,
}

/// Dated register amount.
#[derive(Debug, PartialEq, Eq)]
pub struct DatedAmount {
    /// Date of recognition.
    pub date: BusinessDate,
    /// Amount to recognize.
    pub amount: Money,
}

/// Monthly 98.01 recognition. Each book posts the same dated pair.
#[derive(Debug, PartialEq, Eq)]
pub struct Recognition {
    /// Last covered day of the month.
    pub date: BusinessDate,
    /// Statutory entry.
    pub rsbu: Movement,
    /// Tax accounting entry.
    pub nu: Movement,
    /// Management entry.
    pub mgmt: Movement,
}

/// Subtract these amounts from the original invoice's pending installments in all three books.
#[derive(Debug)]
pub struct ScheduleReduction {
    /// Source fact that created the schedule.
    pub invoice_ref: String,
    /// Net reductions by original recognition date.
    pub installments: BTreeMap<BusinessDate, Money>,
}

/// Offline effects to apply atomically with the inbox receipt.
#[derive(Debug)]
pub struct PostingPlan {
    /// Owner of all movements and dimensions.
    pub scope: AccountingScope,
    /// Stable source identity.
    pub source_fact_ref: String,
    /// Verified economic digest to record on application.
    pub economic_digest: String,
    /// Resolved analytical dimensions.
    pub dimensions: PostingDimensions,
    /// VAT rule actually used, including the original rule for corrections.
    pub vat_rule: VatRule,
    /// Snapshot of the target posting period.
    pub target_period: Period,
    /// Version consulted for a correction of an original invoice.
    pub original_period: Option<Period>,
    /// Posting date shared by the immediate journal and VAT register.
    pub posting_date: BusinessDate,
    /// Balance-sheet journal movements.
    pub movements: Vec<Movement>,
    /// VAT book entry, if any.
    pub vat_entry: Option<VatEntry>,
    /// Signed lot change, including the payment identity.
    pub lot: Option<LotChange>,
    /// Invoice balance to store atomically on issue or credit.
    pub invoice_balance: Option<InvoiceBalance>,
    /// Simplified-tax income book, column 4.
    pub income: Option<DatedAmount>,
    /// Monthly postings planned for the service interval.
    pub schedule: Vec<Recognition>,
    /// Reduction of an existing deferred schedule on open-period storno.
    pub schedule_reduction: Option<ScheduleReduction>,
    /// Historical hint evidence to retain with the receipt.
    pub advance_vat_hints: AdvanceVatHints,
    /// Common settled-advance evidence for UPD lines 5, 5а, 5б and sales-book 11а.
    pub settled_advances: Vec<SettledAdvance>,
    /// Correction document format.
    pub ukd_version: Option<&'static str>,
    /// Separate off-balance journal.
    pub observation: Option<Observation>,
}

/// Unable to construct a valid accounting plan.
#[derive(Debug, Error)]
pub enum ProjectionError {
    /// Validation or trust failure on the wire.
    #[error(transparent)]
    Wire(#[from] FactError),
    /// Invalid amount or mixed currencies.
    #[error(transparent)]
    Money(#[from] aifina_core::MoneyError),
    /// Calendar allocation failed.
    #[error(transparent)]
    Allocation(#[from] aifina_core::AllocationError),
    /// Failure reading the scoped snapshot or allocating a ledger slice.
    #[error(transparent)]
    Ledger(Box<aifina_core::ProblemDetails>),
    /// Invalid or incomplete accounting snapshot.
    #[error("invalid FinBridge accounting state: {0}")]
    State(&'static str),
    /// Fact and transaction belong to different scopes.
    #[error("FinBridge accounting scope mismatch")]
    Scope,
}
impl From<aifina_core::ProblemDetails> for ProjectionError {
    fn from(value: aifina_core::ProblemDetails) -> Self {
        Self::Ledger(Box::new(value))
    }
}
