//! Pure multi-entity consolidation planner (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`) over
//! management and elimination books (`0` SQL drivers, `0` country tokens).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{AccountId, ActorId, CurrencyCode, Money, OrgId, TaxId};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::cqrs::QueryRequest;

use crate::{
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::{
        query_cost_guard::{Expansion, QueryCostGuard},
        semantic_query_v2::{AccountingLayer, Metric, PeriodAccess, SemanticQueryPlan},
    },
    reports::{
        ReportLine,
        mgmt_balance_and_cashflow::{
            BalanceClass, CashFlow, IndirectCashInputs, ManagementBalance, cash_flow,
            management_balance,
        },
        mgmt_cascade_pnl_and_bridge::{CascadePnl, PnlInputs},
    },
};

/// One organization registered in the consolidation perimeter and filing-unit hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerimeterMember {
    /// Member organization identifier.
    pub org_id: OrgId,
    /// Filing unit identifier.
    pub filing_unit_id: TaxId,
    /// Optional parent filing unit.
    pub parent_filing_unit_id: Option<TaxId>,
    /// True only for the virtual elimination organization emitting `MGMT_ELIM`.
    pub is_elimination_entity: bool,
}

/// Grouping mode mirroring SQL `ROLLUP` / `CUBE` bitmasks (`grpMask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsolidationGrouping {
    /// Hierarchical `ROLLUP(filing_unit, org, account)` -> masks `0, 1, 3, 7`.
    Rollup,
    /// Full `CUBE(filing_unit, org, account)` -> masks `0..=7`.
    Cube,
}

/// One aggregated `ROLLUP` or `CUBE` row with `grp_mask` and verifiable drill-down tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidatedRollupRow {
    /// SQL `GROUPING(filing_unit, org, account)` bitmask (`bit2=filing_unit, bit1=org, bit0=account`).
    pub grp_mask: u8,
    /// Grouping filing unit (`None` when rolled up).
    pub filing_unit_id: Option<TaxId>,
    /// Grouping organization (`None` when rolled up).
    pub org_id: Option<OrgId>,
    /// Grouping account (`None` when rolled up).
    pub account: Option<AccountId>,
    /// Sum of member `MGMT` lines.
    pub mgmt_total: Money,
    /// Sum of virtual `MGMT_ELIM` lines.
    pub elim_total: Money,
    /// Consolidated total (`mgmt_total + elim_total`).
    pub consolidated_total: Money,
    /// Verifiable HMAC-SHA256 drill-down URIs for contributing cells.
    pub drilldown_tokens: Vec<String>,
}

/// Complete consolidated financial package produced by [`ConsolidatedSemanticQueryFacade`].
pub struct ConsolidatedReport {
    /// Compiled logical query plan.
    pub plan: SemanticQueryPlan,
    /// Selected cost-guard expansion strategy.
    pub expansion: Expansion,
    /// Consolidated management balance sheet (`Assets == Liabilities + Equity`).
    pub balance: ManagementBalance,
    /// Consolidated cascade P&L.
    pub pnl: CascadePnl,
    /// Consolidated cash flow statement.
    pub cash_flow: CashFlow,
    /// Grouped `ROLLUP`/`CUBE` rows with `grp_mask` and drill-down tokens.
    pub rollup_rows: Vec<ConsolidatedRollupRow>,
}

/// Storage-independent facade planning and evaluating `CONSOL = SUM(MGMT_i) + MGMT_ELIM`.
pub struct ConsolidatedSemanticQueryFacade;

impl ConsolidatedSemanticQueryFacade {
    /// Compiles `SemanticQueryPlan`, checks `QueryCostGuard` and perimeter books (`MGMT`/`MGMT_ELIM`),
    /// builds `ManagementBalance`/`CascadePnl`/`CashFlow`, `ROLLUP`/`CUBE`, and `DrilldownToken`s.
    #[expect(
        clippy::too_many_arguments,
        reason = "Stateless pure consolidation query facade"
    )]
    pub fn evaluate(
        request: &QueryRequest,
        guard: &QueryCostGuard,
        grouping: ConsolidationGrouping,
        currency: CurrencyCode,
        actor: &ActorId,
        watermark: u64,
        hmac_key: &[u8; 32],
        perimeter: &[PerimeterMember],
        lines: &[(TaxId, ReportLine, bool)],
        balance_rows: &[(BalanceClass, Money)],
        pnl_inputs: PnlInputs,
        cash: (IndirectCashInputs, &[Money], Money, Money),
    ) -> Result<ConsolidatedReport, &'static str> {
        let plan = SemanticQueryPlan::compile(
            request,
            Metric::Simple,
            AccountingLayer::Bu,
            PeriodAccess::Scoped,
        )?;
        let period = plan.period.ok_or("ERR_QUERY_PERIOD_SCOPE_REQUIRED")?;
        let masks: &[u8] = match grouping {
            ConsolidationGrouping::Rollup => &[0, 1, 3, 7],
            ConsolidationGrouping::Cube => &[0, 1, 2, 3, 4, 5, 6, 7],
        };
        let scan = u64::try_from(lines.len()).map_err(|_| "ERR_QUERY_OVERFLOW")?;
        let expansion = guard.assess(scan.max(1), u64::try_from(masks.len()).unwrap_or(8), scan)?;

        let members: BTreeMap<&OrgId, &PerimeterMember> =
            perimeter.iter().map(|m| (&m.org_id, m)).collect();
        type CellKey = (OrgId, BookScope, AccountId);
        type GroupKey = (u8, Option<TaxId>, Option<OrgId>, Option<AccountId>);
        let mut cells: BTreeMap<CellKey, Vec<(&ReportLine, bool)>> = BTreeMap::new();
        let mut buckets: BTreeMap<GroupKey, (i128, i128, BTreeSet<CellKey>)> = BTreeMap::new();

        for (filing_unit, line, visible) in lines {
            let m = members
                .get(&line.org)
                .ok_or("ERR_CONSOL_OUTSIDE_PERIMETER")?;
            let exp_book = if m.is_elimination_entity {
                BookScope::MgmtElim
            } else {
                BookScope::Mgmt
            };
            if &m.filing_unit_id != filing_unit
                || line.book != exp_book
                || line.bu.currency != currency
            {
                return Err("ERR_CONSOL_SCOPE");
            }
            if plan.classify_date(line.occurred_on).is_none() {
                continue;
            }
            let ckey = (line.org.clone(), line.book, line.account.clone());
            cells
                .entry(ckey.clone())
                .or_default()
                .push((line, *visible));
            for &mask in masks {
                let gkey = (
                    mask,
                    (mask & 4 == 0).then(|| filing_unit.clone()),
                    (mask & 2 == 0).then(|| line.org.clone()),
                    (mask & 1 == 0).then(|| line.account.clone()),
                );
                let acc = buckets.entry(gkey).or_default();
                if line.book == BookScope::MgmtElim {
                    acc.1 += i128::from(line.bu.minor);
                } else {
                    acc.0 += i128::from(line.bu.minor);
                }
                acc.2.insert(ckey.clone());
            }
        }

        let balance = management_balance(currency, balance_rows.iter().copied())?;
        let pnl = pnl_inputs.cascade().map_err(|_| "ERR_QUERY_OVERFLOW")?;
        let cf = cash_flow(cash.0, cash.1.iter().copied(), cash.2, cash.3)?;
        let mut tokens = BTreeMap::new();
        for (ckey, rows) in &cells {
            let scope = DrilldownScope {
                org: ckey.0.clone(),
                actor: actor.clone(),
                book: ckey.1,
                account: ckey.2.clone(),
                currency,
                period,
            };
            tokens.insert(
                ckey.clone(),
                DrilldownToken::issue(scope, watermark, rows, hmac_key)?,
            );
        }
        let to_m = |v: i128| {
            Money::new(
                i64::try_from(v).map_err(|_| "ERR_QUERY_OVERFLOW")?,
                currency,
            )
            .map_err(|_| "ERR_QUERY_OVERFLOW")
        };
        let mut rollup_rows = Vec::with_capacity(buckets.len());
        for ((grp_mask, filing_unit_id, org_id, account), (m, e, cset)) in buckets {
            let (mgmt_total, elim_total) = (to_m(m)?, to_m(e)?);
            let consolidated_total = mgmt_total
                .checked_add(elim_total)
                .map_err(|_| "ERR_QUERY_OVERFLOW")?;
            let drilldown_tokens = cset.iter().filter_map(|c| tokens.get(c).cloned()).collect();
            rollup_rows.push(ConsolidatedRollupRow {
                grp_mask,
                filing_unit_id,
                org_id,
                account,
                mgmt_total,
                elim_total,
                consolidated_total,
                drilldown_tokens,
            });
        }
        Ok(ConsolidatedReport {
            plan,
            expansion,
            balance,
            pnl,
            cash_flow: cf,
            rollup_rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{BusinessDate, DateRange, PrefixedUlid};
    use aifina_ledger::domain::coa::{AccountKind, LegSide};

    type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
    fn usd(m: i64) -> Res<Money> {
        Ok(Money::new(m, CurrencyCode::USD)?)
    }

    fn rline(
        org: &OrgId,
        book: BookScope,
        acc: &AccountId,
        seq: u64,
        minor: i64,
    ) -> Res<ReportLine> {
        let (z, amt) = (Money::zero(CurrencyCode::USD), usd(minor)?);
        Ok(ReportLine {
            org: org.clone(),
            book,
            committed_seq: seq,
            occurred_on: BusinessDate::new(2026, 3, 20)?,
            entry_seq: seq,
            line_id: PrefixedUlid::from_parts("jrn", 1, 0, seq)?,
            account: acc.clone(),
            kind: AccountKind::Active,
            side: LegSide::Debit,
            party: None,
            contract: None,
            bu: amt,
            nu: z,
            pr: z,
            vr: z,
            transaction: amt,
            quantity: None,
        })
    }

    #[test]
    fn consolidated_semantic_query_rollup_and_drilldown() -> Res {
        let (oa, ob, virt) = (
            OrgId::from_parts(1, 0, 1),
            OrgId::from_parts(1, 0, 2),
            OrgId::from_parts(1, 0, 9),
        );
        let (t1, t2) = (TaxId::from_parts(2, 0, 1), TaxId::from_parts(2, 0, 2));
        let (a1, a2, a3) = (
            AccountId::from_parts(3, 0, 1),
            AccountId::from_parts(3, 0, 2),
            AccountId::from_parts(3, 0, 3),
        );
        let (actor, key) = (ActorId::from_parts(4, 0, 1), [0x42_u8; 32]);
        let perim = [
            PerimeterMember {
                org_id: oa.clone(),
                filing_unit_id: t1.clone(),
                parent_filing_unit_id: None,
                is_elimination_entity: false,
            },
            PerimeterMember {
                org_id: ob.clone(),
                filing_unit_id: t2.clone(),
                parent_filing_unit_id: Some(t1.clone()),
                is_elimination_entity: false,
            },
            PerimeterMember {
                org_id: virt.clone(),
                filing_unit_id: t1.clone(),
                parent_filing_unit_id: None,
                is_elimination_entity: true,
            },
        ];
        let lines = vec![
            (
                t1.clone(),
                rline(&oa, BookScope::Mgmt, &a1, 1, 10_000)?,
                true,
            ),
            (t2, rline(&ob, BookScope::Mgmt, &a2, 2, 10_000)?, true),
            (
                t1.clone(),
                rline(&virt, BookScope::MgmtElim, &a3, 3, -20_00)?,
                true,
            ),
            (t1, rline(&virt, BookScope::MgmtElim, &a2, 4, -20_00)?, true),
        ];
        let mut req = QueryRequest {
            view_key: "holding.consolidated".into(),
            filters: Default::default(),
            cursor: None,
            limit: 100,
        };
        req.filters["period"]["start"] = "2026-03-01".into();
        req.filters["period"]["end"] = "2026-03-31".into();
        let z = usd(0)?;
        let bal = [
            (BalanceClass::Asset, usd(80_00)?),
            (BalanceClass::Equity, usd(80_00)?),
        ];
        let pnl = PnlInputs {
            revenue: usd(80_00)?,
            cost_of_sales: usd(30_00)?,
            operating_expense: z,
            depreciation: z,
            other_income: z,
            income_tax: z,
        };
        let cash = (
            IndirectCashInputs {
                opening: z,
                closing: z,
                net_income: z,
                noncash_adjustments: z,
                working_capital_adjustment: z,
            },
            &[z][..],
            z,
            z,
        );
        let guard = QueryCostGuard {
            max_scan_rows: 1_000,
            max_cells: 10_000,
        };
        let rep = ConsolidatedSemanticQueryFacade::evaluate(
            &req,
            &guard,
            ConsolidationGrouping::Rollup,
            CurrencyCode::USD,
            &actor,
            10,
            &key,
            &perim,
            &lines,
            &bal,
            pnl,
            cash,
        )?;
        assert_eq!(
            (
                rep.balance.assets,
                rep.balance.equity,
                rep.pnl.gross_profit,
                rep.cash_flow.direct
            ),
            (usd(80_00)?, usd(80_00)?, usd(50_00)?, z)
        );
        let grand = rep
            .rollup_rows
            .iter()
            .find(|r| r.grp_mask == 7)
            .ok_or("missing ROLLUP grand total")?;
        assert_eq!(
            (
                grand.mgmt_total,
                grand.elim_total,
                grand.consolidated_total,
                grand.drilldown_tokens.len()
            ),
            (usd(20_000)?, usd(-4_000)?, usd(16_000)?, 4)
        );
        let scope = DrilldownScope {
            org: virt,
            actor,
            book: BookScope::MgmtElim,
            account: a3,
            currency: CurrencyCode::USD,
            period: DateRange::new(
                BusinessDate::new(2026, 3, 1)?,
                BusinessDate::new(2026, 3, 31)?,
            )?,
        };
        let raw: Vec<ReportLine> = lines.into_iter().map(|(_, l, _)| l).collect();
        let tok = grand
            .drilldown_tokens
            .iter()
            .find_map(|u| DrilldownToken::verify(u, &scope, &key).ok())
            .ok_or("missing verifiable token")?;
        let hits = tok.contributing_rows(&raw);
        assert_eq!((hits.len(), hits[0].line_id.prefix()), (1, "jrn"));
        Ok(())
    }
}
