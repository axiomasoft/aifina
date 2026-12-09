//! Trial balance for one organization, period and currency. Debit balances are positive.

use crate::copilots::cfo_whatif::ephemeral_ledger_overlay::EphemeralLedgerOverlay;
use aifina_core::{CurrencyCode, MoneyError, WireMoney};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// Opening balance and period movements of one account.
pub struct TrialBalanceRow {
    /// Signed balance at the start of the period.
    pub opening_minor: i64,
    /// Debits accumulated during the period, net of reversals.
    pub debit_turnover_minor: i64,
    /// Credits accumulated during the period, net of reversals.
    pub credit_turnover_minor: i64,
}

impl TrialBalanceRow {
    /// Net debit balance after applying both period movements.
    pub fn closing_minor(self) -> Result<i64, MoneyError> {
        let closing = i128::from(self.opening_minor) + i128::from(self.debit_turnover_minor)
            - i128::from(self.credit_turnover_minor);
        i64::try_from(closing).map_err(|_| MoneyError::Overflow)
    }

    pub(crate) fn with_turnover(self, debit: i64, credit: i64) -> Result<Self, MoneyError> {
        let row = Self {
            debit_turnover_minor: self
                .debit_turnover_minor
                .checked_add(debit)
                .ok_or(MoneyError::Overflow)?,
            credit_turnover_minor: self
                .credit_turnover_minor
                .checked_add(credit)
                .ok_or(MoneyError::Overflow)?,
            ..self
        };
        row.closing_minor()?;
        Ok(row)
    }
}

/// Accounts in one organization, period and currency, ordered by account key.
pub struct TrialBalance {
    /// Functional currency of every row in the snapshot.
    pub currency: CurrencyCode,
    /// Balances from the selected book and posting period.
    pub rows: BTreeMap<String, TrialBalanceRow>,
}

#[derive(Debug, PartialEq, Eq)]
/// A projected row paired with its original values.
pub struct BalanceChange<'a> {
    /// Account key shared by both rows.
    pub account: &'a str,
    /// Row in the source snapshot, zero for a newly used account.
    pub before: TrialBalanceRow,
    /// Row including scenario postings.
    pub after: TrialBalanceRow,
}

/// Compute a before/after preview in memory for postings denominated in the
/// snapshot currency. An invalid posting discards the entire preview.
pub fn simulate<'a, 'p>(
    base: &'a TrialBalance,
    postings: impl IntoIterator<Item = (&'p str, &'p str, WireMoney)>,
) -> Result<EphemeralLedgerOverlay<'a>, MoneyError> {
    let mut preview = EphemeralLedgerOverlay::new(base);
    for (debit, credit, amount) in postings {
        preview.post(debit, credit, amount)?;
    }
    Ok(preview)
}
