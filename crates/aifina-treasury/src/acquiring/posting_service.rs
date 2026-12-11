//! Country-pack boundary for deriving balanced settlement entries.
use aifina_core::{BusinessDate, Money, ProblemDetails, TenantCtx};
use aifina_ports::AcquiringSlip;
use serde::Serialize;
use std::future::Future;

/// Equal debit and credit in a single currency.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Posting {
    /// Account receiving the debit.
    pub debit: &'static str,
    /// Account receiving the credit.
    pub credit: &'static str,
    /// Amount on each side.
    pub amount: Money,
}

/// Gross cash-basis income and the separately withheld bank expense.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CashBasisSplitEvent {
    /// Bank credit date used for recognition.
    pub settlement_date: BusinessDate,
    /// Receipts before commission.
    pub gross_income: Money,
    /// Full amount retained by the bank.
    pub withheld_fee: Money,
}

/// Draft accounting effects for one settled slip.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementPosting {
    /// Balanced bank credit, fee expense and optional input tax.
    pub entries: Vec<Posting>,
    /// Cash-basis recognition from the same economics.
    pub cash_basis: CashBasisSplitEvent,
}

/// Pack policy invoked after the registry and bank credit have reconciled.
pub trait AcquiringPostingService {
    /// Produce the settlement draft under the active organization's tax rules.
    fn settlement(
        &self,
        ctx: &TenantCtx,
        date: BusinessDate,
        slip: &AcquiringSlip,
    ) -> impl Future<Output = Result<SettlementPosting, ProblemDetails>> + Send;
}
