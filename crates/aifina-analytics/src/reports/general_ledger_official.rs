//! Monthly statutory ledger with brought-forward opening and closing balances.
use super::{
    ReportLine, Snapshot,
    trial_balance_osv::{Accounts, trial_balance_osv},
};
use crate::planner::{
    expand_bifurcate_rollup::SettlementGrain, semantic_query_v2::AccountingLayer,
};
use aifina_core::{BusinessDate, DateRange};
use aifina_ledger::domain::coa::BookScope;
use std::collections::BTreeMap;

/// Monthly on-balance accounts. The first and last month respect the exact
/// requested dates, including months with an opening balance and no activity.
pub fn general_ledger_official(
    snapshot: &Snapshot,
    period: DateRange,
    grain: SettlementGrain,
    lines: &[ReportLine],
) -> Result<BTreeMap<BusinessDate, Accounts>, &'static str> {
    if snapshot.book != BookScope::Rsbu {
        return Err("ERR_STATUTORY_BOOK");
    }
    let mut start = period.start();
    let mut months = BTreeMap::new();
    while start <= period.end() {
        let last = start.inner().last_of_month();
        let end = BusinessDate::new(last.year(), last.month(), last.day())
            .map_err(|_| "ERR_QUERY_PERIOD")?
            .min(period.end());
        let osv = trial_balance_osv(
            snapshot,
            DateRange::new(start, end).map_err(|_| "ERR_QUERY_PERIOD")?,
            AccountingLayer::Bu,
            grain,
            lines,
        )?;
        months.insert(start, osv.accounts);
        if end == period.end() {
            break;
        }
        start = end.checked_add_days(1).map_err(|_| "ERR_QUERY_PERIOD")?;
    }
    Ok(months)
}
