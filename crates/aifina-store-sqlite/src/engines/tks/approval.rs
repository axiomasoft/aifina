//! Interactive approval crosses the transport boundary outside the untrusted command JSON.
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::HumanActorProof;

use super::submission_orchestrator::SUBMIT;
/// Live ability protecting external legal submission.
pub const ABILITY: &str = "tax.declaration.sign_submit";

/// Scoped only around the single command admitted by the authenticated transport.
pub struct Approval {
    tenant: aifina_core::TenantId,
    pub(super) certified: Option<std::sync::Arc<super::authority::Verified>>,
    org: OrgId,
    policy_epoch: u64,
    staff_epoch: u64,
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

/// The MFA issuer registers the entire opaque token, including this operation digest.
/// The bearer cannot append or replace the suffix of a registered token.
pub fn operation(
    ctx: &TenantCtx,
    body: &serde_json::Value,
    issued: i64,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(
        &serde_json::json!({"ability":ABILITY, "tenantId":ctx.tenant_id,
        "orgId":ctx.org_id,"actorId":ctx.actor_id,"sessionId":ctx.session_id,
        "issuedAt":issued,"payload":body}),
    )
    .map_err(super::invalid)
}

pub(super) fn certified() -> Option<std::sync::Arc<super::authority::Verified>> {
    CURRENT.try_with(|a| a.certified.clone()).ok().flatten()
}

impl Approval {
    /// Verify a server-registered token for the exact URL-bound return.
    pub fn verify_registered(
        ctx: &TenantCtx,
        payload: &serde_json::Value,
        proof: HumanActorProof,
        evidence: &TrustedMfaEvidence,
        delegated_by_ai: bool,
        now: i64,
    ) -> Result<Self, ProblemDetails> {
        let digest = operation(ctx, payload, proof.issued_at_epoch_seconds)?;
        if !proof
            .proof_token
            .rsplit_once('.')
            .is_some_and(|(opaque, suffix)| !opaque.is_empty() && suffix == digest)
        {
            return Err(forbidden());
        }
        Self::verify(ctx, payload, proof, evidence, delegated_by_ai, now)
    }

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
        super::submission_orchestrator::decode_request(payload)?;
        Ok(Self {
            tenant: ctx.tenant_id.clone(),
            certified: None,
            org: ctx.org_id.clone(),
            policy_epoch: ctx.policy_epoch,
            staff_epoch: ctx.staff_epoch,
            proof,
            digest: jcs_sha256_hex(payload).map_err(super::invalid)?,
        })
    }

    pub(super) fn recheck(
        &self,
        ctx: &TenantCtx,
        body: &serde_json::Value,
    ) -> Result<(), ProblemDetails> {
        (self.tenant == ctx.tenant_id
            && self.org == ctx.org_id
            && self.policy_epoch == ctx.policy_epoch
            && self.staff_epoch == ctx.staff_epoch
            && ctx.actor_kind == ActorKind::Human
            && self.proof.actor_user_id == ctx.actor_id
            && self.proof.session_id == ctx.session_id
            && self.digest == jcs_sha256_hex(body).map_err(super::invalid)?)
        .then_some(())
        .ok_or_else(forbidden)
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
    CURRENT
        .try_with(|a| {
            if !a.proof.is_valid_at(now) {
                return Err(forbidden());
            }
            a.recheck(ctx, payload)
        })
        .map_err(|_| forbidden())?
}
