//! Tax-account credit allocation and deterministic cash commitments.
use super::query::{CashGapForecastQuery, Quantiles, TraceEntry, WorkCalendar, unsigned};
use crate::{
    bdds_guard::invalid,
    financial_contracts::ContractInstallment,
    payment_request::{PaymentRequestService, PaymentRequestState},
};
use aifina_core::{BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails, WireMoney};
use std::collections::BTreeSet;

/// Origin determines eligibility for inclusion in cash and tax credit allocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutflowKind {
    /// Outstanding tax-account obligation.
    EnsTax,
    /// Unsettled remainder of a payment request.
    Request(PaymentRequestState),
    /// Dated payroll obligation.
    Payroll,
    /// Contractual debit including principal and interest.
    Contract,
}

/// One outstanding obligation, supplied once even when backed by a linked request.
pub struct ScheduledOutflow {
    /// Source obligation.
    pub source_id: PrefixedUlid,
    /// Scheduled payment date.
    pub due_day: BusinessDate,
    /// Nonnegative open amount.
    pub outstanding: Money,
    /// Schedule source.
    pub kind: OutflowKind,
}

impl ScheduledOutflow {
    /// Project only the unsettled portion of a request belonging to this organization.
    pub fn from_request(
        org: &OrgId,
        request: &PaymentRequestService,
    ) -> Result<Self, ProblemDetails> {
        let draft = request.draft();
        if &draft.org_id != org {
            return Err(invalid("Payment request organization mismatch"));
        }
        Ok(Self {
            source_id: draft.id.as_prefixed().clone(),
            due_day: draft.planned_day,
            outstanding: draft.amount.checked_sub(request.paid()).map_err(invalid)?,
            kind: OutflowKind::Request(request.state()),
        })
    }

    /// Consume a debit installment produced by FinancialContractScheduleService, including FSBU 25.
    pub fn from_installment(row: &ContractInstallment) -> Result<Self, ProblemDetails> {
        let cash = row.movement.cash;
        if cash.minor > 0 {
            return Err(invalid("Expected a payable contract installment"));
        }
        Ok(Self {
            source_id: row.movement.id.clone(),
            due_day: row.day,
            outstanding: Money::zero(cash.currency)
                .checked_sub(cash)
                .map_err(invalid)?,
            kind: OutflowKind::Contract,
        })
    }
}

/// Allocates available ENS credit once, in payment order.
pub struct TaxPiggyBankService;

impl TaxPiggyBankService {
    /// Return net tax reserve and exact dated debits. Overdue open items fall on the
    /// first forecast day and tax debits roll forward to a working day.
    pub fn schedule(
        query: &CashGapForecastQuery,
        calendar: &WorkCalendar,
        credit: Money,
        rows: &[ScheduledOutflow],
    ) -> Result<(WireMoney, Vec<TraceEntry>), ProblemDetails> {
        let first = query.as_of_day.checked_add_days(1).map_err(invalid)?;
        let end = query.end()?;
        let mut credit = unsigned(credit, query.currency)?;
        let mut reserve = 0;
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        let mut ordered: Vec<_> = rows.iter().collect();
        ordered.sort_by_key(|row| (row.due_day, &row.source_id));
        for row in ordered {
            if !seen.insert(&row.source_id) {
                return Err(invalid("Duplicate outflow source"));
            }
            let mut due = row.due_day.max(first);
            let mut amount = unsigned(row.outstanding, query.currency)?;
            if due > end {
                continue;
            }
            let reason = match row.kind {
                OutflowKind::EnsTax => {
                    due = calendar.payment_workday(due)?;
                    if due > end {
                        continue;
                    }
                    let funded = credit.min(amount);
                    credit -= funded;
                    amount -= funded;
                    reserve += amount;
                    "ens_reserve"
                }
                OutflowKind::Request(
                    PaymentRequestState::ApprovedInCalendar | PaymentRequestState::PartiallyPaid,
                ) => "approved_request",
                OutflowKind::Request(_) => continue,
                OutflowKind::Payroll => "payroll",
                OutflowKind::Contract => "contract_installment",
            };
            entries.push(TraceEntry {
                day: due,
                source_id: Some(row.source_id.clone()),
                reason,
                contribution: Quantiles::from_minor([-amount; 3], query.currency)?,
            });
        }
        Ok((
            WireMoney::new(i64::try_from(reserve).map_err(invalid)?, query.currency),
            entries,
        ))
    }
}
