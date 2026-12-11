//! Match the proposed destination against tenant-scoped payee and bank records.
use aifina_core::{OrgId, PartyId};
use aifina_ports::ValidatedPaymentOrder58n;
use aifina_treasury::payments::payee_preflight::{
    AccountChange, PayeePreflight, PayeePreflightFacts,
};

use crate::engines::bank::bic_key_515::valid_inn;

/// Account and routing code must match together, including on an independent confirmation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Destination<'a> {
    /// Recipient account.
    pub account: &'a str,
    /// Receiving bank.
    pub bic: &'a str,
}

/// Trusted records selected for a payee by the caller.
pub struct RegistryEvidence<'a> {
    /// Owner of the records.
    pub org: &'a OrgId,
    /// Registered payee.
    pub payee: &'a PartyId,
    /// Active taxpayer identifier from the registry, absent for an inactive record.
    pub active_inn: Option<&'a str>,
    /// Active directory BIC.
    pub active_bic: Option<&'a str>,
    /// Destination independently attributed to this payee.
    pub owned: Destination<'a>,
    /// Last registered destination.
    pub registered: Option<Destination<'a>>,
    /// Replacement independently confirmed for this payee.
    pub confirmed: Option<Destination<'a>>,
}

impl PayeePreflight for RegistryEvidence<'_> {
    fn facts(
        &self,
        org: &OrgId,
        payee: &PartyId,
        order: &ValidatedPaymentOrder58n,
    ) -> PayeePreflightFacts {
        let scoped = org == self.org && payee == self.payee;
        let proposed = Destination {
            account: &order.payee_account20,
            bic: &order.payee_bik9,
        };
        let account_change = if scoped && self.registered == Some(proposed) {
            AccountChange::Unchanged
        } else if scoped && self.confirmed == Some(proposed) {
            AccountChange::Confirmed
        } else {
            AccountChange::Unconfirmed
        };
        PayeePreflightFacts {
            payee_active: scoped
                && valid_inn(&order.payee_inn)
                && self.active_inn == Some(&order.payee_inn),
            bank_active: scoped && self.active_bic == Some(proposed.bic),
            account_matches_payee: scoped && self.owned == proposed,
            account_change,
        }
    }
}
