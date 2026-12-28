//! Persisted VAT consent, append-only VAT register and stock lot lineage records.
use crate::domain::settlement::VatSheetKind;
use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid, QtyMicro, RationalRate,
};
use serde::{Deserialize, Serialize};

/// Persisted buyer agreement authorizing an agreed change (UKD).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuyerConsentRecord {
    /// Consent record identifier.
    pub id: PrefixedUlid,
    /// Original shipment document.
    pub original_document_id: DocumentId,
    /// Adjustment document (UKD).
    pub adjustment_document_id: DocumentId,
    /// Counterparty providing consent.
    pub party_id: PartyId,
    /// Calendar date buyer agreed to the change.
    pub consent_date: BusinessDate,
    /// Non-empty reference to the signed agreement / EDO notice.
    pub evidence_ref: String,
    /// Commit timestamp in UTC milliseconds.
    pub created_at_ms: i64,
}

/// Kind of VAT registration line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatAdjustmentKind {
    /// Primary invoice registration.
    Primary,
    /// Agreed change (UKD / KSF).
    AgreedChangeUkd,
    /// Error correction (ISF).
    ErrorCorrectionIsf,
}

impl VatAdjustmentKind {
    /// Canonical database string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::AgreedChangeUkd => "agreed_change_ukd",
            Self::ErrorCorrectionIsf => "error_correction_isf",
        }
    }
}

/// Role of one append-only VAT register row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatEntryRole {
    /// Primary invoice row.
    Primary,
    /// Agreed-change adjustment row.
    AgreedChange,
    /// Negative cancellation of a prior invoice.
    Cancellation,
    /// Positive replacement invoice.
    Replacement,
}

impl VatEntryRole {
    /// Canonical database string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::AgreedChange => "agreed_change",
            Self::Cancellation => "cancellation",
            Self::Replacement => "replacement",
        }
    }
}

/// Party role in the VAT transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatPartyRole {
    /// Output VAT (sales book).
    Seller,
    /// Input VAT (purchase book).
    Buyer,
}

impl VatPartyRole {
    /// Canonical database string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Seller => "seller",
            Self::Buyer => "buyer",
        }
    }
}

/// Append-only VAT register row persisted to `fin_vat_register_entry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VatRegisterRecord {
    /// Generated register entry identifier (`tax_01J...`).
    pub id: PrefixedUlid,
    /// Source document (primary, UKD, or ISF).
    pub source_document_id: DocumentId,
    /// Original shipment journal entry if applicable.
    pub original_entry_id: Option<JournalEntryId>,
    /// Newly sealed journal entry if applicable.
    pub source_entry_id: Option<JournalEntryId>,
    /// Primary, agreed change, or error correction.
    pub adjustment_kind: VatAdjustmentKind,
    /// Row role within the registration.
    pub entry_role: VatEntryRole,
    /// Seller or buyer register.
    pub party_role: VatPartyRole,
    /// Target VAT quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Target register sheet (`main` or `additional_sheet`).
    pub vat_sheet_kind: VatSheetKind,
    /// Signed VAT amount in document currency.
    pub vat_amount: Money,
    /// Historical tax point date override (required for UKD).
    pub tax_point_date_override: Option<BusinessDate>,
    /// Historical rational VAT rate applied.
    pub applied_rate: RationalRate,
    /// Rule version identifier from `tax_rule`.
    pub applied_rule_version_id: PrefixedUlid,
    /// Persisted buyer consent identifier (required for UKD).
    pub buyer_consent_id: Option<PrefixedUlid>,
    /// Linked cancellation row for an atomic replacement.
    pub cancels_register_entry_id: Option<PrefixedUlid>,
    /// Immutable filing unit snapshot identifier for filed periods.
    pub snapshot_filing_unit_id: Option<PrefixedUlid>,
    /// Verified pack digest.
    pub pack_sha256: String,
    /// Verified rule snapshot digest.
    pub rule_snapshot_hash: String,
    /// Commit timestamp in UTC milliseconds.
    pub created_at_ms: i64,
}

/// Owned transfer edge read from `fin_lot_lineage_edge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedLotTransfer {
    /// Source lineage node key.
    pub from: String,
    /// Destination lineage node key.
    pub to: String,
    /// Strictly positive quantity transferred.
    pub quantity: QtyMicro,
}

/// Terminal retained stock/cost sink read from `fin_lot_lineage_edge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LotRetainedSink {
    /// Node identifier in the lineage DAG.
    pub node_key: String,
    /// Statutory book target account code for this sink.
    pub account_code: String,
    /// Management book target account code for this sink.
    pub mgmt_account_code: String,
    /// Economic date of the underlying stock/shipment event.
    pub target_economic_date: BusinessDate,
    /// Strictly positive quantity retained at this terminal sink.
    pub quantity: QtyMicro,
}

/// Complete persisted lot lineage graph for one stock lot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LotLineageGraph {
    /// Lot identifier (`lot_01J...`).
    pub lot_id: PrefixedUlid,
    /// Root node name.
    pub root_node: String,
    /// Initial lot quantity.
    pub initial_qty: QtyMicro,
    /// Directed transfer edges.
    pub transfers: Vec<OwnedLotTransfer>,
    /// Terminal retained sinks with their target accounts and dates.
    pub retained: Vec<LotRetainedSink>,
}

/// Single persisted row in `fin_lot_lineage_edge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LotLineageRecord {
    /// Row identifier (`lot_01J...`).
    pub id: PrefixedUlid,
    /// Owning lot identifier.
    pub lot_id: PrefixedUlid,
    /// `initial`, `transfer`, or `retained`.
    pub edge_kind: String,
    /// Source node key.
    pub from_node: String,
    /// Destination node key.
    pub to_node: String,
    /// Strictly positive quantity.
    pub quantity: QtyMicro,
    /// Target statutory account code (for `retained`).
    pub account_code: Option<String>,
    /// Target management account code (for `retained`).
    pub mgmt_account_code: Option<String>,
    /// Target economic date (for `retained`).
    pub target_economic_date: Option<BusinessDate>,
    /// Optional source journal entry identifier.
    pub source_entry_id: Option<JournalEntryId>,
    /// Commit timestamp in UTC milliseconds.
    pub created_at_ms: i64,
}
