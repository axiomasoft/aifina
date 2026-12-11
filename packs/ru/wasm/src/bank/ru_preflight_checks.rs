//! Match proposed payment destinations against tenant-scoped payee and bank records.

#![forbid(unsafe_code)]

use super::bic_key_515::valid_inn;

/// Account and routing code must match together, including on an independent confirmation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Destination<'a> {
    /// Recipient account (20 digits).
    pub account: &'a str,
    /// Receiving bank BIC (9 digits).
    pub bic: &'a str,
}

/// Account change classification for payee preflight.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccountChange {
    /// Matches last registered destination.
    Unchanged,
    /// Matches independently confirmed replacement destination.
    Confirmed,
    /// Unconfirmed change.
    Unconfirmed,
}

/// Preflight facts evaluated for a proposed payment order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PayeePreflightFacts {
    /// Payee INN is valid and matches active registry.
    pub payee_active: bool,
    /// Receiving bank BIC matches active directory.
    pub bank_active: bool,
    /// Account+BIC pair is owned by the payee.
    pub account_matches_payee: bool,
    /// Account change status.
    pub account_change: AccountChange,
}

/// Trusted records selected for a payee by the caller.
pub struct RegistryEvidence<'a> {
    /// Owner organization ID.
    pub org_id: &'a str,
    /// Registered payee ID.
    pub payee_id: &'a str,
    /// Active taxpayer identifier from the registry.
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

/// Evaluate payee preflight facts for a proposed payment order.
#[must_use]
pub fn evaluate_preflight(
    evidence: &RegistryEvidence<'_>,
    org_id: &str,
    payee_id: &str,
    payee_inn: &str,
    payee_account20: &str,
    payee_bik9: &str,
) -> PayeePreflightFacts {
    let scoped = org_id == evidence.org_id && payee_id == evidence.payee_id;
    let proposed = Destination {
        account: payee_account20,
        bic: payee_bik9,
    };
    let account_change = if scoped && evidence.registered == Some(proposed) {
        AccountChange::Unchanged
    } else if scoped && evidence.confirmed == Some(proposed) {
        AccountChange::Confirmed
    } else {
        AccountChange::Unconfirmed
    };
    PayeePreflightFacts {
        payee_active: scoped && valid_inn(payee_inn) && evidence.active_inn == Some(payee_inn),
        bank_active: scoped && evidence.active_bic == Some(proposed.bic),
        account_matches_payee: scoped && evidence.owned == proposed,
        account_change,
    }
}
