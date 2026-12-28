//! Opening, turnover and closing by account, settlement leaf and measure unit.
use super::{OVERFLOW, ReportLine, Snapshot, Unit};
use crate::planner::{
    expand_bifurcate_rollup::{AccountKind as NormalSide, Balance, SettlementGrain, split},
    semantic_query_v2::AccountingLayer,
};
use aifina_core::{AccountId, DateRange, Money, PartyId, PrefixedUlid};
use aifina_ledger::domain::coa::{AccountKind, LegSide};
use std::collections::BTreeMap;

/// A row in one unit. Negative normal-side saldos retain the planner's warning.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OsvRow {
    /// Expanded opening saldo.
    pub opening: Balance,
    /// Signed debit turnover.
    pub debit: i64,
    /// Signed credit turnover.
    pub credit: i64,
    /// Expanded closing saldo.
    pub closing: Balance,
}

/// Visible balances for a single partition. The technical bridge participates
/// in off-balance validation but is omitted from the published accounts.
pub type Accounts = BTreeMap<(AccountId, Unit), OsvRow>;

/// Separately validated on-balance and off-balance partitions.
#[derive(Default, Debug)]
pub struct TrialBalance {
    /// Ordinary accounts.
    pub accounts: Accounts,
    /// Off-balance accounts (I1b).
    pub off_balance: Accounts,
}

type Leaf = (Option<PartyId>, Option<PrefixedUlid>);

#[derive(Default)]
struct Activity {
    // Opening and closing net per settlement leaf, independent of SQL batch boundaries.
    leaves: BTreeMap<Leaf, (i128, i128)>,
    debit: i128,
    credit: i128,
}

fn add(total: &mut i128, amount: i128) -> Result<(), &'static str> {
    *total = total.checked_add(amount).ok_or(OVERFLOW)?;
    Ok(())
}

fn narrow(n: i128) -> Result<i64, &'static str> {
    i64::try_from(n).map_err(|_| OVERFLOW)
}

fn normal(kind: AccountKind) -> NormalSide {
    match kind {
        AccountKind::Active => NormalSide::Active,
        AccountKind::Passive => NormalSide::Passive,
        _ => NormalSide::ActivePassive,
    }
}

impl Activity {
    fn saldo(&self, kind: NormalSide, unit: &Unit, opening: bool) -> Result<Balance, &'static str> {
        let mut dr = 0;
        let mut cr = 0;
        let mut warning = None;
        // Visit the unassigned leaf last. Monetary party totals must fit the
        // planner's Balance before combining them with unassigned movements.
        for ((party, _), &(before, after)) in self.leaves.iter().rev() {
            if party.is_none() && matches!(unit, Unit::Currency(_)) {
                narrow(dr)?;
                narrow(cr)?;
            }
            let (debit, credit, flag) = split(if opening { before } else { after }, kind)?;
            add(&mut dr, debit)?;
            add(&mut cr, credit)?;
            warning = warning.or(flag);
        }
        Ok(Balance {
            dr: narrow(dr)?,
            cr: narrow(cr)?,
            warning,
        })
    }
}

/// A complete trial balance can be reduced as rows arrive. The period and
/// measure stay fixed until both independent control partitions are checked.
pub(crate) struct TrialBalanceFold {
    period: Option<DateRange>,
    layer: AccountingLayer,
    grain: SettlementGrain,
    account: Option<AccountId>,
    grouped: BTreeMap<(bool, AccountId, Unit), (NormalSide, Activity)>,
    control: BTreeMap<(bool, bool, Unit), i128>,
}

impl TrialBalanceFold {
    pub(crate) fn new(
        period: Option<DateRange>,
        layer: AccountingLayer,
        grain: SettlementGrain,
    ) -> Result<Self, &'static str> {
        if period.is_some_and(|p| p.start() > p.end()) {
            return Err("ERR_QUERY_PERIOD");
        }
        Ok(Self {
            period,
            layer,
            grain,
            account: None,
            grouped: BTreeMap::new(),
            control: BTreeMap::new(),
        })
    }

    pub(crate) fn layer(&self) -> AccountingLayer {
        self.layer
    }

    pub(crate) fn push(
        &mut self,
        snapshot: &Snapshot,
        line: &ReportLine,
    ) -> Result<(), &'static str> {
        if !snapshot.contains(&line.org, line.book, line.committed_seq)?
            || self.account.as_ref().is_some_and(|id| id != &line.account)
            || self.period.is_some_and(|p| line.occurred_on > p.end())
        {
            return Ok(());
        }
        let Some((unit, n)) = line.measure(self.layer)? else {
            return Ok(());
        };
        let opening = self.period.is_some_and(|p| line.occurred_on < p.start());
        let off = matches!(
            line.kind,
            AccountKind::OffBalance | AccountKind::OffBalanceBridge
        );
        let signed = match line.side {
            LegSide::Debit => i128::from(n),
            LegSide::Credit => -i128::from(n),
        };
        if self.account.is_none() && self.layer == AccountingLayer::Bu {
            add(
                self.control
                    .entry((off, opening, unit.clone()))
                    .or_default(),
                signed,
            )?;
        }
        if line.kind == AccountKind::OffBalanceBridge {
            return Ok(());
        }
        if let (Unit::Currency(currency), Some(_)) = (&unit, &line.party) {
            Money::new(narrow(signed)?, *currency).map_err(|_| OVERFLOW)?;
        }
        let (kind, activity) = self
            .grouped
            .entry((off, line.account.clone(), unit))
            .or_insert_with(|| (normal(line.kind), Activity::default()));
        if *kind != normal(line.kind) {
            return Err("ERR_ACCOUNT_NORMAL_SIDE");
        }
        let contract = match (self.grain, &line.party) {
            (SettlementGrain::Contract, Some(_)) => {
                Some(line.contract.clone().ok_or("ERR_SETTLEMENT_GRAIN")?)
            }
            _ => None,
        };
        let (before, after) = activity
            .leaves
            .entry((line.party.clone(), contract))
            .or_default();
        add(after, signed)?;
        if opening {
            add(before, signed)?;
        } else {
            let turnover = match line.side {
                LegSide::Debit => &mut activity.debit,
                LegSide::Credit => &mut activity.credit,
            };
            add(turnover, i128::from(n))?;
        }
        Ok(())
    }

    // Carry only the expanded closing leaves, never last month's turnover.
    pub(super) fn bring_forward(&mut self, previous: Self) -> Result<(), &'static str> {
        for (key, (normal, prior)) in previous.grouped {
            let (kind, current) = self
                .grouped
                .entry(key)
                .or_insert_with(|| (normal, Activity::default()));
            if *kind != normal {
                return Err("ERR_ACCOUNT_NORMAL_SIDE");
            }
            for (leaf, (_, net)) in prior.leaves {
                let (opening, closing) = current.leaves.entry(leaf).or_default();
                add(opening, net)?;
                add(closing, net)?;
            }
        }
        Ok(())
    }

    // Proposed entries have no settlement party. Apply the overlay only to
    // the unassigned leaf, retaining the booked party balances and warnings.
    pub(crate) fn projected_closing(
        &mut self,
        account: &AccountId,
        unit: Unit,
        delta: i128,
    ) -> Result<Balance, &'static str> {
        let (kind, activity) = self
            .grouped
            .entry((false, account.clone(), unit.clone()))
            .or_insert_with(|| (NormalSide::ActivePassive, Activity::default()));
        add(
            &mut activity.leaves.entry((None, None)).or_default().1,
            delta,
        )?;
        activity.saldo(*kind, &unit, false)
    }

    pub(crate) fn finish(&self) -> Result<TrialBalance, &'static str> {
        if self.control.values().any(|net| *net != 0) {
            return Err("ERR_UNBALANCED_PARTITION");
        }
        let mut result = TrialBalance::default();
        for ((off, account, unit), (kind, activity)) in &self.grouped {
            let row = OsvRow {
                opening: activity.saldo(*kind, unit, true)?,
                debit: narrow(activity.debit)?,
                credit: narrow(activity.credit)?,
                closing: activity.saldo(*kind, unit, false)?,
            };
            let target = if *off {
                &mut result.off_balance
            } else {
                &mut result.accounts
            };
            target.insert((account.clone(), unit.clone()), row);
        }
        Ok(result)
    }
}

/// Compute one layer from a complete scoped journal prefix. BU movements must
/// balance independently in each currency and partition (including the bridge).
pub fn trial_balance_osv(
    snapshot: &Snapshot,
    period: DateRange,
    layer: AccountingLayer,
    grain: SettlementGrain,
    lines: &[ReportLine],
) -> Result<TrialBalance, &'static str> {
    scoped_osv(snapshot, Some(period), layer, grain, lines, None)
}

pub(super) fn scoped_osv(
    snapshot: &Snapshot,
    period: Option<DateRange>,
    layer: AccountingLayer,
    grain: SettlementGrain,
    lines: &[ReportLine],
    account: Option<&AccountId>,
) -> Result<TrialBalance, &'static str> {
    let mut fold = TrialBalanceFold::new(period, layer, grain)?;
    fold.account = account.cloned();
    for line in lines {
        fold.push(snapshot, line)?;
    }
    fold.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::tests::line;
    use aifina_core::{BusinessDate, CurrencyCode, QtyMicro};

    #[test]
    fn opening_and_storno_net_only_within_the_selected_grain()
    -> Result<(), Box<dyn std::error::Error>> {
        use LegSide::{Credit, Debit};
        let currency = CurrencyCode::EUR;
        let mut lines = Vec::new();
        let start = BusinessDate::new(2026, 2, 1)?;
        for (seq, party, contract, side, n) in [
            (1, Some(1), 1, Debit, 100),
            (2, Some(1), 2, Credit, 40),
            (3, Some(2), 3, Credit, 30),
            (4, Some(1), 1, Debit, -10),
            (5, None, 4, Debit, 5),
        ] {
            let amount = Money::new(n, currency)?;
            let mut leg = line(seq, 1, side, amount)?;
            leg.kind = AccountKind::ActivePassive;
            leg.party = party.map(|id| PartyId::from_parts(0, 0, id));
            leg.contract = Some(PrefixedUlid::from_parts("ctr", 0, 0, contract)?);
            if seq != 1 {
                leg.occurred_on = start;
            }
            let mut counter = line(seq, 2, if side == Debit { Credit } else { Debit }, amount)?;
            counter.occurred_on = leg.occurred_on;
            lines.extend([leg, counter]);
        }
        let snapshot = Snapshot {
            org: lines[0].org.clone(),
            book: lines[0].book,
            pinned_watermark: 5,
        };
        let period = DateRange::new(start, start)?;
        let run = |lines: &[ReportLine], grain| {
            trial_balance_osv(&snapshot, period, AccountingLayer::Bu, grain, lines)
        };
        for (grain, expected) in [
            (SettlementGrain::Party, (55, 30)),
            (SettlementGrain::Contract, (95, 70)),
        ] {
            let report = run(&lines, grain)?;
            let row = &report.accounts[&(lines[0].account.clone(), Unit::Currency(currency))];
            assert_eq!((row.opening.dr, row.opening.cr), (100, 0));
            assert_eq!((row.debit, row.credit), (-5, 70));
            assert_eq!((row.closing.dr, row.closing.cr), expected);
        }
        lines[0].contract = None;
        assert!(matches!(
            run(&lines, SettlementGrain::Contract),
            Err("ERR_SETTLEMENT_GRAIN")
        ));
        lines[1].occurred_on = start;
        assert!(matches!(
            run(&lines, SettlementGrain::Party),
            Err("ERR_UNBALANCED_PARTITION")
        ));
        Ok(())
    }

    #[test]
    fn report_smoke_off_balance_partition_and_layers() -> Result<(), Box<dyn std::error::Error>> {
        let euro = |n| Money::new(n, CurrencyCode::EUR);
        let mut asset = line(1, 1, LegSide::Debit, euro(100)?)?;
        let mut bridge = line(1, 2, LegSide::Credit, euro(100)?)?;
        bridge.kind = AccountKind::OffBalanceBridge;
        asset.kind = AccountKind::OffBalance;
        asset.nu = euro(70)?;
        asset.pr = euro(10)?;
        asset.vr = euro(20)?;
        asset.transaction = Money::new(115, CurrencyCode::USD)?;
        asset.quantity = Some((
            PrefixedUlid::from_parts("uom", 0, 0, 1)?,
            QtyMicro(2_000_000),
        ));
        let period = DateRange::new(asset.occurred_on, asset.occurred_on)?;
        let snapshot = Snapshot {
            org: asset.org.clone(),
            book: asset.book,
            pinned_watermark: 1,
        };
        let mut lines = [asset, bridge];
        let run = |layer, lines: &[ReportLine]| {
            trial_balance_osv(&snapshot, period, layer, SettlementGrain::Party, lines)
        };
        use AccountingLayer::*;
        for (layer, expected) in [
            (Bu, 100),
            (Nu, 70),
            (Pr, 10),
            (Vr, 20),
            (Check, 0),
            (Cur, 115),
            (Qty, 2_000_000),
        ] {
            let osv = run(layer, &lines)?;
            assert!(osv.accounts.is_empty());
            assert_eq!(osv.off_balance.len(), 1);
            let row = osv.off_balance.values().next().ok_or("missing account")?;
            assert_eq!((row.debit, row.closing.dr), (expected, expected));
        }
        lines[1].kind = AccountKind::Active;
        assert!(matches!(run(Bu, &lines), Err("ERR_UNBALANCED_PARTITION")));
        Ok(())
    }
}
