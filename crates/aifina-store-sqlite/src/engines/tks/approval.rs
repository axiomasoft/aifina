//! Interactive approval crosses the transport boundary outside the untrusted command JSON.
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::HumanActorProof;

use super::submission_orchestrator::SUBMIT;
/// Live ability protecting external legal submission.
pub const ABILITY: &str = "tax.declaration.sign_submit";

/// Scoped only around the single command admitted by the authenticated transport.
pub struct Approval {
    org: OrgId,
    digest: String,
    proof: HumanActorProof,
}

tokio::task_local! { static CURRENT: Approval; }

/// Standard refusal for direct calls without interactive authorization.
pub fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.ai_execution_forbidden",
        "a verified operation-bound human approval is required",
    )
    .with_status(403)
}

impl Approval {
    /// Bind trusted MFA evidence to a single tenant and canonical request.
    pub fn verify(
        ctx: &TenantCtx,
        payload: &serde_json::Value,
        proof: HumanActorProof,
        evidence: &TrustedMfaEvidence,
        delegated_by_ai: bool,
        now: i64,
    ) -> Result<Self, ProblemDetails> {
        if delegated_by_ai
            || ctx.actor_kind != ActorKind::Human
            || evidence.bound_operation.as_deref() != Some(ABILITY)
        {
            return Err(forbidden());
        }
        let binding = OperationProofBinding {
            payment_scope: None,
            ability_key: ABILITY.into(),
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
            proof,
            digest: jcs_sha256_hex(payload).map_err(super::invalid)?,
        })
    }

    /// Keep the approved body, identity and expiration available through commit.
    pub async fn run<T>(self, action: impl Future<Output = T>) -> T {
        CURRENT.scope(self, action).await
    }
}

/// Recheck at command admission and before the queue insert, including direct CQRS clients.
pub fn check(
    key: &str,
    ctx: &TenantCtx,
    payload: &serde_json::Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    if key == super::demands::RECORD {
        return super::demands::admit(ctx, payload);
    }
    if key != SUBMIT {
        return Ok(());
    }
    let digest = jcs_sha256_hex(payload).map_err(super::invalid)?;
    CURRENT
        .try_with(|a| {
            a.org == ctx.org_id
                && ctx.actor_kind == ActorKind::Human
                && a.proof.actor_user_id == ctx.actor_id
                && a.proof.session_id == ctx.session_id
                && a.proof.is_valid_at(now)
                && a.digest == digest
        })
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(forbidden)
}
