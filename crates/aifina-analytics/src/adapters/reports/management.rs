//! Account-role mappings come from the selected management report definition.
use super::*;
use crate::reports::{
    mgmt_balance_and_cashflow::{BalanceClass, IndirectCashInputs, cash_flow, management_balance},
    mgmt_cascade_pnl_and_bridge::{BridgeGroup, PnlInputs, profit_bridge},
    plan_fact_and_unit_economics::{plan_fact, unit_economics},
};
use serde_json::{Value, json};
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Role {
    Cash,
    WorkingAsset,
    WorkingLiability,
    Investing,
    Financing,
    Equity,
    Revenue,
    Cost,
    Expense,
    Depreciation,
    OtherIncome,
    Tax,
}
impl Role {
    fn profit(self) -> bool {
        matches!(
            self,
            Self::Revenue
                | Self::Cost
                | Self::Expense
                | Self::Depreciation
                | Self::OtherIncome
                | Self::Tax
        )
    }
}
pub(super) fn supports(key: &str) -> bool {
    matches!(
        key,
        "reports.pnl"
            | "reports.bridge"
            | "reports.balance"
            | "reports.cashflow"
            | "reports.plan_fact"
            | "reports.unit_economics"
    )
}

/// Keep role balances across SQL batches. Only cross-book reconciliation needs
/// per-group state in order to check each group's individual emission contract.
#[derive(Default)]
pub(super) struct Totals {
    opening: BTreeMap<Role, i128>,
    movements: BTreeMap<Role, i128>,
    bridge: BTreeMap<PrefixedUlid, BridgeGroup>,
    profits: BTreeMap<BookScope, i128>,
    operating: i128,
    investing: i128,
    financing: i128,
    noncash: i128,
}

fn role(p: &Report, id: &AccountId) -> Result<Role, ProblemDetails> {
    p.f.roles
        .get(id)
        .copied()
        .ok_or_else(|| invalid(format!("missing reporting role for {id}")))
}

impl Totals {
    pub(super) fn new(p: &Report) -> Result<Self, ProblemDetails> {
        if !matches!(p.f.book_code, BookScope::Mgmt | BookScope::MgmtElim) {
            return Err(invalid("management book required"));
        }
        Ok(Self::default())
    }

    pub(super) fn line(
        &mut self,
        p: &Report,
        line: &ReportLine,
        src: Origin,
    ) -> Result<(), ProblemDetails> {
        if matches!(
            line.kind,
            AccountKind::OffBalance | AccountKind::OffBalanceBridge
        ) {
            return Ok(());
        }
        let r = role(p, &line.account)?;
        let n = i128::from(line.bu.minor) * if line.side == LegSide::Debit { 1 } else { -1 };
        if p.request.view_key == "reports.bridge" {
            let group = self.bridge.entry(src.group).or_insert_with(|| BridgeGroup {
                code: src.bridge,
                profits: BTreeMap::new(),
            });
            let total = group
                .profits
                .entry(line.book)
                .or_insert(Money::zero(p.f.currency));
            if r.profit() && r != Role::Tax {
                let money = Money::new(i64::try_from(n).map_err(invalid)?, p.f.currency)
                    .map_err(invalid)?;
                *total = total.checked_sub(money).map_err(invalid)?;
                *self.profits.entry(line.book).or_default() -= n;
            }
        } else {
            let target = if line.occurred_on < p.f.period.start() {
                &mut self.opening
            } else {
                &mut self.movements
            };
            *target.entry(r).or_default() += n;
        }
        Ok(())
    }

    pub(super) fn pair(&mut self, p: &Report, pair: &Correspondence) -> Result<(), ProblemDetails> {
        use Role::*;
        if p.request.view_key != "reports.cashflow" || pair.occurred_on < p.f.period.start() {
            return Ok(());
        }
        let n = i128::from(pair.amount.minor);
        let (opposite, signed) = match (role(p, &pair.debit)?, role(p, &pair.credit)?) {
            (Cash, Cash) => return Ok(()),
            (Cash, r) => (r, n),
            (r, Cash) => (r, -n),
            (dr, cr) => {
                let capital = |r| matches!(r, Investing | Financing | Equity);
                self.noncash += n * (i128::from(capital(cr)) - i128::from(capital(dr)));
                return Ok(());
            }
        };
        *match opposite {
            Investing => &mut self.investing,
            Financing | Equity => &mut self.financing,
            _ => &mut self.operating,
        } += signed;
        Ok(())
    }

    pub(super) fn statement(self, p: &Report) -> Result<Vec<Value>, ProblemDetails> {
        use Role::*;
        if !matches!(p.f.book_code, BookScope::Mgmt | BookScope::MgmtElim) {
            return Err(invalid("management book required"));
        }
        let Self {
            opening,
            movements,
            bridge,
            profits,
            operating,
            investing,
            financing,
            noncash,
        } = self;
        let key = p.request.view_key.as_str();
        let c = p.f.currency;
        let money = |n: i128| Money::new(i64::try_from(n).map_err(invalid)?, c).map_err(invalid);
        let mv = |r| movements.get(&r).copied().unwrap_or(0);
        let op = |r| opening.get(&r).copied().unwrap_or(0);
        let inputs = PnlInputs {
            revenue: money(-mv(Revenue))?,
            cost_of_sales: money(mv(Cost))?,
            operating_expense: money(mv(Expense))?,
            depreciation: money(mv(Depreciation))?,
            other_income: money(-mv(OtherIncome))?,
            income_tax: money(mv(Tax))?,
        };
        let pnl = inputs.cascade().map_err(invalid)?;
        let out = match key {
            "reports.pnl" => {
                json!({"revenue":inputs.revenue,"grossProfit":pnl.gross_profit,"ebitda":pnl.ebitda,"ebit":pnl.ebit,"preTax":pnl.pre_tax,"netIncome":pnl.net_income})
            }
            "reports.bridge" => {
                let profit = |book| profits.get(&book).copied().unwrap_or(0);
                let bridge = profit_bridge(
                    money(profit(BookScope::Mgmt))?,
                    money(profit(BookScope::Rsbu))?,
                    &bridge.into_values().collect::<Vec<_>>(),
                )
                .map_err(invalid)?;
                let residual = money(i128::from(bridge.unexplained_residual_minor))?;
                return Ok(bridge
                    .differences
                    .into_iter()
                    .map(|(code, amount)| json!({"code":code,"amount":amount,"residual":residual}))
                    .collect());
            }
            "reports.balance" => {
                let mut balances = Vec::new();
                for r in
                    p.f.roles
                        .values()
                        .copied()
                        .collect::<std::collections::BTreeSet<_>>()
                {
                    let n = op(r) + mv(r);
                    balances.push(match r {
                        Cash | WorkingAsset | Investing => (BalanceClass::Asset, money(n)?),
                        WorkingLiability | Financing => (BalanceClass::Liability, money(-n)?),
                        _ => (BalanceClass::Equity, money(-n)?),
                    });
                }
                let b = management_balance(c, balances).map_err(invalid)?;
                json!({"assets":b.assets,"liabilities":b.liabilities,"equity":b.equity})
            }
            "reports.cashflow" => {
                let flow = cash_flow(
                    IndirectCashInputs {
                        opening: money(op(Cash))?,
                        closing: money(op(Cash) + mv(Cash))?,
                        net_income: pnl.net_income,
                        noncash_adjustments: money(noncash)?,
                        working_capital_adjustment: money(
                            -mv(WorkingAsset) - mv(WorkingLiability),
                        )?,
                    },
                    [money(operating)?],
                    money(investing)?,
                    money(financing)?,
                )
                .map_err(invalid)?;
                json!({"direct":flow.direct,"indirect":flow.indirect,"changeInCash":flow.change_in_cash})
            }
            "reports.plan_fact" => {
                let plan = p.f.plan.ok_or_else(|| invalid("plan required"))?;
                let measure = plan_fact(plan, pnl.net_income).map_err(invalid)?;
                json!({"plan":plan,"actual":pnl.net_income,"variance":measure.variance,"varianceBps":measure.variance_bps.map(|v|v.to_string())})
            }
            "reports.unit_economics" => {
                let units =
                    p.f.units
                        .as_deref()
                        .ok_or_else(|| invalid("units required"))?
                        .parse()
                        .map_err(invalid)?;
                let u =
                    unit_economics(inputs.revenue, inputs.cost_of_sales, units).map_err(invalid)?;
                json!({"unitRevenue":u.revenue,"unitCost":u.variable_cost,"unitContribution":u.contribution})
            }
            _ => return Err(invalid("unknown statement")),
        };
        Ok(vec![out])
    }
}
