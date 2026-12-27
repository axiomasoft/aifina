//! SQL/CQRS adapter for treasurer calendar deferral decisions (`B45b`).
//!
//! Resolves every safety guard authoritatively from the database under entity and budget locks
//! via [`super::deferral_guards`], updates `trs_payment_request.planned_day` on approval without
//! creating a second expense, preserves all prior dates in immutable obligation history, appends
//! audit metadata to `sys_audit_record`, and rebuilds the live B32 calendar projection.
use aifina_core::{PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::helpers::{encode, field, invalid, optional_row};
use super::TreasurySqlHost;
use super::deferral::{
    attempt_setting_key, basis_denied, load_latest_forecast_snapshot, load_record_by_attempt,
    load_visible_obligation, resolve_permissions, validate_attempt_key,
};
use super::deferral_guards::{
    check_cross_month_transfer, check_reschedule_allowed, check_source_execution_limit,
    has_in_flight_handoff, rebuild_account_calendar, year_month,
};
use crate::calendar_deferral::{
    CalendarDeferralService, DateHistoryEntry, DeferralCalendarSummary, DeferralPermissions,
    DeferralRecord, DeferralRequestInput, DeferralStatus,
};
use crate::calendar_deferral_decision::{DeferralDecisionInput, decide_deferral};

/// CQRS command key for treasurer approval/rejection of a calendar deferral (`B45b`).
pub const DEFERRAL_DECIDE: &str = "treasury.calendar.deferral.decide";
/// `org_setting.key` prefix storing cumulative date history per obligation for rollback inspection.
pub const DEFERRAL_HISTORY_KEY_PREFIX: &str = "treasury.deferral.history.";
/// `org_setting.key` prefix storing optional contract reschedule policy per obligation.
pub const DEFERRAL_POLICY_KEY_PREFIX: &str = "treasury.deferral.policy.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecidePayload {
    attempt_key: String,
    approve: bool,
    decision_reason: String,
    #[serde(default)]
    target_limit_id: Option<PrefixedUlid>,
}

fn decision_forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.treasury.deferral_decision_forbidden",
        "Actor lacks treasurer permission to decide calendar deferral",
    )
    .with_status(403)
}

fn history_setting_key(obligation_id: &PaymentId) -> String {
    format!("{DEFERRAL_HISTORY_KEY_PREFIX}{obligation_id}")
}

async fn load_obligation_history(
    db: &mut impl DualDbSqlTx,
    org: &str,
    obligation_id: &PaymentId,
) -> Result<Vec<DateHistoryEntry>, ProblemDetails> {
    let key = history_setting_key(obligation_id);
    let Some(row) = optional_row(
        db,
        "SELECT value FROM org_setting WHERE org_id=$1 AND key=$2",
        vec![org.into(), key.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(Vec::new());
    };
    serde_json::from_str(field(&row, "value")?).map_err(invalid)
}

async fn upsert_setting(
    db: &mut impl DualDbSqlTx,
    org: &str,
    key: &str,
    value_jcs: &str,
    policy_epoch: u64,
    now: i64,
) -> Result<(), ProblemDetails> {
    let updated = db
        .execute(
            "UPDATE org_setting SET value=$3, declaration_version=$4, updated_at=$5 \
             WHERE org_id=$1 AND key=$2",
            vec![
                org.into(),
                key.into(),
                value_jcs.into(),
                (policy_epoch as i64).into(),
                now.into(),
            ],
        )
        .await?;
    if updated == 0 {
        let id = PrefixedUlid::generate("cfg").map_err(invalid)?;
        db.execute(
            "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
             VALUES($1,$2,$3,$4,$5,'json',$6,$7)",
            vec![
                id.as_str().into(),
                org.into(),
                now.into(),
                key.into(),
                value_jcs.into(),
                (policy_epoch as i64).into(),
                now.into(),
            ],
        )
        .await?;
    }
    Ok(())
}

fn calendar_json(summary: &DeferralCalendarSummary) -> Value {
    let closings: serde_json::Map<String, Value> = summary
        .closings
        .iter()
        .map(|(d, m)| (d.to_string(), json!(m)))
        .collect();
    json!({
        "closings": closings,
        "firstNegativeDay": summary.first_negative_day,
        "firstNegativeClosing": summary.first_negative_closing,
        "minDay": summary.min_day,
        "minClosing": summary.min_closing,
        "paidRPreserved": summary.paid_r_preserved,
    })
}

fn seed_domain_service(
    org_id: &aifina_core::OrgId,
    record: &DeferralRecord,
) -> Result<(CalendarDeferralService, PrefixedUlid), ProblemDetails> {
    let mut svc = CalendarDeferralService::default();
    let req_perms = DeferralPermissions {
        can_view_day: true,
        can_request_deferral: true,
        can_decide_deferral: false,
        basis_accessible: true,
        policy_epoch: record.policy_epoch,
    };
    let seeded = svc.register_request(
        org_id,
        req_perms,
        &record.snapshot_id,
        record.requested_remainder,
        DeferralRequestInput {
            attempt_key: record.attempt_key.clone(),
            obligation_id: record.obligation_id.clone(),
            source_day: record.original_day,
            requested_day: record.requested_day,
            reason: record.reason.clone(),
            snapshot_id: record.snapshot_id.clone(),
            requested_remainder: record.requested_remainder,
            actor_id: record.requested_by.clone(),
        },
    )?;
    let seeded_id = seeded.deferral_id;
    let slot = svc.get_mut_scoped(org_id, &seeded_id)?;
    *slot = record.clone();
    slot.deferral_id = seeded_id.clone();
    Ok((svc, seeded_id))
}

/// Decide a registered deferral request under lock using authoritative DB guards (`B45b`).
pub(super) async fn decide(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    db.verify_org(ctx).await?;
    let input: DecidePayload = serde_json::from_str(raw).map_err(invalid)?;
    let attempt_key = validate_attempt_key(&input.attempt_key)?.to_owned();
    let reason = input.decision_reason.trim().to_owned();
    if reason.is_empty() {
        return Err(invalid("decisionReason must not be empty"));
    }

    // 1. Live basis & independent treasurer decision permission before any lookup leak.
    let perms = resolve_permissions(db, ctx)
        .await?
        .unwrap_or(DeferralPermissions {
            can_view_day: false,
            can_request_deferral: false,
            can_decide_deferral: false,
            basis_accessible: false,
            policy_epoch: ctx.policy_epoch,
        });
    if !perms.basis_accessible {
        return Err(basis_denied());
    }
    if !perms.can_decide_deferral {
        return Err(decision_forbidden());
    }

    let org = ctx.org_id.as_str();
    let initial = load_record_by_attempt(db, ctx, &attempt_key)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.deferral_not_found",
                "Deferral request not found for this organization",
            )
            .with_status(404)
        })?;

    // 2. Verify visibility and acquire locks in canonical order, then re-read state under lock.
    let obligation = load_visible_obligation(db, ctx, &initial.obligation_id).await?;
    db.lock_entity(org, initial.obligation_id.as_str()).await?;
    db.lock_budget(org, &obligation.limit_id).await?;
    db.lock_entity(org, initial.deferral_id.as_str()).await?;

    let obligation = load_visible_obligation(db, ctx, &initial.obligation_id).await?;
    let record = load_record_by_attempt(db, ctx, &attempt_key)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.deferral_not_found",
                "Deferral request not found for this organization",
            )
            .with_status(404)
        })?;

    // 3. Idempotent replay / already-decided conflict check before drift checks.
    if record.status != DeferralStatus::PendingTreasurer {
        let (mut svc, seeded_id) = seed_domain_service(&ctx.org_id, &record)?;
        let _ = decide_deferral(
            &mut svc,
            &ctx.org_id,
            perms,
            DeferralDecisionInput {
                deferral_id: seeded_id,
                decided_by: ctx.actor_id.clone(),
                approve: input.approve,
                decision_reason: reason,
                current_snapshot_id: record.snapshot_id.clone(),
                current_remainder: record.requested_remainder,
                has_in_flight_handoff: false,
                reschedule_allowed: true,
                execution_limit_ok: true,
                month_limit_transfer_verified: true,
            },
        )?;
        let summary = rebuild_account_calendar(
            db,
            ctx,
            &obligation.payer_account_id,
            obligation.currency,
            obligation.paid,
        )
        .await?;
        let mut out = serde_json::to_value(&record).map_err(invalid)?;
        out["aggregateId"] = json!(record.deferral_id);
        out["idempotencyReplayed"] = json!(true);
        out["calendar"] = calendar_json(&summary);
        out["paidRPreserved"] = json!(obligation.paid);
        return encode(&out);
    }

    // 4. Read all live DB guards authoritatively (never trusted from client payload).
    let (current_snapshot_id, reschedule_allowed, execution_limit_ok, in_flight, month_verified) =
        if input.approve {
            if obligation.planned_day != record.original_day {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.snapshot_version_changed",
                    "Obligation planned day changed concurrently; refresh and request deferral again",
                )
                .with_status(409));
            }
            let snap_id = load_latest_forecast_snapshot(db, org, obligation.currency)
                .await?
                .map(|(id, _)| id)
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.treasury.snapshot_version_changed",
                        "Confirmed forecast snapshot is missing; cannot approve deferral",
                    )
                    .with_status(409)
                })?;
            let reschedule_ok = check_reschedule_allowed(
                db,
                ctx,
                &record.obligation_id,
                &obligation,
                record.requested_day,
            )
            .await?;
            let mut exec_ok = check_source_execution_limit(db, ctx, &obligation).await?;
            let handoff_open = has_in_flight_handoff(db, org, &record.obligation_id).await?;
            let month_ok = if year_month(record.requested_day) != year_month(record.original_day) {
                let (verified, target_exec_ok) = check_cross_month_transfer(
                    db,
                    ctx,
                    &obligation,
                    record.requested_day,
                    input.target_limit_id.as_ref(),
                )
                .await?;
                if verified && !target_exec_ok {
                    exec_ok = false;
                }
                verified
            } else {
                true
            };
            (snap_id, reschedule_ok, exec_ok, handoff_open, month_ok)
        } else {
            (record.snapshot_id.clone(), true, true, false, true)
        };

    // 5. Execute pure domain decision rules.
    let (mut svc, seeded_id) = seed_domain_service(&ctx.org_id, &record)?;
    let mut updated = decide_deferral(
        &mut svc,
        &ctx.org_id,
        perms,
        DeferralDecisionInput {
            deferral_id: seeded_id,
            decided_by: ctx.actor_id.clone(),
            approve: input.approve,
            decision_reason: reason.clone(),
            current_snapshot_id,
            current_remainder: obligation.actual_remainder,
            has_in_flight_handoff: in_flight,
            reschedule_allowed,
            execution_limit_ok,
            month_limit_transfer_verified: month_verified,
        },
    )?;
    updated.deferral_id = record.deferral_id.clone();

    // 6. On approval, merge cumulative obligation history and update planned_day atomically.
    if updated.status == DeferralStatus::Approved {
        let mut history = load_obligation_history(db, org, &record.obligation_id).await?;
        if history.is_empty() {
            history.push(DateHistoryEntry {
                revision: 1,
                effective_day: record.original_day,
                reason: "original_schedule".to_owned(),
                actor_id: record.requested_by.clone(),
            });
        }
        let next_rev = history.last().map_or(1, |e| e.revision).saturating_add(1);
        history.push(DateHistoryEntry {
            revision: next_rev,
            effective_day: record.requested_day,
            reason: reason.clone(),
            actor_id: ctx.actor_id.clone(),
        });
        updated.revision = next_rev;
        updated.date_history = history.clone();

        let hist_key = history_setting_key(&record.obligation_id);
        upsert_setting(
            db,
            org,
            &hist_key,
            &encode(&history)?,
            perms.policy_epoch,
            now,
        )
        .await?;

        let moved = db
            .execute(
                "UPDATE trs_payment_request SET planned_day=$3 \
                 WHERE org_id=$1 AND id=$2 AND planned_day=$4 \
                 AND state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID')",
                vec![
                    org.into(),
                    record.obligation_id.as_str().into(),
                    record.requested_day.to_string().into(),
                    record.original_day.to_string().into(),
                ],
            )
            .await?;
        if moved != 1 {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.payment_state_conflict",
                "Payment request changed concurrently during deferral approval",
            )
            .with_status(409));
        }
    }

    // 7. Persist updated deferral record and write non-leaking audit metadata.
    upsert_setting(
        db,
        org,
        &attempt_setting_key(&attempt_key),
        &encode(&updated)?,
        perms.policy_epoch,
        now,
    )
    .await?;
    let audit_id = PrefixedUlid::generate("aud").map_err(invalid)?;
    let actor_kind = encode(&ctx.actor_kind)?;
    let audit_meta = encode(&json!({
        "deferralId": updated.deferral_id,
        "attemptKey": updated.attempt_key,
        "status": updated.status,
        "revision": updated.revision,
        "policyEpoch": updated.policy_epoch,
    }))?;
    db.execute(
        "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,initiator_user_id,action,object_type,object_id,new_json,reason,correlation_id) \
         VALUES($1,$2,$3,$4,$5,$6,$7,'trs_payment_request',$8,$9,$10,$11)",
        vec![
            org.into(),
            audit_id.as_str().into(),
            now.into(),
            actor_kind.trim_matches('"').into(),
            ctx.actor_id.as_str().into(),
            ctx.actor_id.as_str().into(),
            DEFERRAL_DECIDE.into(),
            updated.obligation_id.as_str().into(),
            audit_meta.as_str().into(),
            reason.as_str().into(),
            ctx.correlation_id.as_str().into(),
        ],
    )
    .await?;

    // 8. Rebuild the live B32 daily calendar projection directly from updated DB rows.
    let summary = rebuild_account_calendar(
        db,
        ctx,
        &obligation.payer_account_id,
        obligation.currency,
        obligation.paid,
    )
    .await?;
    let mut out = serde_json::to_value(&updated).map_err(invalid)?;
    out["aggregateId"] = json!(updated.deferral_id);
    out["idempotencyReplayed"] = json!(false);
    out["calendar"] = calendar_json(&summary);
    out["paidRPreserved"] = json!(obligation.paid);
    encode(&out)
}
