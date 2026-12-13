//! Typed CQRS command DTOs and transaction-bound dispatch port for RU VAT 2026 books.

#![forbid(unsafe_code)]

use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails,
    RoundingMode, TaxId,
};
use serde::Deserialize;

use crate::engines::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoice,
    RuVatInvoiceKind, RuVatPackConfig, RuVatRepository, RuVatSheetKind,
};
use crate::engines::vat::vat_books_1137_service::DeductionOriginKind;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OpenAdvanceVatCommand {
    pub(crate) filing_unit_id: TaxId,
    pub(crate) source_doc_id: DocumentId,
    pub(crate) reporting_period: Option<String>,
    pub(crate) buyer_party_id: PartyId,
    pub(crate) contract_id: PrefixedUlid,
    pub(crate) open_item_id: Option<PrefixedUlid>,
    pub(crate) invoice_kind: RuVatInvoiceKind,
    pub(crate) number: String,
    pub(crate) orig_vat_invoice_id: Option<TaxId>,
    pub(crate) kvo_code: String,
    pub(crate) allocation_key: Option<String>,
    pub(crate) ip_ogrnip: Option<String>,
    pub(crate) ip_ogrnip_date: Option<BusinessDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClearAdvanceItem {
    pub(crate) advance_invoice_id: TaxId,
    pub(crate) clear_vat: Money,
    pub(crate) settlement_batch_id: Option<PrefixedUlid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClearAdvanceVatCommand {
    pub(crate) filing_unit_id: TaxId,
    pub(crate) source_doc_id: DocumentId,
    pub(crate) reporting_period: Option<String>,
    pub(crate) buyer_party_id: PartyId,
    pub(crate) contract_id: PrefixedUlid,
    pub(crate) shipment_sf_no: String,
    pub(crate) sales_kvo: String,
    pub(crate) advance_deduction_kvo: String,
    pub(crate) cleared_advances: Vec<ClearAdvanceItem>,
    pub(crate) allocation_key: Option<String>,
    pub(crate) ip_ogrnip: Option<String>,
    pub(crate) ip_ogrnip_date: Option<BusinessDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RegisterReceivedInvoiceInput {
    pub(crate) source_doc_id: DocumentId,
    pub(crate) reporting_period: Option<String>,
    pub(crate) invoice_kind: RuVatInvoiceKind,
    pub(crate) number: String,
    pub(crate) orig_vat_invoice_id: Option<TaxId>,
    pub(crate) tax_point_date_override: Option<BusinessDate>,
    pub(crate) seller_party_id: PartyId,
    pub(crate) ip_ogrnip: Option<String>,
    pub(crate) ip_ogrnip_date: Option<BusinessDate>,
    #[serde(default)]
    pub(crate) no_partial_split: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClaimPurchaseBookCommand {
    pub(crate) acquiring_batch_ids: Option<Vec<aifina_core::PaymentId>>,
    pub(crate) filing_unit_id: TaxId,
    pub(crate) vat_invoice_id: Option<TaxId>,
    pub(crate) new_invoice: Option<RegisterReceivedInvoiceInput>,
    pub(crate) origin_kind: DeductionOriginKind,
    pub(crate) title_transfer_date: BusinessDate,
    pub(crate) physical_receipt_date: BusinessDate,
    pub(crate) sf_received_at_ms: i64,
    pub(crate) org_tz_offset_minutes: i32,
    pub(crate) buyer_consent_at_ms: Option<i64>,
    #[serde(default)]
    pub(crate) is_ukd_decrease: bool,
    pub(crate) target_vat_period: String,
    pub(crate) target_sheet_kind: RuVatSheetKind,
    pub(crate) claim_date: BusinessDate,
    pub(crate) claim_vat: Money,
    pub(crate) kvo_code: String,
    pub(crate) allocation_key: Option<String>,
    pub(crate) corrects_row_id: Option<TaxId>,
    pub(crate) col_7a_shipment_sf_ref: Option<String>,
    #[serde(default)]
    pub(crate) is_nma: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RegisterIssuedInvoiceInput {
    pub(crate) invoice_kind: RuVatInvoiceKind,
    pub(crate) number: String,
    pub(crate) invoice_date: Option<BusinessDate>,
    #[serde(default)]
    pub(crate) correction_no: i32,
    pub(crate) correction_date: Option<BusinessDate>,
    pub(crate) orig_vat_invoice_id: Option<TaxId>,
    pub(crate) counterparty_id: PartyId,
    pub(crate) ip_ogrnip: Option<String>,
    pub(crate) ip_ogrnip_date: Option<BusinessDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RecordSalesBookCommand {
    pub(crate) filing_unit_id: TaxId,
    pub(crate) source_doc_id: DocumentId,
    pub(crate) reporting_period: Option<String>,
    pub(crate) issue_invoice: Option<RegisterIssuedInvoiceInput>,
    pub(crate) vat_period: String,
    pub(crate) sheet_kind: RuVatSheetKind,
    #[serde(default)]
    pub(crate) supplement_no: i32,
    pub(crate) kvo_code: String,
    pub(crate) buyer_party_id: Option<PartyId>,
    pub(crate) allocation_key: Option<String>,
    pub(crate) corrects_row_id: Option<TaxId>,
}

/// Authoritative committed tax event facts derived inside the active posting transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedTaxSource {
    /// Committed `tax_event.id`.
    pub tax_event_id: TaxId,
    /// Primary document pinned by the event, including for later invoice deductions.
    pub source_doc_id: DocumentId,
    /// Authoritative `tax_event.filing_unit_id`.
    pub filing_unit_id: TaxId,
    /// Document economic / tax-point date.
    pub economic_date: BusinessDate,
    /// Committed reporting period.
    pub reporting_period: String,
    /// Net amount excluding VAT.
    pub net: Money,
    /// Computed VAT amount.
    pub vat: Money,
    /// Functional valuation of the committed document basis.
    pub reporting_basis: Money,
    /// Sum of the reporting-currency tax legs from the committed quote.
    pub reporting_vat: Money,
    /// Signed rule's allocation rounding; absent for exempt documents without legs.
    pub rounding: Option<RoundingMode>,
    /// Gross amount (`net + vat`).
    pub gross: Money,
    /// Normalized VAT rate code derived from committed `tax_rule`.
    pub vat_rate_code: String,
}

/// Single balanced statutory VAT GL leg posted inside the active transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VatGlLeg {
    /// Statutory RSBU debit account code.
    pub debit_account: String,
    /// Statutory RSBU credit account code.
    pub credit_account: String,
    /// Transaction-currency amount (`> 0`).
    pub amount: Money,
    /// Functional amount pinned by the tax event or its settlement allocation.
    pub base_amount: Money,
    /// Optional party subkonto slot.
    pub party_id: Option<PartyId>,
    /// Optional contract subkonto slot.
    pub contract_id: Option<PrefixedUlid>,
}

/// Request to post and seal balanced RSBU + MGMT VAT journal entry inside the active TX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VatGlPosting {
    /// Source primary document ID.
    pub document_id: DocumentId,
    /// Economic / posting date.
    pub economic_date: BusinessDate,
    /// VAT period (`YYYY-Qn`).
    pub vat_period: String,
    /// VAT sheet kind (`main` or `additional_sheet`).
    pub vat_sheet_kind: RuVatSheetKind,
    /// Ordered balanced RSBU legs.
    pub legs: Vec<VatGlLeg>,
    /// Audit description.
    pub description: String,
}

/// Verified pinned settlement allocation amounts for FX or settlement-linked advance clearing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedSettlementClear {
    /// Immutable settlement leg consumed by this purchase-book deduction.
    pub leg_id: PrefixedUlid,
    /// Existing sealed statutory deduction entry.
    pub entry_id: JournalEntryId,
    /// Advance VAT amount cleared in the advance currency.
    pub advance_vat: Money,
    /// VAT amount in the functional currency of the sealed deduction.
    pub functional_vat: Money,
    /// Gross allocation in the open-item currency.
    pub gross: Money,
    /// Gross allocation in functional currency.
    pub functional_gross: Money,
}

/// Extended transaction-bound port shared by PG 19 and SQLite3MC adapters for RU VAT commands.
#[expect(
    async_fn_in_trait,
    reason = "Workspace transaction-bound repository port"
)]
pub trait RuVatDispatchPort:
    RuVatRepository
    + crate::engines::vat::settlement_pins::VatSettlementPort
    + super::gross_clearing::GrossSettlementPort
{
    /// Reserve the exact acquiring fees underlying a received consolidated invoice.
    async fn bind_fee_batches(
        &mut self,
        invoice: &RuVatInvoice,
        source: &CommittedTaxSource,
        batches: &[aifina_core::PaymentId],
    ) -> Result<(), ProblemDetails>;
    /// Require the verified electronic original for indexed primary purchases.
    async fn require_purchase_original(
        &mut self,
        doc: &DocumentId,
        seller: &PartyId,
        number: &str,
        accepted: BusinessDate,
    ) -> Result<(), ProblemDetails>;
    /// Ordered RNPT codes and net amounts of traced shipment lines.
    async fn shipment_traces(
        &mut self,
        doc: &DocumentId,
    ) -> Result<Vec<(String, Money)>, ProblemDetails>;
    /// Stored capital purchase class for this invoice source, when commissioned.
    async fn asset_purchase_class(
        &mut self,
        doc: &DocumentId,
    ) -> Result<Option<String>, ProblemDetails>;
    /// Loads the active signed `pack.ru.vat.2026` configuration installed in this organization.
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails>;
    /// Commits `tax_event` + `tax_ledger_entry` inside the current TX and returns derived amounts.
    async fn commit_tax_event(
        &mut self,
        fu: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        idem: &str,
        now_ms: i64,
    ) -> Result<CommittedTaxSource, ProblemDetails>;
    /// Posts and seals a balanced statutory VAT journal entry inside the current TX.
    async fn post_vat_gl_entry(
        &mut self,
        post: &VatGlPosting,
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails>;
    /// Loads an invoice with its original document and immutable committed tax valuation.
    async fn load_invoice_with_meta(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<(RuVatInvoice, CommittedTaxSource)>, ProblemDetails>;
    /// Loads a `ru_vat_advance_ledger` row without mutating it.
    async fn load_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatAdvanceLedgerRow>, ProblemDetails>;
    /// Inserts the initial `ru_vat_deduction_cap` row for a newly registered received invoice.
    async fn init_deduction_cap(&mut self, cap: &RuVatDeductionCap) -> Result<(), ProblemDetails>;
    /// Loads a `ru_vat_deduction_cap` by incoming VAT invoice ID.
    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails>;
    /// Reads the actual reporting VAT of the locked invoice's prior sealed deductions.
    async fn sealed_deductions(
        &mut self,
        cap: &RuVatDeductionCap,
        source: &CommittedTaxSource,
    ) -> Result<Money, ProblemDetails>;
    /// Atomically decrements `ru_vat_advance_ledger.open_vat_minor` enforcing party and currency equality.
    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        expected_party_id: &PartyId,
        clear_vat: Money,
        updated_at_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails>;
}
