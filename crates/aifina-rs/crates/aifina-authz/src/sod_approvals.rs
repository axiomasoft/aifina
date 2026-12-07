//! `DualControlApproval` (`authz_approval`), persistent `SOD-01` bank-account verification
//! latch, `max_depth = 1` delegation with `pool_epoch`, and background `run_as` re-validation
//! (`Access 02 §1.2–1.3`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::lookup_ability;
use crate::pdp::{AbacContext, Pdp, SubjectSnapshot};

/// Auto-escalation threshold for pending dual-control approvals (`24 hours`).
pub const DUAL_CONTROL_ESCALATION_SECS: i64 = 24 * 3600;

/// Lifecycle status of a dual-control approval (`authz_approval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Waiting for second principal's decision (`HTTP 428`).
    PendingSecondApproval,
    /// Approved by two distinct principals with valid staff epochs.
    Approved,
    /// Rejected by second principal.
    Rejected,
    /// Revoked because either approver's `staff_epoch` changed before final execution.
    RevokedByStaffEpoch,
    /// One-time approval already consumed by a completed execution (replay prevented).
    Consumed,
}

/// Decision submitted to `POST /api/v1/personas/approvals/{approvalId}/decide`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Approve and commit the bound operation.
    Approve,
    /// Reject the pending operation.
    Reject,
}

/// Persistent dual-control approval record (`authz_approval`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DualControlApproval {
    /// Approval identifier (`apr_...`).
    pub approval_id: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// Resource type (`trs_payment_request`, `studio_revisions`, ...).
    pub resource_type: String,
    /// Resource ID.
    pub resource_id: String,
    /// Ability key requiring dual control.
    pub ability_key: String,
    /// JCS/SHA-256 digest binding both approvals to the exact same operation & payload.
    pub operation_digest: String,
    /// First approver principal ID.
    pub first_approver_id: String,
    /// First approval timestamp (Unix epoch seconds).
    pub first_approved_at_secs: i64,
    /// First approver's `staff_epoch` captured at first approval (`OPUS-Z7-08`).
    pub first_approver_staff_epoch: u64,
    /// Currently assigned second-approver principal ID (changes only upon 24h escalation).
    pub assigned_approver_id: String,
    /// Configured deputy approver for >24h escalation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deputy_approver_id: Option<String>,
    /// Timestamp when escalation occurred, if escalated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalated_at_secs: Option<i64>,
    /// Second approver principal ID once decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_approver_id: Option<String>,
    /// Second approver's `staff_epoch` captured at second decision (`OPUS-Z7-08`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_approver_staff_epoch: Option<u64>,
    /// Always `2` for dual control.
    pub required_count: u8,
    /// Current approval status.
    pub status: ApprovalStatus,
    /// Optional reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Machine outcome of deciding a [`DualControlApproval`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DualControlDecisionOutcome {
    /// Updated approval record.
    pub approval: DualControlApproval,
    /// Exact machine code (`"APPROVED"`, `"REJECTED"`, `"REVOKED_BY_STAFF_EPOCH"`).
    pub machine_status: String,
}

/// In-memory repository for `authz_approval` enforcing distinct principals, operation binding,
/// `REVOKED_BY_STAFF_EPOCH`, 24h assignee-only escalation, and single-winner concurrency.
#[derive(Debug, Default, Clone)]
pub struct DualControlStore {
    approvals: BTreeMap<String, DualControlApproval>,
}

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
    ) -> DualControlApproval {
        let approval_id = PrefixedUlid::generate("apr")
            .map_or_else(|_| format!("apr_{now_secs}"), |u| u.to_string());
        let record = DualControlApproval {
            approval_id: approval_id.clone(),
            org_id,
            resource_type: resource_type.into(),
            resource_id: resource_id.into(),
            ability_key: ability_key.into(),
            operation_digest: operation_digest.into(),
            first_approver_id: first_approver_id.into(),
            first_approved_at_secs: now_secs,
            first_approver_staff_epoch,
            assigned_approver_id: assigned_approver_id.into(),
            deputy_approver_id,
            escalated_at_secs: None,
            second_approver_id: None,
            second_approver_staff_epoch: None,
            required_count: 2,
            status: ApprovalStatus::PendingSecondApproval,
            reason,
        };
        self.approvals.insert(approval_id, record.clone());
        record
    }

    /// Lists approvals visible for `org_id`.
    #[must_use]
    pub fn list_for_org(&self, org_id: &OrgId) -> Vec<DualControlApproval> {
        self.approvals
            .values()
            .filter(|a| &a.org_id == org_id)
            .cloned()
            .collect()
    }

    /// Escalates pending approvals older than 24h by updating `assigned_approver_id` to
    /// `deputy_approver_id` ONLY (never bypassing dual control or lowering `required_count`).
    pub fn run_24h_escalation(&mut self, now_secs: i64) -> usize {
        let mut escalated = 0usize;
        for rec in self.approvals.values_mut() {
            if rec.status == ApprovalStatus::PendingSecondApproval
                && now_secs.saturating_sub(rec.first_approved_at_secs)
                    > DUAL_CONTROL_ESCALATION_SECS
                && rec.escalated_at_secs.is_none()
                && let Some(deputy) = rec.deputy_approver_id.clone()
            {
                rec.assigned_approver_id = deputy;
                rec.escalated_at_secs = Some(now_secs);
                escalated += 1;
            }
        }
        escalated
    }

    /// Submits the second decision on `approval_id`, rechecking operation digest binding, distinct
    /// principal identity, first approver's live `staff_epoch`, and atomic state transition.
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
        let rec = self.approvals.get_mut(approval_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("approval `{approval_id}` not found"),
            )
        })?;
        if &rec.org_id != org_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "approval belongs to a different organization",
            ));
        }
        if rec.status != ApprovalStatus::PendingSecondApproval {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                format!(
                    "approval `{approval_id}` already finalized with status `{:?}`; duplicate execution prevented",
                    rec.status
                ),
            ));
        }
        if rec.operation_digest != expected_operation_digest {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "approval operation digest mismatch: both decisions must bind to the exact same operation",
            ));
        }
        if rec.first_approver_id == second_principal_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "second approver principal_id must differ from first_approver_id",
            ));
        }

        // Recheck first approver's live staff_epoch before final commit (`OPUS-Z7-08`).
        let current_first_epoch = live_staff_epoch_for(&rec.first_approver_id);
        if current_first_epoch != rec.first_approver_staff_epoch {
            rec.status = ApprovalStatus::RevokedByStaffEpoch;
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "REVOKED_BY_STAFF_EPOCH: first approver `{}` staff_epoch changed {} -> {}",
                    rec.first_approver_id, rec.first_approver_staff_epoch, current_first_epoch
                ),
            ));
        }

        let second_epoch = live_staff_epoch_for(second_principal_id);
        rec.second_approver_id = Some(second_principal_id.to_owned());
        rec.second_approver_staff_epoch = Some(second_epoch);
        let machine_status = match decision {
            ApprovalDecision::Approve => {
                rec.status = ApprovalStatus::Approved;
                "APPROVED"
            }
            ApprovalDecision::Reject => {
                rec.status = ApprovalStatus::Rejected;
                "REJECTED"
            }
        };

        Ok(DualControlDecisionOutcome {
            approval: rec.clone(),
            machine_status: machine_status.to_owned(),
        })
    }

    /// Verifies that `approval_id` is in `Approved` state for `(org_id, ability_key, resource_id,
    /// expected_operation_digest)` with two distinct principals whose live `staff_epoch` values
    /// still match their signing epochs, and atomically marks it `Consumed` (single-use).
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
        let rec = self.approvals.get_mut(approval_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.dual_control_required",
                format!("unknown or unverified approvalId `{approval_id}`"),
            )
        })?;
        if &rec.org_id != org_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "approval belongs to a different organization",
            ));
        }
        if rec.ability_key != ability_key || rec.resource_id != resource_id {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                format!(
                    "approval `{approval_id}` is bound to ({}, {}), not ({ability_key}, {resource_id})",
                    rec.ability_key, rec.resource_id
                ),
            ));
        }
        if rec.operation_digest != expected_operation_digest {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "approval operation digest mismatch: payload changed since approval",
            ));
        }
        match rec.status {
            ApprovalStatus::Approved => {}
            ApprovalStatus::PendingSecondApproval => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.dual_control_required",
                    format!("approval `{approval_id}` is still pending second approver decision"),
                ));
            }
            ApprovalStatus::Rejected => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!("approval `{approval_id}` was rejected"),
                ));
            }
            ApprovalStatus::RevokedByStaffEpoch => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.partner_staff_revoked",
                    format!("REVOKED_BY_STAFF_EPOCH: approval `{approval_id}` was revoked"),
                ));
            }
            ApprovalStatus::Consumed => {
                return Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    format!("approval `{approval_id}` has already been consumed (one-time use)"),
                ));
            }
        }
        let Some(second_id) = rec.second_approver_id.as_deref() else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.dual_control_required",
                format!("approval `{approval_id}` missing second approver"),
            ));
        };
        if second_id == rec.first_approver_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "dual-control approval signers must be distinct principals",
            ));
        }
        let live_first = live_staff_epoch_for(&rec.first_approver_id);
        if live_first != rec.first_approver_staff_epoch {
            rec.status = ApprovalStatus::RevokedByStaffEpoch;
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "REVOKED_BY_STAFF_EPOCH: first approver `{}` staff_epoch changed {} -> {}",
                    rec.first_approver_id, rec.first_approver_staff_epoch, live_first
                ),
            ));
        }
        let Some(expected_second_epoch) = rec.second_approver_staff_epoch else {
            rec.status = ApprovalStatus::RevokedByStaffEpoch;
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                "approval missing second approver staff_epoch",
            ));
        };
        let live_second = live_staff_epoch_for(second_id);
        if live_second != expected_second_epoch {
            rec.status = ApprovalStatus::RevokedByStaffEpoch;
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "REVOKED_BY_STAFF_EPOCH: second approver `{second_id}` staff_epoch changed {expected_second_epoch} -> {live_second}"
                ),
            ));
        }

        rec.status = ApprovalStatus::Consumed;
        Ok(rec.clone())
    }

    /// Reverts a `Consumed` approval back to `Approved` if the wrapped mutation fails before commit.
    pub fn rollback_consumption(&mut self, approval_id: &str) {
        if let Some(rec) = self.approvals.get_mut(approval_id)
            && rec.status == ApprovalStatus::Consumed
        {
            rec.status = ApprovalStatus::Approved;
        }
    }
}

/// Persistent verification status for `SOD-01` counterparty bank account changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BankAccountLatchState {
    /// Created/modified by `creator_principal_id`; self-approval blocked indefinitely until another
    /// principal confirms the first successful payment on this account.
    UnverifiedFirstPayment {
        /// Principal who created/changed the bank account.
        creator_principal_id: String,
        /// Timestamp when bank account was created/modified.
        changed_at_secs: i64,
    },
    /// First payment confirmed by a distinct principal (`verified_by != creator_principal_id`).
    Verified {
        /// Principal who confirmed the first successful payment.
        verified_by_principal_id: String,
        /// Confirmation timestamp.
        verified_at_secs: i64,
    },
}

/// One-hop delegation record (`max_delegation_depth = 1`, `re_delegable = false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationRecord {
    /// Delegation ID (`del_...`).
    pub id: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// Original delegating principal (`from_user_id`).
    pub from_user_id: String,
    /// Delegatee user (`to_user_id`).
    pub to_user_id: String,
    /// Delegated ability key.
    pub ability_key: String,
    /// Expiration timestamp.
    pub expires_at_secs: i64,
    /// Always `false` (`max_delegation_depth = 1`).
    pub re_delegable: bool,
    /// Delegator's `pool_epoch` at delegation issuance.
    pub delegator_pool_epoch: u64,
    /// Whether revoked (`Some(ts)`).
    pub revoked_at_secs: Option<i64>,
}

impl DelegationRecord {
    /// Validates creating a new 1-hop delegation (rejecting re-delegation of delegated rights).
    #[allow(clippy::too_many_arguments)]
    pub fn create_one_hop(
        org_id: OrgId,
        from_user_id: impl Into<String>,
        to_user_id: impl Into<String>,
        ability_key: impl Into<String>,
        expires_at_secs: i64,
        delegator_pool_epoch: u64,
        from_is_already_delegated: bool,
        delegator_currently_holds_ability: bool,
    ) -> Result<Self, ProblemDetails> {
        if from_is_already_delegated {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "max_delegation_depth = 1: delegated rights cannot be re-delegated (re_delegable = false)",
            ));
        }
        let ability_key = ability_key.into();
        if lookup_ability(&ability_key).is_none_or(|s| s.ai_forbidden) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!("ability `{ability_key}` cannot be delegated"),
            ));
        }
        if !delegator_currently_holds_ability {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegator does not currently hold the delegated ability",
            ));
        }
        let id = PrefixedUlid::generate("del").map_or_else(
            |_| "del_01J00000000000000000000000".to_owned(),
            |u| u.to_string(),
        );
        Ok(Self {
            id,
            org_id,
            from_user_id: from_user_id.into(),
            to_user_id: to_user_id.into(),
            ability_key,
            expires_at_secs,
            re_delegable: false,
            delegator_pool_epoch,
            revoked_at_secs: None,
        })
    }

    /// Validates whether this delegation is active at `now_secs` with current delegator rights &
    /// matching `pool_epoch`, returning the pair of principals `(to_user_id, from_user_id)` for SoD.
    pub fn verify_active(
        &self,
        now_secs: i64,
        live_delegator_pool_epoch: u64,
        delegator_currently_holds_ability: bool,
    ) -> Result<BTreeSet<String>, ProblemDetails> {
        if self.revoked_at_secs.is_some() || self.expires_at_secs <= now_secs {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegation expired or revoked",
            ));
        }
        if self.delegator_pool_epoch != live_delegator_pool_epoch {
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "delegator pool_epoch changed {} -> {}",
                    self.delegator_pool_epoch, live_delegator_pool_epoch
                ),
            ));
        }
        if !delegator_currently_holds_ability {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegator no longer holds delegated ability",
            ));
        }
        let mut principals = BTreeSet::new();
        principals.insert(self.to_user_id.clone());
        principals.insert(self.from_user_id.clone());
        Ok(principals)
    }
}

/// Execution status of a background `DurableJobStorage` `run_as` task (`Access 02 §1.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BackgroundJobStatus {
    /// Step allowed and executed.
    Completed,
    /// Suspended because initiator rights, `staff_epoch`, or `placement_epoch` were revoked.
    SuspendedAuthz,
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
/// `staff_epoch`, and `placement_epoch`. Revoked work returns `BackgroundJobStatus::SuspendedAuthz`.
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
