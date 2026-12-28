//! Treasurer decision logic for moving unpaid calendar remainders (`B45b`).
//!
//! Enforces independent decision authority, snapshot & remainder consistency,
//! reschedule allowance, execution-limit clearance, absence of in-flight/unknown
//! bank handoffs (`B43`), and cross-month budget limit transfer verification (`B39`).
//! Preserves paid portion `R` and prior dates in immutable history.
#![forbid(unsafe_code)]

use aifina_core::{ActorId, BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails};

use crate::bdds_guard::invalid;
use crate::calendar_deferral::{
    CalendarDeferralService, DateHistoryEntry, DeferralPermissions, DeferralRecord, DeferralStatus,
};

/// Input payload for the treasurer's decision on a registered deferral request (`B45b`).
#[derive(Clone, Debug)]
pub struct DeferralDecisionInput {
    /// Target deferral identifier registered in `B45a`.
    pub deferral_id: PrefixedUlid,
    /// Treasurer performing the decision.
    pub decided_by: ActorId,
    /// `true` to approve moving the unpaid remainder; `false` to reject and record reason.
    pub approve: bool,
    /// Non-empty business reason recorded with the decision.
    pub decision_reason: String,
    /// Current day snapshot observed under lock.
    pub current_snapshot_id: String,
    /// Current unpaid remainder observed under lock.
    pub current_remainder: Money,
    /// Proof check from `B43`: `true` if any bank submission is open or outcome-unknown.
    pub has_in_flight_handoff: bool,
    /// Whether the underlying obligation allows rescheduling its due date.
    pub reschedule_allowed: bool,
    /// Whether execution-stage budget limits permit the move.
    pub execution_limit_ok: bool,
    /// Proof check from `B39`: required when `requested_day` crosses into a different month.
    pub month_limit_transfer_verified: bool,
}

fn year_month(date: BusinessDate) -> String {
    let s = date.to_string();
    s.get(..7).unwrap_or(&s).to_owned()
}

/// Apply a treasurer's approve/reject decision to a `PendingTreasurer` deferral request (`B45b`).
pub fn decide_deferral(
    service: &mut CalendarDeferralService,
    org_id: &OrgId,
    perms: DeferralPermissions,
    input: DeferralDecisionInput,
) -> Result<DeferralRecord, ProblemDetails> {
    if !perms.basis_accessible {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.basis_access_denied",
            "Basis access is denied",
        )
        .with_status(403));
    }
    if !perms.can_decide_deferral {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.deferral_decision_forbidden",
            "Actor lacks treasurer permission to decide calendar deferral",
        )
        .with_status(403));
    }
    if input.decision_reason.trim().is_empty() {
        return Err(invalid("Decision reason must not be empty"));
    }

    let reason = input.decision_reason.trim().to_owned();
    let rec = service.get_mut_scoped(org_id, &input.deferral_id)?;

    match rec.status {
        DeferralStatus::Approved
            if input.approve && rec.decision_reason.as_deref() == Some(&reason) =>
        {
            return Ok(rec.clone());
        }
        DeferralStatus::Rejected
            if !input.approve && rec.decision_reason.as_deref() == Some(&reason) =>
        {
            return Ok(rec.clone());
        }
        DeferralStatus::Approved | DeferralStatus::Rejected => {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.deferral_already_decided",
                "Deferral request was already decided with a different outcome",
            )
            .with_status(409));
        }
        DeferralStatus::PendingTreasurer => {}
    }

    if !input.approve {
        rec.status = DeferralStatus::Rejected;
        rec.decided_by = Some(input.decided_by);
        rec.decision_reason = Some(reason);
        rec.policy_epoch = perms.policy_epoch;
        return Ok(rec.clone());
    }

    if input.current_snapshot_id != rec.snapshot_id {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.snapshot_version_changed",
            "Snapshot changed before decision; open current day and submit a new request",
        )
        .with_status(409));
    }
    if input.current_remainder != rec.requested_remainder {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.remainder_changed",
            "Unpaid remainder changed before decision; refresh series and request actual remainder",
        )
        .with_status(409));
    }
    if !input.reschedule_allowed {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.reschedule_forbidden",
            "Obligation contract does not permit rescheduling this due date",
        )
        .with_status(409));
    }
    if !input.execution_limit_ok {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.execution_limit_exceeded",
            "Execution limit prevents rescheduling this remainder",
        )
        .with_status(409));
    }
    if input.has_in_flight_handoff {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.handoff_in_flight",
            "Cannot defer remainder while a bank draft handoff is open or outcome is unknown",
        )
        .with_status(409));
    }
    if year_month(rec.requested_day) != year_month(rec.original_day)
        && !input.month_limit_transfer_verified
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.month_limit_transfer_required",
            "Moving remainder across months requires verified budget limit transfer",
        )
        .with_status(409));
    }

    rec.revision = rec.revision.saturating_add(1);
    rec.effective_day = rec.requested_day;
    rec.status = DeferralStatus::Approved;
    rec.decided_by = Some(input.decided_by.clone());
    rec.decision_reason = Some(reason.clone());
    rec.policy_epoch = perms.policy_epoch;
    rec.date_history.push(DateHistoryEntry {
        revision: rec.revision,
        effective_day: rec.requested_day,
        reason,
        actor_id: input.decided_by,
    });
    Ok(rec.clone())
}
