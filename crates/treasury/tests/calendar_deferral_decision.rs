//! Tests for treasurer deferral decisions and B32 calendar rebuild (B45b: Z125, Z139, Z140).

use std::time::Instant;

use aifina_core::{ActorId, BusinessDate, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid};
use aifina_treasury::calendar_deferral::{
    CalendarDeferralService, DeferralPermissions, DeferralRequestInput, DeferralStatus,
    ScheduleProjectionInput, rebuild_schedule_projection,
};
use aifina_treasury::calendar_deferral_decision::{DeferralDecisionInput, decide_deferral};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rub(minor: i64) -> Result<Money, Box<dyn std::error::Error>> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn day(s: &str) -> Result<BusinessDate, Box<dyn std::error::Error>> {
    Ok(BusinessDate::parse(s)?)
}

fn requester_perms(epoch: u64) -> DeferralPermissions {
    DeferralPermissions {
        can_view_day: true,
        can_request_deferral: true,
        can_decide_deferral: false,
        basis_accessible: true,
        policy_epoch: epoch,
    }
}

fn treasurer_perms(epoch: u64) -> DeferralPermissions {
    DeferralPermissions {
        can_view_day: true,
        can_request_deferral: false,
        can_decide_deferral: true,
        basis_accessible: true,
        policy_epoch: epoch,
    }
}

/// Z125 + Z139 (B45b): reject keeps min -19000000 on Dec 28; approve moves one rent remainder
/// 11000000 to Dec 30, preserves paid R=7000000, yields first negative closing -8000000 on Dec 28
/// and min -19000000 on Dec 30, with original Dec 28 preserved in history.
#[test]
fn deferral_decision_reject_and_approve_rebuild_calendar_z125_z139() -> TestResult {
    let t0 = Instant::now();
    let org = OrgId::generate();
    let requester = ActorId::generate();
    let treasurer = ActorId::generate();
    let account = PrefixedUlid::parse_with_prefix("acc", "acc_01J00000000000000000000125")?;
    let rent_id = PrefixedUlid::parse_with_prefix("pay", "pay_01J00000000000000000000125")?;
    let supply_id = PrefixedUlid::parse_with_prefix("pay", "pay_01J00000000000000000000126")?;

    // Baseline Z125 projection: opening 28M, rent 11M + supply 36M = 47M on Dec 28 -> -19M.
    let z125 = rebuild_schedule_projection(&ScheduleProjectionInput {
        org_id: org.clone(),
        account_id: account.clone(),
        opening_cash: rub(28_000_000)?,
        paid_r_preserved: rub(7_000_000)?,
        rent_remainder_id: rent_id.clone(),
        rent_remainder_amount: rub(11_000_000)?,
        rent_remainder_day: day("2026-12-28")?,
        supply_id: supply_id.clone(),
        supply_amount: rub(36_000_000)?,
        supply_day: day("2026-12-28")?,
    })?;
    assert_eq!(z125.first_negative_day, Some(day("2026-12-28")?));
    assert_eq!(z125.first_negative_closing, Some(rub(-19_000_000)?));
    assert_eq!(z125.min_day, day("2026-12-28")?);
    assert_eq!(z125.min_closing, rub(-19_000_000)?);

    // Branch 1: Reject deferral -> min remains -19000000 on Dec 28, reason recorded separately.
    let mut svc_reject = CalendarDeferralService::default();
    let req_r = svc_reject.register_request(
        &org,
        requester_perms(7),
        "snap-z125-v1",
        rub(11_000_000)?,
        DeferralRequestInput {
            attempt_key: "z139-reject-key-0001".to_owned(),
            obligation_id: PaymentId::generate(),
            source_day: day("2026-12-28")?,
            requested_day: day("2026-12-30")?,
            reason: "request_defer_rent".to_owned(),
            snapshot_id: "snap-z125-v1".to_owned(),
            requested_remainder: rub(11_000_000)?,
            actor_id: requester.clone(),
        },
    )?;
    // Requester cannot decide their own deferral (independent decision permission).
    let no_perm = decide_deferral(
        &mut svc_reject,
        &org,
        requester_perms(7),
        DeferralDecisionInput {
            deferral_id: req_r.deferral_id.clone(),
            decided_by: requester.clone(),
            approve: false,
            decision_reason: "self_decide".to_owned(),
            current_snapshot_id: "snap-z125-v1".to_owned(),
            current_remainder: rub(11_000_000)?,
            has_in_flight_handoff: false,
            reschedule_allowed: true,
            execution_limit_ok: true,
            month_limit_transfer_verified: false,
        },
    )
    .unwrap_err();
    assert_eq!(no_perm.status, 403);

    let rejected = decide_deferral(
        &mut svc_reject,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            deferral_id: req_r.deferral_id,
            decided_by: treasurer.clone(),
            approve: false,
            decision_reason: "landlord_requires_dec_28".to_owned(),
            current_snapshot_id: "snap-z125-v1".to_owned(),
            current_remainder: rub(11_000_000)?,
            has_in_flight_handoff: false,
            reschedule_allowed: true,
            execution_limit_ok: true,
            month_limit_transfer_verified: false,
        },
    )?;
    assert_eq!(rejected.status, DeferralStatus::Rejected);
    assert_eq!(rejected.effective_day, day("2026-12-28")?);
    assert_eq!(
        rejected.decision_reason.as_deref(),
        Some("landlord_requires_dec_28")
    );
    assert_eq!(rejected.date_history.len(), 1);
    assert_eq!(svc_reject.count_for_org(&org), 1);

    // Branch 2: Approve deferral on a copy -> rent 11M moves to Dec 30, R=7M preserved.
    let mut svc_approve = CalendarDeferralService::default();
    let req_a = svc_approve.register_request(
        &org,
        requester_perms(7),
        "snap-z125-v1",
        rub(11_000_000)?,
        DeferralRequestInput {
            attempt_key: "z139-approve-key-0001".to_owned(),
            obligation_id: PaymentId::generate(),
            source_day: day("2026-12-28")?,
            requested_day: day("2026-12-30")?,
            reason: "agreed_with_landlord".to_owned(),
            snapshot_id: "snap-z125-v1".to_owned(),
            requested_remainder: rub(11_000_000)?,
            actor_id: requester,
        },
    )?;
    let decision = DeferralDecisionInput {
        deferral_id: req_a.deferral_id.clone(),
        decided_by: treasurer,
        approve: true,
        decision_reason: "approved_before_bank_handoff".to_owned(),
        current_snapshot_id: "snap-z125-v1".to_owned(),
        current_remainder: rub(11_000_000)?,
        has_in_flight_handoff: false,
        reschedule_allowed: true,
        execution_limit_ok: true,
        month_limit_transfer_verified: false,
    };
    let approved = decide_deferral(&mut svc_approve, &org, treasurer_perms(7), decision.clone())?;
    assert_eq!(approved.status, DeferralStatus::Approved);
    assert_eq!(approved.effective_day, day("2026-12-30")?);
    assert_eq!(approved.revision, 2);
    assert_eq!(approved.date_history.len(), 2);
    assert_eq!(approved.date_history[0].effective_day, day("2026-12-28")?);
    assert_eq!(approved.date_history[1].effective_day, day("2026-12-30")?);

    // Exact replay is idempotent.
    let replayed = decide_deferral(&mut svc_approve, &org, treasurer_perms(7), decision)?;
    assert_eq!(replayed.revision, 2);

    let after = rebuild_schedule_projection(&ScheduleProjectionInput {
        org_id: org,
        account_id: account,
        opening_cash: rub(28_000_000)?,
        paid_r_preserved: rub(7_000_000)?,
        rent_remainder_id: rent_id,
        rent_remainder_amount: rub(11_000_000)?,
        rent_remainder_day: approved.effective_day,
        supply_id,
        supply_amount: rub(36_000_000)?,
        supply_day: day("2026-12-28")?,
    })?;
    assert_eq!(after.first_negative_day, Some(day("2026-12-28")?));
    assert_eq!(after.first_negative_closing, Some(rub(-8_000_000)?));
    assert_eq!(after.min_day, day("2026-12-30")?);
    assert_eq!(after.min_closing, rub(-19_000_000)?);
    assert_eq!(after.paid_r_preserved, rub(7_000_000)?);
    assert_eq!(after.closings.len(), 2);
    println!("B45B_Z139_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Guards in B45b: in-flight B43 handoff, cross-month move without B39 transfer verification,
/// Z140 snapshot/remainder drift, and disallowed reschedule / execution limit failure.
#[test]
fn deferral_decision_blocks_inflight_handoff_cross_month_and_z140_drift() -> TestResult {
    let org = OrgId::generate();
    let requester = ActorId::generate();
    let treasurer = ActorId::generate();
    let mut svc = CalendarDeferralService::default();

    let req = svc.register_request(
        &org,
        requester_perms(7),
        "snap-z125-v1",
        rub(11_000_000)?,
        DeferralRequestInput {
            attempt_key: "z140-cross-month-0001".to_owned(),
            obligation_id: PaymentId::generate(),
            source_day: day("2026-12-28")?,
            requested_day: day("2027-01-05")?,
            reason: "cross_month_request".to_owned(),
            snapshot_id: "snap-z125-v1".to_owned(),
            requested_remainder: rub(11_000_000)?,
            actor_id: requester,
        },
    )?;

    let base_decision = DeferralDecisionInput {
        deferral_id: req.deferral_id,
        decided_by: treasurer,
        approve: true,
        decision_reason: "try_approve".to_owned(),
        current_snapshot_id: "snap-z125-v1".to_owned(),
        current_remainder: rub(11_000_000)?,
        has_in_flight_handoff: false,
        reschedule_allowed: true,
        execution_limit_ok: true,
        month_limit_transfer_verified: true,
    };

    // 1. Open/unknown bank handoff (B43) blocks deferral.
    let err_b43 = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            has_in_flight_handoff: true,
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_b43.status, 409);
    assert_eq!(err_b43.code, "aifina.treasury.handoff_in_flight");

    // 2. Cross-month deferral without verified budget-limit transfer (B39) stops.
    let err_b39 = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            month_limit_transfer_verified: false,
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_b39.status, 409);
    assert_eq!(
        err_b39.code,
        "aifina.treasury.month_limit_transfer_required"
    );

    // 3. Z140 snapshot drift & concurrent payment remainder drift stop approval.
    let err_snap = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            current_snapshot_id: "snap-z125-v2".to_owned(),
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_snap.code, "aifina.treasury.snapshot_version_changed");

    let err_rem = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            current_remainder: rub(9_000_000)?,
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_rem.code, "aifina.treasury.remainder_changed");

    // 4. Disallowed reschedule and execution limit block approval.
    let err_resched = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            reschedule_allowed: false,
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_resched.code, "aifina.treasury.reschedule_forbidden");

    let err_limit = decide_deferral(
        &mut svc,
        &org,
        treasurer_perms(7),
        DeferralDecisionInput {
            execution_limit_ok: false,
            ..base_decision.clone()
        },
    )
    .unwrap_err();
    assert_eq!(err_limit.code, "aifina.treasury.execution_limit_exceeded");

    // 5. After all checks pass (including B39 month limit transfer), move succeeds.
    let approved = decide_deferral(&mut svc, &org, treasurer_perms(7), base_decision)?;
    assert_eq!(approved.status, DeferralStatus::Approved);
    assert_eq!(approved.effective_day, day("2027-01-05")?);
    assert_eq!(approved.date_history.len(), 2);
    Ok(())
}
