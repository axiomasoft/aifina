//! Supplementary period control schedules supplied with authorized month-close inputs.
use aifina_core::{CurrencyCode, MoneyError, WireMoney};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
/// Totals from two independent sources in the same functional currency and period.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reconciliation<Amount = i64> {
    /// Booked amount in minor units.
    pub ledger_minor: Amount,
    /// Independently calculated control amount in minor units.
    pub control_minor: Amount,
}
impl Reconciliation<WireMoney> {
    fn resolve(self, currency: CurrencyCode) -> Result<Reconciliation, MoneyError> {
        Ok(Reconciliation {
            ledger_minor: self.ledger_minor.minor_in(currency)?,
            control_minor: self.control_minor.minor_in(currency)?,
        })
    }
}
/// Additional period facts. Aging is measured at the close date.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerControls<Amount = i64, Excess = u64> {
    /// Debit less credit in the off-balance book, kept separate from the GL.
    pub off_balance_imbalance_minor: Amount,
    /// Passive accounts with inverted closing balances.
    pub inverted_liabilities: u32,
    /// Age of the oldest unsettled acquiring batch.
    pub acquiring_age_days: u32,
    /// Suspense balance and number of unmapped lines.
    pub suspense_balance_minor: Amount,
    /// Number of unmapped lines, including zero-value lines.
    pub unmapped_lines: u32,
    /// Largest excess over the approved cash limit.
    pub cash_limit_excess_minor: Excess,
    /// Open items against their GL control accounts.
    pub open_items: Reconciliation<Amount>,
    /// Payroll register against the GL.
    pub payroll: Reconciliation<Amount>,
    /// Booked allowance against the requirement from the aging schedule.
    pub doubtful_debt: Reconciliation<Amount>,
    /// Age of the oldest supplier advance awaiting delivery.
    pub supplier_advance_days: u32,
    /// Accountable advances overdue against their individual due dates.
    pub overdue_staff_advances: u32,
    /// Age of the oldest collectible debt without a limitations reset.
    pub debt_age_days: u32,
}
impl LedgerControls<WireMoney, WireMoney> {
    fn resolve(self, currency: CurrencyCode) -> Result<LedgerControls, MoneyError> {
        Ok(LedgerControls {
            off_balance_imbalance_minor: self.off_balance_imbalance_minor.minor_in(currency)?,
            inverted_liabilities: self.inverted_liabilities,
            acquiring_age_days: self.acquiring_age_days,
            suspense_balance_minor: self.suspense_balance_minor.minor_in(currency)?,
            unmapped_lines: self.unmapped_lines,
            cash_limit_excess_minor: u64::try_from(
                self.cash_limit_excess_minor.minor_in(currency)?,
            )
            .map_err(|_| MoneyError::Overflow)?,
            open_items: self.open_items.resolve(currency)?,
            payroll: self.payroll.resolve(currency)?,
            doubtful_debt: self.doubtful_debt.resolve(currency)?,
            supplier_advance_days: self.supplier_advance_days,
            overdue_staff_advances: self.overdue_staff_advances,
            debt_age_days: self.debt_age_days,
        })
    }
}
/// Period-end facts from the same authorized snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatementControls<Amount = i64> {
    /// Fixed and intangible assets with missing depreciation charges.
    pub missing_depreciation: u32,
    /// Leases with missing interest or right-of-use depreciation charges.
    pub incomplete_leases: u32,
    /// Oldest commissioned asset still carried in construction in progress.
    pub commissioned_capex_days: u32,
    /// Currency advances incorrectly revalued or eligible balances skipped.
    pub fx_exceptions: u32,
    /// Missing deferred releases or vacation provision adjustments.
    pub missing_accruals: u32,
    /// Unclosed cost accounts or unsupported work in progress.
    pub open_cost_accounts: u32,
    /// Unclosed sales and other income accounts.
    pub open_result_accounts: u32,
    /// Outstanding annual retained earnings transfer.
    pub pending_annual_transfer: bool,
    /// Residual in the three-channel deferred tax identity, in minor units.
    pub identity_residual_minor: Amount,
    /// Unexplained management to statutory reconciliation amount.
    pub bridge_residual_minor: Amount,
    /// Current and preceding period P&L totals for each comparable line.
    pub pnl_lines: Vec<Reconciliation<Amount>>,
    /// Missing inventory or failed cross-form checks at year end.
    pub annual_exceptions: u32,
}
impl StatementControls<WireMoney> {
    fn resolve(self, currency: CurrencyCode) -> Result<StatementControls, MoneyError> {
        Ok(StatementControls {
            missing_depreciation: self.missing_depreciation,
            incomplete_leases: self.incomplete_leases,
            commissioned_capex_days: self.commissioned_capex_days,
            fx_exceptions: self.fx_exceptions,
            missing_accruals: self.missing_accruals,
            open_cost_accounts: self.open_cost_accounts,
            open_result_accounts: self.open_result_accounts,
            pending_annual_transfer: self.pending_annual_transfer,
            identity_residual_minor: self.identity_residual_minor.minor_in(currency)?,
            bridge_residual_minor: self.bridge_residual_minor.minor_in(currency)?,
            pnl_lines: self
                .pnl_lines
                .into_iter()
                .map(|p| p.resolve(currency))
                .collect::<Result<_, _>>()?,
            annual_exceptions: self.annual_exceptions,
        })
    }
}

/// Pack-defined facts distinguish currency amounts from flags, counts and ratios.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ControlValue {
    /// Financial register total.
    Money(WireMoney),
    /// Non-monetary input.
    Count(i32),
}

/// Complete period input for controls outside the journal preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopilotSchedule {
    /// Installed, publisher-verified rules selected for this period.
    pub pack_sha256: String,
    /// Ledger reconciliations and aging.
    pub ledger: LedgerControls<WireMoney, WireMoney>,
    /// Statement controls and comparable lines.
    pub statements: StatementControls<WireMoney>,
    /// Named facts grouped by reconciliation object.
    pub tax: BTreeMap<String, BTreeMap<String, ControlValue>>,
}

/// Checked inputs in the ledger's functional currency.
pub struct ResolvedControls {
    /// Ledger reconciliations and aging.
    pub ledger: LedgerControls,
    /// Statement controls.
    pub statements: StatementControls,
    /// Integer inputs to the installed predicates.
    pub tax: BTreeMap<String, BTreeMap<String, i64>>,
}

impl CopilotSchedule {
    /// Validate every monetary input against the organization currency.
    pub fn resolve(self, currency: CurrencyCode) -> Result<ResolvedControls, MoneyError> {
        let mut tax = BTreeMap::new();
        for (object, facts) in self.tax {
            let inputs = facts
                .into_iter()
                .map(|(key, value)| {
                    let n = match value {
                        ControlValue::Money(m) => m.minor_in(currency)?,
                        ControlValue::Count(n) => i64::from(n),
                    };
                    Ok((key, n))
                })
                .collect::<Result<_, MoneyError>>()?;
            tax.insert(object, inputs);
        }
        Ok(ResolvedControls {
            ledger: self.ledger.resolve(currency)?,
            statements: self.statements.resolve(currency)?,
            tax,
        })
    }
}
