//! Historical card takings become available on their settlement value date.
use super::query::{CashGapForecastQuery, Quantiles, TraceEntry, WorkCalendar, unsigned};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails};
use std::collections::{BTreeMap, BTreeSet};

/// Unsettled actual acquirer batch (ledger 57.03).
pub struct PendingSettlement {
    /// Batch identifier.
    pub source_id: PrefixedUlid,
    /// Expected bank value date.
    pub value_day: BusinessDate,
    /// Net settlement after fees.
    pub net: Money,
}

/// Historical net daily takings and the balance awaiting settlement at close.
#[derive(Default)]
pub struct AcquiringFlows {
    /// Daily net card sales over the preceding eight weeks. Absent days have zero sales.
    pub daily_sales: BTreeMap<BusinessDate, Money>,
    /// Actual pending settlements, distinct from future projected sales.
    pub clearing: Vec<PendingSettlement>,
}

/// Eight-week nearest-rank weekday quantiles, shifted to bank settlement days.
pub struct B2cSeasonalInflowProjector;

impl B2cSeasonalInflowProjector {
    /// Project pending batches and future card takings through the end of the horizon.
    pub fn project(
        query: &CashGapForecastQuery,
        calendar: &WorkCalendar,
        flows: &AcquiringFlows,
    ) -> Result<Vec<TraceEntry>, ProblemDetails> {
        let end = query.end()?;
        let first = query.as_of_day.checked_add_days(1).map_err(invalid)?;
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        for row in &flows.clearing {
            if !seen.insert(&row.source_id) {
                return Err(invalid("Duplicate acquiring batch"));
            }
            let amount = unsigned(row.net, query.currency)?;
            let day = calendar.payment_workday(row.value_day.max(first))?;
            if day <= end {
                trace.push(TraceEntry {
                    day,
                    source_id: Some(row.source_id.clone()),
                    reason: "clearing_57_03",
                    contribution: Quantiles::from_minor([amount; 3], query.currency)?,
                });
            }
        }
        if flows.daily_sales.is_empty() {
            return Ok(trace);
        }
        let mut history = [[0_i128; 8]; 7];
        for offset in 0..56 {
            let day = query.as_of_day.checked_add_days(-offset).map_err(invalid)?;
            if let Some(amount) = flows.daily_sales.get(&day) {
                history[weekday(day)][offset as usize / 7] = unsigned(*amount, query.currency)?;
            }
        }
        for samples in &mut history {
            samples.sort_unstable();
        }
        for offset in 1..i32::from(query.horizon_days) {
            let sale = query.as_of_day.checked_add_days(offset).map_err(invalid)?;
            let samples = history[weekday(sale)];
            if samples[7] == 0 {
                continue;
            }
            let day = calendar.next_settlement_day(sale)?;
            if day <= end {
                trace.push(TraceEntry {
                    day,
                    source_id: None,
                    reason: "weekday_card_sales",
                    contribution: Quantiles::from_minor(
                        [samples[0], samples[3], samples[7]],
                        query.currency,
                    )?,
                });
            }
        }
        Ok(trace)
    }
}

fn weekday(day: BusinessDate) -> usize {
    day.inner().weekday().to_monday_zero_offset() as usize
}
