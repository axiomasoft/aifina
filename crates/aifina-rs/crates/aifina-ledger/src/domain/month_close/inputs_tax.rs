//! Stage 6V VAT 170, Stage 9 PBU 18/02, Stage 0 precheck, payroll summary, and live ledger fact inputs.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid, RationalRate};
use serde::{Deserialize, Serialize};

use super::inputs::CostPoolDiffBucket;
use super::wire_i64;

/// Monthly revenue breakdown (`month: 1..=3`) for Stage 6V Art. 170 p. 4.1 OS/NMA proportion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Vat170MonthlyRevenueInput {
    /// Month ordinal within quarter (`1..=3`).
    pub month: u8,
    /// Taxable revenue excluding VAT.
    #[serde(with = "wire_i64")]
    pub taxable_revenue_minor: i64,
    /// Exempt revenue (Art. 149) excluding VAT.
    #[serde(with = "wire_i64")]
    pub exempt_revenue_minor: i64,
}

/// Account-19 input VAT pool classification for per-object Stage 6V rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Vat170PoolKind {
    /// Directly attributable to taxable operations.
    DirectTaxable,
    /// Directly attributable to exempt operations.
    DirectExempt,
    /// Shared mixed pool subject to barrier/proportion.
    SharedOverhead,
}

/// Per-object persisted input VAT row for Stage 6V (preserving OS/NMA, month, and target accounts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Vat170ObjectItemInput {
    /// Stable entry/document identifier.
    pub entry_id: String,
    /// Input VAT pool classification.
    pub pool: Vat170PoolKind,
    /// Acquisition month within quarter (`1..=3`).
    pub month_in_quarter: u8,
    /// True for fixed assets (`19.01`) or intangible assets (`19.02`).
    #[serde(default)]
    pub is_os_nma: bool,
    /// True specifically for intangible assets (`19.02` vs OS `19.01`).
    #[serde(default)]
    pub is_nma: bool,
    /// Input VAT amount in minor units (`>= 0`).
    #[serde(with = "wire_i64")]
    pub vat_minor: i64,
    /// Optional explicit input VAT account code (resolved from signed profile when omitted).
    #[serde(default)]
    pub input_vat_account: Option<String>,
    /// Optional target cost/capex account code.
    #[serde(default)]
    pub target_cost_account: Option<String>,
}

/// Stage 6V quarterly separate-VAT proportion inputs (`Art. 170`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Vat170Input<Amount = i64> {
    /// Direct taxable-only input VAT.
    pub taxable_only_vat_minor: Amount,
    /// Direct exempt-only input VAT.
    pub exempt_only_vat_minor: Amount,
    /// Shared mixed input VAT pool.
    pub mixed_pool_vat_minor: Amount,
    /// Quarterly taxable revenue.
    pub taxable_revenue_minor: Amount,
    /// Quarterly exempt revenue (Art. 149).
    pub exempt_revenue_minor: Amount,
    /// Direct exempt costs.
    pub direct_exempt_cost_minor: Amount,
    /// Allocated OHR for exempt operations.
    pub allocated_ohr_exempt_minor: Amount,
    /// Total aggregate quarterly costs.
    pub total_aggregate_cost_minor: Amount,
    /// Optional explicit policy basis when revenue is zero.
    #[serde(default)]
    pub zero_revenue_policy_basis: Option<String>,
    /// Optional explicit policy basis when total aggregate quarterly cost is zero.
    #[serde(default)]
    pub zero_cost_policy_basis: Option<String>,
    /// Optional monthly revenue breakdown for OS/NMA acquired in month 1 or 2.
    #[serde(default)]
    pub monthly_revenues: Vec<Vat170MonthlyRevenueInput>,
    /// Optional persisted per-object account-19 input VAT items.
    #[serde(default)]
    pub object_items: Vec<Vat170ObjectItemInput>,
}

/// Balance-sheet nature determining TD sign (`ASSET` vs `LIABILITY`/`CONTRA_ASSET`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BalanceNature {
    /// Asset (`TD = BU - NU`).
    Asset,
    /// Liability (`TD = NU - BU`).
    Liability,
    /// Contra-asset (`TD = NU - BU`).
    ContraAsset,
}

impl BalanceNature {
    /// Canonical SQL literal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asset => "ASSET",
            Self::Liability => "LIABILITY",
            Self::ContraAsset => "CONTRA_ASSET",
        }
    }
    /// Computes signed temporary difference (`> 0` DTL 77, `< 0` DTA 09).
    pub fn signed_td(self, bu: i64, nu: i64) -> Option<i64> {
        match self {
            Self::Asset => bu.checked_sub(nu),
            Self::Liability | Self::ContraAsset => nu.checked_sub(bu),
        }
    }
}

/// PBU 18/02 recognition channel (`Order No. 121n`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pbu18Origin {
    /// P&L channel (`99.02.О`).
    #[serde(rename = "pnl_99", alias = "pnl99")]
    Pnl99,
    /// OCI channel (`83.09`).
    #[serde(rename = "oci_83", alias = "oci83")]
    Oci83,
    /// Direct equity channel (`84.01`/`84.02`).
    #[serde(rename = "equity_84", alias = "equity84")]
    Equity84,
}

impl Pbu18Origin {
    /// Canonical SQL literal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pnl99 => "pnl_99",
            Self::Oci83 => "oci_83",
            Self::Equity84 => "equity_84",
        }
    }
}

/// Per-object Stage 9 balance-sheet valuation input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeferredTaxObjectInput<Amount = i64> {
    /// PBU 18 category.
    pub pbu18_category: String,
    /// Recognition channel.
    pub pbu18_origin: Pbu18Origin,
    /// Object kind (`FA_ASSET`, `PROVISION_96`, `OPEN_ITEM_FX`, ...).
    pub object_kind: String,
    /// Balance nature.
    pub balance_nature: BalanceNature,
    /// Underlying object ULID.
    pub object_ulid: PrefixedUlid,
    /// BU carrying value.
    pub carrying_bu_minor: Amount,
    /// NU carrying value.
    pub carrying_nu_minor: Amount,
    /// Opening TD from prior period.
    pub opening_td_minor: Amount,
    /// Applicable profit tax rate.
    pub rate: RationalRate,
    /// Prior period rate if changed.
    #[serde(default)]
    pub prior_rate: Option<RationalRate>,
    /// Optional source document ULID.
    #[serde(default)]
    pub source_document_id: Option<PrefixedUlid>,
}

/// Prior closing `09`/`77` balance for cumulative delta calculation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriorDeferredTaxBalance<Amount = i64> {
    /// PBU 18 category.
    pub pbu18_category: String,
    /// Channel.
    pub pbu18_origin: Pbu18Origin,
    /// Applicable tax rate.
    pub rate: RationalRate,
    /// Opening `09` balance.
    pub opening_ona_09_minor: Amount,
    /// Opening `77` balance.
    pub opening_ono_77_minor: Amount,
}

/// Stage 0 precheck facts loaded from live ledger & subledgers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(
    serialize = "Amount: Serialize, OptionalAmount: Serialize + Default + PartialEq",
    deserialize = "Amount: Deserialize<'de>, OptionalAmount: Deserialize<'de> + Default"
))]
pub struct PrecheckFacts<Amount = i64, OptionalAmount = i64> {
    /// Accounts violating `disallow_negative_balance`.
    #[serde(default)]
    pub negative_disallowed_balances: BTreeMap<String, Amount>,
    /// Lines missing mandatory subkonto.
    #[serde(default)]
    pub missing_subkonto_lines: Vec<PrefixedUlid>,
    /// Unclosed AR advance overlaps (`62.01`/`62.02`).
    #[serde(default)]
    pub unclosed_ar_advances: BTreeMap<String, Amount>,
    /// Unclosed AP advance overlaps (`60.01`/`60.02`).
    #[serde(default)]
    pub unclosed_ap_advances: BTreeMap<String, Amount>,
    /// Advance VAT balance mismatches (`76.АВ`/`76.ВА`).
    #[serde(default)]
    pub advance_vat_mismatches: BTreeMap<String, Amount>,
    /// Trial balance imbalance.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub trial_balance_imbalance_minor: OptionalAmount,
    /// Bank `51` statement gaps.
    #[serde(default)]
    pub bank_51_gap_refs: Vec<String>,
    /// Current reconciliation or quarantine impediment for MC-21.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subledger_debt: Option<super::precheck::SubledgerDebt>,
    /// Open `FinBridge` quarantines.
    #[serde(default)]
    pub open_finbridge_quarantines: Vec<PrefixedUlid>,
    /// Open `57.01` transfers `(ref, originated_on)`.
    #[serde(default)]
    pub open_transit_5701: Vec<(String, BusinessDate)>,
    /// Non-working calendar dates.
    #[serde(default)]
    pub non_working_dates: Vec<BusinessDate>,
    /// Foreign currencies missing month-end quote.
    #[serde(default)]
    pub missing_fx_quote_currencies: Vec<CurrencyCode>,
    /// Existing objects missing required schedules/rates.
    #[serde(default)]
    pub missing_object_schedules: Vec<String>,
}

impl<Amount, OptionalAmount: Default> Default for PrecheckFacts<Amount, OptionalAmount> {
    fn default() -> Self {
        Self {
            negative_disallowed_balances: BTreeMap::new(),
            missing_subkonto_lines: Vec::new(),
            unclosed_ar_advances: BTreeMap::new(),
            unclosed_ap_advances: BTreeMap::new(),
            advance_vat_mismatches: BTreeMap::new(),
            trial_balance_imbalance_minor: OptionalAmount::default(),
            bank_51_gap_refs: Vec::new(),
            subledger_debt: None,
            open_finbridge_quarantines: Vec::new(),
            open_transit_5701: Vec::new(),
            non_working_dates: Vec::new(),
            missing_fx_quote_currencies: Vec::new(),
            missing_object_schedules: Vec::new(),
        }
    }
}

/// Payroll subledger summary fed into fingerprint and Stage 4.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayrollCloseSummary {
    /// Total YTD labor cost (FOT).
    #[serde(default, with = "wire_i64")]
    pub ytd_fot_minor: i64,
    /// Period payroll gross.
    #[serde(default, with = "wire_i64")]
    pub period_gross_minor: i64,
    /// Canonical SHA-256 digest of period `pay_calc_register`.
    #[serde(default)]
    pub register_version_digest: String,
}

/// Live ledger cost pool balances loaded from `fin_journal_line` right before Stage 5..6.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CostPoolLedgerBalances {
    /// Pool `29.01` net debit BU/NU.
    pub service_29: (i64, i64),
    /// Pool `23.01` net debit BU/NU.
    pub auxiliary_23: (i64, i64),
    /// Pool `25.01` net debit BU/NU.
    pub overhead_25: (i64, i64),
    /// Direct `20.01` net debit BU/NU.
    pub direct_20: (i64, i64),
    /// Admin `26` net debit BU/NU.
    pub admin_26: (i64, i64),
    /// Per-`tax_diff_code` breakdown of `26` lines for preserving `PERM_*`/unclassified tags.
    pub admin_26_diff_buckets: Vec<CostPoolDiffBucket>,
    /// Selling `44.01` net debit BU/NU.
    pub selling_44: (i64, i64),
}

/// Live Stage 7..9 P&L and tax facts aggregated strictly from `fin_journal_line` inside the close TX.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PnlAndTaxLedgerFacts {
    /// Net sales operating result (`90.*` credit - debit) BU.
    pub sales_bu_minor: i64,
    /// Net sales operating result (`90.*` credit - debit) NU.
    pub sales_nu_minor: i64,
    /// Net other result (`91.*` credit - debit) BU.
    pub other_bu_minor: i64,
    /// Net other result (`91.*` credit - debit) NU.
    pub other_nu_minor: i64,
    /// Signed sum of P&L journal lines with `tax_diff_code LIKE 'PERM_%'`.
    pub perm_diff_signed_minor: i64,
    /// Signed sum of P&L journal lines with `tax_diff_code IS NULL` and `base != nu`.
    pub unclassified_bu_nu_pnl_diff_minor: i64,
    /// Prior months (`YYYY-01 .. < period`) YTD NU P&L tax base.
    pub prior_ytd_tax_base_minor: i64,
    /// Prior months (`YYYY-01 .. < period`) YTD posted current profit tax (`99.02.Т`/`99.01.2`).
    pub prior_ytd_current_tax_minor: i64,
    /// Prior-period profit tax adjustment on `pnl_99`.
    pub prior_period_tax_pnl99_minor: i64,
}
