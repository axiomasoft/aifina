//! Thin AiFina facade over [`erp_sdk_authz::xpia::three_layer_xpia_barrier`] bound to
//! [`AifinaAbilityCatalog`] and remapping `"axioma.*"` error codes to `"aifina.*"`.

use crate::{TrustedMfaEvidence, product_catalogs::AifinaAbilityCatalog};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{HitlDecision, HumanActorProof, Proposal};
use erp_sdk_authz::xpia as sdk;

pub use sdk::{SpotlightedData, TwoSessionTaintAirlock};

fn remap(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    pd
}

/// Authenticates external data under the particular plan and source it came from.
pub struct SpotlightingEncoder(sdk::SpotlightingEncoder);

impl SpotlightingEncoder {
    /// The caller supplies a trusted 256-bit provenance key.
    pub fn new(key: &[u8; 32]) -> Result<Self, ProblemDetails> {
        sdk::SpotlightingEncoder::new(key).map(Self).map_err(remap)
    }

    /// Enclose source bytes and attach their plan-bound HMAC.
    pub fn encode(
        &self,
        plan: &FrozenPlanBounds,
        source_id: PrefixedUlid,
        bytes: &[u8],
    ) -> Result<SpotlightedData, ProblemDetails> {
        self.0.encode(&plan.0, source_id, bytes).map_err(remap)
    }

    /// Admit data to the source session only after authenticating the source and tag.
    pub fn verify(
        &self,
        plan: &FrozenPlanBounds,
        expected_source: &PrefixedUlid,
        session: &mut TwoSessionTaintAirlock,
        data: &SpotlightedData,
    ) -> Result<(), ProblemDetails> {
        self.0
            .verify(&plan.0, expected_source, session, data)
            .map_err(remap)
    }
}

/// Immutable ability, target, identities and exact preview committed by a JCS digest.
#[derive(Clone, Debug)]
pub struct FrozenPlanBounds(sdk::FrozenPlanBounds);

impl FrozenPlanBounds {
    /// Freeze a prepared proposal or reconstruct it from trusted storage.
    pub fn freeze(proposal: Proposal) -> Result<Self, ProblemDetails> {
        sdk::FrozenPlanBounds::freeze_with_catalog(&AifinaAbilityCatalog, proposal)
            .map(Self)
            .map_err(remap)
    }

    /// All inputs hashed by this envelope.
    pub fn proposal(&self) -> &Proposal {
        self.0.proposal()
    }

    /// Lowercase hex SHA-256 over RFC 8785 bytes.
    pub fn plan_sha256(&self) -> &str {
        self.0.plan_sha256()
    }

    /// Binary form of the same frozen JCS digest for transaction-bound comparisons.
    pub fn plan_digest(&self) -> Result<Vec<u8>, ProblemDetails> {
        self.0.plan_digest().map_err(remap)
    }

    /// Derive the exact plan and challenge to present at the human step-up ceremony.
    /// Derive the exact plan and challenge to present at the human step-up ceremony.
    pub fn decision(&self, choice: &HitlDecision) -> Result<PendingDecision, ProblemDetails> {
        let inner = self
            .0
            .decision_with_predecessor(&AifinaAbilityCatalog, choice)
            .map_err(remap)?;
        let plan = FrozenPlanBounds(inner.plan().clone());
        Ok(PendingDecision { plan, inner })
    }
}

/// Candidate shown to the human. Only verification yields a commit decision.
pub struct PendingDecision {
    plan: FrozenPlanBounds,
    inner: sdk::PendingDecision,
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
        self.inner.challenge()
    }

    /// Verify the authenticated human, independent clean session, MFA and exact decision.
    pub fn verify(
        self,
        ctx: &TenantCtx,
        airlock: &TwoSessionTaintAirlock,
        proof: &HumanActorProof,
        evidence: &TrustedMfaEvidence,
        now_epoch_seconds: i64,
    ) -> Result<ConfirmedDecision, ProblemDetails> {
        let sdk_ev = evidence.to_axioma();
        match self
            .inner
            .verify_with_catalog(
                &AifinaAbilityCatalog,
                ctx,
                airlock,
                proof,
                &sdk_ev,
                now_epoch_seconds,
            )
            .map_err(remap)?
        {
            sdk::ConfirmedDecision::Rejected => Ok(ConfirmedDecision::Rejected),
            sdk::ConfirmedDecision::Commit(plan) => Ok(ConfirmedDecision::Commit(Box::new(
                FrozenPlanBounds(*plan),
            ))),
        }
    }
}
