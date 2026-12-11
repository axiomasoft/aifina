//! Opening, turnover and closing by account, settlement leaf and measure unit.
use super::{OVERFLOW, ReportLine, Snapshot, Unit};
use crate::planner::{
    expand_bifurcate_rollup::{
        AccountKind as NormalSide, Balance, SettlementGrain, SettlementMovement,
        expand_bifurcate_rollup,
    },
    semantic_query_v2::{AccountingLayer, PeriodInput},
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

#[derive(Default)]
struct Activity<'a> {
    rows: Vec<(&'a ReportLine, i64, PeriodInput)>,
    debit: i128,
    credit: i128,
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

fn saldo(
    org: &aifina_core::OrgId,
    account: &AccountId,
    unit: &Unit,
    kind: NormalSide,
    grain: SettlementGrain,
    activity: &Activity<'_>,
    opening: bool,
) -> Result<Balance, &'static str> {
    let mut settlements = Vec::new();
    let mut leaves: BTreeMap<(Option<&PartyId>, Option<&PrefixedUlid>), i128> = BTreeMap::new();
    for &(line, n, role) in &activity.rows {
        if opening && role != PeriodInput::Opening {
            continue;
        }
        let signed = if line.side == LegSide::Debit {
            i128::from(n)
        } else {
            -i128::from(n)
        };
        if let (Unit::Currency(c), Some(party)) = (unit, &line.party) {
            settlements.push(SettlementMovement {
                org: org.clone(),
                account: account.clone(),
                party: party.clone(),
                contract: line.contract.clone(),
                amount: Money::new(narrow(signed)?, *c).map_err(|_| OVERFLOW)?,
            });
        } else {
            let contract = match (grain, &line.party) {
                (SettlementGrain::Contract, Some(_)) => {
                    Some(line.contract.as_ref().ok_or("ERR_SETTLEMENT_GRAIN")?)
                }
                _ => None,
            };
            *leaves.entry((line.party.as_ref(), contract)).or_default() += signed;
        }
    }
    let balance = if let Unit::Currency(c) = unit {
        expand_bifurcate_rollup(org, account, grain, kind, settlements)?
            .remove(c)
            .unwrap_or_default()
    } else {
        Balance::default()
    };
    let (mut dr, mut cr, mut warning) = (
        i128::from(balance.dr),
        i128::from(balance.cr),
        balance.warning,
    );
    for net in leaves.into_values() {
        match kind {
            NormalSide::Active => {
                dr += net;
                if net < 0 {
                    warning = Some("SYS_ACTIVE_RED_SALDO");
                }
            }
            NormalSide::Passive => {
                cr -= net;
                if net > 0 {
                    warning = Some("SYS_PASSIVE_RED_SALDO");
                }
            }
            NormalSide::ActivePassive if net >= 0 => dr += net,
            NormalSide::ActivePassive => cr -= net,
        }
    }
    Ok(Balance {
        dr: narrow(dr)?,
        cr: narrow(cr)?,
        warning,
    })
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
    if period.is_some_and(|p| p.start() > p.end()) {
        return Err("ERR_QUERY_PERIOD");
    }
    let mut grouped = BTreeMap::new();
    let mut control = BTreeMap::new();
    for line in lines {
        if !snapshot.contains(&line.org, line.book, line.committed_seq)?
            || account.is_some_and(|id| id != &line.account)
            || period.is_some_and(|p| line.occurred_on > p.end())
        {
            continue;
        }
        let Some((unit, n)) = line.measure(layer)? else {
            continue;
        };
        let opening = period.is_some_and(|p| line.occurred_on < p.start());
        let off = matches!(
            line.kind,
            AccountKind::OffBalance | AccountKind::OffBalanceBridge
        );
        if account.is_none() && layer == AccountingLayer::Bu {
            let net = control
                .entry((off, opening, unit.clone()))
                .or_insert(0_i128);
            *net += if line.side == LegSide::Debit {
                i128::from(n)
            } else {
                -i128::from(n)
            };
        }
        if line.kind == AccountKind::OffBalanceBridge {
            continue;
        }
        let (kind, activity) = grouped
            .entry((off, line.account.clone(), unit))
            .or_insert_with(|| (normal(line.kind), Activity::default()));
        if *kind != normal(line.kind) {
            return Err("ERR_ACCOUNT_NORMAL_SIDE");
        }
        let role = if opening {
            PeriodInput::Opening
        } else {
            match line.side {
                LegSide::Debit => activity.debit += i128::from(n),
                LegSide::Credit => activity.credit += i128::from(n),
            }
            PeriodInput::Movement
        };
        activity.rows.push((line, n, role));
    }
    if control.values().any(|net| *net != 0) {
        return Err("ERR_UNBALANCED_PARTITION");
    }
    let mut result = TrialBalance::default();
    for ((off, account, unit), (kind, activity)) in grouped {
        let balance = |opening| {
            saldo(
                &snapshot.org,
                &account,
                &unit,
                kind,
                grain,
                &activity,
                opening,
            )
        };
        let row = OsvRow {
            opening: balance(true)?,
            debit: narrow(activity.debit)?,
            credit: narrow(activity.credit)?,
            closing: balance(false)?,
        };
        let target = if off {
            &mut result.off_balance
        } else {
            &mut result.accounts
        };
        target.insert((account, unit), row);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::tests::line;
    use aifina_core::{CurrencyCode, QtyMicro};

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
