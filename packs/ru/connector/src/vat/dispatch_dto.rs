//! Typed CQRS command/receipt DTOs and transaction-bound dispatch port for RU VAT 2026 books.

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, JournalEntryId, Money, PartyId, ProblemDetails, TaxId};
use serde::{Deserialize, Serialize};

use crate::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoiceKind,
    RuVatPackConfig, RuVatRepository, RuVatSheetKind,
};
use crate::vat::vat_books_1137_service::DeductionOriginKind;

/// Wire enum mirroring [`DeductionOriginKind`] for purchase book deduction claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WireDeductionOriginKind {
    /// Standard purchase of goods/services (3-year carryover allowed).
    StandardPurchase,
    /// Fixed or intangible asset (`19.01`/`19.02`, full carryover only, NO partial split).
    FixedOrIntangibleAsset,
    /// Advance VAT (`76.АВ`/`76.ВА`) — carryover forbidden.
    AdvanceVat76,
    /// Tax agent VAT (`76.НА`) — carryover forbidden.
    TaxAgent76Na,
    /// UKD decrease adjustment — carryover forbidden.
    UkdAdjustment,
}

impl From<WireDeductionOriginKind> for DeductionOriginKind {
    fn from(value: WireDeductionOriginKind) -> Self {
        match value {
            WireDeductionOriginKind::StandardPurchase => Self::StandardPurchase,
            WireDeductionOriginKind::FixedOrIntangibleAsset => Self::FixedOrIntangibleAsset,
            WireDeductionOriginKind::AdvanceVat76 => Self::AdvanceVat76,
            WireDeductionOriginKind::TaxAgent76Na => Self::TaxAgent76Na,
            WireDeductionOriginKind::UkdAdjustment => Self::UkdAdjustment,
        }
    }
}

/// Command `ru.vat.advance.open`: issues `ADVANCE_ASCHF` or `RATE_TOPUP_KSF` and opens `76.AV` ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAdvanceVatCommand {
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Linked immutable `tax_event.id` in the same org & filing unit.
    pub tax_event_id: TaxId,
    /// Buyer party ID.
    pub buyer_party_id: PartyId,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Invoice kind (`ADVANCE_ASCHF` or `RATE_TOPUP_KSF`).
    pub invoice_kind: RuVatInvoiceKind,
    /// Invoice number.
    pub number: String,
    /// Invoice date (`YYYY-MM-DD`).
    pub invoice_date: BusinessDate,
    /// Original advance SF ID (required for `RATE_TOPUP_KSF`).
    #[serde(default)]
    pub orig_vat_invoice_id: Option<TaxId>,
    /// Gross advance amount.
    pub gross: Money,
    /// Advance VAT amount.
    pub vat: Money,
    /// Normalized VAT rate code (`22/122`, `20/120`, `22`, etc.).
    pub vat_rate_code: String,
    /// KVO code validated against signed `.atcp`.
    pub kvo_code: String,
    /// Optional idempotent allocation key (`__DIRECT__` when omitted).
    #[serde(default)]
    pub allocation_key: Option<String>,
    /// Optional IP OGRNIP (`PP No. 26`).
    #[serde(default)]
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date (`PP No. 26`).
    #[serde(default)]
    pub ip_ogrnip_date: Option<BusinessDate>,
}

/// Receipt for `ru.vat.advance.open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAdvanceVatReceipt {
    /// Primary aggregate ID (`ru_vat_invoice.id`).
    pub aggregate_id: TaxId,
    /// Issued advance invoice ID.
    pub invoice_id: TaxId,
    /// Registered sales book row ID.
    pub sales_book_row_id: TaxId,
    /// Registered advance VAT ledger row ID.
    pub advance_ledger_id: TaxId,
    /// Quarter key (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Advance VAT amount.
    pub vat: Money,
    /// Open remaining advance VAT balance.
    pub open_vat: Money,
}

/// Single advance invoice cleared against a shipment in `ru.vat.advance.clear`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClearAdvanceItem {
    /// Advance invoice ID (`ADVANCE_ASCHF` or `RATE_TOPUP_KSF`) in `ru_vat_invoice`.
    pub advance_invoice_id: TaxId,
    /// VAT amount cleared from this advance (`> 0`).
    pub clear_vat: Money,
}

/// Command `ru.vat.advance.clear`: issues `SHIPMENT_UPD1` with line `5b`, sales `col_11a`, purchase `col_7a`, and clears `76.AV`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClearAdvanceVatCommand {
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Linked immutable `tax_event.id`.
    pub tax_event_id: TaxId,
    /// Buyer party ID.
    pub buyer_party_id: PartyId,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Shipment SF / UPD number.
    pub shipment_sf_no: String,
    /// Shipment SF date.
    pub shipment_sf_date: BusinessDate,
    /// Shipment gross amount.
    pub shipment_gross: Money,
    /// Shipment VAT amount.
    pub shipment_vat: Money,
    /// Normalized shipment VAT rate code.
    pub shipment_vat_rate_code: String,
    /// Sales book KVO from `.atcp` (e.g. `01`).
    pub sales_kvo: String,
    /// Seller advance deduction KVO from `.atcp` (e.g. `22`).
    pub advance_deduction_kvo: String,
    /// Non-empty list of advance invoices cleared against this shipment.
    pub cleared_advances: Vec<ClearAdvanceItem>,
    /// Optional idempotent allocation key.
    #[serde(default)]
    pub allocation_key: Option<String>,
    /// Optional IP OGRNIP.
    #[serde(default)]
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date.
    #[serde(default)]
    pub ip_ogrnip_date: Option<BusinessDate>,
}

/// Receipt for `ru.vat.advance.clear`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearAdvanceVatReceipt {
    /// Primary aggregate ID (`shipment_invoice.id`).
    pub aggregate_id: TaxId,
    /// Issued shipment invoice ID.
    pub shipment_invoice_id: TaxId,
    /// Sales book row ID (`KVO 01`).
    pub sales_book_row_id: TaxId,
    /// Purchase book row ID (`KVO 22`, `col_7a`).
    pub purchase_book_row_id: TaxId,
    /// Canonical RFC 8785 JCS line `5b` payload.
    pub line_5b_advance_sf_jcs: String,
    /// Formatted `col_11a` string.
    pub col_11a_advance_sf_line5b: Option<String>,
    /// Formatted `col_7a` shipment SF reference.
    pub col_7a_shipment_sf_ref: Option<String>,
    /// Total advance VAT deducted.
    pub advance_deducted_vat: Money,
    /// Remaining open advance VAT balances per cleared invoice ID.
    pub remaining_open_vats: Vec<(TaxId, Money)>,
}

/// Payload for registering a new incoming `RECEIVED` VAT invoice inside `ru.vat.purchase_book.claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterReceivedInvoiceInput {
    /// Linked immutable `tax_event.id`.
    pub tax_event_id: TaxId,
    /// Invoice kind.
    pub invoice_kind: RuVatInvoiceKind,
    /// Incoming invoice number.
    pub number: String,
    /// Incoming invoice date.
    pub invoice_date: BusinessDate,
    /// Optional original invoice ID (for KSF/ISF/UKD).
    #[serde(default)]
    pub orig_vat_invoice_id: Option<TaxId>,
    /// Optional archival tax point date override.
    #[serde(default)]
    pub tax_point_date_override: Option<BusinessDate>,
    /// Seller party ID.
    pub seller_party_id: PartyId,
    /// Optional IP OGRNIP.
    #[serde(default)]
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date.
    #[serde(default)]
    pub ip_ogrnip_date: Option<BusinessDate>,
    /// Net amount excluding VAT.
    pub net: Money,
    /// Incoming VAT amount.
    pub vat: Money,
    /// Gross amount (`net + vat == gross`).
    pub gross: Money,
    /// True for fixed/intangible assets (`19.01`/`19.02`) forbidding partial split deductions.
    #[serde(default)]
    pub no_partial_split: bool,
}

/// Command `ru.vat.purchase_book.claim`: evaluates 4-date cutoff & 3-year cap and inserts a purchase book row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimPurchaseBookCommand {
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Existing incoming VAT invoice ID (`None` if registering via `new_invoice`).
    #[serde(default)]
    pub vat_invoice_id: Option<TaxId>,
    /// New incoming invoice details (required when `vat_invoice_id` is `None`).
    #[serde(default)]
    pub new_invoice: Option<RegisterReceivedInvoiceInput>,
    /// Deduction origin kind.
    pub origin_kind: WireDeductionOriginKind,
    /// Legal title transfer date.
    pub title_transfer_date: BusinessDate,
    /// Physical receipt & acceptance date.
    pub physical_receipt_date: BusinessDate,
    /// SF receipt timestamp (Unix ms).
    pub sf_received_at_ms: i64,
    /// Organization timezone offset from UTC in minutes.
    pub org_tz_offset_minutes: i32,
    /// Optional buyer consent timestamp (mandatory for seller UKD decrease).
    #[serde(default)]
    pub buyer_consent_at_ms: Option<i64>,
    /// True for seller UKD decrease.
    #[serde(default)]
    pub is_ukd_decrease: bool,
    /// Target quarter (`YYYY-Q1..Q4`).
    pub target_vat_period: String,
    /// Target sheet (`main` or `additional_sheet`).
    pub target_sheet_kind: RuVatSheetKind,
    /// Claim date checked against 3-year window.
    pub claim_date: BusinessDate,
    /// Claimed VAT deduction (`> 0`).
    pub claim_vat: Money,
    /// Normalized VAT rate code (`22`, `20`, `10`, etc.).
    pub vat_rate_code: String,
    /// KVO code from `.atcp`.
    pub kvo_code: String,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Optional idempotent allocation key.
    #[serde(default)]
    pub allocation_key: Option<String>,
    /// Optional original purchase book row ID corrected by this row.
    #[serde(default)]
    pub corrects_row_id: Option<TaxId>,
    /// Optional `col_7a` shipment SF reference.
    #[serde(default)]
    pub col_7a_shipment_sf_ref: Option<String>,
}

/// Receipt for `ru.vat.purchase_book.claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimPurchaseBookReceipt {
    /// Primary aggregate ID (`purchase_book_row_id`).
    pub aggregate_id: TaxId,
    /// Inserted purchase book row ID.
    pub purchase_book_row_id: TaxId,
    /// Linked incoming VAT invoice ID.
    pub vat_invoice_id: TaxId,
    /// Resolved quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Resolved sheet kind.
    pub sheet_kind: RuVatSheetKind,
    /// Supplement number (`0` for main, `>= 1` for additional sheet).
    pub supplement_no: i32,
    /// Claimed deduction amount.
    pub claimed_vat: Money,
    /// Updated cumulative deducted VAT.
    pub cum_deducted: Money,
    /// Original incoming invoice VAT ceiling.
    pub orig_vat: Money,
}

/// Optional issued invoice payload inside `ru.vat.sales_book.record` (`None` allowed for B2C retail `KVO 26`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterIssuedInvoiceInput {
    /// Linked immutable `tax_event.id`.
    pub tax_event_id: TaxId,
    /// Invoice kind (`SHIPMENT_UPD1`, `UKD_502`, `KSF`, `ISF`, `TAX_AGENT_161`).
    pub invoice_kind: RuVatInvoiceKind,
    /// Invoice number.
    pub number: String,
    /// Invoice date.
    pub invoice_date: BusinessDate,
    /// Correction sequence (`0` for original).
    #[serde(default)]
    pub correction_no: i32,
    /// Optional correction date.
    #[serde(default)]
    pub correction_date: Option<BusinessDate>,
    /// Optional original invoice ID.
    #[serde(default)]
    pub orig_vat_invoice_id: Option<TaxId>,
    /// Optional archival shipment date override for pre-2026 UKD/returns.
    #[serde(default)]
    pub tax_point_date_override: Option<BusinessDate>,
    /// Counterparty party ID.
    pub counterparty_id: PartyId,
    /// Optional IP OGRNIP.
    #[serde(default)]
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date.
    #[serde(default)]
    pub ip_ogrnip_date: Option<BusinessDate>,
}

/// Command `ru.vat.sales_book.record`: records sales book line (B2B, UKD `14a/17a`, tax agent, or B2C `KVO 26`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordSalesBookCommand {
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Optional issued invoice registration (`None` allowed for B2C retail `KVO 26`).
    #[serde(default)]
    pub issue_invoice: Option<RegisterIssuedInvoiceInput>,
    /// Quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Target sheet (`main` or `additional_sheet`).
    pub sheet_kind: RuVatSheetKind,
    /// Supplement number (`0` for main, `>= 1` for additional sheet).
    #[serde(default)]
    pub supplement_no: i32,
    /// KVO code from `.atcp`.
    pub kvo_code: String,
    /// Optional buyer party ID (`None` allowed for B2C retail).
    #[serde(default)]
    pub buyer_party_id: Option<PartyId>,
    /// Gross sales amount.
    pub sales_gross: Money,
    /// Taxable base amount.
    pub base: Money,
    /// VAT amount.
    pub vat: Money,
    /// Normalized VAT rate code (`22`, `20`, `10`, `7`, `5`, `0`, `WITHOUT_VAT`, etc.).
    pub vat_rate_code: String,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Optional idempotent allocation key.
    #[serde(default)]
    pub allocation_key: Option<String>,
    /// Optional corrected original row ID.
    #[serde(default)]
    pub corrects_row_id: Option<TaxId>,
}

/// Receipt for `ru.vat.sales_book.record`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSalesBookReceipt {
    /// Primary aggregate ID (`sales_book_row_id`).
    pub aggregate_id: TaxId,
    /// Inserted sales book row ID.
    pub sales_book_row_id: TaxId,
    /// Optional issued VAT invoice ID (`None` for B2C `KVO 26`).
    pub vat_invoice_id: Option<TaxId>,
    /// Quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Sheet kind.
    pub sheet_kind: RuVatSheetKind,
    /// Supplement number.
    pub supplement_no: i32,
    /// Sales gross amount.
    pub sales_gross: Money,
    /// VAT amount.
    pub vat: Money,
}

/// Extended transaction-bound port shared by PG 19 and SQLite3MC adapters for RU VAT commands.
#[expect(
    async_fn_in_trait,
    reason = "Workspace transaction-bound repository port"
)]
pub trait RuVatDispatchPort: RuVatRepository {
    /// Loads the active signed `pack.ru.vat.2026` configuration installed in this organization.
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails>;
    /// Inserts the initial `ru_vat_deduction_cap` row for a newly registered received invoice.
    async fn init_deduction_cap(&mut self, cap: &RuVatDeductionCap) -> Result<(), ProblemDetails>;
    /// Loads a `ru_vat_deduction_cap` by incoming VAT invoice ID.
    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails>;
    /// Atomically decrements `ru_vat_advance_ledger.open_vat_minor` under row lock / conditional UPDATE.
    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        clear_minor: i64,
        updated_at_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails>;
}
