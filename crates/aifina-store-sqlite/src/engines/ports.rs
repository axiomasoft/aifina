//! Pure typed records and outbound storage port for RU VAT 2026 operational books (`PP No. 26`).

#![forbid(unsafe_code)]

pub use crate::engines::regimes::{AusnOutboxRelayStore, LoadedRegimesPack, RuRegimesDriver};

use aifina_core::{
    BusinessDate, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails,
    RoundingMode, TaxId,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_tax::domain::quote::Rule;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Signed Art. 170 scale & threshold parameters from `.atcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Art170CatalogConfig {
    /// De-minimis barrier expressed in `ppm_scale` units.
    pub barrier_ppm: i64,
    /// PPM denominator scale.
    pub ppm_scale: i64,
    /// Deductible share scale (`10^9`).
    pub share_nano_scale: i64,
    /// Explicit statutory rounding mode.
    pub rounding_mode: RoundingMode,
}

/// Signed statutory cutoff and deduction limits from `.atcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatutoryLimitsConfig {
    /// Statutory deduction carryover window in years (Art. 172 p. 1.1).
    pub deduction_window_years: i32,
    /// Statutory receipt cutoff day of next month (Rule of 25th).
    pub rule_25th_cutoff_day: i8,
    /// Maximum Section 3 whole-ruble rounding residual in minor units (Art. 52 p. 6).
    pub section3_ruble_rounding_max_minor: i64,
}

/// KVO operation catalog item from `.atcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KvoCatalogEntry {
    /// Human-readable operation description.
    pub title: String,
    /// Applicable book (`SALES`, `PURCHASE`, or `BOTH`).
    pub book: String,
}

/// KKT FFD 1.2 tag `1199` rate catalog entry from `.atcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kkt1199Entry {
    /// Tag `1199` numeric code.
    pub code: i64,
    /// Normalized VAT rate code (`22`, `22/122`, etc.).
    pub vat_rate_code: String,
    /// Rational rate numerator.
    pub rate_num: i64,
    /// Rational rate denominator (`> 0`).
    pub rate_den: i64,
}

/// Complete validated RU VAT `.atcp` pack configuration.
#[derive(Debug, Clone)]
pub struct RuVatPackConfig {
    /// Signed rational tax rules validated via `aifina-tax`.
    pub rules: Vec<Rule>,
    /// Signed CoA role-to-code mapping.
    pub coa_profile: BTreeMap<String, String>,
    /// Signed KVO operation catalog.
    pub kvo: BTreeMap<String, KvoCatalogEntry>,
    /// Signed KKT FFD 1.2 tag `1199` catalog.
    pub kkt_1199: Vec<Kkt1199Entry>,
    /// Signed Art. 170 5% parameters.
    pub art170: Art170CatalogConfig,
    /// Signed deduction cutoff & Section 3 limits.
    pub statutory_limits: StatutoryLimitsConfig,
}

/// VAT invoice direction (`ISSUED` vs `RECEIVED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuVatInvoiceDirection {
    /// Issued by this organization.
    Issued,
    /// Received from a supplier / seller.
    Received,
}

/// VAT invoice document kind (`PP No. 26` + transition `RATE_TOPUP_KSF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuVatInvoiceKind {
    /// Shipment SF / UPD 5.03 status 1.
    ShipmentUpd1,
    /// Advance SF (`АСЧФ`).
    AdvanceAschf,
    /// Transition rate-difference topup KSF (`RATE_TOPUP_KSF`).
    RateTopupKsf,
    /// Universal corrective document 5.02.
    Ukd502,
    /// Corrective invoice (`КСФ`).
    Ksf,
    /// Amended invoice (`ИСФ`).
    Isf,
    /// Tax agent invoice (Art. 161 / 174.2).
    TaxAgent161,
}

/// Canonical entry in `ru_vat_invoice.line_5b_advance_sf_jcs` (`PP No. 26` line 5b).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvanceSfLink {
    /// Advance SF / rate-topup KSF date (`YYYY-MM-DD`).
    pub advance_sf_date: BusinessDate,
    /// Advance SF / rate-topup KSF number.
    pub advance_sf_no: String,
}

/// Book sheet kind (`main` vs `additional_sheet`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuVatSheetKind {
    /// Main quarterly sheet.
    Main,
    /// Additional sheet (supplement >= 1).
    AdditionalSheet,
}

/// Advance VAT sub-ledger side (`RECEIVED_76AV` vs `ISSUED_76VA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuVatAdvanceLedgerKind {
    /// Customer advance received (`76.АВ`).
    #[serde(rename = "RECEIVED_76AV")]
    Received76Av,
    /// Supplier advance issued (`76.ВА`).
    #[serde(rename = "ISSUED_76VA")]
    Issued76Va,
}

/// Operational VAT invoice record (`ru_vat_invoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatInvoice {
    /// Invoice ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Linked immutable `tax_event` ID in the same organization.
    pub tax_event_id: TaxId,
    /// Direction (`ISSUED` or `RECEIVED`).
    pub direction: RuVatInvoiceDirection,
    /// Invoice document kind.
    pub invoice_kind: RuVatInvoiceKind,
    /// Invoice number.
    pub number: String,
    /// Invoice date.
    pub invoice_date: BusinessDate,
    /// Correction sequence (`0` for original).
    pub correction_no: i32,
    /// Optional correction date.
    pub correction_date: Option<BusinessDate>,
    /// Original invoice ID for KSF/ISF/UKD.
    pub orig_vat_invoice_id: Option<TaxId>,
    /// Archival shipment date override for pre-change UKD/return.
    pub tax_point_date_override: Option<BusinessDate>,
    /// Counterparty party ID.
    pub counterparty_id: PartyId,
    /// Individual entrepreneur OGRNIP (`PP No. 26`).
    pub ip_ogrnip: Option<String>,
    /// Individual entrepreneur OGRNIP date (`PP No. 26`).
    pub ip_ogrnip_date: Option<BusinessDate>,
    /// Canonical RFC 8785 JCS payment docs array (`line 5`).
    pub line_5_payment_docs_jcs: String,
    /// Canonical RFC 8785 JCS shipping docs array (`line 5a`).
    pub line_5a_shipping_docs_jcs: String,
    /// Canonical RFC 8785 JCS advance SF array (`line 5b`, `[]` if none).
    pub line_5b_advance_sf_jcs: String,
    /// Net amount excluding VAT.
    pub net: Money,
    /// VAT amount.
    pub vat: Money,
    /// Gross amount (`net + vat == gross`).
    pub gross: Money,
    /// True for fixed/intangible assets (`19.01`/`19.02`) banning partial split deductions.
    pub no_partial_split: bool,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Purchase book line (`ru_vat_purchase_book`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatPurchaseBookRow {
    /// Row ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Sheet kind (`main` or `additional_sheet`).
    pub sheet_kind: RuVatSheetKind,
    /// Supplement number (`0` for main, `>= 1` for additional sheet).
    pub supplement_no: i32,
    /// Operation code from `.atcp`.
    pub kvo_code: String,
    /// Linked VAT invoice ID.
    pub vat_invoice_id: TaxId,
    /// Column `7а` (`PP No. 26`): shipment invoice reference on seller advance deduction (KVO `22`).
    pub col_7a_shipment_sf_ref: Option<String>,
    /// Seller party ID.
    pub seller_party_id: PartyId,
    /// Date accepted on account / deduction date.
    pub accepted_on_date: BusinessDate,
    /// Gross purchase amount.
    pub purchase_gross: Money,
    /// Deductible VAT amount.
    pub deductible_vat: Money,
    /// Traceable goods RNPT JCS array (`[]` if none).
    pub rnpt_trace_jcs: String,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Idempotent allocation key (`__DIRECT__` or settlement leg ULID).
    pub allocation_key: String,
    /// Optional corrected original row ID.
    pub corrects_row_id: Option<TaxId>,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Sales book line (`ru_vat_sales_book`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatSalesBookRow {
    /// Row ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Quarter (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Sheet kind (`main` or `additional_sheet`).
    pub sheet_kind: RuVatSheetKind,
    /// Supplement number.
    pub supplement_no: i32,
    /// Operation code from `.atcp`.
    pub kvo_code: String,
    /// Optional VAT invoice ID (`None` allowed for B2C retail KVO `26`).
    pub vat_invoice_id: Option<TaxId>,
    /// Column `11а` (`PP No. 26`): advance SF references from line `5б`.
    pub col_11a_advance_sf_line5b: Option<String>,
    /// Optional buyer party ID (`None` allowed for B2C retail).
    pub buyer_party_id: Option<PartyId>,
    /// Gross sales amount.
    pub sales_gross: Money,
    /// Aggregate base at 22%.
    pub base_22: Money,
    /// Aggregate VAT at 22%.
    pub vat_22: Money,
    /// Aggregate base at 10%.
    pub base_10: Money,
    /// Aggregate VAT at 10%.
    pub vat_10: Money,
    /// Aggregate base at 7%.
    pub base_7: Money,
    /// Aggregate VAT at 7%.
    pub vat_7: Money,
    /// Aggregate base at 5%.
    pub base_5: Money,
    /// Aggregate VAT at 5%.
    pub vat_5: Money,
    /// Aggregate base at 0%.
    pub base_0: Money,
    /// Column `14а` (`PP No. 26`): pre-2026 20% base restoration.
    pub col_14a_pre2026_base: Money,
    /// Column `17а` (`PP No. 26`): pre-2026 20% VAT restoration.
    pub col_17a_pre2026_vat20: Money,
    /// Traceable goods cost.
    pub rnpt_trace_cost: Money,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Idempotent allocation key.
    pub allocation_key: String,
    /// Optional corrected original row ID.
    pub corrects_row_id: Option<TaxId>,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Explicit per-rate breakdown attached to a sales or purchase book row (`ru_vat_book_line_rate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatBookLineRate {
    /// Row ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Book discriminator (`SALES` or `PURCHASE`).
    pub book_kind: String,
    /// Parent book row ID.
    pub book_row_id: TaxId,
    /// Explicit rate code (`22`, `22/122`, `20`, `20/120`, `10`, `10/110`, `7`, `7/107`, `5`, `5/105`, `0`, `WITHOUT_VAT`).
    pub vat_rate_code: String,
    /// Taxable base for this rate.
    pub base: Money,
    /// VAT amount for this rate.
    pub vat: Money,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Cumulative 3-year deduction ceiling record (`ru_vat_deduction_cap`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatDeductionCap {
    /// Cap record ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Incoming VAT invoice ID.
    pub vat_invoice_id: TaxId,
    /// Original incoming VAT ceiling.
    pub orig_vat: Money,
    /// Cumulative claimed deduction (`0..=orig_vat`).
    pub cum_deducted: Money,
    /// 3-year expiry date (inclusive).
    pub window_expires_on: BusinessDate,
    /// True for OS/NMA forbidding partial split deductions.
    pub no_partial_split: bool,
    /// Last update timestamp (Unix ms).
    pub updated_at_ms: i64,
}

/// Open advance VAT ledger balance (`ru_vat_advance_ledger`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatAdvanceLedgerRow {
    /// Ledger ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Side (`RECEIVED_76AV` or `ISSUED_76VA`).
    pub ledger_kind: RuVatAdvanceLedgerKind,
    /// Linked advance invoice (`ADVANCE_ASCHF` or `RATE_TOPUP_KSF`).
    pub vat_invoice_id: TaxId,
    /// Linked settlement open item ID.
    pub open_item_id: Option<PrefixedUlid>,
    /// Counterparty party ID.
    pub party_id: PartyId,
    /// Original advance VAT.
    pub orig_vat: Money,
    /// Remaining open advance VAT (`0..=orig_vat`).
    pub open_vat: Money,
    /// Last update timestamp (Unix ms).
    pub updated_at_ms: i64,
}

/// Quarterly Art. 170 5% proportion snapshot (`ru_vat_separate_prop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuVatSeparatePropRow {
    /// Snapshot ULID (`tax_...`).
    pub id: TaxId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Quarter key (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Linked Stage 6V `tax_vat_170_proportion_snap` ID.
    pub stage_6v_snap_id: Option<PrefixedUlid>,
    /// Total quarterly expenses ex-VAT.
    pub exp_total: Money,
    /// Exempt quarterly expenses ex-VAT.
    pub exp_exempt: Money,
    /// Display exempt expense share in ppm (`0..=1_000_000`).
    pub ratio_exempt_ppm: i64,
    /// Exact cross-multiplied 5% barrier outcome.
    pub is_within_5pct_barrier: bool,
    /// Deductible share in `10^9` units.
    pub deductible_share_nano: i64,
    /// Total account-19 pool.
    pub pool_19_total: Money,
    /// Total VAT deducted (`68.02`).
    pub vat_deducted: Money,
    /// Total VAT routed to cost/asset value (BU and NU synced).
    pub vat_to_cost: Money,
    /// Linked cost adjustment journal entry ID.
    pub adjustment_entry_id: Option<JournalEntryId>,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Narrow transaction-bound persistence port implemented in PG 19 and SQLite stores (Slice b).
#[expect(
    async_fn_in_trait,
    reason = "Workspace transaction-bound repository port"
)]
pub trait RuVatRepository {
    /// Inserts an immutable `ru_vat_invoice`.
    async fn insert_invoice(&mut self, r: &RuVatInvoice) -> Result<(), ProblemDetails>;
    /// Loads a `ru_vat_invoice` by ID in the current org scope.
    async fn load_invoice(&mut self, id: &TaxId) -> Result<Option<RuVatInvoice>, ProblemDetails>;
    /// Inserts an immutable `ru_vat_purchase_book` row.
    async fn insert_purchase_book_row(
        &mut self,
        r: &RuVatPurchaseBookRow,
    ) -> Result<(), ProblemDetails>;
    /// Inserts an immutable `ru_vat_sales_book` row.
    async fn insert_sales_book_row(&mut self, r: &RuVatSalesBookRow) -> Result<(), ProblemDetails>;
    /// Inserts explicit `ru_vat_book_line_rate` rows.
    async fn insert_book_line_rates(
        &mut self,
        rs: &[RuVatBookLineRate],
    ) -> Result<(), ProblemDetails>;
    /// Atomically checks & increments `ru_vat_deduction_cap` under row lock / conditional UPDATE.
    async fn claim_deduction_cap(
        &mut self,
        inv_id: &TaxId,
        claim_minor: i64,
        updated_at_ms: i64,
    ) -> Result<RuVatDeductionCap, ProblemDetails>;
    /// Creates or updates `ru_vat_advance_ledger` open balance transactionally.
    async fn upsert_advance_ledger(
        &mut self,
        r: &RuVatAdvanceLedgerRow,
    ) -> Result<(), ProblemDetails>;
    /// Inserts an immutable `ru_vat_separate_prop` record.
    async fn insert_separate_prop(
        &mut self,
        r: &RuVatSeparatePropRow,
    ) -> Result<(), ProblemDetails>;
    /// Reads the authoritative `tax_period_lock` state for `(org, filing_unit_id, vat_period)`.
    async fn load_vat_period_lock(
        &mut self,
        fu: &TaxId,
        p: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails>;
}
