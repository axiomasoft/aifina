//! Thin facade over [`erp_sdk_authz::sod_engine`] dual-control approvals, one-hop delegation,
//! and background `run_as` revalidation.

pub use erp_sdk_authz::sod_engine::{
    ApprovalDecision, ApprovalStatus, BackgroundJobStatus, DUAL_CONTROL_ESCALATION_SECS,
    DelegationRecord, DualControlApproval, DualControlDecisionOutcome, DualControlStore,
    ResourceLatchState as BankAccountLatchState,
};

use crate::pdp::{AbacContext, Pdp, SubjectSnapshot};

/// Background job step revalidated live before each step execution (`Access 02 §1.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundRunAsStep {
    /// Job ID.
    pub job_id: String,
    /// Step ability key.
    pub ability_key: String,
    /// ABAC attributes for the step.
    pub abac: AbacContext,
    /// Initiator `staff_epoch` captured when queued.
    pub queued_staff_epoch: u64,
    /// Organization `placement_epoch` captured when queued.
    pub queued_placement_epoch: i64,
}

/// Re-validates a background `run_as` step against current `SubjectSnapshot`, `rules_version`,
/// `staff_epoch`, and `placement_epoch`.
#[must_use]
pub fn revalidate_background_step(
    pdp: &Pdp,
    step: &BackgroundRunAsStep,
    live_snapshot: &SubjectSnapshot,
    live_rules_version: u64,
    live_staff_epoch: u64,
    live_placement_epoch: i64,
) -> BackgroundJobStatus {
    if step.queued_staff_epoch != live_staff_epoch
        || step.queued_placement_epoch != live_placement_epoch
    {
        return BackgroundJobStatus::SuspendedAuthz;
    }
    let decision = pdp.evaluate(
        live_snapshot,
        live_rules_version,
        &step.ability_key,
        &step.abac,
    );
    if decision.effect == crate::pdp::DecisionEffect::Allow {
        BackgroundJobStatus::Completed
    } else {
        BackgroundJobStatus::SuspendedAuthz
    }
}
