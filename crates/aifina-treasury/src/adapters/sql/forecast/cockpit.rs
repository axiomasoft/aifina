//! Assemble the two comparison dates inside the authenticated treasury read transaction.
#[path = "cockpit_buffer.rs"]
mod buffer;
#[path = "cockpit_loaders.rs"]
mod loaders;
#[path = "cockpit_verify.rs"]
mod verify;

use super::super::helpers::{invalid, scope};
use super::{ForecastTaxRules, authorized};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, OwnerLiquidity, cash_gap_engine::DatedAmount,
    owner_liquidity, owner_liquidity::liquidity,
};
use aifina_core::{BusinessDate, CurrencyCode, OrgId, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::DualDbSqlTx;
pub use buffer::{LineageVerification, TreasuryBufferOutlook, load_reserve_buffer};
use loaders::{load_live_unlinked, load_verified_snapshot};
use serde_json::Value;
use verify::{observations, org_currency, parse_verified_args, restricted_minor_in_currency};

/// View key for the owner cockpit projection.
pub const VIEW: &str = "studio.owner_cockpit";
/// View key used by verified snapshot drilldown links.
pub const DAY_COMPOSITION_VIEW: &str = "treasury.cash_gap_forecast.day_composition";

/// Comparison measures for the prior-week snapshot.
pub struct CockpitMeasures {
    /// Free cash at the comparison date.
    pub free_cash: WireMoney,
    /// Upcoming tax reserve.
    pub tax_reserve: WireMoney,
    /// Month-to-date profit.
    pub profit_mtd: WireMoney,
    /// Forecast minimum cash balance.
    pub forecast_minimum: WireMoney,
    /// Overdue receivables.
    pub overdue_receivables: WireMoney,
}

pub(super) fn cockpit_measures_from_obs(
    free_cash: WireMoney,
    tax_reserve: WireMoney,
    profit_mtd: WireMoney,
    forecast_minimum: WireMoney,
    overdue_receivables: WireMoney,
) -> CockpitMeasures {
    CockpitMeasures {
        free_cash,
        tax_reserve,
        profit_mtd,
        forecast_minimum,
        overdue_receivables,
    }
}

/// Single-metric comparison between two distinct dates in the same currency.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignalDelta {
    /// Current valuation date.
    pub current_day: BusinessDate,
    /// Prior comparison date (`< current_day`).
    pub prior_day: BusinessDate,
    /// Shared reporting currency.
    pub currency: CurrencyCode,
    /// Current value.
    pub current: WireMoney,
    /// Prior value.
    pub prior: WireMoney,
    /// Signed difference (`current - prior`).
    pub delta: WireMoney,
}

/// Compute a single-metric delta without ever combining different currencies.
pub fn compute_metric_delta(
    current_day: BusinessDate,
    prior_day: BusinessDate,
    current: WireMoney,
    prior: WireMoney,
) -> Result<SignalDelta, ProblemDetails> {
    if current.currency != prior.currency {
        return Err(invalid(format!(
            "Cannot compare different currencies: {} vs {}",
            current.currency, prior.currency
        )));
    }
    if prior_day >= current_day {
        return Err(invalid("Comparison date must precede current as_of_day"));
    }
    let diff = current
        .minor
        .checked_sub(prior.minor)
        .ok_or_else(|| invalid("Signal delta overflow"))?;
    Ok(SignalDelta {
        current_day,
        prior_day,
        currency: current.currency,
        current,
        prior,
        delta: WireMoney::new(diff, current.currency),
    })
}

/// Explicit state of the prior-period comparison (separate from current signals).
pub enum ComparisonState {
    /// Prior-week comparison was loaded for `prior_as_of_day`.
    Available {
        /// Date of the prior comparison baseline.
        prior_as_of_day: BusinessDate,
        /// Five comparison measures at `prior_as_of_day`.
        measures: CockpitMeasures,
        /// Single-metric delta for free cash in the reporting currency.
        free_cash_delta: SignalDelta,
    },
    /// Caller explicitly disabled prior-period comparison.
    Disabled {
        /// Stable machine-readable reason code.
        reason: &'static str,
    },
    /// Prior-period comparison could not be attached to the verified snapshot.
    Unavailable {
        /// Stable machine-readable reason code.
        reason: &'static str,
    },
}

/// Verified drilldown target bound to one immutable snapshot version and scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DrilldownLink {
    /// Target read view for expanding a single day's composition.
    pub view_key: &'static str,
    /// Authenticated organization owning the snapshot.
    pub org_id: OrgId,
    /// Immutable snapshot identifier (`s7`, `s8`, etc.).
    pub snapshot_id: String,
    /// Valuation date of the snapshot.
    pub as_of_day: BusinessDate,
    /// Forecast horizon in calendar days (`30` or `90`).
    pub horizon_days: u8,
    /// Reporting currency shared by all amounts.
    pub currency: CurrencyCode,
    /// Scenario trajectory bound by this link.
    pub scenario: &'static str,
    /// Visibility scope token confirmed when the link was issued.
    pub expected_scope: String,
    /// First negative `p50` day and close inside this snapshot.
    pub first_deficit: Option<DatedAmount>,
    /// Lowest `p50` day and close inside this snapshot.
    pub minimum: Option<DatedAmount>,
}

/// Verification provenance distinguishing persisted snapshots from live unlinked calculations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotProvenance {
    /// Header, daily `p50` series, trace reconciliation, and source completeness verified.
    VerifiedSnapshot {
        /// Confirmed snapshot identifier.
        snapshot_id: String,
        /// Safe drilldown link pinned to `snapshot_id`.
        link: DrilldownLink,
        /// First negative `p50` day and close from the verified series.
        first_deficit: Option<DatedAmount>,
        /// Positive shortfall on `first_deficit.day`.
        first_deficit_shortfall: Option<WireMoney>,
        /// Minimum `p50` day and close from the verified series (earliest date on ties).
        minimum: Option<DatedAmount>,
        /// Note on completeness of the verified snapshot.
        completeness_note: &'static str,
    },
    /// On-the-fly calculation without a persisted snapshot reference (no drilldown link emitted).
    LiveUnlinked {
        /// Reason no drilldown link is attached.
        reason: &'static str,
        /// First negative `p50` day and close from the live series.
        first_deficit: Option<DatedAmount>,
        /// Positive shortfall on `first_deficit.day`.
        first_deficit_shortfall: Option<WireMoney>,
        /// Minimum `p50` day and close from the live series.
        minimum: Option<DatedAmount>,
        /// Caller may retry or request a persisted snapshot.
        retry_allowed: bool,
    },
    /// Requested snapshot version is missing, substituted, incomplete, or internally inconsistent.
    VersionUnavailable {
        /// Snapshot identifier originally requested by the caller.
        requested_snapshot_id: String,
        /// Machine-readable failure code.
        reason_code: &'static str,
        /// Actionable explanation without exposing hidden data.
        message: String,
        /// Caller may retry a full refresh.
        retry_allowed: bool,
    },
}

/// Structured evidence binding a cockpit read to scope, authorization epoch, rules, and source dates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotVerificationEvidence {
    /// Organization owning the read.
    pub org_id: OrgId,
    /// Verified snapshot id (`None` when unlinked or unavailable).
    pub snapshot_id: Option<String>,
    /// Valuation date.
    pub as_of_day: BusinessDate,
    /// Forecast horizon (`30` or `90`).
    pub horizon_days: u8,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Authorized visibility scope token.
    pub scope_token: String,
    /// Active authorization policy epoch from `TenantCtx`.
    pub policy_epoch: u64,
    /// Formatted permissions version derived strictly from trusted `TenantCtx`.
    pub permissions_version: String,
    /// Active tax/calendar rules version identifier.
    pub rules_version: &'static str,
    /// Latest confirmed bank account source date, when known.
    pub source_as_of: Option<BusinessDate>,
    /// Whether forecast source completeness allowed confident conclusions.
    pub completeness_confident: bool,
    /// Blocking completeness reason codes, if any.
    pub completeness_reasons: Vec<&'static str>,
    /// Whether the contiguous daily series matched the snapshot header and horizon.
    pub series_verified: bool,
    /// Whether `drilldown_trace_jcs` reconciled day-by-day against `daily_series_jcs`.
    pub trace_reconciled: bool,
    /// False whenever snapshot version is unverified or completeness is incomplete.
    pub confident_conclusion_allowed: bool,
    /// True only when all snapshot, trace, completeness, and authorization checks passed.
    pub drilldown_allowed: bool,
    /// Non-reporting currency accounts observed outside RUB coverage (never summed).
    pub excluded_currencies: Vec<String>,
}

/// Cockpit response binding signals, comparison period, scope, and snapshot provenance.
pub struct VerifiedCockpitData {
    /// Organization identifier.
    pub org_id: OrgId,
    /// Valuation date.
    pub as_of_day: BusinessDate,
    /// Forecast horizon (`30` or `90`).
    pub horizon_days: u8,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Authorized visibility scope token.
    pub scope_token: String,
    /// Current month-to-date profit (withheld when requested snapshot is unavailable).
    pub profit_mtd: Option<WireMoney>,
    /// Current overdue receivables (withheld when requested snapshot is unavailable).
    pub overdue_receivables: Option<WireMoney>,
    /// Prior-period comparison state.
    pub comparison: ComparisonState,
    /// Whether abnormal GL balances exist.
    pub accounting_red: Option<bool>,
    /// Computed owner liquidity (withheld when requested snapshot is unavailable).
    pub liquidity: Option<OwnerLiquidity>,
    /// Earmarked / restricted cash in minor units (withheld on unavailable snapshot).
    pub restricted_minor: Option<i64>,
    /// Snapshot verification and drilldown-link provenance.
    pub provenance: SnapshotProvenance,
    /// Whether the caller requested confirmation mode.
    pub confirmation: bool,
}

impl VerifiedCockpitData {
    /// Return the verified drilldown link only when backed by a confirmed snapshot version.
    pub fn drilldown_link(&self) -> Option<&DrilldownLink> {
        match &self.provenance {
            SnapshotProvenance::VerifiedSnapshot { link, .. } => Some(link),
            SnapshotProvenance::LiveUnlinked { .. }
            | SnapshotProvenance::VersionUnavailable { .. } => None,
        }
    }
}

/// Complete neutral treasury data for the owner cockpit schema compiler.
pub struct CockpitData {
    /// Organization identifier.
    pub org_id: OrgId,
    /// Valuation date.
    pub as_of_day: BusinessDate,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Current month-to-date profit.
    pub profit_mtd: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// Prior-week comparison measures.
    pub comparison: CockpitMeasures,
    /// Whether abnormal GL balances exist.
    pub accounting_red: bool,
    /// Computed owner liquidity outlook.
    pub liquidity: OwnerLiquidity,
    /// Earmarked / restricted cash in minor units.
    pub restricted_minor: i64,
    /// Whether the caller requested confirmation mode.
    pub confirmation: bool,
}

/// Load and compute all treasury and accounting cockpit figures inside the read transaction.
///
/// Preserves the legacy `CockpitData` contract for existing consumers; prefer
/// [`load_verified_with_evidence`] when binding risk signals to an immutable snapshot version.
pub async fn load(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<CockpitData, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    let day: BusinessDate = serde_json::from_value(args["asOfDay"].clone()).map_err(invalid)?;
    let currency = org_currency(db, ctx).await?;
    let q = CashGapForecastQuery {
        currency,
        as_of_day: day,
        horizon_days: 30,
    };
    let prior = CashGapForecastQuery {
        as_of_day: day.checked_add_days(-7).map_err(invalid)?,
        ..q.clone()
    };
    let (previous, profit_mtd, overdue_receivables) = observations(
        db,
        ctx,
        &prior,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await?;
    let forecast = CashGapForecastEngine::project(&ctx.org_id, &prior, &previous)?;
    let comparison = CockpitMeasures {
        free_cash: liquidity(prior.as_of_day, &forecast)?.0,
        tax_reserve: forecast.ens_upcoming_reserve,
        profit_mtd,
        forecast_minimum: forecast.min_balance.p50,
        overdue_receivables,
    };
    let (live_inputs, profit_mtd, overdue_receivables) = observations(
        db,
        ctx,
        &q,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await?;
    let exceptions = db
        .query_rows(
            has_abnormal_balance_sql,
            vec![
                ctx.org_id.as_str().into(),
                currency.as_str().into(),
                day.to_string().into(),
            ],
        )
        .await?;
    let owner_liq = owner_liquidity(&ctx.org_id, &q, &live_inputs)?;
    let restricted_minor = restricted_minor_in_currency(&live_inputs, currency)?;
    Ok(CockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: day,
        currency,
        profit_mtd,
        overdue_receivables,
        comparison,
        accounting_red: !exceptions.is_empty(),
        liquidity: owner_liq,
        restricted_minor,
        confirmation: args["confirmation"] == true,
    })
}

/// Read-only cockpit loader tying risk signals to a verifiable snapshot version, trace
/// reconciliation, source completeness, and authorization epoch without emitting writes.
pub async fn load_verified(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<VerifiedCockpitData, ProblemDetails> {
    load_verified_with_evidence(
        db,
        ctx,
        raw,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
        has_abnormal_balance_sql,
    )
    .await
    .map(|(data, _evidence)| data)
}

/// Same as [`load_verified`], also returning structured [`SnapshotVerificationEvidence`].
pub async fn load_verified_with_evidence(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<(VerifiedCockpitData, SnapshotVerificationEvidence), ProblemDetails> {
    authorized(ctx)?;
    let req = parse_verified_args(ctx, raw, rules)?;
    scope(db, ctx).await?;

    let currency = org_currency(db, ctx).await?;
    if let Some(requested_currency) = req.requested_currency
        && requested_currency != currency
    {
        return Err(invalid(format!(
            "Requested currency {requested_currency} does not match organization currency {currency}"
        )));
    }
    let q = CashGapForecastQuery {
        currency,
        as_of_day: req.day,
        horizon_days: req.horizon_days,
    };

    if let Some(requested_id) = req.requested_snapshot_id {
        load_verified_snapshot(
            db,
            ctx,
            &q,
            requested_id,
            req.include_comparison,
            req.confirmation,
            bank_ledger_account,
            rules,
            month_to_date_profit_sql,
            has_abnormal_balance_sql,
        )
        .await
    } else {
        load_live_unlinked(
            db,
            ctx,
            &q,
            req.include_comparison,
            req.confirmation,
            bank_ledger_account,
            rules,
            month_to_date_profit_sql,
            has_abnormal_balance_sql,
        )
        .await
    }
}

#[cfg(test)]
#[path = "cockpit_tests.rs"]
mod tests;
