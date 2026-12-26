//! Assemble the two comparison dates inside the authenticated treasury read transaction.
use super::super::helpers::{Row, field, invalid, optional_row, query_text_rows, scope};
use super::{ForecastTaxRules, authorized, completeness, inputs, number};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, ForecastInputs, OwnerLiquidity,
    cash_gap_engine::DatedAmount,
    commitment_lineage,
    free_cash_b0::FreeCashB0Calculator,
    owner_liquidity,
    owner_liquidity::liquidity,
    query::{ForecastDay, Quantiles},
};
use crate::payment_calendar::AccountRestriction::Earmarked;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::Value;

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
    /// Header and daily `p50` series verified against one immutable persisted snapshot.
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
    /// Requested snapshot version is missing, substituted, or internally inconsistent.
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

#[derive(Deserialize)]
struct DailyPointWire {
    day: BusinessDate,
    p10: WireMoney,
    p50: WireMoney,
    p90: WireMoney,
}

#[derive(Deserialize)]
struct TraceEntryWire {
    day: BusinessDate,
    reason: String,
    contribution: TraceContributionWire,
}

#[derive(Deserialize)]
struct TraceContributionWire {
    p50: WireMoney,
}

fn parse_optional_day(row: &Row, key: &str) -> Result<Option<BusinessDate>, ProblemDetails> {
    match row.get(key).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(value) => value.parse().map(Some).map_err(invalid),
    }
}

fn parse_daily_series(raw: &str) -> Result<Vec<ForecastDay>, ProblemDetails> {
    let items: Vec<DailyPointWire> = serde_json::from_str(raw).map_err(invalid)?;
    Ok(items
        .into_iter()
        .map(|p| ForecastDay {
            day: p.day,
            balance: Quantiles {
                p10: p.p10,
                p50: p.p50,
                p90: p.p90,
            },
        })
        .collect())
}

fn snapshot_free_cash(
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    opening_minor: i64,
    reserve_minor: i64,
    trace_json: &str,
) -> Result<(WireMoney, bool), ProblemDetails> {
    let trace: Vec<TraceEntryWire> = serde_json::from_str(trace_json).map_err(invalid)?;
    let cutoff = as_of_day.checked_add_days(3).map_err(invalid)?;
    let mut cash_after_payroll = i128::from(opening_minor);
    let mut near_tax = 0_i128;
    for entry in &trace {
        let p50 = entry.contribution.p50.minor_in(currency).map_err(invalid)?;
        match entry.reason.as_str() {
            "payroll" => cash_after_payroll += i128::from(p50),
            "ens_reserve" if entry.day <= cutoff => near_tax -= i128::from(p50),
            _ => {}
        }
    }
    let net = cash_after_payroll - i128::from(reserve_minor);
    Ok((
        WireMoney::new(i64::try_from(net).map_err(invalid)?, currency),
        near_tax > 0 && near_tax > cash_after_payroll,
    ))
}

fn restricted_minor_in_currency(
    inputs: &ForecastInputs,
    currency: CurrencyCode,
) -> Result<i64, ProblemDetails> {
    let total = inputs
        .accounts
        .iter()
        .filter(|a| {
            matches!(a.restriction, Earmarked(_))
                || a.ledger_code.split('.').take(2).eq(["55", "ИГК"])
        })
        .try_fold(Money::zero(currency), |sum, a| sum.checked_add(a.balance))
        .map_err(invalid)?;
    Ok(total.minor)
}

async fn org_currency(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<CurrencyCode, ProblemDetails> {
    let rows = query_text_rows(
        db,
        "SELECT functional_currency FROM core_organization WHERE id=$1",
        vec![ctx.org_id.as_str().into()],
    )
    .await?;
    CurrencyCode::parse(field(
        rows.first()
            .ok_or_else(|| invalid("missing organization"))?,
        "functional_currency",
    )?)
    .map_err(invalid)
}

async fn observations(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
) -> Result<(ForecastInputs, WireMoney, WireMoney), ProblemDetails> {
    let inputs = inputs::load(db, ctx, q, bank_ledger_account, rules).await?;
    let overdue = inputs
        .receivables
        .iter()
        .filter(|r| r.due_day < q.as_of_day)
        .try_fold(0i64, |sum, r| sum.checked_add(r.open.minor))
        .ok_or_else(|| invalid("overdue overflow"))?;
    let start = BusinessDate::new(q.as_of_day.inner().year(), q.as_of_day.inner().month(), 1)
        .map_err(invalid)?;
    let rows = query_text_rows(
        db,
        month_to_date_profit_sql,
        vec![
            ctx.org_id.as_str().into(),
            q.currency.as_str().into(),
            start.to_string().into(),
            q.as_of_day.to_string().into(),
            "99%".into(),
        ],
    )
    .await?;
    let profit = number(
        rows.first().ok_or_else(|| invalid("missing aggregate"))?,
        "profit",
    )?;
    Ok((
        inputs,
        WireMoney::new(profit, q.currency),
        WireMoney::new(overdue, q.currency),
    ))
}

async fn load_prior_comparison(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    current_free_cash: WireMoney,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
) -> Result<ComparisonState, ProblemDetails> {
    let prior = CashGapForecastQuery {
        as_of_day: q.as_of_day.checked_add_days(-7).map_err(invalid)?,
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
    let prior_free_cash = liquidity(prior.as_of_day, &forecast)?.0;
    let free_cash_delta = compute_metric_delta(
        q.as_of_day,
        prior.as_of_day,
        current_free_cash,
        prior_free_cash,
    )?;
    Ok(ComparisonState::Available {
        prior_as_of_day: prior.as_of_day,
        measures: CockpitMeasures {
            free_cash: prior_free_cash,
            tax_reserve: forecast.ens_upcoming_reserve,
            profit_mtd,
            forecast_minimum: forecast.min_balance.p50,
            overdue_receivables,
        },
        free_cash_delta,
    })
}

/// Load and compute all treasury and accounting cockpit figures inside the read transaction.
///
/// Preserves the legacy `CockpitData` contract for existing consumers; prefer `load_verified`
/// when binding risk signals to an immutable snapshot version and drilldown link.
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
    let (inputs, profit_mtd, overdue_receivables) = observations(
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
    let liquidity = owner_liquidity(&ctx.org_id, &q, &inputs)?;
    let restricted_minor = restricted_minor_in_currency(&inputs, currency)?;
    Ok(CockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: day,
        currency,
        profit_mtd,
        overdue_receivables,
        comparison,
        accounting_red: !exceptions.is_empty(),
        liquidity,
        restricted_minor,
        confirmation: args["confirmation"] == true,
    })
}

/// Read-only cockpit loader tying risk signals to a verifiable snapshot version or returning
/// an explicit unlinked / unavailable provenance state without emitting a drilldown target.
///
/// Guarantees:
/// - Never invokes snapshot generation (`0` writes).
/// - Never selects a snapshot by matching `min_balance` or falling back to a newer version.
/// - Separates prior-period comparison cleanly and allows disabling it without zero substitution.
pub async fn load_verified(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<VerifiedCockpitData, ProblemDetails> {
    authorized(ctx)?;
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    if let Some(expected_scope) = args.get("expectedScope").and_then(Value::as_str)
        && expected_scope != ctx.visible_direction_ids
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Requested scope does not match authorized visibility scope",
        )
        .with_status(403));
    }
    let day: BusinessDate = serde_json::from_value(args["asOfDay"].clone()).map_err(invalid)?;
    let horizon_days: u8 = match args.get("horizonDays") {
        None | Some(Value::Null) => 30,
        Some(v) => serde_json::from_value(v.clone()).map_err(invalid)?,
    };
    if !matches!(horizon_days, 30 | 90) {
        return Err(invalid("Expected a 30 or 90 day forecast"));
    }
    let include_comparison = args
        .get("includeComparison")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let requested_snapshot_id = match args.get("snapshotId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(invalid("snapshotId must not be empty"));
            }
            Some(trimmed.to_owned())
        }
        Some(_) => return Err(invalid("snapshotId must be a string")),
    };
    let confirmation = args["confirmation"] == true;
    scope(db, ctx).await?;

    let currency = org_currency(db, ctx).await?;
    let q = CashGapForecastQuery {
        currency,
        as_of_day: day,
        horizon_days,
    };

    if let Some(requested_id) = requested_snapshot_id {
        let maybe_row = optional_row(
            db,
            "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
             CAST(min_balance_p50_minor AS TEXT) AS median, first_gap_p50_day,
             daily_series_jcs, narrative_summary_ru, drilldown_trace_jcs
             FROM trs_cash_forecast_snap
             WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4 AND id=$5",
            vec![
                ctx.org_id.as_str().into(),
                currency.as_str().into(),
                day.to_string().into(),
                i64::from(horizon_days).into(),
                requested_id.clone().into(),
            ],
        )
        .await?
        .map(|r| r.to_text_map());

        let Some(row) = maybe_row else {
            return Ok(unavailable_cockpit(
                ctx,
                day,
                horizon_days,
                currency,
                confirmation,
                requested_id,
                "aifina.treasury.forecast_missing",
                "Requested snapshot version is unavailable; refresh the full forecast before expanding",
            ));
        };
        let returned_id = field(&row, "id")?;
        if returned_id != requested_id {
            return Ok(unavailable_cockpit(
                ctx,
                day,
                horizon_days,
                currency,
                confirmation,
                requested_id.clone(),
                "aifina.treasury.snapshot_version_changed",
                format!(
                    "Snapshot version changed (requested {requested_id}, received {returned_id}); refresh the full forecast"
                ),
            ));
        }

        let opening_minor = number(&row, "opening")?;
        let reserve_minor = number(&row, "reserve")?;
        let header_min = WireMoney::new(number(&row, "median")?, currency);
        let header_first_gap = parse_optional_day(&row, "first_gap_p50_day")?;
        let series = match parse_daily_series(field(&row, "daily_series_jcs")?) {
            Ok(s) => s,
            Err(err) => {
                return Ok(unavailable_cockpit(
                    ctx,
                    day,
                    horizon_days,
                    currency,
                    confirmation,
                    requested_id,
                    "aifina.treasury.series_header_mismatch",
                    err.detail,
                ));
            }
        };
        let keys = match CashGapForecastEngine::verify_series_header_for_horizon(
            &series,
            day,
            horizon_days,
            currency,
            WireMoney::new(opening_minor, currency),
            header_min,
            header_first_gap,
        ) {
            Ok(k) => k,
            Err(err) => {
                return Ok(unavailable_cockpit(
                    ctx,
                    day,
                    horizon_days,
                    currency,
                    confirmation,
                    requested_id,
                    "aifina.treasury.series_header_mismatch",
                    err.detail,
                ));
            }
        };
        let (free_cash, tax_reserve_short) = snapshot_free_cash(
            day,
            currency,
            opening_minor,
            reserve_minor,
            field(&row, "drilldown_trace_jcs")?,
        )?;
        let comparison = if include_comparison {
            load_prior_comparison(
                db,
                ctx,
                &q,
                free_cash,
                bank_ledger_account,
                rules,
                month_to_date_profit_sql,
            )
            .await?
        } else {
            ComparisonState::Disabled {
                reason: "comparison_disabled",
            }
        };
        let link = DrilldownLink {
            view_key: DAY_COMPOSITION_VIEW,
            org_id: ctx.org_id.clone(),
            snapshot_id: returned_id.to_owned(),
            as_of_day: day,
            horizon_days,
            currency,
            scenario: "p50",
            expected_scope: ctx.visible_direction_ids.clone(),
            first_deficit: keys.first_deficit,
            minimum: keys.minimum,
        };
        return Ok(VerifiedCockpitData {
            org_id: ctx.org_id.clone(),
            as_of_day: day,
            horizon_days,
            currency,
            scope_token: ctx.visible_direction_ids.clone(),
            profit_mtd: None,
            overdue_receivables: None,
            comparison,
            accounting_red: None,
            liquidity: Some(OwnerLiquidity {
                as_of_day: day,
                currency,
                free_cash,
                tax_reserve: WireMoney::new(reserve_minor, currency),
                tax_reserve_short,
                forecast_minimum: header_min,
                narrative_ru: field(&row, "narrative_summary_ru")?.to_owned(),
            }),
            restricted_minor: None,
            provenance: SnapshotProvenance::VerifiedSnapshot {
                snapshot_id: returned_id.to_owned(),
                link,
                first_deficit: keys.first_deficit,
                first_deficit_shortfall: keys.first_deficit_shortfall,
                minimum: keys.minimum,
                completeness_note: "persisted_snapshot_verified",
            },
            confirmation,
        });
    }

    // Live calculation without a persisted snapshot reference: never match by equal sums.
    let (live_inputs, profit_mtd, overdue_receivables) = observations(
        db,
        ctx,
        &q,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await?;
    let (forecast, keys) = CashGapForecastEngine::project_with_key_dates(
        &ctx.org_id,
        &q,
        &live_inputs,
        Money::zero(currency),
    )?;
    let (free_cash, tax_reserve_short) = liquidity(day, &forecast)?;
    let restricted_minor = restricted_minor_in_currency(&live_inputs, currency)?;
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
    let comparison = if include_comparison {
        load_prior_comparison(
            db,
            ctx,
            &q,
            free_cash,
            bank_ledger_account,
            rules,
            month_to_date_profit_sql,
        )
        .await?
    } else {
        ComparisonState::Disabled {
            reason: "comparison_disabled",
        }
    };
    Ok(VerifiedCockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: day,
        horizon_days,
        currency,
        scope_token: ctx.visible_direction_ids.clone(),
        profit_mtd: Some(profit_mtd),
        overdue_receivables: Some(overdue_receivables),
        comparison,
        accounting_red: Some(!exceptions.is_empty()),
        liquidity: Some(OwnerLiquidity {
            as_of_day: day,
            currency,
            free_cash,
            tax_reserve: forecast.ens_upcoming_reserve,
            tax_reserve_short,
            forecast_minimum: forecast.min_balance.p50,
            narrative_ru: forecast.narrative_summary_ru,
        }),
        restricted_minor: Some(restricted_minor),
        provenance: SnapshotProvenance::LiveUnlinked {
            reason: "live_projection_without_persisted_snapshot",
            first_deficit: keys.first_deficit,
            first_deficit_shortfall: keys.first_deficit_shortfall,
            minimum: keys.minimum,
            retry_allowed: true,
        },
        confirmation,
    })
}

/// Optional commitment-lineage verification request paired with an independent opening balance.
pub struct LineageVerification<'a> {
    /// Budgeted or recurring commitments tracked in this organization.
    pub commitments: &'a [commitment_lineage::CommitmentRecord],
    /// Bank payment executions submitted against those commitments.
    pub facts: &'a [commitment_lineage::BankExecutionFact],
    /// Payment reversals/cancellations submitted against prior executions.
    pub reversals: &'a [commitment_lineage::ReversalFact],
    /// Independent bank opening balance prior to the synced executions (`expected_after = before - reduction`).
    pub opening_before_facts: Money,
    /// Last confirmed reconciliation date for fail-closed rollback reporting.
    pub last_confirmed_as_of_day: Option<BusinessDate>,
}

/// Reconciled treasury outlook uniting input completeness, opening breakdown, buffer headroom
/// and optional commitment lineage inside one authorized read transaction.
pub struct TreasuryBufferOutlook {
    /// Input completeness evaluated alongside the numeric balances.
    pub completeness: completeness::CompletenessReport,
    /// Verified opening restrictions, reserves and protective buffer headroom.
    pub buffer_summary: owner_liquidity::ReserveBufferSummary,
    /// Legacy `owner_liquidity` projection derived from the exact same forecast for rollback parity.
    pub legacy_liquidity: OwnerLiquidity,
    /// Optional reconciled commitment lineage when requested.
    pub lineage: Option<commitment_lineage::ReconciledCommitments>,
}

/// Load a reconciled buffer and completeness outlook through the standard treasury read path.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit parameters keep authorization, completeness inputs, buffer and optional lineage distinct"
)]
pub async fn load_reserve_buffer(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    can_import: bool,
    undated_outflow_ids: &[String],
    optional_checks: &[completeness::OptionalIntegrationCheck],
    buffer: Money,
    lineage: Option<LineageVerification<'_>>,
) -> Result<TreasuryBufferOutlook, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    if buffer.currency != q.currency {
        return Err(invalid("Protective buffer currency mismatch"));
    }
    if buffer.minor < 0 {
        return Err(invalid("Protective buffer must be non-negative"));
    }
    let (live_inputs, completeness_report) = inputs::load_with_completeness(
        db,
        ctx,
        q,
        bank_ledger_account,
        rules,
        can_import,
        undated_outflow_ids,
        optional_checks,
    )
    .await?;
    if !completeness_report.confident_conclusion_allowed {
        let mut reasons: Vec<&'static str> = completeness_report
            .sources
            .iter()
            .chain(completeness_report.optional_integrations.iter())
            .filter(|e| {
                !matches!(
                    e.state,
                    completeness::SourceState::Confirmed
                        | completeness::SourceState::ConfirmedZero
                        | completeness::SourceState::NotConfigured
                )
            })
            .map(|e| e.reason_code)
            .collect();
        reasons.sort_unstable();
        reasons.dedup();
        return Err(ProblemDetails::from_code(
            "aifina.treasury.source_incomplete",
            format!(
                "Forecast inputs are incomplete (reasons: {}; action: {})",
                reasons.join(", "),
                completeness_report.recommended_action
            ),
        )
        .with_status(409));
    }
    let opening = FreeCashB0Calculator::breakdown(q, &live_inputs.accounts)?;
    let reconciled_lineage = if let Some(req) = lineage {
        if req.opening_before_facts.currency != q.currency {
            return Err(invalid("Lineage opening currency mismatch"));
        }
        let reconciled = commitment_lineage::reconcile_commitments_authorized(
            ctx,
            q.as_of_day,
            q.currency,
            req.commitments,
            req.facts,
            req.reversals,
            req.last_confirmed_as_of_day,
        )?;
        let _verified_outflows = reconciled.to_outflows()?;
        let expected_opening = i128::from(req.opening_before_facts.minor)
            - i128::from(reconciled.synced_opening_reduction.minor);
        if expected_opening != i128::from(opening.free_cash_b0.minor) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.opening_lineage_mismatch",
                format!(
                    "Independent bank opening {} disagrees with expected opening {expected_opening} (before={}, reduction={})",
                    opening.free_cash_b0.minor,
                    req.opening_before_facts.minor,
                    reconciled.synced_opening_reduction.minor
                ),
            )
            .with_status(409));
        }
        Some(reconciled)
    } else {
        None
    };
    let forecast = CashGapForecastEngine::project(&ctx.org_id, q, &live_inputs)?;
    let buffer_summary =
        owner_liquidity::evaluate_buffer(q.as_of_day, &opening, &forecast, buffer)?;
    let (free_cash, tax_reserve_short) = liquidity(q.as_of_day, &forecast)?;
    let legacy_liquidity = OwnerLiquidity {
        as_of_day: q.as_of_day,
        currency: q.currency,
        free_cash,
        tax_reserve: forecast.ens_upcoming_reserve,
        tax_reserve_short,
        forecast_minimum: forecast.min_balance.p50,
        narrative_ru: forecast.narrative_summary_ru,
    };
    Ok(TreasuryBufferOutlook {
        completeness: completeness_report,
        buffer_summary,
        legacy_liquidity,
        lineage: reconciled_lineage,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "constructor for withheld cockpit state"
)]
fn unavailable_cockpit(
    ctx: &TenantCtx,
    as_of_day: BusinessDate,
    horizon_days: u8,
    currency: CurrencyCode,
    confirmation: bool,
    requested_snapshot_id: String,
    reason_code: &'static str,
    message: impl Into<String>,
) -> VerifiedCockpitData {
    VerifiedCockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day,
        horizon_days,
        currency,
        scope_token: ctx.visible_direction_ids.clone(),
        profit_mtd: None,
        overdue_receivables: None,
        comparison: ComparisonState::Unavailable {
            reason: "snapshot_unavailable",
        },
        accounting_red: None,
        liquidity: None,
        restricted_minor: None,
        provenance: SnapshotProvenance::VersionUnavailable {
            requested_snapshot_id,
            reason_code,
            message: message.into(),
            retry_allowed: true,
        },
        confirmation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::sql::forecast::read_day_composition;
    use crate::forecast::{query::WorkCalendar, tax_piggy_bank::ScheduledOutflow};
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, SessionId, TenantId, canonicalize_jcs_string,
    };
    use aifina_ports::{SqlCell, SqlParam, SqlRow};
    use serde_json::json;
    use std::collections::BTreeMap;

    struct NoopRules;
    impl ForecastTaxRules for NoopRules {
        fn jurisdiction(&self) -> &'static str {
            "RU"
        }
        fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
            Ok(day_kind == "WORKING")
        }
        fn outstanding_tax(
            &self,
            obligation: Money,
            reserved_minor: i64,
        ) -> Result<Money, ProblemDetails> {
            Money::new(
                (obligation.minor - reserved_minor).max(0),
                obligation.currency,
            )
            .map_err(invalid)
        }
        fn verify_due(
            &self,
            _calendar: &WorkCalendar,
            _first: BusinessDate,
            _end: BusinessDate,
            _row: &ScheduledOutflow,
        ) -> Result<(), ProblemDetails> {
            Ok(())
        }
    }

    struct FakeCockpitTx {
        snapshots: Vec<SqlRow>,
        ignore_id_filter: bool,
        executed: usize,
        queried: usize,
        currency: &'static str,
    }

    fn text_row(pairs: Vec<(&str, &str)>) -> SqlRow {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert(k.to_owned(), SqlCell::Text(v.to_owned()));
        }
        SqlRow(map)
    }

    fn snap_row(
        id: &str,
        opening: i64,
        min_p50: i64,
        first_gap_day: &str,
        series: Value,
        trace: Value,
    ) -> Result<SqlRow, ProblemDetails> {
        let series_str = canonicalize_jcs_string(&series).map_err(invalid)?;
        let trace_str = canonicalize_jcs_string(&trace).map_err(invalid)?;
        let opening_str = opening.to_string();
        let min_str = min_p50.to_string();
        Ok(text_row(vec![
            ("id", id),
            ("opening", &opening_str),
            ("reserve", "0"),
            ("low", &min_str),
            ("median", &min_str),
            ("high", &min_str),
            ("first_gap_p10_day", first_gap_day),
            ("first_gap_p50_day", first_gap_day),
            ("first_gap_p90_day", first_gap_day),
            ("daily_series_jcs", &series_str),
            ("narrative_summary_ru", "test summary"),
            ("drilldown_trace_jcs", &trace_str),
            ("gap_cover_plan_jcs", "[]"),
        ]))
    }

    impl DualDbSqlTx for FakeCockpitTx {
        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
            Ok(())
        }
        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
            Ok(())
        }
        async fn execute(
            &mut self,
            _sql: &str,
            _params: Vec<SqlParam>,
        ) -> Result<u64, ProblemDetails> {
            self.executed += 1;
            Err(invalid("read-only cockpit test must never write"))
        }
        async fn query_rows(
            &mut self,
            sql: &str,
            params: Vec<SqlParam>,
        ) -> Result<Vec<SqlRow>, ProblemDetails> {
            self.queried += 1;
            if sql.contains("functional_currency") {
                return Ok(vec![text_row(vec![("functional_currency", self.currency)])]);
            }
            if sql.contains("trs_cash_forecast_snap") {
                let want_id = if !self.ignore_id_filter && sql.contains("AND id=$5") {
                    params.get(4).and_then(|p| match p {
                        SqlParam::Text(s) => Some(s.as_str()),
                        _ => None,
                    })
                } else {
                    None
                };
                if let Some(id) = want_id {
                    return Ok(self
                        .snapshots
                        .iter()
                        .filter(|r| r.to_text_map().get("id").map(String::as_str) == Some(id))
                        .cloned()
                        .collect());
                }
                return Ok(self.snapshots.iter().last().cloned().into_iter().collect());
            }
            if sql.contains("profit") {
                return Ok(vec![text_row(vec![("profit", "0")])]);
            }
            if sql.contains("WITH owner AS") {
                let bank_id = "bnk_01J00000000000000000000001";
                let terms = json!({
                    "art76Frozen": {"minor": "0", "currency": self.currency},
                    "irreducibleMin": {"minor": "0", "currency": self.currency},
                    "fullDebitStop": false
                })
                .to_string();
                return Ok(vec![
                    text_row(vec![("kind", "jurisdiction"), ("status", "RU")]),
                    text_row(vec![
                        ("kind", "source_status"),
                        ("id", bank_id),
                        ("tag", "2026-12-21"),
                        ("held", "bank_account"),
                        ("igk_contract_id", "COVERED"),
                        ("maturity", "2026-12-21"),
                        ("status", "CONFIRMED_ZERO"),
                    ]),
                    text_row(vec![
                        ("kind", "cash"),
                        ("id", bank_id),
                        ("tag", "51"),
                        ("amount", "0"),
                        ("held", "0"),
                        ("status", "RECONCILED"),
                        ("terms", &terms),
                    ]),
                ]);
            }
            Ok(Vec::new())
        }
    }

    fn owner_ctx(read_sensitive: bool, scope: &str) -> TenantCtx {
        TenantCtx {
            org_id: OrgId::from_parts(1, 0, 1),
            actor_id: ActorId::from_parts(1, 0, 1),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::from_parts(1, 0, 1),
            session_id: SessionId::from_parts(1, 0, 1),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::from_parts(1, 0, 1),
            visible_direction_ids: scope.into(),
            read_sensitive,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn money_json(minor: i64) -> Value {
        json!({"currency": "RUB", "minor": minor.to_string()})
    }

    fn contiguous_series(
        as_of: &str,
        horizon: i32,
        changes: &[(i32, i64)],
    ) -> Result<Value, ProblemDetails> {
        let base = BusinessDate::parse(as_of).map_err(invalid)?;
        let mut points = Vec::with_capacity(horizon as usize);
        let mut current = changes.first().map_or(0, |c| c.1);
        for offset in 1..=horizon {
            for &(day_offset, balance) in changes {
                if offset == day_offset {
                    current = balance;
                }
            }
            let d = base.checked_add_days(offset).map_err(invalid)?.to_string();
            let m = money_json(current);
            points.push(json!({"day": d, "p10": m, "p50": m, "p90": m}));
        }
        Ok(Value::Array(points))
    }

    fn e7_snapshot_row() -> Result<SqlRow, ProblemDetails> {
        let series = contiguous_series(
            "2026-12-21",
            30,
            &[
                (1, 42_000_000),
                (5, -2_000_000),
                (7, -12_000_000),
                (8, 11_000_000),
            ],
        )?;
        let trace = json!([
            {"day": "2026-12-26", "sourceId": "pay_01", "reason": "payment_request", "contribution": {"p10": money_json(-44_000_000), "p50": money_json(-44_000_000), "p90": money_json(-44_000_000)}},
            {"day": "2026-12-28", "sourceId": "pay_02", "reason": "payment_request", "contribution": {"p10": money_json(-10_000_000), "p50": money_json(-10_000_000), "p90": money_json(-10_000_000)}},
            {"day": "2026-12-29", "sourceId": "doc_01", "reason": "ar_collection", "contribution": {"p10": money_json(23_000_000), "p50": money_json(23_000_000), "p90": money_json(23_000_000)}},
        ]);
        snap_row("s7", 42_000_000, -12_000_000, "2026-12-26", series, trace)
    }

    fn e6_snapshot_row() -> Result<SqlRow, ProblemDetails> {
        let series = contiguous_series("2026-12-21", 30, &[(1, 42_000_000), (7, -12_000_000)])?;
        let trace = json!([
            {"day": "2026-12-28", "sourceId": "pay_99", "reason": "payment_request", "contribution": {"p10": money_json(-54_000_000), "p50": money_json(-54_000_000), "p90": money_json(-54_000_000)}},
        ]);
        snap_row("s8", 42_000_000, -12_000_000, "2026-12-28", series, trace)
    }

    #[tokio::test]
    async fn e21_separates_s7_and_s8_versions_with_equal_minimum_and_never_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = owner_ctx(true, "*");
        let mut db = FakeCockpitTx {
            snapshots: vec![e7_snapshot_row()?],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
            currency: "RUB",
        };
        let req_s7 = json!({
            "asOfDay": "2026-12-21",
            "snapshotId": "s7",
            "includeComparison": false,
        })
        .to_string();

        // 1. Load s7: first deficit 26 Dec (-20 000), min 28 Dec (-120 000).
        let s7 = load_verified(
            &mut db,
            &ctx,
            &req_s7,
            "gl_51",
            &NoopRules,
            "SELECT 0 AS profit",
            "SELECT 1 WHERE 0",
        )
        .await?;
        let link7 = s7.drilldown_link().ok_or("expected verified link for s7")?;
        assert_eq!(link7.snapshot_id, "s7");
        assert_eq!(
            link7
                .first_deficit
                .map(|d| (d.day.to_string(), d.amount.minor)),
            Some(("2026-12-26".into(), -2_000_000))
        );
        assert_eq!(
            link7.minimum.map(|d| (d.day.to_string(), d.amount.minor)),
            Some(("2026-12-28".into(), -12_000_000))
        );
        assert!(matches!(
            s7.comparison,
            ComparisonState::Disabled {
                reason: "comparison_disabled"
            }
        ));

        // 2. Publish s8 (same org, date, currency, rights, and minimum -120 000) between reads.
        db.snapshots.push(e6_snapshot_row()?);

        // Day 28 on s7 still shows ONLY -100 000 RUB, never s8's -540 000 RUB.
        let comp_s7: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s7"}).to_string(),
            )
            .await?,
        )?;
        assert_eq!(comp_s7["snapshotId"], "s7");
        assert_eq!(comp_s7["dayNetFlow"]["minor"], "-10000000");

        // Load s8: first deficit 28 Dec (-120 000), min 28 Dec (-120 000), distinct link.
        let s8 = load_verified(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "snapshotId": "s8", "includeComparison": false})
                .to_string(),
            "gl_51",
            &NoopRules,
            "SELECT 0 AS profit",
            "SELECT 1 WHERE 0",
        )
        .await?;
        let link8 = s8.drilldown_link().ok_or("expected verified link for s8")?;
        assert_eq!(link8.snapshot_id, "s8");
        assert_eq!(
            link8
                .first_deficit
                .map(|d| (d.day.to_string(), d.amount.minor)),
            Some(("2026-12-28".into(), -12_000_000))
        );
        assert_eq!(
            link8.minimum.map(|d| (d.day.to_string(), d.amount.minor)),
            Some(("2026-12-28".into(), -12_000_000))
        );
        let comp_s8: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8"}).to_string(),
            )
            .await?,
        )?;
        assert_eq!(comp_s8["snapshotId"], "s8");
        assert_eq!(comp_s8["dayNetFlow"]["minor"], "-54000000");

        // 3. Drop s7: unavailable version removes drilldown link & liquidity, retry allowed.
        db.snapshots
            .retain(|r| r.to_text_map().get("id").map(String::as_str) != Some("s7"));
        let missing = load_verified(
            &mut db,
            &ctx,
            &req_s7,
            "gl_51",
            &NoopRules,
            "SELECT 0 AS profit",
            "SELECT 1 WHERE 0",
        )
        .await?;
        assert!(missing.drilldown_link().is_none());
        assert!(missing.liquidity.is_none());
        assert!(matches!(
            missing.provenance,
            SnapshotProvenance::VersionUnavailable {
                reason_code: "aifina.treasury.forecast_missing",
                retry_allowed: true,
                ..
            }
        ));

        // 4. Buggy adapter returning s8 when s7 requested: refused as version_changed.
        db.ignore_id_filter = true;
        let swapped = load_verified(
            &mut db,
            &ctx,
            &req_s7,
            "gl_51",
            &NoopRules,
            "SELECT 0 AS profit",
            "SELECT 1 WHERE 0",
        )
        .await?;
        assert!(swapped.drilldown_link().is_none());
        assert!(swapped.liquidity.is_none());
        assert!(matches!(
            swapped.provenance,
            SnapshotProvenance::VersionUnavailable {
                reason_code: "aifina.treasury.snapshot_version_changed",
                retry_allowed: true,
                ..
            }
        ));

        // 5. Live unlinked request (no snapshotId) never picks up s8 by matching sums.
        db.ignore_id_filter = false;
        let live = load_verified(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "includeComparison": false}).to_string(),
            "gl_51",
            &NoopRules,
            "SELECT 0 AS profit",
            "SELECT 1 WHERE 0",
        )
        .await?;
        assert!(live.drilldown_link().is_none());
        assert!(matches!(
            live.provenance,
            SnapshotProvenance::LiveUnlinked {
                retry_allowed: true,
                ..
            }
        ));

        // Zero writes throughout all reads.
        assert_eq!(db.executed, 0);
        Ok(())
    }

    #[tokio::test]
    async fn e10_comparison_delta_currency_isolation_and_restricted_role_guards()
    -> Result<(), Box<dyn std::error::Error>> {
        let d21 = BusinessDate::new(2026, 12, 21)?;
        let d14 = BusinessDate::new(2026, 12, 14)?;
        let delta = compute_metric_delta(
            d21,
            d14,
            WireMoney::new(42_000_000, CurrencyCode::RUB),
            WireMoney::new(48_500_000, CurrencyCode::RUB),
        )?;
        assert_eq!(delta.delta, WireMoney::new(-6_500_000, CurrencyCode::RUB));

        // Mixing EUR with RUB fails closed (422) — never summed or compared directly.
        let mixed = compute_metric_delta(
            d21,
            d14,
            WireMoney::new(42_000_000, CurrencyCode::RUB),
            WireMoney::new(100_000, CurrencyCode::EUR),
        )
        .err()
        .ok_or("expected currency mismatch rejection")?;
        assert_eq!(mixed.status, 422);

        // Inverted comparison date fails closed (422).
        let inverted = compute_metric_delta(
            d14,
            d21,
            WireMoney::new(42_000_000, CurrencyCode::RUB),
            WireMoney::new(48_500_000, CurrencyCode::RUB),
        )
        .err()
        .ok_or("expected inverted date rejection")?;
        assert_eq!(inverted.status, 422);

        // Restricted role (read_sensitive=false or scoped direction or wrong expectedScope) gets 403 before SQL.
        let mut db = FakeCockpitTx {
            snapshots: vec![e7_snapshot_row()?],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
            currency: "RUB",
        };
        for (ctx, extra_scope) in [
            (owner_ctx(false, "*"), None),
            (owner_ctx(true, "dir_retail"), None),
            (owner_ctx(true, "*"), Some("dir_retail")),
        ] {
            let mut payload = json!({"asOfDay": "2026-12-21", "snapshotId": "s7"});
            if let Some(s) = extra_scope {
                payload["expectedScope"] = json!(s);
            }
            let err = load_verified(
                &mut db,
                &ctx,
                &payload.to_string(),
                "gl_51",
                &NoopRules,
                "SELECT 0 AS profit",
                "SELECT 1 WHERE 0",
            )
            .await
            .err()
            .ok_or("expected 403 denial")?;
            assert_eq!(err.status, 403);
        }
        assert_eq!(db.queried, 0);
        assert_eq!(db.executed, 0);
        Ok(())
    }
}
