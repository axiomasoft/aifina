//! Typed zero-float input structures loaded transactionally for `MonthCloseDAG` (`Stage 0..11`).

use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, RationalRate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stage 1A asset depreciation or lease interest input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetScheduleInput {
    /// Asset or lease ULID.
    pub object_id: PrefixedUlid,
    /// Kind (`FA_DEPR`, `INTANGIBLE_AMORT`, `LEASE_INTEREST`).
    pub kind: String,
    /// Monthly BU minor units.
    pub bu_minor: i64,
    /// Monthly NU minor units.
    pub nu_minor: i64,
    /// Whether required schedule is configured (false blocks Stage 0).
    pub schedule_present: bool,
}

/// Stage 1B calendar-day prepaid (`97.21`) or deferred revenue (`98.01`) input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepaidDeferredInput {
    /// Schedule item ULID.
    pub item_id: PrefixedUlid,
    /// Kind (`PREPAID_97` or `DEFERRED_REV_98`).
    pub kind: String,
    /// Total BU amount.
    pub total_bu_minor: i64,
    /// Total NU amount.
    pub total_nu_minor: i64,
    /// Prior recognized BU amount.
    pub already_recognized_bu_minor: i64,
    /// Prior recognized NU amount.
    pub already_recognized_nu_minor: i64,
    /// Total schedule calendar days (`> 0`).
    pub total_days: i64,
    /// Cumulative elapsed calendar days.
    pub elapsed_days_cumulative: i64,
}

/// Stage 1C vacation reserve (`96.01`) cumulative target input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationReserveInput {
    /// Target BU reserve.
    pub target_bu_minor: i64,
    /// Target NU reserve.
    pub target_nu_minor: i64,
    /// Current BU reserve.
    pub current_bu_minor: i64,
    /// Current NU reserve.
    pub current_nu_minor: i64,
}

/// Stage 1D inventory AVCO true-up delta (`90.02.1 <-> 41.01`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvcoTrueUpInput {
    /// Signed BU adjustment.
    pub bu_delta_minor: i64,
    /// Signed NU adjustment.
    pub nu_delta_minor: i64,
}

/// Stage 3 doubtful debt reserve input (`63.01`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DoubtfulDebtInput {
    /// Counterparty ULID.
    pub party_id: PrefixedUlid,
    /// Gross overdue AR.
    pub overdue_ar_minor: i64,
    /// Counter-payable to same party (deducted in NU Art. 266).
    pub counter_ap_minor: i64,
    /// BU reserve rate.
    pub bu_rate: RationalRate,
    /// NU statutory reserve rate.
    pub nu_rate: RationalRate,
    /// Current BU reserve.
    pub current_bu_reserve_minor: i64,
    /// Current NU reserve.
    pub current_nu_reserve_minor: i64,
}

/// Stage 4 YTD normative expense input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormativeExpenseInput {
    /// Rule code (`NORMATIVE_4PCT_FOT` or `NORMATIVE_1PCT_REV`).
    pub norm_code: String,
    /// YTD actual BU expense.
    pub ytd_actual_bu_minor: i64,
    /// YTD base (FOT or revenue).
    pub ytd_base_minor: i64,
    /// Statutory cap rate.
    pub cap_rate: RationalRate,
    /// Prior YTD NU admitted amount.
    pub already_admitted_nu_minor: i64,
}

/// Stage 5 cost allocation target bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CostAllocationTarget {
    /// Deterministic order/target key.
    pub target_key: String,
    /// Revenue base weight.
    pub revenue_weight: i64,
    /// Direct labor fallback weight.
    pub direct_labor_weight: i64,
    /// Direct materials fallback weight.
    pub direct_material_weight: i64,
    /// WIP retention share in bps (`0..=10000`).
    #[serde(default)]
    pub wip_retain_bps: i64,
}

/// Stage 5..6 cost closing balances.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CostClosingInput {
    /// Pool `29.01` BU.
    pub service_29_bu_minor: i64,
    /// Pool `29.01` NU.
    pub service_29_nu_minor: i64,
    /// Pool `23.01` BU.
    pub auxiliary_23_bu_minor: i64,
    /// Pool `23.01` NU.
    pub auxiliary_23_nu_minor: i64,
    /// Pool `25.01` BU.
    pub overhead_25_bu_minor: i64,
    /// Pool `25.01` NU.
    pub overhead_25_nu_minor: i64,
    /// Direct `20.01` BU.
    pub direct_20_bu_minor: i64,
    /// Direct `20.01` NU.
    pub direct_20_nu_minor: i64,
    /// Admin `26` BU.
    pub admin_26_bu_minor: i64,
    /// Admin `26` NU.
    pub admin_26_nu_minor: i64,
    /// Selling `44.01` BU.
    pub selling_44_bu_minor: i64,
    /// Selling `44.01` NU.
    pub selling_44_nu_minor: i64,
    /// Unsold inventory for Art. 320 TZR retention.
    pub unsold_inventory_minor: i64,
    /// Sold + unsold merchandise denominator.
    pub total_merchandise_base_minor: i64,
    /// Overhead distribution targets.
    pub targets: Vec<CostAllocationTarget>,
}

/// Stage 6V quarterly separate-VAT proportion inputs (`Art. 170`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Vat170Input {
    /// Direct taxable-only input VAT.
    pub taxable_only_vat_minor: i64,
    /// Direct exempt-only input VAT.
    pub exempt_only_vat_minor: i64,
    /// Shared mixed input VAT pool.
    pub mixed_pool_vat_minor: i64,
    /// Quarterly taxable revenue.
    pub taxable_revenue_minor: i64,
    /// Quarterly exempt revenue (Art. 149).
    pub exempt_revenue_minor: i64,
    /// Direct exempt costs.
    pub direct_exempt_cost_minor: i64,
    /// Allocated OHR for exempt operations.
    pub allocated_ohr_exempt_minor: i64,
    /// Total aggregate quarterly costs.
    pub total_aggregate_cost_minor: i64,
    /// Optional explicit policy basis when revenue is zero.
    #[serde(default)]
    pub zero_revenue_policy_basis: Option<String>,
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
pub struct DeferredTaxObjectInput {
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
    pub carrying_bu_minor: i64,
    /// NU carrying value.
    pub carrying_nu_minor: i64,
    /// Opening TD from prior period.
    pub opening_td_minor: i64,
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
pub struct PriorDeferredTaxBalance {
    /// PBU 18 category.
    pub pbu18_category: String,
    /// Channel.
    pub pbu18_origin: Pbu18Origin,
    /// Applicable tax rate.
    pub rate: RationalRate,
    /// Opening `09` balance.
    pub opening_ona_09_minor: i64,
    /// Opening `77` balance.
    pub opening_ono_77_minor: i64,
}

/// Stage 0 precheck facts loaded from live ledger & subledgers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrecheckFacts {
    /// Accounts violating `disallow_negative_balance`.
    pub negative_disallowed_balances: BTreeMap<String, i64>,
    /// Lines missing mandatory subkonto.
    pub missing_subkonto_lines: Vec<PrefixedUlid>,
    /// Unclosed AR advance overlaps (`62.01`/`62.02`).
    pub unclosed_ar_advances: BTreeMap<String, i64>,
    /// Unclosed AP advance overlaps (`60.01`/`60.02`).
    pub unclosed_ap_advances: BTreeMap<String, i64>,
    /// Advance VAT balance mismatches (`76.АВ`/`76.ВА`).
    pub advance_vat_mismatches: BTreeMap<String, i64>,
    /// Trial balance imbalance.
    pub trial_balance_imbalance_minor: i64,
    /// Bank `51` statement gaps.
    pub bank_51_gap_refs: Vec<String>,
    /// Open `FinBridge` quarantines.
    pub open_finbridge_quarantines: Vec<PrefixedUlid>,
    /// Open `57.01` transfers `(ref, originated_on)`.
    pub open_transit_5701: Vec<(String, BusinessDate)>,
    /// Non-working calendar dates.
    pub non_working_dates: Vec<BusinessDate>,
    /// Foreign currencies missing month-end quote.
    pub missing_fx_quote_currencies: Vec<CurrencyCode>,
    /// Existing objects missing required schedules/rates.
    pub missing_object_schedules: Vec<String>,
}

/// Payroll subledger summary fed into fingerprint and Stage 4.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayrollCloseSummary {
    /// Total YTD labor cost (FOT).
    pub ytd_fot_minor: i64,
    /// Period payroll gross.
    pub period_gross_minor: i64,
    /// Canonical SHA-256 digest of period `pay_calc_register`.
    pub register_version_digest: String,
}

/// Stage 7..11 P&L and year-end summary balances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeriodPnlBalances {
    /// Functional currency.
    #[serde(default = "default_currency")]
    pub currency: CurrencyCode,
    /// Net sales operating result BU.
    pub sales_bu_minor: i64,
    /// Net sales operating result NU.
    pub sales_nu_minor: i64,
    /// Net other result BU.
    pub other_bu_minor: i64,
    /// Net other result NU.
    pub other_nu_minor: i64,
    /// Signed sum of journal `PERM_*` lines.
    pub perm_diff_signed_minor: i64,
    /// Unclassified BU/NU P&L diff (`tax_diff_code IS NULL`).
    pub unclassified_bu_nu_pnl_diff_minor: i64,
    /// Prior YTD tax base.
    pub prior_ytd_tax_base_minor: i64,
    /// Prior YTD posted current profit tax.
    pub prior_ytd_current_tax_minor: i64,
    /// Available Art. 283 loss carryforward.
    pub available_loss_carryforward_minor: i64,
    /// Prior-period profit tax adjustment on `pnl_99`.
    pub prior_period_tax_pnl99_minor: i64,
    /// Year-end subaccount balances (`credit - debit`) for Stage 11.
    pub year_end_subaccount_balances: BTreeMap<String, i64>,
    /// Optional sample money value.
    #[serde(default)]
    pub sample_doc_money: Option<Money>,
}

const fn default_currency() -> CurrencyCode {
    CurrencyCode::RUB
}

impl Default for PeriodPnlBalances {
    fn default() -> Self {
        Self {
            currency: CurrencyCode::RUB,
            sales_bu_minor: 0,
            sales_nu_minor: 0,
            other_bu_minor: 0,
            other_nu_minor: 0,
            perm_diff_signed_minor: 0,
            unclassified_bu_nu_pnl_diff_minor: 0,
            prior_ytd_tax_base_minor: 0,
            prior_ytd_current_tax_minor: 0,
            available_loss_carryforward_minor: 0,
            prior_period_tax_pnl99_minor: 0,
            year_end_subaccount_balances: BTreeMap::new(),
            sample_doc_money: None,
        }
    }
}
