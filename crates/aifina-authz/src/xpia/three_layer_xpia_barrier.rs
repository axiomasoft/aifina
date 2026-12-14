//! Source provenance, immutable plan bounds and a separate human confirmation session.
use crate::{
    AiForbiddenCommitGuard, ExecutionPhase, HumanActorProofVerifier, OperationProofBinding,
    TrustedMfaEvidence,
};
use aifina_core::{
    ActorKind, OrgId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use aifina_ports::{HitlDecision, HumanActorProof, Proposal};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

fn denied(reason: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.ai_execution_forbidden", reason)
}

fn invalid(reason: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", reason.to_string())
}

/// External bytes encoded as data, with a separate authenticated provenance field.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SpotlightedData {
    source_id: PrefixedUlid,
    data_base64: String,
    #[serde(rename = "x-provenance")]
    provenance: String,
}

/// Authenticates external data under the particular plan and source it came from.
pub struct SpotlightingEncoder(Hmac<Sha256>);

impl SpotlightingEncoder {
    /// The caller supplies a trusted 256-bit provenance key.
    pub fn new(key: &[u8; 32]) -> Result<Self, ProblemDetails> {
        Hmac::new_from_slice(key).map(Self).map_err(invalid)
    }

    fn mac(
        &self,
        plan: &FrozenPlanBounds,
        data: &SpotlightedData,
    ) -> Result<Hmac<Sha256>, ProblemDetails> {
        let mut mac = self.0.clone();
        let message = (
            "x-provenance/v1",
            plan.plan_sha256(),
            &data.source_id,
            &data.data_base64,
        );
        mac.update(&canonicalize_jcs_bytes(&message).map_err(invalid)?);
        Ok(mac)
    }

    /// Enclose source bytes and attach their plan-bound HMAC.
    pub fn encode(
        &self,
        plan: &FrozenPlanBounds,
        source_id: PrefixedUlid,
        bytes: &[u8],
    ) -> Result<SpotlightedData, ProblemDetails> {
        let mut data = SpotlightedData {
            source_id,
            data_base64: STANDARD.encode(bytes),
            provenance: String::new(),
        };
        data.provenance = hex::encode(self.mac(plan, &data)?.finalize().into_bytes());
        Ok(data)
    }

    /// Admit data to the source session only after authenticating the source and tag.
    /// A successful verification quarantines the session before its caller can consume the data.
    pub fn verify(
        &self,
        plan: &FrozenPlanBounds,
        expected_source: &PrefixedUlid,
        session: &mut TwoSessionTaintAirlock,
        data: &SpotlightedData,
    ) -> Result<(), ProblemDetails> {
        if expected_source != &data.source_id
            || session.org_id != plan.proposal.org_id
            || session.session_id != plan.proposal.source_session_id
        {
            return Err(denied("Unexpected external data source"));
        }
        let mut tag = [0; 32];
        hex::decode_to_slice(&data.provenance, &mut tag)
            .map_err(|_| denied("Malformed x-provenance"))?;
        self.mac(plan, data)?
            .verify_slice(&tag)
            .map_err(|_| denied("Invalid x-provenance"))?;
        session.mark_tainted();
        Ok(())
    }
}

/// Session state loaded from trusted storage. Within a session taint only moves to true.
pub struct TwoSessionTaintAirlock {
    org_id: OrgId,
    session_id: SessionId,
    is_tainted: bool,
}

impl TwoSessionTaintAirlock {
    /// Restore the persisted session label.
    pub fn new(org_id: OrgId, session_id: SessionId, is_tainted: bool) -> Self {
        Self {
            org_id,
            session_id,
            is_tainted,
        }
    }

    /// Mark this session before exposing external data, including authenticated external data.
    pub fn mark_tainted(&mut self) {
        self.is_tainted = true;
    }

    /// Label to persist before dispatch.
    pub fn is_tainted(&self) -> bool {
        self.is_tainted
    }

    /// Quarantine admits only a stage tool. Registry and ability checks still apply.
    pub fn permits_tool(&self, tool: &str) -> bool {
        !self.is_tainted
            || tool.strip_prefix("stage_").is_some_and(|suffix| {
                !suffix.is_empty()
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
    }
}

/// Immutable ability, target, identities and exact preview committed by a JCS digest.
#[derive(Clone, Debug)]
pub struct FrozenPlanBounds {
    proposal: Proposal,
    plan_sha256: String,
}

impl FrozenPlanBounds {
    /// Freeze a prepared proposal or reconstruct it from trusted storage.
    pub fn freeze(proposal: Proposal) -> Result<Self, ProblemDetails> {
        if !crate::lookup_ability(&proposal.ability_key)
            .is_some_and(|ability| !ability.ai_forbidden)
        {
            return Err(denied("Unknown or AI-forbidden plan ability"));
        }
        for amount in [proposal.preview.before, proposal.preview.after] {
            aifina_core::Money::new(amount.minor, amount.currency).map_err(invalid)?;
        }
        if proposal.revision == 0
            || proposal.preview.before.currency != proposal.preview.after.currency
            || proposal.preview.rate.is_some_and(|r| r.den() <= 0)
        {
            return Err(invalid("Invalid plan revision, currency or rate"));
        }
        let plan_sha256 = jcs_sha256_hex(&proposal).map_err(invalid)?;
        Ok(Self {
            proposal,
            plan_sha256,
        })
    }

    /// All inputs hashed by this envelope.
    pub fn proposal(&self) -> &Proposal {
        &self.proposal
    }

    /// Lowercase hex SHA-256 over RFC 8785 bytes.
    pub fn plan_sha256(&self) -> &str {
        &self.plan_sha256
    }

    /// Binary form of the same frozen JCS digest for transaction-bound comparisons.
    pub fn plan_digest(&self) -> Result<Vec<u8>, ProblemDetails> {
        hex::decode(&self.plan_sha256).map_err(invalid)
    }

    /// Derive the exact plan and challenge to present at the human step-up ceremony.
    pub fn decision(&self, choice: &HitlDecision) -> Result<PendingDecision, ProblemDetails> {
        let (action, plan) = match choice {
            HitlDecision::Approve => ("approve", self.clone()),
            HitlDecision::Reject => ("reject", self.clone()),
            HitlDecision::EditAndCommit { after } => {
                let mut proposal = self.proposal.clone();
                proposal.revision = proposal
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| invalid("Plan revision exhausted"))?;
                proposal.preview.after = *after;
                ("edit_and_commit", Self::freeze(proposal)?)
            }
        };
        // Include the predecessor so concurrent edits with the same result cannot share a proof.
        let challenge = format!(
            "hitl.{action}/{}/{}",
            self.plan_sha256(),
            plan.plan_sha256()
        );
        Ok(PendingDecision {
            plan,
            challenge,
            reject: matches!(choice, HitlDecision::Reject),
        })
    }
}

/// Candidate shown to the human. Only verification yields a commit decision.
pub struct PendingDecision {
    plan: FrozenPlanBounds,
    challenge: String,
    reject: bool,
}

/// Authenticated decision to feed to the transactional confirmation handler.
pub enum ConfirmedDecision {
    /// Record the rejection and close the proposal.
    Rejected,
    /// Apply exactly this authenticated revision.
    Commit(Box<FrozenPlanBounds>),
}

impl PendingDecision {
    /// Plan shown in the drawer, including any edits.
    pub fn plan(&self) -> &FrozenPlanBounds {
        &self.plan
    }

    /// Operation string that the trusted MFA ceremony must attest verbatim.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// Verify the authenticated human, independent clean session, MFA and exact decision.
    /// Evidence must come from the backend that authenticated this proof token.
    pub fn verify(
        self,
        ctx: &TenantCtx,
        airlock: &TwoSessionTaintAirlock,
        proof: &HumanActorProof,
        evidence: &TrustedMfaEvidence,
        now_epoch_seconds: i64,
    ) -> Result<ConfirmedDecision, ProblemDetails> {
        let p = self.plan.proposal();
        if ctx.actor_kind != ActorKind::Human
            || ctx.org_id != p.org_id
            || ctx.actor_id == p.initiator_actor_id
            || airlock.org_id != ctx.org_id
            || airlock.session_id != ctx.session_id
            || ctx.session_id == p.source_session_id
            || airlock.is_tainted()
        {
            return Err(denied(
                "Confirmation requires an independent human in a clean session of the owning organization",
            ));
        }
        if evidence.bound_operation.as_deref() != Some(self.challenge()) {
            return Err(denied(
                "Human proof does not cover this plan revision and decision",
            ));
        }
        let binding = OperationProofBinding {
            payment_scope: None,
            ability_key: self.challenge,
            amount_minor: Some(p.preview.after.minor),
            account: None,
        };
        HumanActorProofVerifier::verify(
            Some(proof),
            Some(evidence),
            &ctx.actor_id,
            &ctx.session_id,
            Some(&binding),
            now_epoch_seconds,
        )?;
        if self.reject {
            return Ok(ConfirmedDecision::Rejected);
        }
        // An independent approval cannot elevate an AI-originated plan into an ai_forbidden operation.
        AiForbiddenCommitGuard::check(
            ExecutionPhase::Commit,
            &p.ability_key,
            ctx.actor_kind,
            true,
            Some(proof),
            Some(evidence),
            &ctx.actor_id,
            &ctx.session_id,
            Some(&binding),
            now_epoch_seconds,
        )?;
        Ok(ConfirmedDecision::Commit(Box::new(self.plan)))
    }
}
