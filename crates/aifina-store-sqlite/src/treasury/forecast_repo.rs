//! JSON lookup on the active treasury transaction for its SQL dialect.
pub(super) const BANK_LEDGER_ACCOUNT: &str = "(o.settings -> 'bankLedgerAccounts' ->> a.id)";
