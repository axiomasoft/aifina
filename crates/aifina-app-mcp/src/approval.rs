//! Authenticated short-lived approval bound to a verified human and the resolved draft.
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_ports::HumanActorProof;
use rmcp::model::RequestStateCodec;
use serde::{Deserialize, Serialize};

/// The only error exposed for invalid, expired or previously spent approvals.
pub fn denied() -> ProblemDetails {
    ProblemDetails::from_code("APPROVAL_TOKEN_INVALID", "Approval invalid or already used")
        .with_status(403)
}
/// Host-derived binding, including effective principal and authority epochs.
pub struct Binding<'a> {
    /// Authenticated context.
    pub ctx: &'a TenantCtx,
    /// Effective principal after delegation resolution.
    pub principal: &'a str,
}
#[derive(Serialize, Deserialize)]
struct Claims {
    scope: String,
    nonce: String,
    exp: i64,
}
impl Binding<'_> {
    /// Bind MFA to exactly the draft displayed by the server.
    pub fn challenge(&self, draft: &impl Serialize) -> Result<String, ProblemDetails> {
        let c = self.ctx;
        jcs_sha256_hex(&(
            "app.commit_approved",
            self.principal,
            &c.actor_id,
            &c.session_id,
            &c.tenant_id,
            &c.org_id,
            &c.active_role_id,
            c.policy_epoch,
            c.staff_epoch,
            draft,
        ))
        .map_err(|_| denied())
    }
    /// Require trusted challenge-specific evidence. Reusing the same proof yields the same nonce.
    pub fn issue(
        &self,
        codec: &RequestStateCodec,
        draft: &impl Serialize,
        proof: &HumanActorProof,
        ev: &TrustedMfaEvidence,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        let scope = self.challenge(draft)?;
        if self.ctx.actor_kind != ActorKind::Human || ev.bound_operation.as_ref() != Some(&scope) {
            return Err(denied());
        }
        let op = OperationProofBinding {
            ability_key: scope.clone(),
            payment_scope: None,
            amount_minor: None,
            account: None,
        };
        HumanActorProofVerifier::verify(
            Some(proof),
            Some(ev),
            &self.ctx.actor_id,
            &self.ctx.session_id,
            Some(&op),
            now,
        )
        .map_err(|_| denied())?;
        let exp = ev
            .issued_at_epoch_seconds
            .checked_add(60)
            .filter(|e| *e > now)
            .ok_or_else(denied)?;
        let nonce = jcs_sha256_hex(&("approval", &proof.proof_token)).map_err(|_| denied())?;
        Ok(codec
            .seal(&canonicalize_jcs_bytes(&Claims { scope, nonce, exp }).map_err(|_| denied())?))
    }
    /// Return the JTI for mandatory atomic claim by the host before dispatch.
    pub fn verify(
        &self,
        codec: &RequestStateCodec,
        draft: &impl Serialize,
        token: &str,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        let claims: Claims = codec.open_json(token).map_err(|_| denied())?;
        if self.ctx.actor_kind != ActorKind::Human
            || claims.scope != self.challenge(draft)?
            || claims.exp <= now
        {
            return Err(denied());
        }
        Ok(claims.nonce)
    }
}
