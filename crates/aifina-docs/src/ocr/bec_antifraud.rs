//! Verify printed settlement accounts against independent supplier master data.
use aifina_core::{OrgId, PartyId, ProblemDetails};
use aifina_ports::ocr::BankAccountValidationPort;

/// Read-only BEC check on the extracted payee account.
pub struct BecAntiFraudEngine;
impl BecAntiFraudEngine {
    /// Fail closed on missing, unregistered or unreadable account evidence.
    pub fn check(
        catalog: &dyn BankAccountValidationPort,
        org: &OrgId,
        supplier: &PartyId,
        account: &str,
    ) -> Result<(), ProblemDetails> {
        if !account.trim().is_empty() && catalog.is_registered(org, supplier, account)? {
            Ok(())
        } else {
            Err(crate::invalid("BEC_BANK_ACCOUNT_MISMATCH"))
        }
    }
}
