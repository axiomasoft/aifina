//! Tests for calendar deferral request registration (B45a: Z139 request half, Z140).

use std::time::Instant;

use aifina_core::{ActorId, BusinessDate, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid};
use aifina_treasury::calendar_deferral::{
    CalendarDeferralService, DeferralPermissions, DeferralRequestInput, DeferralStatus,
    ScheduleProjectionInput, rebuild_schedule_projection, unverified_link_calculation,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rub(minor: i64) -> Result<Money, Box<dyn std::error::Error>> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn day(s: &str) -> Result<BusinessDate, Box<dyn std::error::Error>> {
    Ok(BusinessDate::parse(s)?)
}

fn base_perms(policy_epoch: u64) -> DeferralPermissions {
    DeferralPermissions {
        can_view_day: true,
        can_request_deferral: true,
        can_decide_deferral: false,
        basis_accessible: true,
        policy_epoch,
    }
}

/// Z139 (B45a): register deferral request of 11000000 rent remainder from Dec 28 to Dec 30.
/// Verifies independent request permission, single idempotent request after dropped reply,
/// zero mutation to amount/calendar/bank, and foreign-org isolation.
#[test]
fn deferral_request_registers_once_without_mutating_calendar_z139() -> TestResult {
    let t0 = Instant::now();
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let actor = ActorId::generate();
    let obligation = PaymentId::generate();
    let account = PrefixedUlid::parse_with_prefix("acc", "acc_01J00000000000000000000139")?;
    let rent_id = PrefixedUlid::parse_with_prefix("pay", "pay_01J00000000000000000000139")?;
    let supply_id = PrefixedUlid::parse_with_prefix("pay", "pay_01J00000000000000000000140")?;

    let mut svc = CalendarDeferralService::default();

    // Independent request permission: view-only or decide-only actor cannot request deferral.
    let view_only = DeferralPermissions {
        can_view_day: true,
        can_request_deferral: false,
        can_decide_deferral: true,
        basis_accessible: true,
        policy_epoch: 7,
    };
    let req_input = DeferralRequestInput {
        attempt_key: "z139-defer-rent-0001".to_owned(),
        obligation_id: obligation,
        source_day: day("2026-12-28")?,
        requested_day: day("2026-12-30")?,
        reason: "align_with_incoming_settlement".to_owned(),
        snapshot_id: "snap-z125-v1".to_owned(),
        requested_remainder: rub(11_000_000)?,
        actor_id: actor,
    };
    let denied = svc
        .register_request(
            &org_a,
            view_only,
            "snap-z125-v1",
            rub(11_000_000)?,
            req_input.clone(),
        )
        .unwrap_err();
    assert_eq!(denied.status, 403);
    assert_eq!(denied.code, "aifina.treasury.deferral_request_forbidden");
    assert_eq!(svc.count_for_org(&org_a), 0);

    // Valid requester registers one PendingTreasurer request.
    let created = svc.register_request(
        &org_a,
        base_perms(7),
        "snap-z125-v1",
        rub(11_000_000)?,
        req_input.clone(),
    )?;
    assert_eq!(created.status, DeferralStatus::PendingTreasurer);
    assert_eq!(created.effective_day, day("2026-12-28")?);
    assert_eq!(created.requested_day, day("2026-12-30")?);
    assert_eq!(created.revision, 1);
    assert_eq!(created.date_history.len(), 1);
    assert_eq!(created.decided_by, None);
    assert!(created.intent_digest.starts_with("sha256:") && created.intent_digest.len() == 71);

    // Simulated dropped response: exact replay by same attempt key returns same record (no duplicate).
    let replay = svc.register_request(
        &org_a,
        base_perms(7),
        "snap-z125-v1",
        rub(11_000_000)?,
        req_input.clone(),
    )?;
    assert_eq!(replay.deferral_id, created.deferral_id);
    assert_eq!(svc.count_for_org(&org_a), 1);

    // Same attempt key with changed target date fails with 409 payload_mismatch.
    let mut mutated = req_input;
    mutated.requested_day = day("2026-12-31")?;
    let mismatch = svc
        .register_request(
            &org_a,
            base_perms(7),
            "snap-z125-v1",
            rub(11_000_000)?,
            mutated,
        )
        .unwrap_err();
    assert_eq!(mismatch.status, 409);
    assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");

    // Recovery lookup by attempt key works for org A, returns None for org B.
    let found = svc.lookup_by_attempt_key(&org_a, base_perms(7), "z139-defer-rent-0001")?;
    assert_eq!(
        found.as_ref().map(|r| &r.deferral_id),
        Some(&created.deferral_id)
    );
    let foreign = svc.lookup_by_attempt_key(&org_b, base_perms(7), "z139-defer-rent-0001")?;
    assert!(foreign.is_none());

    // Calendar remains completely untouched at Z125 minimum (-19000000 on 2026-12-28).
    let cal = rebuild_schedule_projection(&ScheduleProjectionInput {
        org_id: org_a,
        account_id: account,
        opening_cash: rub(28_000_000)?,
        paid_r_preserved: rub(7_000_000)?,
        rent_remainder_id: rent_id,
        rent_remainder_amount: rub(11_000_000)?,
        rent_remainder_day: created.effective_day,
        supply_id,
        supply_amount: rub(36_000_000)?,
        supply_day: day("2026-12-28")?,
    })?;
    assert_eq!(cal.min_day, day("2026-12-28")?);
    assert_eq!(cal.min_closing, rub(-19_000_000)?);
    assert_eq!(cal.paid_r_preserved, rub(7_000_000)?);
    println!("B45A_Z139_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Z140 (B45a): snapshot drift, concurrent new payment changing remainder,
/// basis revocation before response hides all details, and fresh access sees only actual remainder.
#[test]
fn deferral_request_blocks_stale_snapshot_remainder_drift_and_revoked_basis_z140() -> TestResult {
    let t0 = Instant::now();
    let org = OrgId::generate();
    let actor = ActorId::generate();
    let obligation = PaymentId::generate();
    let mut svc = CalendarDeferralService::default();

    let req = DeferralRequestInput {
        attempt_key: "z140-defer-key-0001".to_owned(),
        obligation_id: obligation,
        source_day: day("2026-12-28")?,
        requested_day: day("2026-12-30")?,
        reason: "postpone_balance".to_owned(),
        snapshot_id: "snap-z125-v1".to_owned(),
        requested_remainder: rub(11_000_000)?,
        actor_id: actor,
    };

    // Stale snapshot rejected -> caller must open current day.
    let stale_snap = svc
        .register_request(
            &org,
            base_perms(7),
            "snap-z125-v2",
            rub(11_000_000)?,
            req.clone(),
        )
        .unwrap_err();
    assert_eq!(stale_snap.status, 409);
    assert_eq!(stale_snap.code, "aifina.treasury.snapshot_version_changed");
    assert_eq!(svc.count_for_org(&org), 0);

    // Concurrent new payment reduced actual remainder from 11M to 9M -> rejected.
    let rem_drift = svc
        .register_request(
            &org,
            base_perms(7),
            "snap-z125-v1",
            rub(9_000_000)?,
            req.clone(),
        )
        .unwrap_err();
    assert_eq!(rem_drift.status, 409);
    assert_eq!(rem_drift.code, "aifina.treasury.remainder_changed");
    assert_eq!(svc.count_for_org(&org), 0);

    // Register on updated snapshot & actual remainder 9M.
    let fresh_req = DeferralRequestInput {
        attempt_key: "z140-defer-key-0002".to_owned(),
        snapshot_id: "snap-z125-v2".to_owned(),
        requested_remainder: rub(9_000_000)?,
        ..req
    };
    let rec = svc.register_request(
        &org,
        base_perms(7),
        "snap-z125-v2",
        rub(9_000_000)?,
        fresh_req,
    )?;
    assert_eq!(rec.requested_remainder, rub(9_000_000)?);
    assert_eq!(rec.effective_day, day("2026-12-28")?);

    // Basis access revoked (p7 -> p8) before reading response -> 403, zero details leaked.
    let revoked = DeferralPermissions {
        can_view_day: true,
        can_request_deferral: true,
        can_decide_deferral: false,
        basis_accessible: false,
        policy_epoch: 8,
    };
    let hidden = svc
        .lookup_by_attempt_key(&org, revoked, "z140-defer-key-0002")
        .unwrap_err();
    assert_eq!(hidden.status, 403);
    assert_eq!(hidden.code, "aifina.treasury.basis_access_denied");
    assert!(!hidden.detail.contains("9000000"));
    assert!(!hidden.detail.contains("2026-12-30"));

    // After re-grant (epoch 9), lookup returns exact persisted request.
    let restored = svc
        .lookup_by_attempt_key(&org, base_perms(9), "z140-defer-key-0002")?
        .ok_or("expected persisted request after re-grant")?;
    assert_eq!(restored.deferral_id, rec.deferral_id);
    assert_eq!(restored.requested_remainder, rub(9_000_000)?);

    // Unconfirmed link yields a dated calculation without promise and registers zero requests.
    let count_before = svc.count_for_org(&org);
    let calc = unverified_link_calculation(
        day("2026-12-28")?,
        day("2026-12-28")?,
        day("2026-12-30")?,
        rub(6_500_000)?,
        1_800_000_000_000,
        "forecast_snapshot_unconfirmed",
    );
    assert_eq!(calc.status, "UNVERIFIED_LINK_DATED_CALC");
    assert!(!calc.is_promise);
    assert!(!calc.link_confirmed);
    assert!(!calc.deferral_registered);
    assert_eq!(calc.observed_remainder, rub(6_500_000)?);
    assert_eq!(svc.count_for_org(&org), count_before);

    println!("B45A_Z140_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}
