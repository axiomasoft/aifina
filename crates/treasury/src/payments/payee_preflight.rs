//! Evidence evaluated before a payment draft can be offered for upload.
use aifina_core::{OrgId, PartyId};
use aifina_ports::ValidatedPaymentOrder58n;

/// Independent confirmation of a change to the payee's registered requisites.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountChange {
    /// The proposed account matches the registered account.
    Unchanged,
    /// The replacement account was independently confirmed.
    Confirmed,
    /// The proposed account has no independent confirmation.
    Unconfirmed,
}

/// Four factors resolved for one tenant, payee and proposed bank account.
#[derive(Clone, Copy, Debug)]
pub struct PayeePreflightFacts {
    /// The payee is active in the identity registry.
    pub payee_active: bool,
    /// The destination bank is active in the routing directory.
    pub bank_active: bool,
    /// The account belongs to the identified payee.
    pub account_matches_payee: bool,
    /// Disposition of a possible change in the destination account.
    pub account_change: AccountChange,
}

/// Country packs project independently sourced facts onto this pure contract.
pub trait PayeePreflight {
    /// Resolve evidence for the supplied organization and the exact proposed destination.
    fn facts(
        &self,
        org: &OrgId,
        payee: &PartyId,
        order: &ValidatedPaymentOrder58n,
    ) -> PayeePreflightFacts;
}
