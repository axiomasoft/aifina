//! Reduce trial balances and signed drilldown membership without retaining journal rows.
use super::*;
use crate::{
    planner::expand_bifurcate_rollup::SettlementGrain,
    reports::general_ledger_official::MonthlyLedger,
};

#[derive(Default)]
pub(super) struct Cells(BTreeMap<(BusinessDate, AccountId, LegSide), DrilldownCell>);

impl Cells {
    pub(super) fn sign(
        &self,
        scope: DrilldownScope,
        side: LegSide,
        watermark: u64,
        key: &[u8; 32],
    ) -> Result<String, ProblemDetails> {
        match self
            .0
            .get(&(scope.period.start(), scope.account.clone(), side))
        {
            Some(cell) => cell.sign(key),
            None => DrilldownCell::new(scope, watermark).sign(key),
        }
        .map_err(invalid)
    }
}

#[derive(Default)]
pub(super) struct Balances {
    pub(super) trial: Option<TrialBalanceFold>,
    pub(super) monthly: Option<MonthlyLedger>,
    pub(super) booked: BTreeMap<AccountId, i128>,
    pub(super) cells: Cells,
}

impl Balances {
    pub(super) fn new(p: &Report, snapshot: &Snapshot) -> Result<Self, ProblemDetails> {
        let mut state = Self::default();
        match p.request.view_key.as_str() {
            "reports.account_osv" if p.f.account_id.is_none() => {
                return Err(invalid("accountId required"));
            }
            "reports.ledger" => {
                state.monthly = Some(
                    MonthlyLedger::new(snapshot, p.f.period, SettlementGrain::Party)
                        .map_err(invalid)?,
                );
            }
            "reports.osv"
            | "reports.account_osv"
            | copilot::CLOSE
            | copilot::PROJECTION
            | copilot::TAX => {
                state.trial = Some(
                    TrialBalanceFold::new(Some(p.f.period), p.measure()?, SettlementGrain::Party)
                        .map_err(invalid)?,
                );
            }
            _ => {}
        }
        Ok(state)
    }

    pub(super) fn consume(
        &mut self,
        ctx: &TenantCtx,
        p: &Report,
        snapshot: &Snapshot,
        line: &ReportLine,
        close: bool,
    ) -> Result<bool, ProblemDetails> {
        let key = p.request.view_key.as_str();
        let window = if let Some(ledger) = &mut self.monthly {
            let Some(window) = ledger.push(snapshot, line).map_err(invalid)? else {
                return Ok(true);
            };
            if line.kind == AccountKind::OffBalance || p.measure()? != AccountingLayer::Bu {
                return Ok(true);
            }
            window
        } else if let Some(balance) = &mut self.trial {
            balance.push(snapshot, line).map_err(invalid)?;
            if balance.layer() != AccountingLayer::Bu {
                return Ok(true);
            }
            p.f.period
        } else {
            return Ok(false);
        };
        if !(window.start()..=window.end()).contains(&line.occurred_on) {
            return Ok(true);
        }
        if key == copilot::CLOSE && close && p.f.postings.is_empty() {
            let n = i128::from(line.bu.minor);
            *self.booked.entry(line.account.clone()).or_default() +=
                if line.side == LegSide::Debit { n } else { -n };
        }
        let selected = match key {
            copilot::TAX => false,
            copilot::PROJECTION => p.f.scenario.as_ref().is_some_and(|s| {
                let (dr, cr) = s.accounts();
                (match line.side {
                    LegSide::Debit => dr,
                    LegSide::Credit => cr,
                }) == &line.account
            }),
            "reports.account_osv" => p.f.account_id.as_ref() == Some(&line.account),
            _ => true,
        };
        if selected && line.kind != AccountKind::OffBalanceBridge {
            self.cells
                .0
                .entry((window.start(), line.account.clone(), line.side))
                .or_insert_with(|| {
                    DrilldownCell::new(
                        scope(ctx, &p.f, &line.account, window),
                        snapshot.pinned_watermark,
                    )
                })
                .push(line, true)
                .map_err(invalid)?;
        }
        Ok(true)
    }
}
