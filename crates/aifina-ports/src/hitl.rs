//! Human confirmation contracts shared by command handlers and approval renderers.

use crate::{BoxFuture, CommandReceipt, HumanActorProof};
use aifina_core::{
    ActorId, Money, OrgId, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode, SessionId,
    TenantCtx,
};
use serde::{Deserialize, Serialize};

/// The proposed change to one target, with exact wire amounts and calculation policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StructuredDiffPreview {
    /// Persisted value at preparation time.
    pub before: Money,
    /// Proposed replacement value.
    pub after: Money,
    /// Exact rate when the change involves a rate calculation.
    pub rate: Option<RationalRate>,
    /// Rounding rule shown to the approver.
    pub rounding_mode: RoundingMode,
}

/// Versioned plan. The preparer supplies identity and scope from authenticated context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Proposal {
    /// Stable plan identity across edits.
    pub plan_id: PrefixedUlid,
    /// Tenant organization owning the target.
    pub org_id: OrgId,
    /// Actor who initiated the plan.
    pub initiator_actor_id: ActorId,
    /// Session that handled the source data.
    pub source_session_id: SessionId,
    /// Catalog ability needed to apply this change.
    pub ability_key: String,
    /// Exact record to change.
    pub target_id: PrefixedUlid,
    /// Starts at one and advances on each edit.
    pub revision: u32,
    /// Data bound to the human decision.
    pub preview: StructuredDiffPreview,
}

/// Closed set of decisions accepted by the confirmation command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "decision", rename_all = "snake_case")]
pub enum HitlDecision {
    /// Commit the unchanged plan.
    Approve,
    /// Close the proposal without dispatching a write to its target.
    Reject,
    /// Authorize a new revision with this replacement amount.
    EditAndCommit {
        /// New value displayed and bound to the step-up proof.
        after: Money,
    },
}

/// TX2 confirmation boundary for command handlers. Implementations compare the stored
/// digest, consume the token, record the decision and apply any target write atomically.
pub trait ConfirmationPort: Send + Sync {
    /// Reject returns no target receipt. Successful commit decisions return its CQRS receipt.
    fn decide<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        plan_id: &'a PrefixedUlid,
        expected_plan_sha256: &'a str,
        confirmation_token: &'a [u8],
        decision: &'a HitlDecision,
        proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<Option<CommandReceipt>, ProblemDetails>>;
}
