//! T-Bank transaction references in the bank-local nightly processing window.

use crate::engines::bank::{BankDataError, StatementLine};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
use jiff::civil::Time;
use std::ops::Range;

/// The configured half-open window may cross midnight. Only the bank supplies posting status.
pub fn statement_line(
    line: StatementLine,
    seq: u64,
    status: BankStatementEntryStatus,
    bank_local_time: Time,
    night_window: Range<Time>,
) -> Result<RawBankStatementEntry, BankDataError> {
    let mut entry = line.normalize(status, seq)?;
    entry.provider_tx_id_mutable = if night_window.start > night_window.end {
        bank_local_time >= night_window.start || bank_local_time < night_window.end
    } else {
        night_window.contains(&bank_local_time)
    };
    Ok(entry)
}
