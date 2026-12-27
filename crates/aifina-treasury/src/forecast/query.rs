//! Typed forecast request, input port and snapshot.
use super::{
    ar_bayesian_scorer::Receivable, b2c_projector::AcquiringFlows, free_cash_b0::CashPosition,
    tax_piggy_bank::ScheduledOutflow,
};
use crate::bdds_guard::invalid;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
    canonicalize_jcs_bytes,
};
use aifina_ports::{BoxFuture, QueryRequest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Read-only forecast filters. Opening balances are at the close of `as_of_day`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CashGapForecastQuery {
    /// Last actual value date.
    pub as_of_day: BusinessDate,
    /// Number of projected calendar days, either 30 or 90.
    pub horizon_days: u8,
    /// Reporting currency shared by every fact.
    pub currency: CurrencyCode,
}

impl CashGapForecastQuery {
    pub(super) fn end(&self) -> Result<BusinessDate, ProblemDetails> {
        if !matches!(self.horizon_days, 30 | 90) {
            return Err(invalid("Expected a 30 or 90 day forecast"));
        }
        self.as_of_day
            .checked_add_days(self.horizon_days.into())
            .map_err(invalid)
    }
}

impl TryFrom<&CashGapForecastQuery> for QueryRequest {
    type Error = ProblemDetails;

    fn try_from(query: &CashGapForecastQuery) -> Result<Self, Self::Error> {
        query.end()?;
        Ok(Self {
            view_key: "treasury.cash_gap_forecast".into(),
            filters: serde_json::to_value(query).map_err(invalid)?,
            cursor: None,
            limit: 1,
        })
    }
}

/// Read-only forecast query allowing an optional pinned `snapshotId`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CashGapForecastReadQuery {
    /// Last actual value date.
    pub as_of_day: BusinessDate,
    /// Number of projected calendar days, either 30 or 90.
    pub horizon_days: u8,
    /// Reporting currency shared by every fact.
    pub currency: CurrencyCode,
    /// Optional immutable snapshot identifier; fails closed (404) if missing in this org.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

impl CashGapForecastReadQuery {
    /// Validate horizon window and optional `snapshot_id` format.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if !matches!(self.horizon_days, 30 | 90) {
            return Err(invalid("Expected a 30 or 90 day forecast"));
        }
        self.as_of_day
            .checked_add_days(self.horizon_days.into())
            .map_err(invalid)?;
        if let Some(id) = self.snapshot_id.as_deref()
            && (id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        {
            return Err(invalid("Invalid snapshotId"));
        }
        Ok(())
    }
}

impl TryFrom<&CashGapForecastReadQuery> for QueryRequest {
    type Error = ProblemDetails;

    fn try_from(query: &CashGapForecastReadQuery) -> Result<Self, Self::Error> {
        query.validate()?;
        Ok(Self {
            view_key: "treasury.cash_gap_forecast".into(),
            filters: serde_json::to_value(query).map_err(invalid)?,
            cursor: None,
            limit: 1,
        })
    }
}

/// Settlement calendar with explicit overrides for holidays and working weekends.
#[derive(Default)]
pub struct WorkCalendar {
    /// True for a working date, false for a closed date.
    pub overrides: BTreeMap<BusinessDate, bool>,
}

impl WorkCalendar {
    /// First working date on or after the obligation date.
    pub fn payment_workday(&self, mut day: BusinessDate) -> Result<BusinessDate, ProblemDetails> {
        while !self
            .overrides
            .get(&day)
            .copied()
            .unwrap_or_else(|| day.inner().weekday().to_monday_one_offset() <= 5)
        {
            day = day.checked_add_days(1).map_err(invalid)?;
        }
        Ok(day)
    }

    /// First settlement workday strictly after the card sale.
    pub fn next_settlement_day(&self, sale: BusinessDate) -> Result<BusinessDate, ProblemDetails> {
        self.payment_workday(sale.checked_add_days(1).map_err(invalid)?)
    }
}

/// Tenant-filtered, point-in-time inputs returned by one consistent read.
pub struct ForecastInputs {
    /// Authenticated owner of every projected row.
    pub org_id: OrgId,
    /// Date of the source balances.
    pub as_of_day: BusinessDate,
    /// Ledger accounts at close.
    pub accounts: Vec<CashPosition>,
    /// Unapplied credit already held on the tax account.
    pub ens_credit: Money,
    /// Outstanding tax, calendar requests, payroll and contracts.
    pub outflows: Vec<ScheduledOutflow>,
    /// Open receivables and observed payer history.
    pub receivables: Vec<Receivable>,
    /// Actual pending settlements and seasonal sales history.
    pub acquiring: AcquiringFlows,
    /// Bank and tax payment workdays.
    pub calendar: WorkCalendar,
    /// Available manual remedies for a projected shortfall.
    pub cover_options: Vec<CoverOption>,
}

/// Storage port for a tenant-scoped SemanticQuery handler.
pub trait ForecastInputPort: Send + Sync {
    /// Read all dimensions within the authenticated organization's visibility scope.
    fn load<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a CashGapForecastQuery,
    ) -> BoxFuture<'a, Result<ForecastInputs, ProblemDetails>>;
}

/// Proposed human action. Enum order is the treasury preference.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CoverAction {
    /// Accelerate a confirmed customer payment.
    AccelerateCollection,
    /// Negotiate a permitted payment deferral.
    NegotiateDeferral,
    /// Request a draw from an available facility.
    RequestCredit,
}

/// Verified incremental headroom, above amounts already included in the projection.
pub struct CoverOption {
    /// Supporting document or facility.
    pub source_id: PrefixedUlid,
    /// Proposed action.
    pub action: CoverAction,
    /// Earliest effective date.
    pub available_day: BusinessDate,
    /// Maximum amount available.
    pub capacity: Money,
}

/// One ranked recommendation limited to the remaining shortfall.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverRecommendation {
    /// Supporting source.
    pub source_id: PrefixedUlid,
    /// Human action to consider.
    pub action: CoverAction,
    /// Proposed coverage.
    pub amount: WireMoney,
}

/// Scenario balances or signed contributions in ascending quantile order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Quantiles {
    /// Lower decile.
    pub p10: WireMoney,
    /// Median.
    pub p50: WireMoney,
    /// Upper decile.
    pub p90: WireMoney,
}

impl Quantiles {
    pub(super) fn from_minor(
        values: [i128; 3],
        currency: CurrencyCode,
    ) -> Result<Self, ProblemDetails> {
        let wire = |n| {
            Ok::<_, ProblemDetails>(WireMoney::new(i64::try_from(n).map_err(invalid)?, currency))
        };
        Ok(Self {
            p10: wire(values[0])?,
            p50: wire(values[1])?,
            p90: wire(values[2])?,
        })
    }
    pub(super) fn minor(self) -> [i128; 3] {
        [self.p10, self.p50, self.p90].map(|m| i128::from(m.minor))
    }
}

/// Daily projected closing cash.
#[derive(Debug, Serialize)]
pub struct ForecastDay {
    /// Calendar value date.
    pub day: BusinessDate,
    /// Closing cash after the day's movements.
    #[serde(flatten)]
    pub balance: Quantiles,
}

/// Source and contribution to the opening balance or projected movement.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceEntry {
    /// Date of the contribution.
    pub day: BusinessDate,
    /// Source row if attributable to one record.
    pub source_id: Option<PrefixedUlid>,
    /// Stable source or exclusion code.
    pub reason: &'static str,
    /// Signed amounts included in the three paths.
    pub contribution: Quantiles,
}

/// Complete read-only snapshot for persistence or presentation.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CashGapForecast {
    /// Unrestricted opening funds.
    pub free_cash_b0: WireMoney,
    /// Total unfunded tax payments scheduled inside this horizon.
    pub ens_upcoming_reserve: WireMoney,
    /// Daily path after movements on each date.
    pub daily_series: Vec<ForecastDay>,
    /// Independent low-water marks.
    pub min_balance: Quantiles,
    /// First strictly negative close for P10, P50 and P90, respectively.
    pub first_gap_days: [Option<BusinessDate>; 3],
    /// Russian-language explanation of the median scenario.
    pub narrative_summary_ru: String,
    /// Evidence for opening cash and flows.
    pub drilldown_trace: Vec<TraceEntry>,
    /// Ordered manual remedies for the first median gap.
    pub gap_cover_plan: Vec<CoverRecommendation>,
}

impl CashGapForecast {
    /// Canonical snapshot column payload.
    pub fn daily_series_jcs(&self) -> Result<Vec<u8>, ProblemDetails> {
        canonicalize_jcs_bytes(&self.daily_series).map_err(invalid)
    }
}

pub(super) fn signed(amount: Money, currency: CurrencyCode) -> Result<i128, ProblemDetails> {
    let checked = Money::zero(currency).checked_add(amount).map_err(invalid)?;
    Ok(i128::from(checked.minor))
}

pub(super) fn unsigned(amount: Money, currency: CurrencyCode) -> Result<i128, ProblemDetails> {
    let n = signed(amount, currency)?;
    if n < 0 {
        return Err(invalid("Expected a non-negative forecast amount"));
    }
    Ok(n)
}
