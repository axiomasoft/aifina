//! Monthly statutory ledger with brought-forward opening and closing balances.
use super::{
    ReportLine, Snapshot,
    trial_balance_osv::{Accounts, TrialBalanceFold},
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
    let mut ledger = MonthlyLedger::new(snapshot, period, grain)?;
    for line in lines {
        ledger.push(snapshot, line)?;
    }
    ledger.finish(usize::MAX)
}

pub(crate) struct MonthlyLedger {
    period: DateRange,
    grain: SettlementGrain,
    active: BTreeMap<BusinessDate, TrialBalanceFold>,
}

impl MonthlyLedger {
    pub(crate) fn new(
        snapshot: &Snapshot,
        period: DateRange,
        grain: SettlementGrain,
    ) -> Result<Self, &'static str> {
        if snapshot.book != BookScope::Rsbu {
            return Err("ERR_STATUTORY_BOOK");
        }
        Ok(Self {
            period,
            grain,
            active: BTreeMap::new(),
        })
    }

    pub(crate) fn window(period: DateRange, date: BusinessDate) -> Result<DateRange, &'static str> {
        let date = date.max(period.start()).inner();
        let first = date.first_of_month();
        let last = date.last_of_month();
        let start = BusinessDate::new(first.year(), first.month(), first.day())
            .map_err(|_| "ERR_QUERY_PERIOD")?;
        let end = BusinessDate::new(last.year(), last.month(), last.day())
            .map_err(|_| "ERR_QUERY_PERIOD")?;
        DateRange::new(start.max(period.start()), end.min(period.end()))
            .map_err(|_| "ERR_QUERY_PERIOD")
    }

    pub(crate) fn push(
        &mut self,
        snapshot: &Snapshot,
        line: &ReportLine,
    ) -> Result<Option<DateRange>, &'static str> {
        if line.occurred_on > self.period.end() {
            return Ok(None);
        }
        let window = Self::window(self.period, line.occurred_on)?;
        let month = match self.active.entry(window.start()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(TrialBalanceFold::new(
                Some(window),
                AccountingLayer::Bu,
                self.grain,
            )?),
        };
        month.push(snapshot, line)?;
        Ok(Some(window))
    }

    pub(crate) fn finish(
        mut self,
        mut remaining: usize,
    ) -> Result<BTreeMap<BusinessDate, Accounts>, &'static str> {
        let mut start = self.period.start();
        let mut prior = None;
        let mut months = BTreeMap::new();
        loop {
            let window = Self::window(self.period, start)?;
            let mut month = match self.active.remove(&start) {
                Some(active) => active,
                None => TrialBalanceFold::new(Some(window), AccountingLayer::Bu, self.grain)?,
            };
            if let Some(previous) = prior {
                month.bring_forward(previous)?;
            }
            let accounts = month.finish()?.accounts;
            remaining = remaining
                .checked_sub(accounts.len())
                .ok_or("report exceeds requested limit")?;
            months.insert(start, accounts);
            prior = Some(month);
            if window.end() == self.period.end() {
                break;
            }
            start = window
                .end()
                .checked_add_days(1)
                .map_err(|_| "ERR_QUERY_PERIOD")?;
        }
        Ok(months)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::{Unit, tests::line, trial_balance_osv::trial_balance_osv};
    use aifina_core::{CurrencyCode, Money, PartyId};
    use aifina_ledger::domain::coa::{AccountKind, LegSide};

    #[test]
    fn ledger_carries_each_party_across_empty_month_and_partial_windows()
    -> Result<(), Box<dyn std::error::Error>> {
        let c = CurrencyCode::EUR;
        let mut lines = Vec::new();
        // Publication order differs from economic order. The first movement
        // belongs to the last month, the second is prior to the first window.
        for (seq, month, day, debit, credit, minor) in [
            (1, 3, 2, 1, 2, 20),
            (2, 1, 3, 2, 1, 100),
            (3, 1, 24, 1, 2, 75),
        ] {
            let date = BusinessDate::new(2026, month, day)?;
            for (id, side) in [(debit, LegSide::Debit), (credit, LegSide::Credit)] {
                let mut row = line(seq, id, side, Money::new(minor, c)?)?;
                row.occurred_on = date;
                row.kind = AccountKind::ActivePassive;
                row.party = Some(PartyId::from_parts(0, 0, seq));
                lines.push(row);
            }
        }
        let scope = Snapshot {
            org: lines[0].org.clone(),
            book: BookScope::Rsbu,
            pinned_watermark: 3,
        };
        let period = DateRange::new(
            BusinessDate::new(2026, 1, 12)?,
            BusinessDate::new(2026, 3, 5)?,
        )?;
        let grain = SettlementGrain::Party;
        let months = general_ledger_official(&scope, period, grain, &lines)?;
        assert_eq!(months.len(), 3);
        for (start, accounts) in &months {
            let window = MonthlyLedger::window(period, *start)?;
            let expected = trial_balance_osv(&scope, window, AccountingLayer::Bu, grain, &lines)?;
            assert_eq!(accounts, &expected.accounts);
        }
        let mut trial = TrialBalanceFold::new(Some(period), AccountingLayer::Bu, grain)?;
        for row in &lines {
            trial.push(&scope, row)?;
        }
        let closing = trial.projected_closing(&lines[0].account, Unit::Currency(c), -30)?;
        assert_eq!((closing.dr, closing.cr), (95, 130));
        Ok(())
    }
}
