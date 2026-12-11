//! Combine opening liquidity and dated flows into cumulative cash scenarios.
use super::{
    ar_bayesian_scorer::ArBayesianCollectionScorer, b2c_projector::B2cSeasonalInflowProjector,
    free_cash_b0::FreeCashB0Calculator, query::*, tax_piggy_bank::TaxPiggyBankService,
};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, OrgId, ProblemDetails, WireMoney};
use std::collections::BTreeSet;

/// Pure read model. Each trajectory follows the same quantile across its inflows.
pub struct CashGapForecastEngine;

impl CashGapForecastEngine {
    /// Project daily closes for the organization authenticated by the query handler.
    pub fn project(
        org: &OrgId,
        query: &CashGapForecastQuery,
        inputs: &ForecastInputs,
    ) -> Result<CashGapForecast, ProblemDetails> {
        if org != &inputs.org_id || query.as_of_day != inputs.as_of_day {
            return Err(invalid("Forecast snapshot organization or date mismatch"));
        }
        let end = query.end()?;
        let (opening, mut trace) = FreeCashB0Calculator::calculate(query, &inputs.accounts)?;
        let (reserve, mut flows) = TaxPiggyBankService::schedule(
            query,
            &inputs.calendar,
            inputs.ens_credit,
            &inputs.outflows,
        )?;
        let first = query.as_of_day.checked_add_days(1).map_err(invalid)?;
        let mut invoices = BTreeSet::new();
        for row in &inputs.receivables {
            if !invoices.insert(&row.source_id) {
                return Err(invalid("Duplicate open invoice"));
            }
            let day = row.collection_day.max(first);
            if day <= end {
                flows.push(TraceEntry {
                    day,
                    source_id: Some(row.source_id.clone()),
                    reason: "ar_collection",
                    contribution: ArBayesianCollectionScorer::score(query, row)?,
                });
            }
        }
        flows.extend(B2cSeasonalInflowProjector::project(
            query,
            &inputs.calendar,
            &inputs.acquiring,
        )?);
        trace.extend(flows);
        trace.sort_by(|a, b| (a.day, &a.source_id, a.reason).cmp(&(b.day, &b.source_id, b.reason)));

        let mut closes = [i128::from(opening.minor); 3];
        let mut minima = [i128::MAX; 3];
        let mut gaps = [None; 3];
        let mut daily = Vec::with_capacity(query.horizon_days.into());
        let mut median_gap = None;
        // Opening-day evidence is already reflected in closes.
        let mut movements = trace[trace.partition_point(|entry| entry.day < first)..]
            .iter()
            .peekable();
        for offset in 1..=i32::from(query.horizon_days) {
            let day = query.as_of_day.checked_add_days(offset).map_err(invalid)?;
            while let Some(flow) = movements.next_if(|entry| entry.day == day) {
                for (balance, amount) in closes.iter_mut().zip(flow.contribution.minor()) {
                    *balance += amount;
                }
            }
            for i in 0..closes.len() {
                minima[i] = minima[i].min(closes[i]);
                if closes[i] < 0 {
                    gaps[i].get_or_insert(day);
                }
            }
            if closes[1] < 0 {
                median_gap.get_or_insert((day, -closes[1]));
            }
            daily.push(ForecastDay {
                day,
                balance: Quantiles::from_minor(closes, query.currency)?,
            });
        }

        let plan = rank_cover(&inputs.cover_options, median_gap, query.currency)?;
        let narrative = match median_gap {
            Some((day, gap)) => format!(
                "Первый кассовый разрыв по медианному сценарию — {day}. Дефицит — {gap} мин. ед. {}. Резерв ЕНС на горизонте — {} мин. ед.",
                query.currency, reserve.minor
            ),
            None => format!(
                "На горизонте {} дней медианный остаток не опускается ниже нуля. Резерв ЕНС — {} мин. ед. {}.",
                query.horizon_days, reserve.minor, query.currency
            ),
        };
        Ok(CashGapForecast {
            free_cash_b0: opening,
            ens_upcoming_reserve: reserve,
            daily_series: daily,
            min_balance: Quantiles::from_minor(minima, query.currency)?,
            first_gap_days: gaps,
            narrative_summary_ru: narrative,
            drilldown_trace: trace,
            gap_cover_plan: plan,
        })
    }
}

fn rank_cover(
    options: &[CoverOption],
    gap: Option<(BusinessDate, i128)>,
    currency: CurrencyCode,
) -> Result<Vec<CoverRecommendation>, ProblemDetails> {
    let Some((day, mut remaining)) = gap else {
        return Ok(Vec::new());
    };
    let mut ranked: Vec<_> = options.iter().filter(|o| o.available_day <= day).collect();
    ranked.sort_by_key(|o| (o.action, o.available_day, &o.source_id));
    let mut seen = BTreeSet::new();
    let mut plan = Vec::new();
    for option in ranked {
        if !seen.insert(&option.source_id) {
            return Err(invalid("Duplicate gap cover source"));
        }
        let n = remaining.min(unsigned(option.capacity, currency)?);
        if n > 0 {
            plan.push(CoverRecommendation {
                source_id: option.source_id.clone(),
                action: option.action,
                amount: WireMoney::new(i64::try_from(n).map_err(invalid)?, currency),
            });
            remaining -= n;
        }
    }
    Ok(plan)
}
