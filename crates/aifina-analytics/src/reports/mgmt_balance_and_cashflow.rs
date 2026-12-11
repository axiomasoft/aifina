//! Management statement of financial position and two independent cash-flow methods.
use aifina_core::{CurrencyCode, Money};

/// Classification from the management reporting definition.
#[derive(Clone, Copy, Debug)]
pub enum BalanceClass {
    /// Asset, debit-positive.
    Asset,
    /// Liability, credit-positive.
    Liability,
    /// Equity including the current result, credit-positive.
    Equity,
}

/// Closing balances presented on their natural sides.
#[derive(Debug)]
pub struct ManagementBalance {
    /// Total assets.
    pub assets: Money,
    /// Total liabilities.
    pub liabilities: Money,
    /// Total equity.
    pub equity: Money,
}

/// Aggregate signed natural-side balances and enforce the balance-sheet identity.
pub fn management_balance(
    currency: CurrencyCode,
    rows: impl IntoIterator<Item = (BalanceClass, Money)>,
) -> Result<ManagementBalance, &'static str> {
    let zero = Money::zero(currency);
    let mut report = ManagementBalance {
        assets: zero,
        liabilities: zero,
        equity: zero,
    };
    for (class, amount) in rows {
        let total = match class {
            BalanceClass::Asset => &mut report.assets,
            BalanceClass::Liability => &mut report.liabilities,
            BalanceClass::Equity => &mut report.equity,
        };
        *total = total
            .checked_add(amount)
            .map_err(|_| "ERR_BALANCE_MEASURES")?;
    }
    if report.assets
        != report
            .liabilities
            .checked_add(report.equity)
            .map_err(|_| "ERR_BALANCE_MEASURES")?
    {
        return Err("ERR_MANAGEMENT_BALANCE");
    }
    Ok(report)
}

/// Independently sourced closing balances and indirect operating cash adjustments.
pub struct IndirectCashInputs {
    /// Opening cash per ledger.
    pub opening: Money,
    /// Closing cash per ledger.
    pub closing: Money,
    /// Net profit for the same period.
    pub net_income: Money,
    /// Add-backs and deductions for noncash income/expense.
    pub noncash_adjustments: Money,
    /// Cash impact of the change in operating working capital.
    pub working_capital_adjustment: Money,
}

/// Reconciled cash statement in one currency.
pub struct CashFlow {
    /// Net operating, investing and financing flows using cash receipts/payments.
    pub direct: Money,
    /// Adjusted profit plus investing and financing flows.
    pub indirect: Money,
    /// Independently observed ledger movement.
    pub change_in_cash: Money,
}

/// Operating cash receipts and payments are signed. Investing and financing
/// flows appear under both methods and never enter the profit adjustments.
pub fn cash_flow(
    input: IndirectCashInputs,
    operating: impl IntoIterator<Item = Money>,
    investing: Money,
    financing: Money,
) -> Result<CashFlow, &'static str> {
    let other = investing
        .checked_add(financing)
        .map_err(|_| "ERR_CASH_MEASURES")?;
    let direct = operating
        .into_iter()
        .try_fold(other, Money::checked_add)
        .map_err(|_| "ERR_CASH_MEASURES")?;
    let indirect = input
        .net_income
        .checked_add(input.noncash_adjustments)
        .and_then(|v| v.checked_add(input.working_capital_adjustment))
        .and_then(|v| v.checked_add(other))
        .map_err(|_| "ERR_CASH_MEASURES")?;
    let change_in_cash = input
        .closing
        .checked_sub(input.opening)
        .map_err(|_| "ERR_CASH_MEASURES")?;
    if direct != indirect || direct != change_in_cash {
        return Err("ERR_CASH_RECONCILIATION");
    }
    Ok(CashFlow {
        direct,
        indirect,
        change_in_cash,
    })
}
