//! Copy-on-write preview of double-entry postings.

use crate::copilots::month_close::osv_before_after_simulator::{
    BalanceChange, TrialBalance, TrialBalanceRow,
};

use aifina_core::{MoneyError, WireMoney};
use std::collections::BTreeMap;

/// Copy only affected account rows. Dropping a scenario discards its postings.
pub struct EphemeralLedgerOverlay<'a> {
    base: &'a TrialBalance,
    projected: BTreeMap<String, TrialBalanceRow>,
}

impl<'a> EphemeralLedgerOverlay<'a> {
    /// Start an independent scenario backed by the supplied snapshot.
    pub fn new(base: &'a TrialBalance) -> Self {
        Self {
            base,
            projected: BTreeMap::new(),
        }
    }

    /// Read the latest projected row, falling back to the snapshot.
    pub fn balance(&self, account: &str) -> TrialBalanceRow {
        self.projected
            .get(account)
            .or_else(|| self.base.rows.get(account))
            .copied()
            .unwrap_or_default()
    }

    /// Preview one balanced posting. Negative amounts reverse both turnovers.
    pub fn post(&mut self, debit: &str, credit: &str, amount: WireMoney) -> Result<(), MoneyError> {
        let minor = amount.minor_in(self.base.currency)?;
        if debit == credit {
            let row = self.balance(debit).with_turnover(minor, minor)?;
            self.projected.insert(debit.to_owned(), row);
        } else {
            let debit_row = self.balance(debit).with_turnover(minor, 0)?;
            let credit_row = self.balance(credit).with_turnover(0, minor)?;
            self.projected.insert(debit.to_owned(), debit_row);
            self.projected.insert(credit.to_owned(), credit_row);
        }
        Ok(())
    }

    /// List changed accounts in account-key order.
    pub fn changes(&self) -> impl Iterator<Item = BalanceChange<'_>> {
        self.projected.iter().filter_map(|(account, &after)| {
            let before = self.base.rows.get(account).copied().unwrap_or_default();
            (before != after).then_some(BalanceChange {
                account,
                before,
                after,
            })
        })
    }
}
