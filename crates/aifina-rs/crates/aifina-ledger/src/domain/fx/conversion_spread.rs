//! Bank currency conversion spread calculator and single-source KUDIR income/expense classifier.

use aifina_core::{Money, ProblemDetails, RoundingMode};
use serde::{Deserialize, Serialize};

use super::{ExchangeQuote, FxPolicySnapshot, FxRateResolver, TaxSystemKind, fx_error};

/// Direction of a bank currency conversion deal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConversionSide {
    /// Buy foreign currency paying functional currency.
    BuyForeign,
    /// Sell foreign currency receiving functional currency.
    SellForeign,
}

/// Pure calculated outcome of a bank FX conversion deal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionSpreadPlan {
    /// Foreign amount valued at official central-bank quote.
    pub cbr_base: Money,
    /// Signed spread (`> 0` gain, `< 0` loss, `0` parity).
    pub signed_spread_minor: i64,
    /// Corporate tax-book income (OSNO).
    pub nu_income_minor: i64,
    /// Corporate tax-book expense (OSNO).
    pub nu_expense_minor: i64,
    /// KUDIR taxable income (USN positive spread).
    pub kudir_income_minor: i64,
    /// KUDIR deductible expense (USN Income-Expense negative spread when policy flag enabled).
    pub kudir_expense_minor: i64,
    /// Optional KUDIR expense category (`FX_SPREAD_PP45`).
    pub expense_category: Option<String>,
}

/// Single-source calculator for bank FX conversion spreads across OSNO and USN.
pub struct UsnFxSpreadCalculator;

impl UsnFxSpreadCalculator {
    /// Evaluates bank spread, OSNO NU income/expense, and USN KUDIR eligibility.
    pub fn evaluate(
        side: ConversionSide,
        foreign_amount: Money,
        bank_amount: Money,
        quote: &ExchangeQuote,
        policy: &FxPolicySnapshot,
        rounding: RoundingMode,
    ) -> Result<ConversionSpreadPlan, ProblemDetails> {
        policy.validate()?;
        if foreign_amount.minor <= 0
            || bank_amount.minor <= 0
            || bank_amount.currency != quote.currency_to
        {
            return Err(fx_error(
                "aifina.ledger.invalid_amount",
                "invalid conversion amounts or currencies",
                422,
            ));
        }
        let cbr_base = FxRateResolver::convert_money_to_base(foreign_amount, quote, rounding)?;
        let signed = match side {
            ConversionSide::BuyForeign => cbr_base.minor.checked_sub(bank_amount.minor),
            ConversionSide::SellForeign => bank_amount.minor.checked_sub(cbr_base.minor),
        }
        .ok_or_else(|| {
            fx_error(
                "aifina.ledger.fx_overflow",
                "conversion spread overflow",
                422,
            )
        })?;
        let (nu_inc, nu_exp, k_inc, k_exp, cat) = match policy.tax_system {
            TaxSystemKind::Osno => (signed.max(0), (-signed).max(0), 0, 0, None),
            TaxSystemKind::UsnIncome => (0, 0, signed.max(0), 0, None),
            TaxSystemKind::UsnIncomeExpense => {
                let exp = if signed < 0 && policy.usn_fx_spread_expense_allowed {
                    -signed
                } else {
                    0
                };
                (
                    0,
                    0,
                    signed.max(0),
                    exp,
                    (exp > 0).then(|| "FX_SPREAD_PP45".to_owned()),
                )
            }
        };
        Ok(ConversionSpreadPlan {
            cbr_base,
            signed_spread_minor: signed,
            nu_income_minor: nu_inc,
            nu_expense_minor: nu_exp,
            kudir_income_minor: k_inc,
            kudir_expense_minor: k_exp,
            expense_category: cat,
        })
    }
}
