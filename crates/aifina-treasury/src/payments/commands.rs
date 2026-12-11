//! Application decision for offering an unsigned draft to the human-proof-gated bank port.
use aifina_core::{OrgId, PartyId, ProblemDetails};
use aifina_ports::ValidatedPaymentOrder58n;

use super::draft_only_enforcer::DraftStatus;
use super::payee_preflight::{AccountChange, PayeePreflight, PayeePreflightFacts};
use aifina_ports::BankDraftUploadReceipt;
use serde::{Deserialize, Serialize};

/// Local order lifecycle ending at delivery of an unsigned draft.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentOrderState {
    /// Editable local order.
    Draft,
    /// Requisites and payee have passed validation.
    Validated,
    /// The bank acknowledged the unsigned draft.
    UploadedDraft,
}

impl PaymentOrderState {
    /// Advance a validated order only upon a receipt for a bank-side draft.
    pub fn acknowledge(self, receipt: &BankDraftUploadReceipt) -> Result<Self, ProblemDetails> {
        if self != Self::Validated
            || receipt.bank_draft_id.trim().is_empty()
            || ![DraftStatus::Created, DraftStatus::ForSign]
                .iter()
                .any(|status| status.as_str() == receipt.bank_status)
        {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid unsigned bank draft acknowledgement",
            ));
        }
        Ok(Self::UploadedDraft)
    }
}

/// Check the destination before allowing the caller to prepare a draft for upload.
pub fn preflight_draft(
    org: &OrgId,
    payee: &PartyId,
    order: &ValidatedPaymentOrder58n,
    evidence: &impl PayeePreflight,
) -> Result<PaymentOrderState, ProblemDetails> {
    admit(evidence.facts(org, payee, order))
}

fn admit(facts: PayeePreflightFacts) -> Result<PaymentOrderState, ProblemDetails> {
    if facts.account_change == AccountChange::Unconfirmed {
        return Err(aifina_core::problem_from_code(
            "aifina.bank.bec_account_quarantined",
            "The destination account change requires independent confirmation",
        ));
    }
    if !(facts.payee_active && facts.bank_active && facts.account_matches_payee) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "The payee, bank and account ownership must all be verified",
        ));
    }
    Ok(PaymentOrderState::Validated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payments::draft_only_enforcer::{DraftEgressError, DraftOnlyEgressEnforcer};

    #[test]
    fn payment_order_smoke_preflight_and_egress_guard() -> Result<(), Box<dyn std::error::Error>> {
        let facts = PayeePreflightFacts {
            account_change: AccountChange::Unconfirmed,
            account_matches_payee: true,
            bank_active: true,
            payee_active: true,
        };
        let err = admit(facts).err().ok_or("unconfirmed change admitted")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.bec_account_quarantined")
        );
        let admitted = admit(PayeePreflightFacts {
            account_change: AccountChange::Confirmed,
            ..facts
        })?;
        let mut receipt = BankDraftUploadReceipt {
            bank_signoff_url: "https://bank.example/drafts/1".into(),
            bank_draft_id: "draft-42".into(),
            bank_status: "CREATED".into(),
            uploaded_at_epoch_seconds: 1,
        };
        assert_eq!(
            admitted.acknowledge(&receipt)?,
            PaymentOrderState::UploadedDraft
        );
        receipt.bank_status = "EXECUTED".into();
        assert!(admitted.acknowledge(&receipt).is_err());

        let prepare =
            |path, body: &[u8]| DraftOnlyEgressEnforcer::prepare(path, body, DraftStatus::ForSign);
        for key in [
            "digestSignatures",
            "cmsSignature",
            "cadesBes",
            "autoExecute",
        ] {
            let body = format!(r#"{{"nested":[{{"{key}":true}}]}}"#);
            assert_eq!(
                prepare("/drafts", body.as_bytes()),
                Err(DraftEgressError::Execution)
            );
        }
        for path in [
            "/drafts/sign",
            "/v1/execute/payment",
            "/confirm-otp",
            "/drafts/%73ign",
        ] {
            assert_eq!(prepare(path, b"{}"), Err(DraftEgressError::Endpoint));
        }
        assert_eq!(
            prepare("/drafts", br#"{"status":"SIGNED","autoExecute":false}"#)?,
            br#"{"autoExecute":false,"status":"for-sign"}"#
        );
        Ok(())
    }
}
