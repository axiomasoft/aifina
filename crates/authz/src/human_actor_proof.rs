//! `HumanActorProofVerifier` (reusing `aifina_ports::HumanActorProof`), 3-barrier
//! `AiForbiddenCommitGuard`, and startup-checked MCP tool registration (`Access 01 §3`).

use std::collections::BTreeMap;

use aifina_core::{ActorId, ActorKind, ProblemDetails, SessionId};
use aifina_ports::HumanActorProof;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ability_catalog::{WriteTier, is_ai_forbidden_key, lookup_ability};
use crate::pdp::SubjectSnapshot;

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
    pub fn to_axioma(&self) -> erp_sdk_authz::TrustedMfaEvidence {
        erp_sdk_authz::TrustedMfaEvidence {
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
}

impl TrustedMfaEvidence {
    /// Require the target authenticated by the factor before admitting a draft or replay.
    pub fn verify_payment_scope(
        &self,
        org: &aifina_core::OrgId,
        order: &str,
    ) -> Result<(), ProblemDetails> {
        if self
            .payment_scope
            .as_ref()
            .is_some_and(|(o, p)| o == org && p.as_str() == order)
        {
            Ok(())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "MFA does not authorize this payment order",
            ))
        }
    }
}

/// Fail-closed verifier for `aifina_ports::HumanActorProof` (`0 <= age <= min(max_age, 300s)`).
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
        let Some(proof) = proof else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "missing mandatory HumanActorProof",
            ));
        };

        if !proof.is_valid_at(now_epoch_seconds) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof is expired (> 300s), has non-positive max_age_seconds, empty token, or future timestamp",
            ));
        }

        if &proof.actor_user_id != expected_actor || &proof.session_id != expected_session {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof actor_user_id or session_id mismatch",
            ));
        }

        let Some(ev) = trusted_evidence else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "missing trusted server-side MFA evidence for HumanActorProof",
            ));
        };

        if !ev.verified
            || &ev.actor_user_id != expected_actor
            || &ev.session_id != expected_session
            || ev.issued_at_epoch_seconds != proof.issued_at_epoch_seconds
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "trusted MFA evidence does not match verified proof actor/session/timestamp",
            ));
        }

        if let Some(op) = binding {
            if let Some(bound_op) = ev.bound_operation.as_deref()
                && bound_op != op.ability_key
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    format!(
                        "HumanActorProof bound to `{bound_op}`, cannot authorize `{}`",
                        op.ability_key
                    ),
                ));
            }
            if op.ability_key == "bank.draft.push_unsigned" {
                if op.payment_scope.is_none() || op.payment_scope != ev.payment_scope {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "MFA does not authorize this organization and payment order",
                    ));
                }
                if ev.bound_operation.as_deref() != Some("bank.draft.push_unsigned") {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "bank.draft.push_unsigned requires HumanActorProof bound to operation `bank.draft.push_unsigned`",
                    ));
                }
                if op.amount_minor.is_none() || ev.bound_amount_minor != op.amount_minor {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "bank.draft.push_unsigned requires HumanActorProof bound to exact draft amount",
                    ));
                }
                let expected_acct = op
                    .account
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let bound_acct = ev
                    .bound_account
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if expected_acct.is_none() || expected_acct != bound_acct {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "bank.draft.push_unsigned requires HumanActorProof bound to exact bank account",
                    ));
                }
            } else {
                if let Some(bound_amt) = ev.bound_amount_minor
                    && op.amount_minor != Some(bound_amt)
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "HumanActorProof bound amount mismatch",
                    ));
                }
                if let Some(bound_acct) = ev.bound_account.as_deref()
                    && op.account.as_deref() != Some(bound_acct)
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "HumanActorProof bound account mismatch",
                    ));
                }
            }
        } else if ev.bound_operation.is_some()
            || ev.bound_amount_minor.is_some()
            || ev.bound_account.is_some()
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof has operation/amount/account bindings that require OperationProofBinding verification",
            ));
        }

        Ok(())
    }
}

/// Execution phase (`prepare` vs `commit` inside `TX2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionPhase {
    /// Proposal / pre-flight stage.
    Prepare,
    /// Final transactional commit stage (`TX2`).
    Commit,
}

/// 3-Barrier `AiForbiddenCommitGuard` enforced at both `prepare` and `commit` (`Access 01 §3`).
pub struct AiForbiddenCommitGuard;

impl AiForbiddenCommitGuard {
    /// Checks Barrier 1 (AI / AI-delegated ban) and Barrier 3 (`HumanActorProof` for Tier 3 /
    /// `requires_mfa`, rechecked at commit using server `now_epoch_seconds`).
    #[allow(clippy::too_many_arguments)]
    pub fn check(
        _phase: ExecutionPhase,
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
        let Some(spec) = lookup_ability(ability_key) else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                format!("unknown ability `{ability_key}`"),
            ));
        };

        if spec.ai_forbidden && (actor_kind == ActorKind::Ai || delegated_by_ai) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "ability `{ability_key}` has ai_forbidden=true; AI and AI-delegated actors are forbidden even with HumanActorProof"
                ),
            ));
        }

        if spec.write_tier == WriteTier::Tier3Critical || spec.requires_mfa {
            if actor_kind != ActorKind::Human || delegated_by_ai {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    format!(
                        "ability `{ability_key}` requires interactive HumanActorProof; non-human or AI-delegated actor denied"
                    ),
                ));
            }
            if ability_key == "bank.draft.push_unsigned" && binding.is_none() {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "bank.draft.push_unsigned requires mandatory OperationProofBinding (operation, amount, account)",
                ));
            }
            HumanActorProofVerifier::verify(
                proof,
                trusted_evidence,
                expected_actor,
                expected_session,
                binding,
                now_epoch_seconds,
            )?;
        }

        Ok(())
    }
}

/// Descriptor for an MCP tool registered into `ProgressiveDisclosureRouter` (`rmcp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    /// Unique MCP tool name (`aifina.query`, ...).
    pub name: String,
    /// Backing `authz_ability` key.
    pub ability_key: String,
    /// Tool description.
    pub description: String,
    /// JSON input schema (must be boundary-free).
    pub input_schema: Value,
}

/// Startup-validated MCP tool registry that physically rejects any of the 9 `ai_forbidden`
/// abilities at registration time and omits them from `tools/list` (`Access 01 §3 Barrier 2`).
#[derive(Debug, Clone, Default)]
pub struct McpToolRegistry {
    tools: BTreeMap<String, McpToolDescriptor>,
}

impl McpToolRegistry {
    /// INV-ASSIST-1 applies to numbered tools even when their backing ability changes.
    pub const fn business_tool_ai_forbidden(id: u8) -> bool {
        matches!(id, 29..=32 | 60 | 122)
    }

    /// Registers a tool, failing startup configuration if `ability_key` is `ai_forbidden`.
    pub fn register_tool(&mut self, tool: McpToolDescriptor) -> Result<(), ProblemDetails> {
        let logical_name = tool.name.replace("__", ".");
        if is_ai_forbidden_key(
            logical_name
                .strip_prefix("aifina.")
                .unwrap_or(&logical_name),
        ) || is_ai_forbidden_key(&tool.ability_key)
            || lookup_ability(&tool.ability_key).is_some_and(|s| s.ai_forbidden)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "MCP tool `{}` cannot be registered over ai_forbidden ability `{}`",
                    tool.name, tool.ability_key
                ),
            ));
        }
        if lookup_ability(&tool.ability_key).is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "MCP tool `{}` references unknown ability `{}`",
                    tool.name, tool.ability_key
                ),
            ));
        }
        if self.tools.contains_key(&tool.name) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("duplicate MCP wire name `{}`", tool.name),
            ));
        }
        self.tools.insert(tool.name.clone(), tool);
        Ok(())
    }

    /// Returns registered tools visible for `snapshot`, strictly omitting all 9 `ai_forbidden` keys.
    #[must_use]
    pub fn tools_list_for_snapshot(&self, snapshot: &SubjectSnapshot) -> Vec<McpToolDescriptor> {
        self.tools
            .values()
            .filter(|t| {
                !is_ai_forbidden_key(&t.ability_key)
                    && snapshot.has_effective_ability(&t.ability_key)
            })
            .cloned()
            .collect()
    }

    /// Returns all non-`ai_forbidden` registered tools.
    #[must_use]
    pub fn all_tools(&self) -> Vec<McpToolDescriptor> {
        self.tools
            .values()
            .filter(|t| !is_ai_forbidden_key(&t.ability_key))
            .cloned()
            .collect()
    }

    /// Looks up a registered tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&McpToolDescriptor> {
        self.tools.get(name)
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
