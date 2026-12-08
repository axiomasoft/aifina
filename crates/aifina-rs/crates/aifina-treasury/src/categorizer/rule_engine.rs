//! First-match categorization over trusted structured facts and pack-resolved account codes.
use aifina_core::{BusinessDate, Money, ProblemDetails};
use aifina_ledger::{
    application::{
        settlement_allocation_engine::SettlementAllocationEngine,
        settlement_commands::{PostSettlementPaymentCommand, SettlementReceipt},
    },
    domain::settlement::SettlementSide,
    ports::{fx::FxValuationRepository, settlement::AdvanceVatCoordinatorPort},
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};

/// Facts resolved from account ownership, approved contracts and the active chart.
#[derive(Default)]
pub struct RuleFacts<'a> {
    /// Restricted payment to a beneficiary outside the permitted contract.
    pub restricted_external: bool,
    /// Matching account within the organization.
    pub own_transfer: Option<&'a str>,
    /// Account resolved from a signed budget rule.
    pub budget_account: Option<&'a str>,
    /// Transit account selected by the currency conversion profile.
    pub fx_transit_account: Option<&'a str>,
    /// Contract eligible for settlement allocation.
    pub has_contract: bool,
    /// Configured charge account when a structured bank fee code matches.
    pub fee_account: Option<&'a str>,
    /// Account selected by an approved organization rule.
    pub custom_account: Option<&'a str>,
}

/// Deterministic disposition of a statement entry.
#[derive(Debug, PartialEq, Eq)]
pub enum Category<'a> {
    /// Pending movement cannot generate postings.
    Hold,
    /// Restricted account policy rejected the transfer.
    Violation(&'static str),
    /// Matched priority and chart account.
    Account(u8, &'a str),
    /// Transit account requiring FX revaluation.
    FxRevaluation(&'a str),
    /// Delegate invoice/advance splitting to the ledger allocation engine.
    Settlement(SettlementPayment),
    /// No approved rule matched. Only a draft suggestion is possible.
    DraftOnly,
}

impl Category<'_> {
    /// Matched deterministic priority for the categorization audit trail.
    pub fn priority(&self) -> Option<u8> {
        match self {
            Self::Account(priority, _) => Some(*priority),
            Self::FxRevaluation(_) => Some(30),
            Self::Settlement(_) => Some(40),
            Self::Hold | Self::Violation(_) | Self::DraftOnly => None,
        }
    }
}

/// Trusted coordinates for the ledger's debt/advance split.
#[derive(Debug, PartialEq, Eq)]
pub struct SettlementPayment {
    amount: Money,
    credit: bool,
    date: BusinessDate,
}

impl SettlementPayment {
    /// Invoke the ledger allocator inside the caller's admitted settlement transaction.
    pub async fn allocate<R, V>(
        &self,
        engine: &mut SettlementAllocationEngine<'_, R, V>,
        mut command: PostSettlementPaymentCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails>
    where
        R: FxValuationRepository,
        V: AdvanceVatCoordinatorPort,
    {
        command.amount = self.amount;
        command.economic_date = self.date;
        command.side = if self.credit {
            SettlementSide::Ar
        } else {
            SettlementSide::Ap
        };
        engine.post_payment_with_fx(command, now_ms).await
    }
}

/// Rule priorities are independent of input order or model output.
pub struct L2RuleEngine;
impl L2RuleEngine {
    /// Apply restrictions before returning the first matching rule.
    pub fn categorize<'a>(entry: &RawBankStatementEntry, facts: &RuleFacts<'a>) -> Category<'a> {
        if facts.restricted_external {
            Category::Violation("IGK_EXTERNAL_VIOLATION")
        } else if entry.status == BankStatementEntryStatus::PendingHold {
            Category::Hold
        } else if let Some(account) = facts.own_transfer {
            Category::Account(10, account)
        } else if let Some(account) = facts.budget_account {
            Category::Account(20, account)
        } else if let Some(account) = facts.fx_transit_account {
            Category::FxRevaluation(account)
        } else if facts.has_contract {
            Category::Settlement(SettlementPayment {
                amount: entry.amount,
                credit: entry.is_credit,
                date: entry.booking_date,
            })
        } else if let Some(account) = facts.fee_account {
            Category::Account(50, account)
        } else if let Some(account) = facts.custom_account {
            Category::Account(60, account)
        } else {
            Category::DraftOnly
        }
    }
}
