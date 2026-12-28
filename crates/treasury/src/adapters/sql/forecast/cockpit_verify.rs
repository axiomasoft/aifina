//! Helpers for snapshot reconciliation, completeness verification, and provenance binding.
use super::super::super::helpers::{Row, field, invalid, query_text_rows};
use super::super::{ForecastTaxRules, completeness, inputs, number};
use super::{
    ComparisonState, SnapshotVerificationEvidence, cockpit_measures_from_obs, compute_metric_delta,
};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
    cash_gap_engine::DatedAmount,
    owner_liquidity::liquidity,
    query::{ForecastDay, Quantiles},
};
use crate::payment_calendar::AccountRestriction::Earmarked;
use completeness::SourceKind;
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct DailyPointWire {
    day: BusinessDate,
    p10: WireMoney,
    p50: WireMoney,
    p90: WireMoney,
}

#[derive(Deserialize)]
pub(super) struct TraceEntryWire {
    day: BusinessDate,
    reason: String,
    contribution: TraceContributionWire,
}

#[derive(Deserialize)]
struct TraceContributionWire {
    p50: WireMoney,
}

pub(super) struct VerifiedRequestArgs {
    pub day: BusinessDate,
    pub horizon_days: u8,
    pub include_comparison: bool,
    pub requested_snapshot_id: Option<String>,
    pub requested_currency: Option<CurrencyCode>,
    pub confirmation: bool,
}

pub(super) fn parse_verified_args(
    ctx: &TenantCtx,
    raw: &str,
    rules: &dyn ForecastTaxRules,
) -> Result<VerifiedRequestArgs, ProblemDetails> {
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    if let Some(expected_scope) = args.get("expectedScope").and_then(Value::as_str)
        && expected_scope != ctx.visible_direction_ids
    {
        return Err(denied(
            "Requested scope does not match authorized visibility scope",
        ));
    }
    if let Some(expected_epoch) = args.get("expectedPolicyEpoch").and_then(Value::as_u64)
        && expected_epoch != ctx.policy_epoch
    {
        return Err(denied(
            "Requested policy epoch does not match active authorization epoch",
        ));
    }
    if let Some(expected_ver) = args
        .get("expectedPermissionsVersion")
        .and_then(Value::as_str)
    {
        let current = format!("epoch:{}", ctx.policy_epoch);
        let numeric = ctx.policy_epoch.to_string();
        if expected_ver != current && expected_ver != numeric {
            return Err(denied(
                "Requested permissions version does not match active authorization epoch",
            ));
        }
    }
    if let Some(expected_rules) = args.get("expectedRulesVersion").and_then(Value::as_str)
        && expected_rules != rules.jurisdiction()
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.rules_version_mismatch",
            format!(
                "Snapshot rules version mismatch (expected {expected_rules}, active {})",
                rules.jurisdiction()
            ),
        )
        .with_status(409));
    }
    let day: BusinessDate = serde_json::from_value(args["asOfDay"].clone()).map_err(invalid)?;
    let horizon_days: u8 = match args.get("horizonDays") {
        None | Some(Value::Null) => 30,
        Some(v) => serde_json::from_value(v.clone()).map_err(invalid)?,
    };
    if !matches!(horizon_days, 30 | 90) {
        return Err(invalid("Expected a 30 or 90 day forecast"));
    }
    let requested_currency = match args.get("currency") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let code: String = serde_json::from_value(v.clone()).map_err(invalid)?;
            Some(CurrencyCode::parse(&code).map_err(invalid)?)
        }
    };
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
    Ok(VerifiedRequestArgs {
        day,
        horizon_days,
        include_comparison,
        requested_snapshot_id,
        requested_currency,
        confirmation: args["confirmation"] == true,
    })
}

fn denied(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403)
}

pub(super) fn parse_optional_day(
    row: &Row,
    key: &str,
) -> Result<Option<BusinessDate>, ProblemDetails> {
    match row.get(key).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(value) => value.parse().map(Some).map_err(invalid),
    }
}

pub(super) fn parse_daily_series(raw: &str) -> Result<Vec<ForecastDay>, ProblemDetails> {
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

/// Reconcile every projected `p50` closing balance in `series` against `opening + sum(trace)`.
pub(super) fn verify_trace_reconciliation(
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    opening_minor: i64,
    series: &[ForecastDay],
    trace_json: &str,
) -> Result<Vec<TraceEntryWire>, ProblemDetails> {
    let trace: Vec<TraceEntryWire> = serde_json::from_str(trace_json).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.treasury.series_trace_mismatch",
            format!("Invalid drilldown trace JSON: {e}"),
        )
        .with_status(409)
    })?;
    let last_day = series.last().map(|p| p.day);
    let mut daily_flows: BTreeMap<BusinessDate, i128> = BTreeMap::new();
    for entry in &trace {
        let p50 = entry.contribution.p50.minor_in(currency).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.treasury.series_trace_mismatch",
                format!("Trace currency mismatch on {}: {e}", entry.day),
            )
            .with_status(409)
        })?;
        if entry.day > as_of_day {
            if let Some(end) = last_day
                && entry.day > end
            {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.series_trace_mismatch",
                    format!(
                        "Trace entry on {} falls outside verified horizon ending {end}",
                        entry.day
                    ),
                )
                .with_status(409));
            }
            let slot = daily_flows.entry(entry.day).or_insert(0);
            *slot = slot.checked_add(i128::from(p50)).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.treasury.series_trace_mismatch",
                    "Trace flow sum overflow",
                )
                .with_status(409)
            })?;
        }
    }
    let mut running = i128::from(opening_minor);
    for point in series {
        if let Some(delta) = daily_flows.remove(&point.day) {
            running = running.checked_add(delta).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.treasury.series_trace_mismatch",
                    "Daily closing reconciliation overflow",
                )
                .with_status(409)
            })?;
        }
        let reported = i128::from(point.balance.p50.minor);
        if running != reported {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.series_trace_mismatch",
                format!(
                    "Trace does not reconcile with daily close on {} (expected {running}, reported {reported})",
                    point.day
                ),
            )
            .with_status(409));
        }
    }
    if !daily_flows.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.series_trace_mismatch",
            "Trace contains projected flows unmatched by daily series",
        )
        .with_status(409));
    }
    Ok(trace)
}

pub(super) fn snapshot_free_cash(
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    opening_minor: i64,
    reserve_minor: i64,
    trace: &[TraceEntryWire],
) -> Result<(WireMoney, bool), ProblemDetails> {
    let cutoff = as_of_day.checked_add_days(3).map_err(invalid)?;
    let mut cash_after_payroll = i128::from(opening_minor);
    let mut near_tax = 0_i128;
    for entry in trace {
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

pub(super) fn restricted_minor_in_currency(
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

pub(super) async fn org_currency(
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

pub(super) async fn current_analytics_from_inputs(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    live_inputs: &ForecastInputs,
    month_to_date_profit_sql: &str,
) -> Result<(WireMoney, WireMoney), ProblemDetails> {
    let overdue = live_inputs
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
        WireMoney::new(profit, q.currency),
        WireMoney::new(overdue, q.currency),
    ))
}

pub(super) async fn observations(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
) -> Result<(ForecastInputs, WireMoney, WireMoney), ProblemDetails> {
    let loaded = inputs::load(db, ctx, q, bank_ledger_account, rules).await?;
    let (profit, overdue) =
        current_analytics_from_inputs(db, ctx, q, &loaded, month_to_date_profit_sql).await?;
    Ok((loaded, profit, overdue))
}

pub(super) async fn resolve_prior_comparison(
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
    let loaded = observations(
        db,
        ctx,
        &prior,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await;
    let (previous, profit_mtd, overdue_receivables) = match loaded {
        Ok(val) => val,
        Err(err) if err.status == 403 => return Err(err),
        Err(_) => {
            return Ok(ComparisonState::Unavailable {
                reason: "prior_period_unavailable",
            });
        }
    };
    let forecast = match CashGapForecastEngine::project(&ctx.org_id, &prior, &previous) {
        Ok(f) => f,
        Err(_) => {
            return Ok(ComparisonState::Unavailable {
                reason: "prior_period_unavailable",
            });
        }
    };
    let prior_free_cash = liquidity(prior.as_of_day, &forecast)?.0;
    let free_cash_delta = compute_metric_delta(
        q.as_of_day,
        prior.as_of_day,
        current_free_cash,
        prior_free_cash,
    )?;
    Ok(ComparisonState::Available {
        prior_as_of_day: prior.as_of_day,
        measures: cockpit_measures_from_obs(
            prior_free_cash,
            forecast.ens_upcoming_reserve,
            profit_mtd,
            forecast.min_balance.p50,
            overdue_receivables,
        ),
        free_cash_delta,
    })
}

pub(super) fn latest_source_date(
    report: &completeness::CompletenessReport,
) -> Option<BusinessDate> {
    report
        .sources
        .iter()
        .filter(|s| s.kind == SourceKind::BankAccount)
        .filter_map(|s| s.source_date)
        .max()
}

pub(super) fn incomplete_reasons(report: &completeness::CompletenessReport) -> Vec<&'static str> {
    let mut reasons: Vec<&'static str> = report
        .sources
        .iter()
        .chain(report.optional_integrations.iter())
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
    reasons
}

pub(super) fn base_evidence(
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    rules: &dyn ForecastTaxRules,
) -> SnapshotVerificationEvidence {
    SnapshotVerificationEvidence {
        org_id: ctx.org_id.clone(),
        snapshot_id: None,
        as_of_day: q.as_of_day,
        horizon_days: q.horizon_days,
        currency: q.currency,
        scope_token: ctx.visible_direction_ids.clone(),
        policy_epoch: ctx.policy_epoch,
        permissions_version: format!("epoch:{}", ctx.policy_epoch),
        rules_version: rules.jurisdiction(),
        source_as_of: None,
        completeness_confident: false,
        completeness_reasons: Vec::new(),
        series_verified: false,
        trace_reconciled: false,
        confident_conclusion_allowed: false,
        drilldown_allowed: false,
        excluded_currencies: Vec::new(),
    }
}

pub(super) fn excluded_currencies(report: &completeness::CompletenessReport) -> Vec<String> {
    let mut codes: Vec<String> = report
        .sources
        .iter()
        .filter(|s| s.kind == SourceKind::CurrencyAccount)
        .filter_map(|s| s.excluded_currency.clone())
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

pub(super) fn unlinked_preliminary_narrative(first_deficit: Option<DatedAmount>) -> String {
    match first_deficit {
        Some(point) => format!(
            "Предварительный расчёт без подтверждённой версии снимка (ориентир первого дефицита — {}, {} мин. ед. {}). Переход к составу дня недоступен до обновления снимка.",
            point.day, point.amount.minor, point.amount.currency
        ),
        None => "Предварительный расчёт без подтверждённой версии снимка. Уверенный вывод о достаточности и переход к составу дня недоступны — обновите снимок и повторите чтение.".into(),
    }
}
