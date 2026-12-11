//! Modulbank unsigned draft preparation.

use crate::engines::bank::{BankDataError, BankProfile};
use aifina_ports::ValidatedPaymentOrder58n;

/// Encode a for-sign draft for the bank’s human signature queue.
pub fn draft_payload(order: &ValidatedPaymentOrder58n) -> Result<Vec<u8>, BankDataError> {
    BankProfile::Modulbank.draft_payload(order)
}
