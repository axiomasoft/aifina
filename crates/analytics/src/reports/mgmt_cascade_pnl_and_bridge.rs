//! Management income statement and posting-group reconciliation against statutory profit.
use aifina_core::{Money, MoneyError};
use aifina_ledger::application::profit_reconciliation_bridge_metric::ProfitReconciliation;
use aifina_ledger::domain::{coa::BookScope, journal::ReconBridgeCode};
use std::collections::BTreeMap;

/// Classified signed income statement components. Expense inputs are expense-positive.
#[derive(Debug, Clone, Copy)]
pub struct PnlInputs {
    /// Net sales.
    pub revenue: Money,
    /// Cost of recognized sales.
    pub cost_of_sales: Money,
    /// Operating expenses excluding depreciation.
    pub operating_expense: Money,
    /// Depreciation and amortization.
    pub depreciation: Money,
    /// Signed non-operating income net of related expenses.
    pub other_income: Money,
    /// Current and deferred income tax expense.
    pub income_tax: Money,
}

/// Successive management P&L subtotals.
#[derive(Debug, Clone, Copy)]
pub struct CascadePnl {
    /// Revenue after cost of sales.
    pub gross_profit: Money,
    /// Operating result before depreciation.
    pub ebitda: Money,
    /// Operating profit.
    pub ebit: Money,
    /// Result before income taxes.
    pub pre_tax: Money,
    /// Net result available to equity.
    pub net_income: Money,
}

impl PnlInputs {
    /// Calculate the cascade in the revenue currency.
    pub fn cascade(self) -> Result<CascadePnl, MoneyError> {
        let gross_profit = self.revenue.checked_sub(self.cost_of_sales)?;
        let ebitda = gross_profit.checked_sub(self.operating_expense)?;
        let ebit = ebitda.checked_sub(self.depreciation)?;
        let pre_tax = ebit.checked_add(self.other_income)?;
        Ok(CascadePnl {
            gross_profit,
            ebitda,
            ebit,
            pre_tax,
            net_income: pre_tax.checked_sub(self.income_tax)?,
        })
    }
}

/// One posting group's actual signed pre-tax impacts, including zero-impact emissions.
pub struct BridgeGroup {
    /// Group-level explanation from the journal.
    pub code: ReconBridgeCode,
    /// Exactly the books emitted by this group, in report currency.
    pub profits: BTreeMap<BookScope, Money>,
}

/// Certified bridge with all classifications, including zero contributions.
pub struct ProfitBridge {
    /// Management less statutory pre-tax impact by explanation.
    pub differences: BTreeMap<ReconBridgeCode, Money>,
    /// Difference between the independently supplied statements after explanations.
    pub unexplained_residual_minor: i64,
}

/// Reconcile each posting group before aggregating, so invalid equality codes
/// cannot offset one another. Cross-check against independent statement totals.
pub fn profit_bridge(
    mgmt: Money,
    statutory: Money,
    groups: &[BridgeGroup],
) -> Result<ProfitBridge, &'static str> {
    let currency = mgmt.currency;
    if statutory.currency != currency {
        return Err("ERR_REPORT_CURRENCY");
    }
    let mut totals: BTreeMap<_, i128> = ReconBridgeCode::ALL
        .into_iter()
        .map(|code| (code, 0))
        .collect();
    for group in groups {
        let profits = group
            .profits
            .iter()
            .map(|(book, amount)| {
                if amount.currency != currency {
                    return Err("ERR_REPORT_CURRENCY");
                }
                Ok((*book, i128::from(amount.minor)))
            })
            .collect::<Result<_, _>>()?;
        let amount = group
            .code
            .reconcile(&profits)
            .map_err(|_| "ERR_RECON_BRIDGE_VIOLATION")?;
        *totals.entry(group.code).or_default() += amount;
    }
    let bridge = ProfitReconciliation::build(
        currency,
        i128::from(statutory.minor),
        i128::from(mgmt.minor),
        totals,
    )
    .map_err(|_| super::OVERFLOW)?;
    if bridge.residual.minor != 0 {
        return Err("ERR_UNEXPLAINED_RESIDUAL");
    }
    Ok(ProfitBridge {
        differences: bridge.differences,
        unexplained_residual_minor: bridge.residual.minor,
    })
}
