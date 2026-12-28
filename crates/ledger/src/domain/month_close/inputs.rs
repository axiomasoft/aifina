//! Typed zero-float input structures loaded transactionally for `MonthCloseDAG` (`Stage 0..11`).

use aifina_core::{PrefixedUlid, RationalRate};
use serde::{Deserialize, Serialize};

pub use super::inputs_tax::{
    BalanceNature, CostPoolLedgerBalances, DeferredTaxObjectInput, PayrollCloseSummary,
    Pbu18Origin, PnlAndTaxLedgerFacts, PrecheckFacts, PriorDeferredTaxBalance, Vat170Input,
    Vat170MonthlyRevenueInput, Vat170ObjectItemInput, Vat170PoolKind,
};
use super::wire_i64;

/// Stage 1A asset depreciation or lease interest input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetScheduleInput<Amount = i64> {
    /// Asset or lease ULID.
    pub object_id: PrefixedUlid,
    /// Kind (`FA_DEPR`, `INTANGIBLE_AMORT`, `LEASE_INTEREST`).
    pub kind: String,
    /// Monthly BU minor units.
    pub bu_minor: Amount,
    /// Monthly NU minor units.
    pub nu_minor: Amount,
    /// Whether required schedule is configured (false blocks Stage 0).
    pub schedule_present: bool,
}

/// Stage 1B calendar-day prepaid (`97.21`) or deferred revenue (`98.01`) input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepaidDeferredInput<Amount = i64> {
    /// Schedule item ULID.
    pub item_id: PrefixedUlid,
    /// Kind (`PREPAID_97` or `DEFERRED_REV_98`).
    pub kind: String,
    /// Total BU amount.
    pub total_bu_minor: Amount,
    /// Total NU amount.
    pub total_nu_minor: Amount,
    /// Prior recognized BU amount.
    pub already_recognized_bu_minor: Amount,
    /// Prior recognized NU amount.
    pub already_recognized_nu_minor: Amount,
    /// Total schedule calendar days (`> 0`).
    pub total_days: i64,
    /// Cumulative elapsed calendar days.
    pub elapsed_days_cumulative: i64,
}

/// Stage 1C vacation reserve (`96.01`) cumulative target input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationReserveInput<Amount = i64> {
    /// Target BU reserve.
    pub target_bu_minor: Amount,
    /// Target NU reserve.
    pub target_nu_minor: Amount,
    /// Current BU reserve.
    pub current_bu_minor: Amount,
    /// Current NU reserve.
    pub current_nu_minor: Amount,
}

/// Stage 1D inventory AVCO true-up delta (`90.02.1 <-> 41.01`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvcoTrueUpInput<Amount = i64> {
    /// Signed BU adjustment.
    pub bu_delta_minor: Amount,
    /// Signed NU adjustment.
    pub nu_delta_minor: Amount,
}

/// Stage 3 doubtful debt reserve input (`63.01`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DoubtfulDebtInput<Amount = i64> {
    /// Counterparty ULID.
    pub party_id: PrefixedUlid,
    /// Gross overdue AR.
    pub overdue_ar_minor: Amount,
    /// Counter-payable to same party (deducted in NU Art. 266).
    pub counter_ap_minor: Amount,
    /// BU reserve rate.
    pub bu_rate: RationalRate,
    /// NU statutory reserve rate.
    pub nu_rate: RationalRate,
    /// Current BU reserve.
    pub current_bu_reserve_minor: Amount,
    /// Current NU reserve.
    pub current_nu_reserve_minor: Amount,
}

/// Stage 4 YTD normative expense schedule input (cap rates are resolved from verified pack).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(
    serialize = "Amount: Serialize, OptionalAmount: Serialize + Default + PartialEq",
    deserialize = "Amount: Deserialize<'de>, OptionalAmount: Deserialize<'de> + Default"
))]
pub struct NormativeExpenseInput<Amount = i64, OptionalAmount = i64> {
    /// Rule code (`NORMATIVE_4PCT_FOT` or `NORMATIVE_1PCT_REV`).
    pub norm_code: String,
    /// YTD actual BU expense.
    pub ytd_actual_bu_minor: Amount,
    /// Prior/non-payroll YTD base (for `NORMATIVE_4PCT_FOT`, live `pay_calc_register` YTD FOT is added).
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub ytd_base_minor: OptionalAmount,
    /// Prior periods' YTD NU admitted amount.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub already_admitted_nu_minor: OptionalAmount,
    /// NU expense already booked on primary documents in this period (0 if provisionally BU-only).
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub period_booked_nu_minor: OptionalAmount,
}

/// Stage 5 cost allocation target bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(
    serialize = "OptionalAmount: Serialize + Default + PartialEq",
    deserialize = "OptionalAmount: Deserialize<'de> + Default"
))]
pub struct CostAllocationTarget<OptionalAmount = i64> {
    /// Deterministic order/target key.
    pub target_key: String,
    /// Revenue base weight.
    #[serde(with = "wire_i64")]
    pub revenue_weight: i64,
    /// Direct labor fallback weight.
    #[serde(with = "wire_i64")]
    pub direct_labor_weight: i64,
    /// Direct materials fallback weight.
    #[serde(with = "wire_i64")]
    pub direct_material_weight: i64,
    /// WIP retention share in bps (`0..=10000`).
    #[serde(default)]
    pub wip_retain_bps: i64,
    /// Optional order-specific direct `20.01` BU balance.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub direct_20_bu_minor: OptionalAmount,
    /// Optional order-specific direct `20.01` NU balance.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub direct_20_nu_minor: OptionalAmount,
}

/// Persisted Stage 5..6 allocation schedule (weights, WIP retention, Art. 320 inventory base).
/// Account balances on `29/23/25/20/26/44` are loaded from live `fin_journal_line`, never caller JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(
    serialize = "OptionalAmount: Serialize + Default + PartialEq",
    deserialize = "OptionalAmount: Deserialize<'de> + Default"
))]
pub struct CostAllocationSchedule<OptionalAmount = i64> {
    /// Unsold inventory for Art. 320 TZR retention.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub unsold_inventory_minor: OptionalAmount,
    /// Sold + unsold merchandise denominator.
    #[serde(
        default,
        skip_serializing_if = "wire_i64::amount_omitted",
        deserialize_with = "wire_i64::present_amount"
    )]
    pub total_merchandise_base_minor: OptionalAmount,
    /// Overhead distribution & WIP targets.
    #[serde(default)]
    pub targets: Vec<CostAllocationTarget<OptionalAmount>>,
}

/// Per-`tax_diff_code` BU/NU bucket accumulated on a cost pool (e.g. `26`) in live `fin_journal_line`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostPoolDiffBucket {
    /// Optional tax difference classification (`PERM_*`, `TEMP_*`, or `None` if unclassified).
    pub tax_diff_code: Option<String>,
    /// Net BU debit balance (`>= 0`).
    #[serde(with = "wire_i64")]
    pub bu_minor: i64,
    /// Net NU debit balance (`>= 0`).
    #[serde(with = "wire_i64")]
    pub nu_minor: i64,
}

/// Stage 5..6 cost closing balances (populated from live `fin_journal_line` by the orchestrator).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CostClosingInput {
    /// Pool `29.01` BU.
    #[serde(with = "wire_i64")]
    pub service_29_bu_minor: i64,
    /// Pool `29.01` NU.
    #[serde(with = "wire_i64")]
    pub service_29_nu_minor: i64,
    /// Pool `23.01` BU.
    #[serde(with = "wire_i64")]
    pub auxiliary_23_bu_minor: i64,
    /// Pool `23.01` NU.
    #[serde(with = "wire_i64")]
    pub auxiliary_23_nu_minor: i64,
    /// Pool `25.01` BU.
    #[serde(with = "wire_i64")]
    pub overhead_25_bu_minor: i64,
    /// Pool `25.01` NU.
    #[serde(with = "wire_i64")]
    pub overhead_25_nu_minor: i64,
    /// Direct `20.01` BU.
    #[serde(with = "wire_i64")]
    pub direct_20_bu_minor: i64,
    /// Direct `20.01` NU.
    #[serde(with = "wire_i64")]
    pub direct_20_nu_minor: i64,
    /// Admin `26` BU.
    #[serde(with = "wire_i64")]
    pub admin_26_bu_minor: i64,
    /// Admin `26` NU.
    #[serde(with = "wire_i64")]
    pub admin_26_nu_minor: i64,
    /// Optional per-`tax_diff_code` breakdown of `26` so closing into `90.08.1` preserves `PERM_*`/unclassified diffs.
    #[serde(default)]
    pub admin_26_diff_buckets: Vec<CostPoolDiffBucket>,
    /// Selling `44.01` BU.
    #[serde(with = "wire_i64")]
    pub selling_44_bu_minor: i64,
    /// Selling `44.01` NU.
    #[serde(with = "wire_i64")]
    pub selling_44_nu_minor: i64,
    /// Unsold inventory for Art. 320 TZR retention.
    #[serde(with = "wire_i64")]
    pub unsold_inventory_minor: i64,
    /// Sold + unsold merchandise denominator.
    #[serde(with = "wire_i64")]
    pub total_merchandise_base_minor: i64,
    /// Overhead distribution targets.
    pub targets: Vec<CostAllocationTarget>,
}
