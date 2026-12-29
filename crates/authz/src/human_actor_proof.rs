//! Thin AiFina facade over [`erp_sdk_authz::human_actor_proof`], preserving payment-scoped
//! MFA evidence and `"aifina.*"` problem codes.

use aifina_core::{ActorId, ActorKind, ProblemDetails, SessionId};
use aifina_ports::HumanActorProof;
use erp_sdk_authz::human_actor_proof as sdk;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::pdp::SubjectSnapshot;
use crate::product_catalogs::AifinaAbilityCatalog;

pub use sdk::{ExecutionPhase, McpToolDescriptor};

fn remap(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    pd
}

/// Verified server-side MFA evidence bound to an interactive human session (`Access 01 §1.1, §3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedMfaEvidence {
    /// Authenticated human actor ID (`usr_...`).
    pub actor_user_id: ActorId,
    /// Active session ID (`ses_...`).
    pub session_id: SessionId,
    /// Verified cryptographic factor (`"webauthn_passkey"`, `"totp"`, `"gost_ukep"`, `"bank_dbo"`).
    pub factor_kind: String,
    /// Must be `true` from trusted MFA verification backend (never self-asserted).
    pub verified: bool,
    /// Server-verified issuance timestamp (must match `HumanActorProof::issued_at_epoch_seconds`).
    pub issued_at_epoch_seconds: i64,
    /// Exact organization and payment ID confirmed in the MFA ceremony.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_scope: Option<(aifina_core::OrgId, aifina_core::PaymentId)>,
    /// Optional bound ability key (mandatory for `bank.draft.push_unsigned` and strict Tier 3 ops).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound_operation: Option<String>,
    /// Optional bound monetary minor units (`bank.draft.push_unsigned`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound_amount_minor: Option<i64>,
    /// Optional bound bank account / IBAN (`bank.draft.push_unsigned`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound_account: Option<String>,
}

impl TrustedMfaEvidence {
    /// Converts into the platform-neutral [`erp_sdk_authz::TrustedMfaEvidence`].
    #[must_use]
    pub fn to_axioma(&self) -> sdk::TrustedMfaEvidence {
        sdk::TrustedMfaEvidence {
            actor_user_id: self.actor_user_id.clone(),
            session_id: self.session_id.clone(),
            factor_kind: self.factor_kind.clone(),
            verified: self.verified,
            issued_at_epoch_seconds: self.issued_at_epoch_seconds,
            resource_scope: self
                .payment_scope
                .as_ref()
                .map(|(org, pay)| (org.clone(), pay.clone().into())),
            bound_operation: self.bound_operation.clone(),
            bound_amount_minor: self.bound_amount_minor,
            bound_account: self.bound_account.clone(),
        }
    }

    /// Verifies that the evidence is scoped strictly to `(org, order_id)`.
    pub fn verify_payment_scope(
        &self,
        org: &aifina_core::OrgId,
        order_id: &str,
    ) -> Result<(), ProblemDetails> {
        let ok = self
            .payment_scope
            .as_ref()
            .is_some_and(|(o, p)| o == org && p.as_str() == order_id);
        if ok {
            Ok(())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof payment scope mismatch",
            ))
        }
    }
}

/// Operation binding expected for a `HumanActorProof` check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationProofBinding {
    /// Organization and order selected by the authenticated command.
    pub payment_scope: Option<(aifina_core::OrgId, aifina_core::PaymentId)>,
    /// Canonical ability key (e.g. `"bank.draft.push_unsigned"`).
    pub ability_key: String,
    /// Target amount in minor units (required for `bank.draft.push_unsigned`).
    pub amount_minor: Option<i64>,
    /// Target destination/source account (required for `bank.draft.push_unsigned`).
    pub account: Option<String>,
}

impl OperationProofBinding {
    /// Resolve the same operation, amount, account and order at HTTP admission and command commit.
    pub fn from_payload(ability: &str, org: &aifina_core::OrgId, payload: &Value) -> Self {
        Self {
            payment_scope: payload["orderId"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .map(|id| (org.clone(), id)),
            ability_key: ability.to_owned(),
            amount_minor: payload["amount"]["minor"]
                .as_str()
                .and_then(|s| s.parse().ok()),
            account: payload["bankAccount"].as_str().map(str::to_owned),
        }
    }

    /// Converts into the platform-neutral [`sdk::OperationProofBinding`].
    #[must_use]
    pub fn to_axioma(&self) -> sdk::OperationProofBinding {
        sdk::OperationProofBinding {
            resource_scope: self
                .payment_scope
                .as_ref()
                .map(|(org, pay)| (org.clone(), pay.clone().into())),
            ability_key: self.ability_key.clone(),
            amount_minor: self.amount_minor,
            account: self.account.clone(),
        }
    }

    /// Verifies that the binding covers `(org, order_id)`.
    pub fn verify_payment_scope(
        &self,
        org: &aifina_core::OrgId,
        order_id: &str,
    ) -> Result<(), ProblemDetails> {
        let ok = self
            .payment_scope
            .as_ref()
            .is_some_and(|(o, p)| o == org && p.as_str() == order_id);
        if ok {
            Ok(())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof payment scope mismatch",
            ))
        }
    }
}

/// Fail-closed verifier delegating to [`sdk::HumanActorProofVerifier`].
pub struct HumanActorProofVerifier;

impl HumanActorProofVerifier {
    /// Verifies token presence, non-future age (`<= 300s`), trusted MFA evidence, actor/session
    /// binding, and operation/amount/account binding.
    pub fn verify(
        proof: Option<&HumanActorProof>,
        trusted_evidence: Option<&TrustedMfaEvidence>,
        expected_actor: &ActorId,
        expected_session: &SessionId,
        binding: Option<&OperationProofBinding>,
        now_epoch_seconds: i64,
    ) -> Result<(), ProblemDetails> {
        let sdk_ev = trusted_evidence.map(TrustedMfaEvidence::to_axioma);
        let sdk_binding = binding.map(OperationProofBinding::to_axioma);
        sdk::HumanActorProofVerifier::verify(
            proof,
            sdk_ev.as_ref(),
            expected_actor,
            expected_session,
            sdk_binding.as_ref(),
            now_epoch_seconds,
        )
        .map_err(remap)
    }
}

/// 3-Barrier `AiForbiddenCommitGuard` delegating to [`sdk::GenericAiForbiddenCommitGuard`].
pub struct AiForbiddenCommitGuard;

impl AiForbiddenCommitGuard {
    /// Checks Barrier 1 (AI / AI-delegated ban) and Barrier 3 (`HumanActorProof` for Tier 3 /
    /// `requires_mfa`, rechecked at commit using server `now_epoch_seconds`).
    #[allow(clippy::too_many_arguments)]
    pub fn check(
        phase: ExecutionPhase,
        ability_key: &str,
        actor_kind: ActorKind,
        delegated_by_ai: bool,
        proof: Option<&HumanActorProof>,
        trusted_evidence: Option<&TrustedMfaEvidence>,
        expected_actor: &ActorId,
        expected_session: &SessionId,
        binding: Option<&OperationProofBinding>,
        now_epoch_seconds: i64,
    ) -> Result<(), ProblemDetails> {
        if ability_key == "bank.draft.push_unsigned" && binding.is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "bank.draft.push_unsigned requires mandatory OperationProofBinding (operation, amount, account)",
            ));
        }
        let sdk_ev = trusted_evidence.map(TrustedMfaEvidence::to_axioma);
        let sdk_binding = binding.map(OperationProofBinding::to_axioma);
        sdk::GenericAiForbiddenCommitGuard::check(
            &AifinaAbilityCatalog,
            phase,
            ability_key,
            actor_kind,
            delegated_by_ai,
            proof,
            sdk_ev.as_ref(),
            expected_actor,
            expected_session,
            sdk_binding.as_ref(),
            now_epoch_seconds,
        )
        .map_err(remap)
    }
}

/// Startup-validated MCP tool registry delegating to [`sdk::GenericMcpToolRegistry`].
#[derive(Debug, Clone, Default)]
pub struct McpToolRegistry(sdk::GenericMcpToolRegistry);

impl McpToolRegistry {
    /// INV-ASSIST-1 applies to numbered tools even when their backing ability changes.
    pub const fn business_tool_ai_forbidden(id: u8) -> bool {
        matches!(id, 29..=32 | 60 | 122)
    }

    /// Registers a tool, failing startup configuration if `ability_key` is `ai_forbidden`.
    pub fn register_tool(&mut self, tool: McpToolDescriptor) -> Result<(), ProblemDetails> {
        self.0
            .register_tool(&AifinaAbilityCatalog, tool, Some("aifina."))
            .map_err(remap)
    }

    /// Returns registered tools visible for `snapshot`, strictly omitting all 9 `ai_forbidden` keys.
    #[must_use]
    pub fn tools_list_for_snapshot(&self, snapshot: &SubjectSnapshot) -> Vec<McpToolDescriptor> {
        self.0.tools_list_for_mask(
            &AifinaAbilityCatalog,
            erp_sdk_authz::AbilityBitMask(snapshot.effective_mask.0),
        )
    }

    /// Returns all non-`ai_forbidden` registered tools.
    #[must_use]
    pub fn all_tools(&self) -> Vec<McpToolDescriptor> {
        self.0.all_tools(&AifinaAbilityCatalog)
    }

    /// Looks up a registered tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&McpToolDescriptor> {
        self.0.get(name)
    }
}

#[test]
fn payment_order_smoke_evidence_cannot_cross_order_or_organization() {
    let org = aifina_core::OrgId::generate();
    let order = aifina_core::PaymentId::generate();
    let evidence = TrustedMfaEvidence {
        actor_user_id: ActorId::generate(),
        session_id: SessionId::generate(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: 100,
        bound_operation: Some("bank.draft.push_unsigned".into()),
        bound_amount_minor: Some(105),
        bound_account: Some("12345678901234567890".into()),
        payment_scope: Some((org.clone(), order.clone())),
    };
    assert!(evidence.verify_payment_scope(&org, order.as_str()).is_ok());
    assert_eq!(
        evidence
            .verify_payment_scope(&org, aifina_core::PaymentId::generate().as_str())
            .expect_err("other order")
            .status,
        403
    );
    assert_eq!(
        evidence
            .verify_payment_scope(&aifina_core::OrgId::generate(), order.as_str())
            .expect_err("other organization")
            .status,
        403
    );
}
