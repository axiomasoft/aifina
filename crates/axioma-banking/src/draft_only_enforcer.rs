//! Draft-only payment egress enforcement and mandatory [`HumanActorProof`] +
//! [`OperationProofBinding`] verification (Money Execution Ban).

use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::HumanActorProof;
use serde_json::Value;
use thiserror::Error;

use crate::domain::{BankAccountRefExt, ValidatedPaymentDraft};

/// Ability key bound into [`OperationProofBinding`] for every unsigned bank draft upload.
pub const ABILITY_PUSH_UNSIGNED_DRAFT: &str = "bank.draft.push_unsigned";

/// Provider-side draft states permitted for unsigned payment uploads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftStatus {
    /// Awaits human signature outside the ERP.
    ForSign,
    /// Created in the bank's unsigned draft queue.
    Created,
    /// Initiated unsigned payment draft awaiting out-of-band confirmation.
    Initiated,
}

impl DraftStatus {
    /// Canonical provider wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForSign => "for-sign",
            Self::Created => "CREATED",
            Self::Initiated => "INITIATED",
        }
    }

    /// Returns `true` when `raw` matches an allowed unsigned bank draft status.
    #[must_use]
    pub fn is_allowed_wire_status(raw: &str) -> bool {
        matches!(raw, "for-sign" | "CREATED" | "INITIATED")
    }
}

/// A draft cannot leave the application if its path or body permits execution.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DraftEgressError {
    /// The endpoint is ambiguous or performs an execution action.
    #[error("invalid draft endpoint")]
    Endpoint,
    /// A signed or auto-executing payload was supplied.
    #[error("signature or execution instruction in payment draft")]
    Execution,
    /// The provider body must be an unambiguous JSON object.
    #[error("invalid payment draft JSON")]
    Payload,
}

/// Converts provider JSON into canonical RFC 8785 JCS unsigned bytes before transport.
pub struct DraftOnlyEgressEnforcer;

impl DraftOnlyEgressEnforcer {
    /// Accepts an origin-relative API path, rejects signing/execution paths and fields,
    /// and forces the provider's unsigned draft status.
    pub fn prepare(
        path: &str,
        body: &[u8],
        status: DraftStatus,
    ) -> Result<Vec<u8>, DraftEgressError> {
        let segments = path.strip_prefix('/').ok_or(DraftEgressError::Endpoint)?;
        for segment in segments.split('/').filter(|_| !segments.is_empty()) {
            if segment.is_empty()
                || matches!(segment, "." | "..")
                || !segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                || ["sign", "execute", "confirm-otp", "auto-debit", "authorize"]
                    .iter()
                    .any(|ban| segment.eq_ignore_ascii_case(ban))
            {
                return Err(DraftEgressError::Endpoint);
            }
        }
        scan_json_strict(body).map_err(|_| DraftEgressError::Payload)?;
        let mut payload: Value =
            serde_json::from_slice(body).map_err(|_| DraftEgressError::Payload)?;
        if contains_execution(&payload) {
            return Err(DraftEgressError::Execution);
        }
        let fields = payload.as_object_mut().ok_or(DraftEgressError::Payload)?;
        fields.insert("status".into(), Value::from(status.as_str()));
        canonicalize_jcs_bytes(&payload).map_err(|_| DraftEgressError::Payload)
    }
}

fn contains_execution(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(contains_execution),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "digestSignatures"
                    | "cmsSignature"
                    | "cadesBes"
                    | "signature"
                    | "detachedSignature"
                    | "autoDebit"
            ) || (key == "autoExecute" && value != &Value::Bool(false))
                || contains_execution(value)
        }),
        _ => false,
    }
}

/// Enforces `ActorKind::Human` (`ai_forbidden = true`) and verifies [`HumanActorProof`] bound via
/// [`OperationProofBinding`] to `(org_id, order_id, ability_key, amount_minor, payee_account)`.
pub fn verify_human_draft_proof(
    ctx: &TenantCtx,
    proof: &HumanActorProof,
    evidence: Option<&TrustedMfaEvidence>,
    validated: &ValidatedPaymentDraft,
    now_epoch_secs: i64,
) -> Result<(), ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "interactive human actor required for bank payment draft upload",
        )
        .with_status(403));
    }
    let binding = OperationProofBinding {
        payment_scope: Some((ctx.org_id.clone(), validated.draft.order_id.clone())),
        ability_key: ABILITY_PUSH_UNSIGNED_DRAFT.to_owned(),
        amount_minor: Some(validated.draft.amount.minor),
        account: Some(validated.draft.payee_account.account_number().to_owned()),
    };
    HumanActorProofVerifier::verify(
        Some(proof),
        evidence,
        &ctx.actor_id,
        &ctx.session_id,
        Some(&binding),
        now_epoch_secs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_only_enforcer_rejects_execution_and_forces_status()
    -> Result<(), Box<dyn std::error::Error>> {
        for key in [
            "digestSignatures",
            "cmsSignature",
            "cadesBes",
            "autoExecute",
            "autoDebit",
        ] {
            let body = format!(r#"{{"nested":[{{"{key}":true}}]}}"#);
            assert_eq!(
                DraftOnlyEgressEnforcer::prepare("/drafts", body.as_bytes(), DraftStatus::ForSign),
                Err(DraftEgressError::Execution)
            );
        }
        for path in [
            "/drafts/sign",
            "/v1/execute/payment",
            "/confirm-otp",
            "/drafts/auto-debit",
            "/drafts/%73ign",
            "drafts",
        ] {
            assert_eq!(
                DraftOnlyEgressEnforcer::prepare(path, b"{}", DraftStatus::Created),
                Err(DraftEgressError::Endpoint)
            );
        }
        let prepared = DraftOnlyEgressEnforcer::prepare(
            "/v1/drafts",
            br#"{"status":"SIGNED","autoExecute":false}"#,
            DraftStatus::ForSign,
        )?;
        assert_eq!(prepared, br#"{"autoExecute":false,"status":"for-sign"}"#);
        Ok(())
    }
}
