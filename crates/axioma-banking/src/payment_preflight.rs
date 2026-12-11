//! BEC (Business Email Compromise) payee preflight port and snapshot evidence verifier.

use std::path::Path;

use aifina_core::{BusinessDate, OrgId, PartyId, ProblemDetails, TenantCtx};
use serde::Deserialize;

use crate::domain::{BankAccountRef, BankAccountRefExt, PaymentDraftState, ValidatedPaymentDraft};

/// Canonical problem code returned when BEC preflight quarantines an unconfirmed account change.
pub const BEC_ACCOUNT_QUARANTINED_CODE: &str = "axioma.bank.bec_account_quarantined";

/// Independent confirmation disposition for a beneficiary's bank destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountChange {
    /// Proposed account matches the last registered account.
    Unchanged,
    /// Replacement account was independently confirmed out-of-band.
    Confirmed,
    /// Proposed account has no independent confirmation (triggers `BEC_HOLD`).
    Unconfirmed,
}

/// Four verification factors resolved for one organization, payee, and proposed destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PayeePreflightFacts {
    /// Beneficiary is active in the authoritative identity registry.
    pub payee_active: bool,
    /// Destination bank routing code is active in the clearing directory.
    pub bank_active: bool,
    /// Proposed account is independently attributed to the identified payee.
    pub account_matches_payee: bool,
    /// Disposition of any change in the beneficiary's account requisites.
    pub account_change: AccountChange,
}

/// Jurisdiction-agnostic BEC payee preflight port evaluated before uploading any unsigned draft.
pub trait PayeePreflightPort: Send + Sync {
    /// Resolves independent payee and destination verification facts for `draft`.
    fn facts(
        &self,
        org_id: &OrgId,
        payee_party_id: &PartyId,
        draft: &ValidatedPaymentDraft,
    ) -> PayeePreflightFacts;
}

/// Evaluates [`PayeePreflightFacts`] from a [`PayeePreflightPort`].
/// Any unconfirmed account change quarantines the draft with `409` (`BEC_HOLD`).
pub fn evaluate_payee_preflight(
    org_id: &OrgId,
    payee_party_id: &PartyId,
    draft: &ValidatedPaymentDraft,
    port: &dyn PayeePreflightPort,
) -> Result<PaymentDraftState, ProblemDetails> {
    admit_preflight_facts(port.facts(org_id, payee_party_id, draft))
}

/// Pure BEC admission evaluator over resolved [`PayeePreflightFacts`].
pub fn admit_preflight_facts(
    facts: PayeePreflightFacts,
) -> Result<PaymentDraftState, ProblemDetails> {
    if facts.account_change == AccountChange::Unconfirmed {
        return Err(ProblemDetails::from_code(
            BEC_ACCOUNT_QUARANTINED_CODE,
            "destination account change requires independent out-of-band confirmation",
        )
        .with_status(409));
    }
    if !(facts.payee_active && facts.bank_active && facts.account_matches_payee) {
        return Err(ProblemDetails::from_code(
            "axioma.bank.payee_preflight_failed",
            "payee, destination bank, and account ownership must all be verified",
        )
        .with_status(422));
    }
    Ok(PaymentDraftState::Validated)
}

/// Deployment-managed payee preflight snapshot stored outside user-editable storage.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayeeRegistrySnapshot {
    /// Organization owning this preflight record.
    pub org_id: OrgId,
    /// Beneficiary party identifier.
    pub payee_id: PartyId,
    /// Business date for which the snapshot was issued.
    pub payment_date: BusinessDate,
    /// Observation timestamp in Unix epoch milliseconds.
    pub observed_at_ms: i64,
    /// Snapshot validity horizon in Unix epoch milliseconds (exclusive).
    pub valid_until_ms: i64,
    /// `true` when the beneficiary account has an active freeze/block.
    pub account_blocked: bool,
    /// `true` when independent compliance checks flagged high risk.
    pub high_risk: bool,
    /// `true` when the beneficiary's taxpayer status is inactive.
    pub taxpayer_inactive: bool,
    /// Active taxpayer identifier from the authoritative registry.
    pub active_tax_id: Option<String>,
    /// Active bank routing / BIC identifier from the clearing directory.
    pub active_routing_code: Option<String>,
    /// Destination independently attributed to this payee.
    pub owned: BankAccountRef,
    /// Previously registered destination.
    pub registered: Option<BankAccountRef>,
    /// Replacement destination confirmed out-of-band.
    pub confirmed: Option<BankAccountRef>,
}

/// Snapshot-backed implementation of [`PayeePreflightPort`].
pub struct SnapshotPayeePreflight {
    snapshot: PayeeRegistrySnapshot,
}

impl SnapshotPayeePreflight {
    /// Loads and checks freshness/adverse flags of a deployment-managed snapshot for
    /// `(org_id, payee_id, payment_date)`.
    pub fn load_from_dir(
        root: &Path,
        ctx: &TenantCtx,
        payee: &PartyId,
        payment_date: BusinessDate,
        now_ms: i64,
    ) -> Result<Self, ProblemDetails> {
        let denied = || {
            ProblemDetails::from_code(
                "axioma.bank.preflight_evidence_invalid",
                "missing, expired, or adverse payee preflight evidence",
            )
            .with_status(422)
        };
        let path = root
            .join(ctx.org_id.as_str())
            .join(payee.as_str())
            .join(format!("{payment_date}.json"));
        let bytes = std::fs::read(path).map_err(|_| denied())?;
        let snapshot: PayeeRegistrySnapshot =
            serde_json::from_slice(&bytes).map_err(|_| denied())?;
        if snapshot.org_id != ctx.org_id
            || snapshot.payee_id != *payee
            || snapshot.payment_date != payment_date
            || !(snapshot.observed_at_ms..snapshot.valid_until_ms).contains(&now_ms)
            || snapshot.account_blocked
            || snapshot.high_risk
            || snapshot.taxpayer_inactive
        {
            return Err(denied());
        }
        Ok(Self { snapshot })
    }

    /// Constructs a preflight evaluator directly from an in-memory verified snapshot.
    #[must_use]
    pub const fn from_snapshot(snapshot: PayeeRegistrySnapshot) -> Self {
        Self { snapshot }
    }
}

impl PayeePreflightPort for SnapshotPayeePreflight {
    fn facts(
        &self,
        org_id: &OrgId,
        payee_party_id: &PartyId,
        draft: &ValidatedPaymentDraft,
    ) -> PayeePreflightFacts {
        let scoped = org_id == &self.snapshot.org_id && payee_party_id == &self.snapshot.payee_id;
        let proposed = &draft.draft.payee_account;
        let account_change = if scoped && self.snapshot.registered.as_ref() == Some(proposed) {
            AccountChange::Unchanged
        } else if scoped && self.snapshot.confirmed.as_ref() == Some(proposed) {
            AccountChange::Confirmed
        } else {
            AccountChange::Unconfirmed
        };
        let payee_active = scoped
            && match (&self.snapshot.active_tax_id, &draft.draft.payee_tax_id) {
                (Some(expected), Some(actual)) => expected == actual,
                (None, None) => true,
                _ => false,
            };
        let bank_active = scoped
            && match (&self.snapshot.active_routing_code, proposed.routing_code()) {
                (Some(expected), Some(actual)) => expected == actual,
                (None, None) => true,
                _ => false,
            };
        PayeePreflightFacts {
            payee_active,
            bank_active,
            account_matches_payee: scoped && &self.snapshot.owned == proposed,
            account_change,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, Money, PaymentId};

    use crate::domain::UnsignedPaymentDraft;

    #[test]
    fn bec_preflight_quarantines_unconfirmed_iban_change() -> Result<(), Box<dyn std::error::Error>>
    {
        let org = OrgId::from_parts(1, 0, 1);
        let payee = PartyId::from_parts(1, 0, 2);
        let date = BusinessDate::parse("2026-05-01")?;
        let ccy = CurrencyCode::parse("AED")?;
        let payer_acc = BankAccountRef::IbanIso13616 {
            iban: "AE070331234567890123456".into(),
            bank_routing_code: Some("EBILAEAD".into()),
            currency: ccy,
        };
        let registered_acc = BankAccountRef::IbanIso13616 {
            iban: "AE070331234567890123456".into(),
            bank_routing_code: Some("EBILAEAD".into()),
            currency: ccy,
        };
        let swapped_acc = BankAccountRef::SwiftCorr {
            bic_swift: "EBILAEADXXX".into(),
            account: "999888777".into(),
            correspondent_bic: None,
            currency: ccy,
        };
        let draft = ValidatedPaymentDraft::from_unsigned(UnsignedPaymentDraft {
            order_id: PaymentId::from_parts(1, 0, 3),
            document_number: "101".into(),
            document_date: date,
            payer_account: payer_acc,
            payee_party_id: payee.clone(),
            payee_account: swapped_acc.clone(),
            payee_tax_id: Some("100123456789003".into()),
            payee_name: "Supplier LLC".into(),
            amount: Money::new(250_000, ccy)?,
            purpose: "Invoice 101".into(),
            priority: 5,
            country_ext_jcs: None,
        })?;
        let snap = SnapshotPayeePreflight::from_snapshot(PayeeRegistrySnapshot {
            org_id: org.clone(),
            payee_id: payee.clone(),
            payment_date: date,
            observed_at_ms: 100,
            valid_until_ms: 500,
            account_blocked: false,
            high_risk: false,
            taxpayer_inactive: false,
            active_tax_id: Some("100123456789003".into()),
            active_routing_code: Some("EBILAEADXXX".into()),
            owned: swapped_acc.clone(),
            registered: Some(registered_acc),
            confirmed: None,
        });
        let err = evaluate_payee_preflight(&org, &payee, &draft, &snap)
            .err()
            .ok_or("expected BEC quarantine")?;
        assert_eq!(err.status, 409);
        assert_eq!(err.code, BEC_ACCOUNT_QUARANTINED_CODE);

        // Once independently confirmed, the draft validates cleanly.
        let confirmed_snap = SnapshotPayeePreflight::from_snapshot(PayeeRegistrySnapshot {
            confirmed: Some(swapped_acc),
            ..snap.snapshot
        });
        assert_eq!(
            evaluate_payee_preflight(&org, &payee, &draft, &confirmed_snap)?,
            PaymentDraftState::Validated
        );
        Ok(())
    }
}
