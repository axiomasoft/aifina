//! Normalize Tochka settlement network references.

use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry, bank::SettledRail};

use crate::engines::bank::{BankDataError, StatementLine};

/// Classify a settled rail reference without treating it as the bank's document number.
pub fn settled_line(
    line: StatementLine,
    seq: u64,
    rail_id: Option<&str>,
) -> Result<RawBankStatementEntry, BankDataError> {
    let mut entry = line.normalize(BankStatementEntryStatus::PostedSettled, seq)?;
    if let Some(id) = rail_id {
        entry.settled_rail = Some(match id.len() {
            32 if id.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                entry.sbp_trx_id = Some(id.to_owned());
                SettledRail::Sbp
            }
            36 if id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
                SettledRail::DigitalRuble
            }
            _ => return Err(BankDataError::RailId),
        });
    }
    Ok(entry)
}
