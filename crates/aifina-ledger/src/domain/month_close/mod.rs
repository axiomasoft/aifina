//! Month-close DAG (`Stage 0..11`) domain types, dependency guard, and deterministic JCS fingerprint.

/// Versioned (`v2`) month-close consent, confirmation, and receipt contract (`J05a`).
pub mod consent;
/// Pure calculators for Stages 5..7 (cost pool closing & financial result).
pub mod cost_allocation;
/// Stage 9: 3-channel balance-sheet deferred tax (`PBU 18/02` Order No. 121n).
pub mod deferred_tax;
/// Lookup resolution and pre-translation snapshot preservation for `FindingReferenceV2`.
pub mod finding_lookup;
/// Versioned (`v2`) month-close finding references distinguishing origin across catalogs.
pub mod finding_ref;
/// Typed zero-float stage input structures loaded transactionally for `MonthCloseDAG`.
pub mod inputs;
/// Tax, precheck, payroll summary, and live ledger fact input structures.
pub mod inputs_tax;
/// Stage 0: MC-01..MC-36 read-only precheck audit.
pub mod precheck;
/// Versioned (`v2`) month-close readiness and exception-action contract.
pub mod readiness;
/// Pure calculators for Stages 1A..1D, 3..4, and 5..7.
pub mod stages_ops;
/// Pure calculators for Stages 6V, 8, and 11.
pub mod stages_tax;
/// Strict L0 decimal-string `serde` helpers for signed `i64` minor units on wire boundaries.
pub mod wire_i64;

use aifina_core::{
    BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, WireMoney, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::domain::coa::BookScope;

fn amount_overflow() -> ProblemDetails {
    month_close_err(
        "aifina.ledger.overflow",
        "amount exceeds signed 64-bit minor units",
        422,
    )
}

pub(crate) fn sum_minor(values: impl IntoIterator<Item = i64>) -> Result<i64, ProblemDetails> {
    let total: i128 = values.into_iter().map(i128::from).sum();
    i64::try_from(total).map_err(|_| amount_overflow())
}

fn sub_minor(left: i64, right: i64) -> Result<i64, ProblemDetails> {
    left.checked_sub(right).ok_or_else(amount_overflow)
}

fn abs_minor(value: i64) -> Result<i64, ProblemDetails> {
    value.checked_abs().ok_or_else(amount_overflow)
}

/// Ordered nodes of the idempotent `MonthCloseDAG` (`Stage 6V` runs after 4 and before 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CloseStage {
    /// Stage 0 precheck audit.
    Stage0Precheck,
    /// Stage 1A depreciation/lease interest.
    Stage1aAssets,
    /// Stage 1B prepaid/deferred recognition.
    Stage1bPrepaidDeferred,
    /// Stage 1C vacation reserve.
    Stage1cVacationReserve,
    /// Stage 1D inventory AVCO true-up.
    Stage1dAvcoTrueUp,
    /// Stage 2 P3.6 FX revaluation.
    Stage2FxRevaluation,
    /// Stage 3 doubtful debt reserve.
    Stage3DoubtfulDebt,
    /// Stage 4 YTD normative expenses.
    Stage4NormativeExpenses,
    /// Stage 6V quarterly VAT 170 proportion.
    Stage6vVatProportion,
    /// Stage 5 manufacturing/auxiliary cost pools.
    Stage5CostPools,
    /// Stage 6 admin (26) and selling/TZR (44).
    Stage6AdminSelling,
    /// Stage 7 monthly P&L result (90.09/91.09 -> 99.01.1).
    Stage7FinancialResult,
    /// Stage 8 YTD current profit tax.
    Stage8CurrentTax,
    /// Stage 9 3-channel balance-sheet PBU 18/02.
    Stage9DeferredTax,
    /// Stage 10 finalize and soft-close period.
    Stage10Finalize,
    /// Stage 11 December year-end reformation.
    Stage11YearReformation,
}

impl CloseStage {
    /// Canonical uppercase stage token persisted in `fin_month_close_run.completed_stages_jcs`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stage0Precheck => "STAGE0_PRECHECK",
            Self::Stage1aAssets => "STAGE1A_ASSETS",
            Self::Stage1bPrepaidDeferred => "STAGE1B_PREPAID_DEFERRED",
            Self::Stage1cVacationReserve => "STAGE1C_VACATION_RESERVE",
            Self::Stage1dAvcoTrueUp => "STAGE1D_AVCO_TRUE_UP",
            Self::Stage2FxRevaluation => "STAGE2_FX_REVALUATION",
            Self::Stage3DoubtfulDebt => "STAGE3_DOUBTFUL_DEBT",
            Self::Stage4NormativeExpenses => "STAGE4_NORMATIVE_EXPENSES",
            Self::Stage6vVatProportion => "STAGE6V_VAT_PROPORTION",
            Self::Stage5CostPools => "STAGE5_COST_POOLS",
            Self::Stage6AdminSelling => "STAGE6_ADMIN_SELLING",
            Self::Stage7FinancialResult => "STAGE7_FINANCIAL_RESULT",
            Self::Stage8CurrentTax => "STAGE8_CURRENT_TAX",
            Self::Stage9DeferredTax => "STAGE9_DEFERRED_TAX",
            Self::Stage10Finalize => "STAGE10_FINALIZE",
            Self::Stage11YearReformation => "STAGE11_YEAR_REFORMATION",
        }
    }

    /// Canonical execution order for a civil month and reformation flag.
    #[must_use]
    pub fn canonical_plan(period: &str, is_reformation: bool) -> Vec<Self> {
        let mut v = vec![
            Self::Stage0Precheck,
            Self::Stage1aAssets,
            Self::Stage1bPrepaidDeferred,
            Self::Stage1cVacationReserve,
            Self::Stage1dAvcoTrueUp,
            Self::Stage2FxRevaluation,
            Self::Stage3DoubtfulDebt,
            Self::Stage4NormativeExpenses,
        ];
        if is_quarter_end_period(period) {
            v.push(Self::Stage6vVatProportion);
        }
        v.extend([
            Self::Stage5CostPools,
            Self::Stage6AdminSelling,
            Self::Stage7FinancialResult,
            Self::Stage8CurrentTax,
            Self::Stage9DeferredTax,
            Self::Stage10Finalize,
        ]);
        if is_reformation && period.ends_with("-12") {
            v.push(Self::Stage11YearReformation);
        }
        v
    }

    /// Direct prerequisites that must finish before `self`.
    #[must_use]
    pub fn prerequisites(self, period: &str) -> &'static [Self] {
        match self {
            Self::Stage0Precheck => &[],
            Self::Stage1aAssets
            | Self::Stage1bPrepaidDeferred
            | Self::Stage1cVacationReserve
            | Self::Stage1dAvcoTrueUp => &[Self::Stage0Precheck],
            Self::Stage2FxRevaluation => &[
                Self::Stage1aAssets,
                Self::Stage1bPrepaidDeferred,
                Self::Stage1cVacationReserve,
                Self::Stage1dAvcoTrueUp,
            ],
            Self::Stage3DoubtfulDebt => &[Self::Stage2FxRevaluation],
            Self::Stage4NormativeExpenses => &[Self::Stage3DoubtfulDebt],
            Self::Stage6vVatProportion => &[Self::Stage4NormativeExpenses],
            Self::Stage5CostPools if is_quarter_end_period(period) => &[Self::Stage6vVatProportion],
            Self::Stage5CostPools => &[Self::Stage4NormativeExpenses],
            Self::Stage6AdminSelling => &[Self::Stage5CostPools],
            Self::Stage7FinancialResult => &[Self::Stage6AdminSelling],
            Self::Stage8CurrentTax => &[Self::Stage7FinancialResult],
            Self::Stage9DeferredTax => &[Self::Stage8CurrentTax],
            Self::Stage10Finalize => &[Self::Stage9DeferredTax],
            Self::Stage11YearReformation => &[Self::Stage10Finalize],
        }
    }
}

/// Pure dependency tracker rejecting out-of-order stage execution.
#[derive(Debug, Clone)]
pub struct StageDependencyGuard {
    period: String,
    done: BTreeSet<CloseStage>,
}

impl StageDependencyGuard {
    /// Creates a new dependency guard for `period`.
    #[must_use]
    pub fn new(period: impl Into<String>) -> Self {
        Self {
            period: period.into(),
            done: BTreeSet::new(),
        }
    }
    /// Marks `stage` completed iff every prerequisite has completed.
    pub fn mark_completed(&mut self, stage: CloseStage) -> Result<(), ProblemDetails> {
        for &req in stage.prerequisites(&self.period) {
            if !self.done.contains(&req) {
                return Err(month_close_err(
                    "aifina.ledger.close_stage_out_of_order",
                    format!("ERR_STAGE_DEPENDENCY: `{stage:?}` requires `{req:?}`"),
                    409,
                ));
            }
        }
        self.done.insert(stage);
        Ok(())
    }
    /// Returns the set of completed stages.
    #[must_use]
    pub fn completed(&self) -> &BTreeSet<CloseStage> {
        &self.done
    }
}

/// Persisted lifecycle state of `fin_month_close_run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CloseRunStatus {
    /// Admitted run inside active TX.
    Running,
    /// Verified active run.
    Succeeded,
    /// Replaced via Red Storno by newer run.
    Superseded,
    /// Rolled back run.
    FailedRolledBack,
}

impl CloseRunStatus {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "RUNNING",
            Self::Succeeded => "SUCCEEDED",
            Self::Superseded => "SUPERSEDED",
            Self::FailedRolledBack => "FAILED_ROLLED_BACK",
        }
    }
}

/// Ordinary postings to a pack's VAT payable account in one statutory quarter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarterVatTurnover {
    /// Content hash of the pack which selected the account.
    pub pack_sha256: String,
    /// Highest posting sequence among the matching journal lines.
    pub last_sequence: i64,
    /// Counts every matching line, including offsetting entries.
    pub line_count: i64,
    /// Functional credit turnover less debit turnover before close-generated entries.
    pub balance: WireMoney,
}

/// Deterministic fingerprint source (`INV-CLOSE-IDEMP`) excluding close-generated entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthCloseFingerprintInput {
    /// Book scope (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Civil month (`YYYY-MM`).
    pub posting_period: String,
    /// December reformation flag.
    pub is_year_reformation: bool,
    /// Max committed sequence of regular/primary entries.
    pub regular_watermark_seq: i64,
    /// Count of regular/primary entries.
    pub regular_entry_count: i64,
    /// Quarter-end input shared with the statutory VAT rounding calculation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quarter_vat_turnover: Option<QuarterVatTurnover>,
    /// Content pack SHA-256.
    pub pack_sha256: String,
    /// Pinned policy snapshot hash.
    pub rule_snapshot_hash: String,
    /// Installed CoA profile SHA-256.
    pub coa_profile_sha256: String,
    /// Month-end FX rates digest.
    pub fx_rates_digest: String,
    /// Payroll register digest.
    pub payroll_register_digest: String,
    /// Subledger schedules digest.
    pub subledger_inputs_digest: String,
}

impl MonthCloseFingerprintInput {
    /// Computes timezone-independent `SHA-256(JCS(self))`.
    pub fn compute_sha256(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(self).map_err(|e| {
            month_close_err("aifina.ledger.close_fingerprint_failed", e.to_string(), 500)
        })
    }
}

/// Balanced double-entry pair planned by a pure close calculator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedCloseEntry {
    /// Originating DAG stage.
    pub stage: CloseStage,
    /// Debit account code.
    pub debit_account_code: String,
    /// Credit account code.
    pub credit_account_code: String,
    /// BU minor units (`>= 0`).
    pub base_minor: i64,
    /// NU minor units (`>= 0`).
    pub nu_minor: i64,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Optional PBU 18 channel (`pnl_99`/`oci_83`/`equity_84`).
    pub pbu18_origin: Option<String>,
    /// Optional tax difference code.
    pub tax_diff_code: Option<String>,
    /// Optional analytic tag.
    pub analytic_key: Option<String>,
    /// Audit description.
    pub description: String,
}

impl PlannedCloseEntry {
    /// Constructs a balanced entry without tax metadata.
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "compact entry constructor")]
    pub fn new(
        stage: CloseStage,
        dr: impl Into<String>,
        cr: impl Into<String>,
        base: i64,
        nu: i64,
        currency: CurrencyCode,
        key: Option<String>,
        desc: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            debit_account_code: dr.into(),
            credit_account_code: cr.into(),
            base_minor: base,
            nu_minor: nu,
            currency,
            pbu18_origin: None,
            tax_diff_code: None,
            analytic_key: key,
            description: desc.into(),
        }
    }
    /// Attaches PBU 18 origin channel and tax difference code.
    #[must_use]
    pub fn with_tax(mut self, orig: Option<&str>, diff: Option<&str>) -> Self {
        self.pbu18_origin = orig.map(ToOwned::to_owned);
        self.tax_diff_code = diff.map(ToOwned::to_owned);
        self
    }
}

/// True iff `period` is a quarter-end civil month (`03`/`06`/`09`/`12`).
#[must_use]
pub fn is_quarter_end_period(period: &str) -> bool {
    matches!(period.get(5..7), Some("03" | "06" | "09" | "12"))
}

/// Maps `YYYY-MM` to `YYYY-Q1..Q4`.
pub fn quarter_for_period(period: &str) -> Result<String, ProblemDetails> {
    let y = period
        .get(0..4)
        .ok_or_else(|| month_close_err("aifina.validation.invalid_payload", "bad period", 422))?;
    let q = match period.get(5..7) {
        Some("01" | "02" | "03") => "Q1",
        Some("04" | "05" | "06") => "Q2",
        Some("07" | "08" | "09") => "Q3",
        Some("10" | "11" | "12") => "Q4",
        _ => {
            return Err(month_close_err(
                "aifina.validation.invalid_payload",
                format!("bad `{period}`"),
                422,
            ));
        }
    };
    Ok(format!("{y}-{q}"))
}

/// Maps UTC epoch milliseconds to canonical civil posting period `YYYY-MM` (timezone independent).
pub fn period_from_utc_ms(utc_ms: i64) -> Result<String, ProblemDetails> {
    let bd = BusinessDate::from_utc_ms(utc_ms)
        .map_err(|e| month_close_err("aifina.validation.invalid_payload", e.to_string(), 422))?;
    let d = bd.inner();
    Ok(format!("{:04}-{:02}", d.year(), d.month()))
}

/// Exact civil last day of `YYYY-MM` (leap-year accurate, timezone independent).
pub fn period_end_date(period: &str) -> Result<BusinessDate, ProblemDetails> {
    if period.len() != 7 {
        return Err(month_close_err(
            "aifina.validation.invalid_payload",
            "expected YYYY-MM",
            422,
        ));
    }
    BusinessDate::parse(&format!("{period}-01"))
        .and_then(|first| {
            let date = first.inner();
            BusinessDate::new(date.year(), date.month(), date.days_in_month())
        })
        .map_err(|e| month_close_err("aifina.validation.invalid_payload", e.to_string(), 422))
}

/// Generates a prefixed ULID for month-close entities.
pub fn gen_close_id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix)
        .map_err(|e| month_close_err("aifina.ledger.id_gen_failed", e.to_string(), 500))
}

/// Constructs a typed [`ProblemDetails`] with explicit HTTP status.
#[must_use]
pub fn month_close_err(code: &str, detail: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}
