//! Thin facade over [`erp_sdk_authz::sod_engine`] dual-control approvals, one-hop delegation,
//! and background `run_as` revalidation.

use aifina_core::{OrgId, ProblemDetails};
pub use erp_sdk_authz::sod_engine::{
    ApprovalDecision, ApprovalStatus, BackgroundJobStatus, DUAL_CONTROL_ESCALATION_SECS,
    DelegationRecord, DualControlApproval, DualControlDecisionOutcome,
    ResourceLatchState as BankAccountLatchState,
};

use crate::pdp::{AbacContext, Pdp, SubjectSnapshot};

fn remap_approval_problem(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    if pd.status == 500 && pd.code.starts_with("aifina.") {
        let violations = pd.violations;
        let mut enriched = aifina_core::problem_from_code(&pd.code, &pd.detail);
        enriched.violations = violations;
        return enriched;
    }
    pd
}

/// Product facade around [`erp_sdk_authz::sod_engine::DualControlStore`] remapping error codes to `aifina.*`.
#[derive(Debug, Default, Clone)]
pub struct DualControlStore(pub erp_sdk_authz::sod_engine::DualControlStore);

impl DualControlStore {
    /// Creates a pending dual-control approval record (`required_count = 2`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_pending(
        &mut self,
        org_id: OrgId,
        resource_type: impl Into<String>,
        resource_id: impl Into<String>,
        ability_key: impl Into<String>,
        operation_digest: impl Into<String>,
        first_approver_id: impl Into<String>,
        first_approver_staff_epoch: u64,
        assigned_approver_id: impl Into<String>,
        deputy_approver_id: Option<String>,
        now_secs: i64,
        reason: Option<String>,
    ) -> Result<DualControlApproval, ProblemDetails> {
        self.0
            .create_pending(
                org_id,
                resource_type,
                resource_id,
                ability_key,
                operation_digest,
                first_approver_id,
                first_approver_staff_epoch,
                assigned_approver_id,
                deputy_approver_id,
                now_secs,
                reason,
            )
            .map_err(remap_approval_problem)
    }

    /// Lists approvals visible for `org_id`.
    #[must_use]
    pub fn list_for_org(&self, org_id: &OrgId) -> Vec<DualControlApproval> {
        self.0.list_for_org(org_id)
    }

    /// Escalates pending approvals older than 24h by updating `assigned_approver_id` to `deputy_approver_id`.
    pub fn run_24h_escalation(&mut self, now_secs: i64) -> usize {
        self.0.run_24h_escalation(now_secs)
    }

    /// Submits the second decision on `approval_id`.
    pub fn decide<F>(
        &mut self,
        approval_id: &str,
        org_id: &OrgId,
        second_principal_id: &str,
        expected_operation_digest: &str,
        decision: ApprovalDecision,
        live_staff_epoch_for: F,
    ) -> Result<DualControlDecisionOutcome, ProblemDetails>
    where
        F: Fn(&str) -> u64,
    {
        self.0
            .decide(
                approval_id,
                org_id,
                second_principal_id,
                expected_operation_digest,
                decision,
                live_staff_epoch_for,
            )
            .map_err(remap_approval_problem)
    }

    /// Verifies and atomically consumes an approved dual-control record.
    pub fn verify_and_consume<F>(
        &mut self,
        approval_id: &str,
        org_id: &OrgId,
        ability_key: &str,
        resource_id: &str,
        expected_operation_digest: &str,
        live_staff_epoch_for: F,
    ) -> Result<DualControlApproval, ProblemDetails>
    where
        F: Fn(&str) -> u64,
    {
        self.0
            .verify_and_consume(
                approval_id,
                org_id,
                ability_key,
                resource_id,
                expected_operation_digest,
                live_staff_epoch_for,
            )
            .map_err(remap_approval_problem)
    }

    /// Reverts a `Consumed` approval back to `Approved` if the wrapped mutation fails before commit.
    pub fn rollback_consumption(&mut self, approval_id: &str) {
        self.0.rollback_consumption(approval_id);
    }
}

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
