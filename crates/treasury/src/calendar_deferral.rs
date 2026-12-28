//! Calendar deferral request registration (B45a) and treasurer decision (B45b).
//!
//! Keeps request registration strictly read-only with respect to amounts, calendar cells,
//! reserves, and bank handoffs. Independent permissions guard viewing, requesting, deciding,
//! and accessing the underlying basis. Versioned approved moves preserve prior dates for
//! rollback history and rebuild cash-flow projections via [`PaymentCalendarMatrixService`].
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{
    ActorId, BusinessDate, Money, OrgId, PaymentId, PrefixedUlid, ProblemDetails, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::bdds_guard::invalid;
use crate::payment_calendar::{
    AccountDay, AccountRestriction, CalendarCell, CalendarMovement, PaymentCalendarMatrixService,
};

/// Independent authorization flags for deferral requests and decisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeferralPermissions {
    /// May read the target calendar day.
    pub can_view_day: bool,
    /// May register a deferral request (independent of view and decide rights).
    pub can_request_deferral: bool,
    /// May approve or reject a deferral request (treasurer decision).
    pub can_decide_deferral: bool,
    /// Underlying payment basis is still visible/accessible to this actor.
    pub basis_accessible: bool,
    /// Authorization policy epoch observed at the call.
    pub policy_epoch: u64,
}

/// Lifecycle state of a calendar deferral request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DeferralStatus {
    /// Request registered for treasurer review; calendar, amounts, and bank untouched.
    PendingTreasurer,
    /// Treasurer approved moving the unpaid remainder to `effective_day`.
    Approved,
    /// Treasurer rejected the deferral; original date and deficit remain active.
    Rejected,
}

/// Input payload to register a deferral request (`B45a`).
#[derive(Clone, Debug)]
pub struct DeferralRequestInput {
    /// Caller idempotency/attempt key scoped to the organization.
    pub attempt_key: String,
    /// Obligation (payment request / order) whose unpaid remainder is requested to move.
    pub obligation_id: PaymentId,
    /// Currently scheduled due date on the allowed day snapshot.
    pub source_day: BusinessDate,
    /// Proposed new due date (`> source_day`).
    pub requested_day: BusinessDate,
    /// Non-empty business reason for rescheduling.
    pub reason: String,
    /// Snapshot ID observed by the caller on the allowed day.
    pub snapshot_id: String,
    /// Unpaid remainder amount observed by the caller.
    pub requested_remainder: Money,
    /// Actor submitting the request.
    pub actor_id: ActorId,
}

/// Immutable history record of a date revision on an obligation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateHistoryEntry {
    /// Monotonic revision number.
    pub revision: u64,
    /// Effective date at this revision.
    pub effective_day: BusinessDate,
    /// Reason recorded when this revision took effect.
    pub reason: String,
    /// Actor responsible for this revision.
    pub actor_id: ActorId,
}

/// Persisted deferral request and outcome record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferralRecord {
    /// Unique deferral identifier (`dfr_...`).
    pub deferral_id: PrefixedUlid,
    /// Caller attempt key used for recovery after connection drop.
    pub attempt_key: String,
    /// Canonical SHA-256 JCS digest of request fields.
    pub intent_digest: String,
    /// Owning organization.
    pub org_id: OrgId,
    /// Target obligation identifier.
    pub obligation_id: PaymentId,
    /// Original scheduled due date prior to approval.
    pub original_day: BusinessDate,
    /// Requested new due date.
    pub requested_day: BusinessDate,
    /// Active effective date (`original_day` until approved, then `requested_day`).
    pub effective_day: BusinessDate,
    /// Revision number (`1` on registration, incremented on approval).
    pub revision: u64,
    /// Request reason.
    pub reason: String,
    /// Snapshot ID pinned at request time.
    pub snapshot_id: String,
    /// Unpaid remainder requested to move.
    pub requested_remainder: Money,
    /// Request author.
    pub requested_by: ActorId,
    /// Treasurer who recorded the decision, if decided.
    pub decided_by: Option<ActorId>,
    /// Treasurer decision reason, if decided.
    pub decision_reason: Option<String>,
    /// Current status.
    pub status: DeferralStatus,
    /// Policy epoch observed at registration/decision.
    pub policy_epoch: u64,
    /// Preserved date history for rollback inspection.
    pub date_history: Vec<DateHistoryEntry>,
}

/// Manages deferral request registration, recovery lookup, and history preservation (`B45a`).
#[derive(Clone, Debug, Default)]
pub struct CalendarDeferralService {
    records: BTreeMap<String, DeferralRecord>,
    by_attempt_key: BTreeMap<(String, String), String>,
}

impl CalendarDeferralService {
    /// Compute canonical deterministic digest of the deferral intent using RFC 8785 JCS.
    pub fn compute_intent_digest(
        org_id: &OrgId,
        input: &DeferralRequestInput,
    ) -> Result<String, ProblemDetails> {
        let payload = json!({
            "orgId": org_id,
            "obligationId": input.obligation_id,
            "sourceDay": input.source_day,
            "requestedDay": input.requested_day,
            "reason": input.reason.trim(),
            "snapshotId": input.snapshot_id,
            "requestedRemainder": input.requested_remainder,
        });
        let digest = jcs_sha256_hex(&payload).map_err(invalid)?;
        Ok(format!("sha256:{digest}"))
    }

    /// Register a deferral request for the treasurer without mutating amounts, calendar, or bank (`B45a`).
    pub fn register_request(
        &mut self,
        org_id: &OrgId,
        perms: DeferralPermissions,
        current_snapshot_id: &str,
        actual_remainder: Money,
        input: DeferralRequestInput,
    ) -> Result<DeferralRecord, ProblemDetails> {
        if !perms.can_view_day || !perms.basis_accessible {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.basis_access_denied",
                "Basis or day view access is denied",
            )
            .with_status(403));
        }
        if !perms.can_request_deferral {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.deferral_request_forbidden",
                "Actor lacks permission to request payment deferral",
            )
            .with_status(403));
        }
        if input.attempt_key.trim().is_empty()
            || input.reason.trim().is_empty()
            || input.snapshot_id.trim().is_empty()
        {
            return Err(invalid("Attempt key, reason, and snapshot ID are required"));
        }
        if input.requested_remainder.minor <= 0
            || input.requested_remainder.currency != actual_remainder.currency
        {
            return Err(invalid("Invalid requested remainder or currency mismatch"));
        }
        if input.requested_day <= input.source_day {
            return Err(invalid("Requested deferral date must be after source day"));
        }

        let intent_digest = Self::compute_intent_digest(org_id, &input)?;
        let key = (org_id.as_str().to_owned(), input.attempt_key.clone());
        if let Some(existing_id) = self.by_attempt_key.get(&key)
            && let Some(existing) = self.records.get(existing_id)
        {
            if existing.intent_digest != intent_digest {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Attempt key was already used with a different deferral request",
                )
                .with_status(409));
            }
            return Ok(existing.clone());
        }

        if input.snapshot_id != current_snapshot_id {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.snapshot_version_changed",
                "Day snapshot changed; open the current day before requesting deferral",
            )
            .with_status(409));
        }
        if input.requested_remainder != actual_remainder {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.remainder_changed",
                "Unpaid remainder changed concurrently; refresh the series and request current remainder only",
            )
            .with_status(409));
        }

        let deferral_id = PrefixedUlid::generate("dfr").map_err(invalid)?;
        let record = DeferralRecord {
            deferral_id: deferral_id.clone(),
            attempt_key: input.attempt_key.clone(),
            intent_digest,
            org_id: org_id.clone(),
            obligation_id: input.obligation_id,
            original_day: input.source_day,
            requested_day: input.requested_day,
            effective_day: input.source_day,
            revision: 1,
            reason: input.reason.trim().to_owned(),
            snapshot_id: input.snapshot_id,
            requested_remainder: input.requested_remainder,
            requested_by: input.actor_id.clone(),
            decided_by: None,
            decision_reason: None,
            status: DeferralStatus::PendingTreasurer,
            policy_epoch: perms.policy_epoch,
            date_history: vec![DateHistoryEntry {
                revision: 1,
                effective_day: input.source_day,
                reason: "original_schedule".to_owned(),
                actor_id: input.actor_id,
            }],
        };
        let id_str = deferral_id.as_str().to_owned();
        self.by_attempt_key.insert(key, id_str.clone());
        self.records.insert(id_str, record.clone());
        Ok(record)
    }

    /// Recover a registered deferral request by attempt key after a dropped response.
    /// Fails closed with zero leaked details when view or basis access is revoked.
    pub fn lookup_by_attempt_key(
        &self,
        org_id: &OrgId,
        perms: DeferralPermissions,
        attempt_key: &str,
    ) -> Result<Option<DeferralRecord>, ProblemDetails> {
        if !perms.can_view_day || !perms.basis_accessible {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.basis_access_denied",
                "Basis or day view access is denied",
            )
            .with_status(403));
        }
        let key = (org_id.as_str().to_owned(), attempt_key.to_owned());
        Ok(self
            .by_attempt_key
            .get(&key)
            .and_then(|id| self.records.get(id))
            .cloned())
    }

    /// Return the total number of persisted deferral requests for `org_id`.
    pub fn count_for_org(&self, org_id: &OrgId) -> usize {
        self.records
            .values()
            .filter(|r| r.org_id == *org_id)
            .count()
    }

    /// Return a mutable reference to an org-scoped deferral record for decision logic.
    pub(crate) fn get_mut_scoped(
        &mut self,
        org_id: &OrgId,
        deferral_id: &PrefixedUlid,
    ) -> Result<&mut DeferralRecord, ProblemDetails> {
        self.records
            .get_mut(deferral_id.as_str())
            .filter(|r| r.org_id == *org_id)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.treasury.deferral_not_found",
                    "Deferral request not found for this organization",
                )
                .with_status(404)
            })
    }
}

/// Read-only dated calculation returned when the link to a confirmed forecast snapshot
/// cannot be verified (`Z140`): carries explicit `is_promise = false` and registers nothing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatedUnverifiedCalculation {
    /// Fixed status marking an unconfirmed-link calculation without promise.
    pub status: String,
    /// Always `false`: no date or balance promise is issued without a verified link.
    pub is_promise: bool,
    /// Always `false`: snapshot/obligation link is not confirmed.
    pub link_confirmed: bool,
    /// Always `false`: zero deferral requests were registered.
    pub deferral_registered: bool,
    /// As-of date observed for the calculation.
    pub as_of_day: BusinessDate,
    /// Currently scheduled obligation day (unchanged).
    pub source_day: BusinessDate,
    /// Requested target day (informational only; not applied).
    pub requested_day: BusinessDate,
    /// Unpaid remainder observed from authoritative storage.
    pub observed_remainder: Money,
    /// Calculation timestamp (epoch milliseconds).
    pub calculated_at_ms: i64,
    /// Machine-readable reason why the link is unconfirmed.
    pub reason: String,
}

/// Build a read-only dated calculation with `is_promise = false` for `Z140` unconfirmed links.
pub fn unverified_link_calculation(
    as_of_day: BusinessDate,
    source_day: BusinessDate,
    requested_day: BusinessDate,
    observed_remainder: Money,
    calculated_at_ms: i64,
    reason: impl Into<String>,
) -> DatedUnverifiedCalculation {
    DatedUnverifiedCalculation {
        status: "UNVERIFIED_LINK_DATED_CALC".to_owned(),
        is_promise: false,
        link_confirmed: false,
        deferral_registered: false,
        as_of_day,
        source_day,
        requested_day,
        observed_remainder,
        calculated_at_ms,
        reason: reason.into(),
    }
}

/// Summary produced when rebuilding the cash-flow series via [`PaymentCalendarMatrixService`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferralCalendarSummary {
    /// Daily closing balances keyed by business date.
    pub closings: BTreeMap<BusinessDate, Money>,
    /// Earliest day with a negative closing balance, if any.
    pub first_negative_day: Option<BusinessDate>,
    /// Closing balance on `first_negative_day`, if any.
    pub first_negative_closing: Option<Money>,
    /// Day with the lowest closing balance.
    pub min_day: BusinessDate,
    /// Lowest closing balance across the series.
    pub min_closing: Money,
    /// Paid portion `R` preserved untouched across deferral.
    pub paid_r_preserved: Money,
}

/// Input schedule for rebuilding the Z125/Z139 calendar slice via [`PaymentCalendarMatrixService`].
#[derive(Clone, Debug)]
pub struct ScheduleProjectionInput {
    /// Owning organization.
    pub org_id: OrgId,
    /// Operating bank account.
    pub account_id: PrefixedUlid,
    /// Opening cash balance on the start day.
    pub opening_cash: Money,
    /// Paid portion `R` already settled before the projected slice.
    pub paid_r_preserved: Money,
    /// Unpaid rent obligation ID.
    pub rent_remainder_id: PrefixedUlid,
    /// Unpaid rent remainder amount (positive outflow magnitude).
    pub rent_remainder_amount: Money,
    /// Effective date for the unpaid rent remainder.
    pub rent_remainder_day: BusinessDate,
    /// Supply obligation ID.
    pub supply_id: PrefixedUlid,
    /// Supply outflow amount (positive magnitude).
    pub supply_amount: Money,
    /// Scheduled date for the supply payment.
    pub supply_day: BusinessDate,
}

/// Rebuild the daily closing series using [`PaymentCalendarMatrixService::project`].
pub fn rebuild_schedule_projection(
    input: &ScheduleProjectionInput,
) -> Result<DeferralCalendarSummary, ProblemDetails> {
    let cur = input.opening_cash.currency;
    let zero = Money::zero(cur);
    let mut days = vec![input.rent_remainder_day, input.supply_day];
    days.sort();
    days.dedup();

    let mut running = input.opening_cash;
    let mut closings = BTreeMap::new();
    let mut first_negative = None;
    let mut min_entry: Option<(BusinessDate, Money)> = None;

    for day in days {
        let mut movements = Vec::new();
        if day == input.rent_remainder_day {
            movements.push(CalendarMovement {
                id: input.rent_remainder_id.clone(),
                statutory_priority_21: 5,
                priority_bucket: 1,
                cash: zero
                    .checked_sub(input.rent_remainder_amount)
                    .map_err(invalid)?,
                earmarked_contract: None,
            });
        }
        if day == input.supply_day {
            movements.push(CalendarMovement {
                id: input.supply_id.clone(),
                statutory_priority_21: 5,
                priority_bucket: 2,
                cash: zero.checked_sub(input.supply_amount).map_err(invalid)?,
                earmarked_contract: None,
            });
        }
        let cell = CalendarCell {
            day,
            org_id: input.org_id.clone(),
            bnk_account_id: input.account_id.clone(),
        };
        let mut map = BTreeMap::new();
        map.insert(
            cell.clone(),
            AccountDay {
                opening: running,
                restriction: AccountRestriction::Operating,
                movements,
            },
        );
        let projected = PaymentCalendarMatrixService::project(map)?;
        let close = projected.closing[&cell];
        closings.insert(day, close);
        if first_negative.is_none() && close.minor < 0 {
            first_negative = Some((day, close));
        }
        match min_entry {
            None => min_entry = Some((day, close)),
            Some((_, prev)) if close.minor < prev.minor => min_entry = Some((day, close)),
            Some(_) => {}
        }
        running = close;
    }

    let (min_day, min_closing) =
        min_entry.ok_or_else(|| invalid("Schedule projection requires at least one day"))?;
    Ok(DeferralCalendarSummary {
        closings,
        first_negative_day: first_negative.map(|(d, _)| d),
        first_negative_closing: first_negative.map(|(_, c)| c),
        min_day,
        min_closing,
        paid_r_preserved: input.paid_r_preserved,
    })
}
