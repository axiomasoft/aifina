//! Sber GOST transport profile. Payment drafts contain only unsigned order data.

use crate::engines::bank::{BankDataError, BankProfile};
use aifina_ports::ValidatedPaymentOrder58n;

/// Build the unsigned payload before the transport adapter takes custody.
pub fn draft_payload(order: &ValidatedPaymentOrder58n) -> Result<Vec<u8>, BankDataError> {
    BankProfile::SberGost.draft_payload(order)
}
