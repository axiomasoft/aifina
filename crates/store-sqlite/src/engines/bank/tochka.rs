//! Normalize Tochka settlement network references.

use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry, bank::SettledRail};

use crate::engines::bank::{BankDataError, StatementLine};

/// Returns `true` when `id` is a canonical 32-byte ASCII alphanumeric SBP transaction ID.
#[must_use]
pub fn is_ascii_sbp_id32(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Returns `true` when `id` is a canonical 36-byte ASCII hex UUID (`8-4-4-4-12`).
#[must_use]
pub fn is_ascii_uuid36(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

/// Validates settlement rail references on a normalized statement entry before persistence.
pub fn validate_settlement_reference(entry: &RawBankStatementEntry) -> Result<(), BankDataError> {
    match (entry.settled_rail, entry.sbp_trx_id.as_deref()) {
        (Some(SettledRail::Sbp), Some(id)) | (None, Some(id)) if is_ascii_sbp_id32(id) => Ok(()),
        (Some(SettledRail::DigitalRuble), None) | (None, None) => Ok(()),
        _ => Err(BankDataError::RailId),
    }
}

/// Classify a settled rail reference without treating it as the bank's document number.
pub fn settled_line(
    line: StatementLine,
    seq: u64,
    rail_id: Option<&str>,
) -> Result<RawBankStatementEntry, BankDataError> {
    let mut entry = line.normalize(BankStatementEntryStatus::PostedSettled, seq)?;
    if let Some(id) = rail_id {
        entry.settled_rail = Some(match id.len() {
            32 if is_ascii_sbp_id32(id) => {
                entry.sbp_trx_id = Some(id.to_owned());
                SettledRail::Sbp
            }
            36 if is_ascii_uuid36(id) => SettledRail::DigitalRuble,
            _ => return Err(BankDataError::RailId),
        });
    }
    Ok(entry)
}
