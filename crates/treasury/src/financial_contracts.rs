//! Principal and interest cash flows on contractual installment dates.
use crate::{bdds_guard::invalid, payment_calendar::CalendarMovement};
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, RoundingMode, div_rounded};
use serde::{Deserialize, Serialize};

/// Treasury instrument governing the cash-flow direction and maturity restrictions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FinancialContractKind {
    /// Amortizing bank debt.
    TermLoan,
    /// Drawn balance of a revolving line.
    CreditLine,
    /// Drawn overdraft balance.
    Overdraft,
    /// Lease liability measured under FSBU 25.
    #[serde(rename = "LEASING_FSBU25")]
    LeasingFsbu25,
    /// Deposit permitting early redemption.
    DepositCallable,
    /// Deposit principal locked until maturity.
    DepositIrrevocable,
    /// Loan within the group. The side determines cash direction.
    IntercompanyLoan,
}

/// Reporting entity's side of the contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContractSide {
    /// Pays interest and repays principal.
    Borrower,
    /// Receives interest and principal.
    Lender,
}

/// Terms for one outstanding principal balance. Rates are annual parts per billion.
pub struct FinancialContractScheduleService {
    /// Type of liability or investment.
    pub kind: FinancialContractKind,
    /// Economic side of the reporting entity.
    pub side: ContractSide,
    /// Start date of the accrual.
    pub start: BusinessDate,
    /// Inclusive maturity date.
    pub maturity: BusinessDate,
    /// Principal at the start of the schedule.
    pub opening: Money,
    /// Annual rate, with 1_000_000_000 equal to 100%.
    pub rate_nano: i64,
    /// Explicit contractual day-count denominator (e.g. 360 or 365).
    pub day_basis: u16,
    /// Contractual rule for rounding each interest installment.
    pub rounding: RoundingMode,
}

/// Scheduled principal repayment and interest for a single period.
#[derive(Debug)]
pub struct ContractInstallment {
    /// Contractual due date.
    pub day: BusinessDate,
    /// Unsigned scheduled principal.
    pub principal: Money,
    /// Unsigned accrued interest.
    pub interest: Money,
    /// Signed payment-calendar movement containing both components.
    pub movement: CalendarMovement,
}

impl FinancialContractScheduleService {
    /// Accrue on actual elapsed days and the opening principal for each interval.
    /// Each supplied stable ID identifies one dated principal payment (zero for interest only).
    pub fn schedule(
        &self,
        installments: &[(PrefixedUlid, BusinessDate, Money)],
    ) -> Result<Vec<ContractInstallment>, ProblemDetails> {
        let deposit = matches!(
            self.kind,
            FinancialContractKind::DepositCallable | FinancialContractKind::DepositIrrevocable
        );
        if self.start >= self.maturity
            || self.day_basis == 0
            || self.rate_nano < 0
            || self.opening.minor <= 0
            || installments.is_empty()
            || (self.kind != FinancialContractKind::IntercompanyLoan
                && deposit != (self.side == ContractSide::Lender))
        {
            return Err(invalid("Invalid contract terms, schedule or economic side"));
        }
        let mut balance = Money::new(self.opening.minor, self.opening.currency).map_err(invalid)?;
        let mut previous = self.start;
        let mut ids = std::collections::BTreeSet::new();
        let mut result = Vec::with_capacity(installments.len());
        for (id, day, principal) in installments {
            if *day <= previous
                || *day > self.maturity
                || principal.minor < 0
                || principal.minor > balance.minor
                || !ids.insert(id)
                || (self.kind == FinancialContractKind::DepositIrrevocable
                    && *day < self.maturity
                    && principal.minor > 0)
            {
                return Err(invalid("Invalid or premature installment"));
            }
            let days = i128::from(
                previous
                    .inner()
                    .until(day.inner())
                    .map_err(invalid)?
                    .get_days(),
            );
            let numerator = (i128::from(balance.minor) * i128::from(self.rate_nano))
                .checked_mul(days)
                .ok_or_else(|| invalid("Interest overflow"))?;
            let minor = div_rounded(
                numerator,
                1_000_000_000 * i128::from(self.day_basis),
                self.rounding,
            )
            .map_err(invalid)?;
            let interest = Money::new(i64::try_from(minor).map_err(invalid)?, balance.currency)
                .map_err(invalid)?;
            balance = balance.checked_sub(*principal).map_err(invalid)?;
            let gross = interest.checked_add(*principal).map_err(invalid)?;
            let cash = if self.side == ContractSide::Borrower {
                Money::zero(gross.currency)
                    .checked_sub(gross)
                    .map_err(invalid)?
            } else {
                gross
            };
            result.push(ContractInstallment {
                day: *day,
                principal: *principal,
                interest,
                movement: CalendarMovement {
                    id: id.clone(),
                    statutory_priority_21: 5,
                    priority_bucket: 0,
                    cash,
                    earmarked_contract: None,
                },
            });
            previous = *day;
        }
        if previous == self.maturity && balance.minor != 0 {
            return Err(invalid("Unscheduled principal at maturity"));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
