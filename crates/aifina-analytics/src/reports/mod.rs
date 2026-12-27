//! Storage-independent reports over tenant-authorized journal projections.
//! Storage implementations of [`aifina_ports::cqrs::SemanticQuery`] supply the
//! historical account dimensions, visibility scope and committed horizon.

pub mod account_analysis_and_chess;
pub mod account_osv_and_card;
pub mod general_ledger_official;
pub mod logistics_variance;
pub mod mgmt_balance_and_cashflow;
pub mod mgmt_cascade_pnl_and_bridge;
pub mod plan_fact_and_unit_economics;
pub mod trial_balance_osv;

use crate::planner::semantic_query_v2::AccountingLayer;
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid, QtyMicro,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};

const OVERFLOW: &str = "ERR_QUERY_OVERFLOW";

/// Authority and committed prefix shared by every branch of a report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    /// Authorized tenant.
    pub org: OrgId,
    /// Single reporting book.
    pub book: BookScope,
    /// Last committed sequence visible to this read.
    pub pinned_watermark: u64,
}

impl Snapshot {
    pub(crate) fn contains(
        &self,
        org: &OrgId,
        book: BookScope,
        seq: u64,
    ) -> Result<bool, &'static str> {
        if org != &self.org {
            return Err("ERR_QUERY_TENANT_SCOPE");
        }
        Ok(self.book == book && (1..=self.pinned_watermark).contains(&seq))
    }
}

/// A visible, sealed journal line with its historical reporting dimensions.
#[derive(Clone, Debug)]
pub struct ReportLine {
    /// Tenant owning this line and its resolved dimensions.
    pub org: OrgId,
    /// Actual book of emission.
    pub book: BookScope,
    /// Publication sequence, distinct from display order.
    pub committed_seq: u64,
    /// Effective posting date.
    pub occurred_on: BusinessDate,
    /// Within-date entry ordering.
    pub entry_seq: u64,
    /// Unique final key in account card order.
    pub line_id: PrefixedUlid,
    /// Stable account identity.
    pub account: AccountId,
    /// Historical normal side / off-balance classification.
    pub kind: AccountKind,
    /// Debit or credit before applying signed storno.
    pub side: LegSide,
    /// Settlement dimensions when the account uses them.
    pub party: Option<PartyId>,
    /// Settlement contract, within party.
    pub contract: Option<PrefixedUlid>,
    /// Functional book value.
    pub bu: Money,
    /// Tax valuation.
    pub nu: Money,
    /// Permanent difference.
    pub pr: Money,
    /// Temporary difference.
    pub vr: Money,
    /// Original transaction amount.
    pub transaction: Money,
    /// Physical movement and its unit of measure.
    pub quantity: Option<(PrefixedUlid, QtyMicro)>,
}

/// Units may only offset inside one measure partition.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Unit {
    /// Accounting or transaction currency.
    Currency(CurrencyCode),
    /// Unit of physical quantity at micro scale.
    Quantity(PrefixedUlid),
}

impl ReportLine {
    fn measure(&self, layer: AccountingLayer) -> Result<Option<(Unit, i64)>, &'static str> {
        use AccountingLayer::*;
        let amount = match layer {
            Bu => self.bu,
            Nu => self.nu,
            Pr => self.pr,
            Vr => self.vr,
            Cur => self.transaction,
            Check => self
                .bu
                .checked_sub(self.nu)
                .and_then(|n| n.checked_sub(self.pr))
                .and_then(|n| n.checked_sub(self.vr))
                .map_err(|_| "ERR_CHECK_MEASURES")?,
            Qty => {
                return Ok(self
                    .quantity
                    .as_ref()
                    .map(|(unit, q)| (Unit::Quantity(unit.clone()), q.raw())));
            }
        };
        if layer != Cur && amount.currency != self.bu.currency {
            return Err("ERR_REPORT_CURRENCY");
        }
        Ok(Some((Unit::Currency(amount.currency), amount.minor)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use super::{
        account_analysis_and_chess::{ChessOptions, Correspondence, account_analysis, chess},
        general_ledger_official::general_ledger_official,
        mgmt_balance_and_cashflow::{
            BalanceClass, IndirectCashInputs, cash_flow, management_balance,
        },
        mgmt_cascade_pnl_and_bridge::{BridgeGroup, PnlInputs, profit_bridge},
        plan_fact_and_unit_economics::{plan_fact, unit_economics},
        trial_balance_osv::trial_balance_osv,
    };
    use crate::planner::{expand_bifurcate_rollup::SettlementGrain, pivot_2d_compiler::PivotPlan};
    use aifina_core::{DateRange, canonicalize_jcs_bytes};
    use aifina_ledger::domain::journal::ReconBridgeCode;
    use std::collections::BTreeMap;

    pub(crate) fn line(
        seq: u64,
        account: u64,
        side: LegSide,
        amount: Money,
    ) -> Result<ReportLine, Box<dyn std::error::Error>> {
        let org = OrgId::from_parts(0, 0, 1);
        Ok(ReportLine {
            org,
            book: BookScope::Rsbu,
            committed_seq: seq,
            occurred_on: BusinessDate::new(2026, 1, 1)?,
            entry_seq: seq,
            line_id: PrefixedUlid::from_parts("jln", seq, 0, account)?,
            account: AccountId::from_parts(0, 0, account),
            kind: if account == 3 {
                AccountKind::Passive
            } else {
                AccountKind::Active
            },
            side,
            party: None,
            contract: None,
            bu: amount,
            nu: amount,
            pr: Money::zero(amount.currency),
            vr: Money::zero(amount.currency),
            transaction: amount,
            quantity: None,
        })
    }

    #[test]
    fn report_smoke_balanced_sale_and_cash_receipt() -> Result<(), Box<dyn std::error::Error>> {
        let c = CurrencyCode::EUR;
        let m = |n| Money::new(n, c);
        let zero = m(0)?;
        let sale = m(12_500)?;
        let receipt = m(9_000)?;
        let usd = Money::new(80, CurrencyCode::USD)?;
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        for (seq, dr, cr, amount) in [
            (1, 2, 3, sale),
            (2, 1, 2, receipt),
            (3, 2, 3, usd),
            (4, 1, 2, usd),
        ] {
            let debit = line(seq, dr, LegSide::Debit, amount)?;
            let credit = line(seq, cr, LegSide::Credit, amount)?;
            pairs.push(Correspondence {
                org: debit.org.clone(),
                book: debit.book,
                committed_seq: seq,
                occurred_on: debit.occurred_on,
                debit: debit.account.clone(),
                credit: credit.account.clone(),
                amount,
                internal_reclass: false,
            });
            lines.extend([debit, credit]);
        }
        let scope = Snapshot {
            org: lines[0].org.clone(),
            book: BookScope::Rsbu,
            pinned_watermark: 3,
        };
        let period = DateRange::new(lines[0].occurred_on, BusinessDate::new(2026, 2, 28)?)?;
        let grain = SettlementGrain::Party;
        let osv = trial_balance_osv(&scope, period, AccountingLayer::Bu, grain, &lines)?;
        let gl = general_ledger_official(&scope, period, grain, &lines)?;
        assert_eq!(gl[&period.start()], osv.accounts);
        let account_key = |id, c| (AccountId::from_parts(0, 0, id), Unit::Currency(c));
        let cash = &osv.accounts[&account_key(1, c)];
        let receivable = &osv.accounts[&account_key(2, c)];
        let revenue = &osv.accounts[&account_key(3, c)];
        assert_eq!(
            (
                cash.debit,
                receivable.debit,
                receivable.credit,
                revenue.credit
            ),
            (9_000, 12_500, 9_000, 12_500)
        );
        assert_eq!(osv.accounts[&account_key(2, usd.currency)].closing.dr, 80);
        let feb = &gl[&BusinessDate::new(2026, 2, 1)?][&account_key(2, c)];
        assert_eq!(
            (feb.opening.dr, feb.debit, feb.closing.dr),
            (3_500, 0, 3_500)
        );
        let pivot = PivotPlan::compile(&crate::turnover::COST, 3, 3, [4, 4])?;
        let cells = chess(
            &scope,
            period,
            ChessOptions::default(),
            &pivot,
            1,
            &pairs,
            &pairs,
        )?;
        assert_eq!(cells.len(), 3);
        let internal = Correspondence {
            internal_reclass: true,
            ..pairs[0].clone()
        };
        let isolated = |options| {
            chess(
                &scope,
                period,
                options,
                &pivot,
                0,
                &[],
                std::slice::from_ref(&internal),
            )
        };
        assert!(isolated(ChessOptions::default())?.is_empty());
        assert_eq!(
            isolated(ChessOptions {
                include_internal_reclass: true
            })?
            .values()
            .next(),
            Some(&sale)
        );
        let analysis = account_analysis(&AccountId::from_parts(0, 0, 2), &cells);
        for (id, row) in [(1, cash), (2, receivable), (3, revenue)] {
            let acc = AccountId::from_parts(0, 0, id);
            let turnover = |debit| {
                cells
                    .iter()
                    .filter(|(k, _)| {
                        k.currency == c
                            && (if debit { &k.row } else { &k.column }) == acc.as_prefixed()
                    })
                    .map(|(_, money)| money.minor)
                    .sum::<i64>()
            };
            assert_eq!((turnover(true), turnover(false)), (row.debit, row.credit));
        }
        assert_eq!(analysis.len(), 3);

        let mgmt_lines: Vec<_> = lines
            .iter()
            .cloned()
            .map(|mut l| {
                l.book = BookScope::Mgmt;
                l
            })
            .collect();
        let mgmt = trial_balance_osv(
            &Snapshot {
                book: BookScope::Mgmt,
                ..scope.clone()
            },
            period,
            AccountingLayer::Bu,
            grain,
            &mgmt_lines,
        )?;
        let statutory = m(revenue.closing.cr)?;
        let cash = &mgmt.accounts[&account_key(1, c)];
        let receivable = &mgmt.accounts[&account_key(2, c)];
        let revenue = &mgmt.accounts[&account_key(3, c)];
        let pnl = PnlInputs {
            revenue: m(revenue.credit)?,
            cost_of_sales: zero,
            operating_expense: zero,
            depreciation: zero,
            other_income: zero,
            income_tax: zero,
        }
        .cascade()?;
        let sale_group = BridgeGroup {
            code: ReconBridgeCode::Identical,
            profits: BTreeMap::from([(BookScope::Rsbu, statutory), (BookScope::Mgmt, pnl.pre_tax)]),
        };
        let groups = std::slice::from_ref(&sale_group);
        let bridge = profit_bridge(pnl.pre_tax, statutory, groups)?;
        assert_eq!(bridge.differences.len(), 10);
        assert_eq!(
            bridge.differences[&ReconBridgeCode::PriorPeriodRestatement84],
            zero
        );
        assert_eq!(bridge.unexplained_residual_minor, 0);
        assert!(profit_bridge(m(12_501)?, statutory, groups).is_err());
        let restatement = BridgeGroup {
            code: ReconBridgeCode::PriorPeriodRestatement84,
            profits: BTreeMap::from([(BookScope::Rsbu, zero), (BookScope::Mgmt, m(25)?)]),
        };
        let bridge = profit_bridge(
            pnl.pre_tax.checked_add(m(25)?)?,
            statutory,
            &[sale_group, restatement],
        )?;
        assert_eq!(
            bridge.differences[&ReconBridgeCode::PriorPeriodRestatement84],
            m(25)?
        );
        let balance = management_balance(
            c,
            [
                (BalanceClass::Asset, m(cash.closing.dr)?),
                (BalanceClass::Asset, m(receivable.closing.dr)?),
                (BalanceClass::Equity, pnl.net_income),
            ],
        )?;
        assert_eq!(balance.assets, sale);
        assert_eq!(
            balance.assets,
            balance.liabilities.checked_add(balance.equity)?
        );
        let flow = cash_flow(
            IndirectCashInputs {
                opening: m(cash.opening.dr)?,
                closing: m(cash.closing.dr)?,
                net_income: pnl.net_income,
                noncash_adjustments: zero,
                working_capital_adjustment: m(-receivable.closing.dr)?,
            },
            [receipt],
            zero,
            zero,
        )?;
        assert_eq!(
            (flow.direct, flow.indirect, flow.change_in_cash),
            (receipt, receipt, receipt)
        );
        assert_eq!(
            canonicalize_jcs_bytes(&flow.direct)?,
            br#"{"currency":"EUR","minor":"9000"}"#
        );
        assert_eq!(plan_fact(m(32)?, m(33)?)?.variance_bps, Some(313));
        assert_eq!(plan_fact(zero, sale)?.variance_bps, None);
        assert!(plan_fact(usd, receipt).is_err());
        assert!(plan_fact(m(-aifina_core::MAX_GL_MINOR)?, sale).is_err());
        assert_eq!(unit_economics(m(11)?, m(2)?, 2)?.contribution, m(5)?);
        Ok(())
    }
}
