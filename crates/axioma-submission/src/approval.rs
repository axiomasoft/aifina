//! Operation-bound human approval guard for external submissions.

use std::future::Future;

use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::HumanActorProof;

use crate::invalid;

tokio::task_local! {
    static CURRENT: SubmissionApprovalGuard;
}

/// Standard refusal for direct calls without interactive human authorization.
#[must_use]
pub fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.ai_execution_forbidden",
        "a verified operation-bound human approval is required",
    )
    .with_status(403)
}

/// Scoped human approval bound to a single organization, ability, and canonical payload digest.
#[derive(Debug, Clone)]
pub struct SubmissionApprovalGuard {
    org: OrgId,
    ability_key: String,
    digest: String,
    proof: HumanActorProof,
}

impl SubmissionApprovalGuard {
    /// Verifies `proof` and `evidence` against `ctx`, `ability_key`, and `payload`.
    pub fn verify(
        ctx: &TenantCtx,
        ability_key: &str,
        payload: &serde_json::Value,
        proof: HumanActorProof,
        evidence: &TrustedMfaEvidence,
        delegated_by_ai: bool,
        now: i64,
    ) -> Result<Self, ProblemDetails> {
        if delegated_by_ai
            || ctx.actor_kind != ActorKind::Human
            || evidence.bound_operation.as_deref() != Some(ability_key)
        {
            return Err(forbidden());
        }
        let binding = OperationProofBinding {
            payment_scope: None,
            ability_key: ability_key.to_owned(),
            amount_minor: None,
            account: None,
        };
        HumanActorProofVerifier::verify(
            Some(&proof),
            Some(evidence),
            &ctx.actor_id,
            &ctx.session_id,
            Some(&binding),
            now,
        )?;
        Ok(Self {
            org: ctx.org_id.clone(),
            ability_key: ability_key.to_owned(),
            digest: jcs_sha256_hex(payload).map_err(invalid)?,
            proof,
        })
    }

    /// Executes `action` with this verified approval bound to the task-local scope.
    pub async fn run<T>(self, action: impl Future<Output = T>) -> T {
        CURRENT.scope(self, action).await
    }

    /// Checks whether this guard authorizes `(ctx, ability_key, payload, now)`.
    pub fn matches(
        &self,
        ability_key: &str,
        ctx: &TenantCtx,
        payload: &serde_json::Value,
        now: i64,
    ) -> Result<bool, ProblemDetails> {
        let digest = jcs_sha256_hex(payload).map_err(invalid)?;
        Ok(self.org == ctx.org_id
            && self.ability_key == ability_key
            && ctx.actor_kind == ActorKind::Human
            && self.proof.actor_user_id == ctx.actor_id
            && self.proof.session_id == ctx.session_id
            && self.proof.is_valid_at(now)
            && self.digest == digest)
    }

    /// Verifies the active task-local [`SubmissionApprovalGuard`] for `ability_key`.
    pub fn check_current(
        ability_key: &str,
        ctx: &TenantCtx,
        payload: &serde_json::Value,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        let digest = jcs_sha256_hex(payload).map_err(invalid)?;
        CURRENT
            .try_with(|guard| {
                guard.org == ctx.org_id
                    && guard.ability_key == ability_key
                    && ctx.actor_kind == ActorKind::Human
                    && guard.proof.actor_user_id == ctx.actor_id
                    && guard.proof.session_id == ctx.session_id
                    && guard.proof.is_valid_at(now)
                    && guard.digest == digest
            })
            .unwrap_or(false)
            .then_some(())
            .ok_or_else(forbidden)
    }
}
