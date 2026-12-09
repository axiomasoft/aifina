//! Fast unit tests for `M1 HR Lite`: person!=employment dedup, EFS-1 deadlines + bound
//! `HumanActorProof` + confirmed `EgressPort` delivery, salary proration (`Money` wire),
//! NPD 24m ban + `EgressPort` receipt verification, and idempotent ZUP reflection import.

#![forbid(unsafe_code)]

#[path = "payroll_lite/mock_repo.rs"]
mod mock_repo;

use aifina_config_payroll::application::egress_verify::{
    ConfirmNpdReceiptCommand, confirm_npd_receipt_via_egress, deliver_efs1_via_egress,
    issue_efs1_step_up_proof, verify_npd_attestation_hmac,
};
use aifina_config_payroll::application::hr::{
    HireEmploymentCommand, HrVaultKeys, SubmitSignedEfs1Command, hire_employment,
    submit_signed_efs1,
};
use aifina_config_payroll::application::payroll::{
    ImportZupReflectionCommand, PostPayrollLiteCommand, import_zup_reflection, post_payroll_lite,
    store_verified_npd_receipt,
};
use aifina_config_payroll::domain::{
    M1PayrollLiteCalculator, NpdSelfEmployedGate, SalaryProrationInput, compute_efs1_deadline_ms,
    tenant_blind_index,
};
use aifina_config_payroll::ports::{HrEmploymentRecord, HrPersonRecord};
use aifina_core::{CurrencyCode, OrgTimeZone, PrefixedUlid, RoundingMode};
use aifina_org::pii_vault::BlindIndexFieldKind;
use futures_util::FutureExt;
use mock_repo::{MemRepo, MockEgress, bd, rub, test_ctx};
use serde_json::{from_value, json};

fn msk() -> OrgTimeZone {
    OrgTimeZone::parse("Europe/Moscow").unwrap_or_else(|_| unreachable!())
}

#[test]
fn efs1_deadline_ends_at_local_midnight_in_each_russian_zone() -> Result<(), String> {
    // Friday 2026-03-06 hire: next working day is Monday 2026-03-09, 23:59:59 local time.
    let expected = [
        ("Europe/Kaliningrad", 1_773_093_599_000),
        ("Europe/Moscow", 1_773_089_999_000),
        ("Asia/Yekaterinburg", 1_773_082_799_000),
        ("Asia/Vladivostok", 1_773_064_799_000),
        ("Asia/Kamchatka", 1_773_057_599_000),
    ];
    for (zone, ms) in expected {
        let tz = OrgTimeZone::parse(zone).map_err(|e| e.to_string())?;
        let got =
            compute_efs1_deadline_ms("HIRE", bd("2026-03-06"), &[], &tz).map_err(|e| e.detail)?;
        assert_eq!(got, ms, "{zone}");
    }
    assert!(OrgTimeZone::parse("Mars/Olympus").is_err());
    Ok(())
}

#[test]
fn hire_uses_the_organisation_time_zone_and_defaults_to_moscow() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys::derive_from_host_secret(&[0x5A; 32]);
    let dir = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let cmd = || -> HireEmploymentCommand {
        from_value(json!({
            "signedEventId": "o1", "snilsRaw": "112-233-445 95", "innRaw": "500100732259",
            "fullNamePii": "Ivanov Ivan", "directionId": dir, "employmentKind": "PRIMARY_TD",
            "fteFractionBps": 10_000, "hiredOn": "2026-03-06"
        }))
        .unwrap_or_else(|_| unreachable!())
    };
    let deadline = |tz: Option<&str>| -> Result<i64, String> {
        let mut repo = MemRepo {
            tz: tz
                .map(OrgTimeZone::parse)
                .transpose()
                .map_err(|e| e.to_string())?,
            ..MemRepo::default()
        };
        let receipt = hire_employment(&mut repo, &ctx, &keys, cmd(), 1_772_800_000_000)
            .now_or_never()
            .ok_or("pending")?
            .map_err(|e| e.detail)?;
        Ok(receipt.efs1_deadline_ts)
    };
    let default_zone = deadline(None)?;
    assert_eq!(default_zone, deadline(Some("Europe/Moscow"))?);
    assert_eq!(
        default_zone - deadline(Some("Asia/Vladivostok"))?,
        7 * 3_600_000
    );
    Ok(())
}

#[test]
fn salary_proration_golden_40000_90000_50000_and_money_wire() -> Result<(), String> {
    let run = |sal, norm, h1, tot| {
        let inp = SalaryProrationInput {
            monthly_salary: rub(sal),
            scheduled_units: norm,
            worked_units_first_half: h1,
            worked_units_total: tot,
            rounding: RoundingMode::HalfUp,
        };
        M1PayrollLiteCalculator::calculate_salary_proration(&inp).map_err(|e| e.detail)
    };
    let r = run(100_000, 20, 8, 18)?;
    assert_eq!(
        (
            r.advance_first_half.minor,
            r.monthly_gross.minor,
            r.remainder_before_withholding.minor
        ),
        (40_000, 90_000, 50_000)
    );
    let wire = serde_json::to_value(r).map_err(|e| e.to_string())?;
    assert_eq!(
        wire["advanceFirstHalf"],
        json!({"currency": "RUB", "minor": "40000"})
    );
    assert_eq!(
        wire["monthlyGross"],
        json!({"currency": "RUB", "minor": "90000"})
    );
    let h = run(200_000, 160, 72, 152)?;
    assert_eq!(
        (
            h.advance_first_half.minor,
            h.monthly_gross.minor,
            h.remainder_before_withholding.minor
        ),
        (90_000, 190_000, 100_000)
    );
    Ok(())
}

#[test]
fn hire_concurrent_dedup_efs1_bound_proof_and_confirmed_egress() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys::derive_from_host_secret(&[0x5A; 32]);
    let dir = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let mut repo = MemRepo {
        nw: vec![bd("2026-03-09")],
        ..MemRepo::default()
    };
    let mk = |ord: &str, snils: &str, kind: &str, fte: i64| -> HireEmploymentCommand {
        from_value(json!({
            "signedEventId": ord, "snilsRaw": snils, "innRaw": "500100732259",
            "fullNamePii": "Ivanov Ivan", "directionId": dir, "employmentKind": kind,
            "fteFractionBps": fte, "hiredOn": "2026-03-06"
        }))
        .unwrap_or_else(|_| unreachable!())
    };
    let r1 = hire_employment(
        &mut repo,
        &ctx,
        &keys,
        mk("o1", "112-233-445 95", "PRIMARY_TD", 10_000),
        1_772_800_000_000,
    )
    .now_or_never()
    .ok_or("y")?
    .map_err(|e| e.detail)?;
    let r2 = hire_employment(
        &mut repo,
        &ctx,
        &keys,
        mk("o2", "11223344595", "INTERNAL_CONCURRENT", 5_000),
        1_772_800_001_000,
    )
    .now_or_never()
    .ok_or("y")?
    .map_err(|e| e.detail)?;
    assert!(!r1.person_reused && r2.person_reused && r1.person_id == r2.person_id);
    assert_eq!(
        (repo.persons.len(), repo.emps.len(), repo.efs1.len()),
        (1, 2, 2)
    );
    assert_eq!(
        r1.efs1_deadline_ts,
        compute_efs1_deadline_ms("HIRE", bd("2026-03-06"), &repo.nw, &msk())
            .map_err(|e| e.detail)?
    );
    assert!(compute_efs1_deadline_ms("ДИСТ", bd("2026-03-06"), &[], &msk()).is_err());

    let ok_eg = MockEgress {
        count: Default::default(),
        status: 200,
        body: json!({"delivered": true, "deliveryReceiptId": "SFR-DEL-001"}),
    };
    let fail_eg = MockEgress {
        count: Default::default(),
        status: 200,
        body: json!({"delivered": false, "deliveryReceiptId": ""}),
    };
    let now_ms = 1_772_800_010_000;
    let valid_proof = issue_efs1_step_up_proof(
        &keys,
        &ctx,
        &r1.efs1_outbox_id,
        "c1",
        now_ms / 1000 - 5,
        300,
    )
    .map_err(|e| e.detail)?;

    let claims = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    let mut command = SubmitSignedEfs1Command {
        efs1_id: r1.efs1_outbox_id.clone(),
        xml_vaulter_ref: "c2-tampered".into(),
        human_actor_proof: Some(valid_proof),
    };
    let prepare =
        |egress: Option<&dyn aifina_ports::EgressPort>, command, claims: &mock_repo::Claims| {
            deliver_efs1_via_egress(egress, &keys, &ctx, command, now_ms, claims)
                .now_or_never()
                .ok_or("future unexpectedly pending")
        };
    assert!(prepare(Some(&ok_eg), command.clone(), &claims)?.is_err());
    command.xml_vaulter_ref = "c1".into();
    assert!(prepare(None, command.clone(), &claims)?.is_err());
    let mut extended = command.clone();
    let mut short_proof =
        issue_efs1_step_up_proof(&keys, &ctx, &r1.efs1_outbox_id, "c1", now_ms / 1000 - 5, 30)
            .map_err(|e| e.detail)?;
    short_proof.max_age_seconds = 300;
    extended.human_actor_proof = Some(short_proof);
    assert!(prepare(Some(&ok_eg), extended, &claims)?.is_err());
    assert_eq!(ok_eg.calls(), 0);

    let ghost = PrefixedUlid::generate("efs").map_err(|e| e.to_string())?;
    let ghost_proof = issue_efs1_step_up_proof(&keys, &ctx, &ghost, "c1", now_ms / 1000 - 5, 300)
        .map_err(|e| e.detail)?;
    let ghost_command = SubmitSignedEfs1Command {
        efs1_id: ghost,
        xml_vaulter_ref: "c1".into(),
        human_actor_proof: Some(ghost_proof),
    };
    assert_eq!(
        prepare(Some(&ok_eg), ghost_command, &claims)?
            .err()
            .ok_or("ghost accepted")?
            .status,
        409
    );
    assert_eq!(ok_eg.calls(), 0);

    // A provider error can arrive after it accepted a submission. Retrying cannot send it again.
    let other_claims = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    assert_eq!(
        prepare(Some(&fail_eg), command.clone(), &other_claims)?
            .err()
            .ok_or("failed acknowledgement accepted")?
            .status,
        502
    );
    assert_eq!(
        prepare(Some(&ok_eg), command.clone(), &other_claims)?
            .err()
            .ok_or("duplicate delivery")?
            .status,
        409
    );
    assert_eq!((ok_eg.calls(), fail_eg.calls()), (0, 1));

    let cancelled_claim = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    // Drop the future while the gateway is still waiting for a provider response.
    assert!(
        deliver_efs1_via_egress(
            Some(&mock_repo::UnansweredSubmission),
            &keys,
            &ctx,
            command.clone(),
            now_ms,
            &cancelled_claim
        )
        .now_or_never()
        .is_none()
    );
    let cancelled = prepare(Some(&ok_eg), command.clone(), &cancelled_claim)?
        .err()
        .ok_or("cancelled submission was sent twice")?;
    assert_eq!(cancelled.status, 409);
    assert_eq!(ok_eg.calls(), 0);

    let prep = prepare(Some(&ok_eg), command.clone(), &claims)?.map_err(|e| e.detail)?;
    let recovered = prepare(Some(&fail_eg), command, &claims)?.map_err(|e| e.detail)?;
    assert_eq!(recovered.delivery, prep.delivery);
    assert_eq!((ok_eg.calls(), fail_eg.calls()), (1, 1));
    submit_signed_efs1(&mut repo, &ctx, &keys, prep.clone(), now_ms)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    assert_eq!(repo.efs1[0].status, "SIGNED_SENT");
    assert!(
        submit_signed_efs1(&mut repo, &ctx, &keys, prep, now_ms)
            .now_or_never()
            .ok_or("y")?
            .is_err()
    );
    Ok(())
}

#[test]
fn npd_egress_verified_receipt_24m_ban_and_zup_idempotency() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys::derive_from_host_secret(&[0x3C; 32]);
    let idx = tenant_blind_index(
        &ctx.org_id,
        &keys.bik_master,
        BlindIndexFieldKind::InnFl12,
        "500100732259",
    )
    .map_err(|e| e.detail)?;
    let (pid, eid, dir) = (
        PrefixedUlid::generate("pty").map_err(|e| e.to_string())?,
        PrefixedUlid::generate("emp").map_err(|e| e.to_string())?,
        PrefixedUlid::generate("dir").map_err(|e| e.to_string())?,
    );
    let emp = HrEmploymentRecord {
        id: eid.clone(),
        person_id: pid.clone(),
        staffing_slot_id: None,
        direction_id: dir.clone(),
        employment_kind: "PRIMARY_TD".into(),
        fte_fraction_bps: 10_000,
        rk_statutory_bps: 10_000,
        sn_statutory_bps: 0,
        is_executive_secret: false,
        hired_on: bd("2023-01-10"),
        terminated_on: Some(bd("2024-03-15")),
    };
    let eg = MockEgress {
        count: Default::default(),
        status: 200,
        body: json!({
            "receiptUuid": "npd-1", "payeeInn": "500100732259",
            "issuedOn": "2026-03-15", "amount": {"currency": "RUB", "minor": "50000"}, "status": "VALID"
        }),
    };
    let cmd_conf = ConfirmNpdReceiptCommand {
        person_id: pid.clone(),
        receipt_uuid: "npd-1".into(),
        expected_issued_on: bd("2026-03-15"),
        expected_amount: rub(50_000),
    };
    // Unavailable egress fails closed!
    assert!(
        confirm_npd_receipt_via_egress(None, &keys, &ctx, cmd_conf.clone(), 1_774_900_000_000)
            .now_or_never()
            .ok_or("y")?
            .is_err()
    );
    let rec = confirm_npd_receipt_via_egress(Some(&eg), &keys, &ctx, cmd_conf, 1_774_900_000_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    let mut altered = rec.clone();
    altered.verified_at_ms += 1;
    assert!(verify_npd_attestation_hmac(&keys, &ctx.org_id, &altered).is_err());
    let es = std::slice::from_ref(&emp);
    // 18m & 24m-1d banned; exact 24m boundary with matching receipt passes; out-of-range date fails!
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            &pid,
            bd("2025-09-01"),
            bd("2025-09-15"),
            50_000,
            CurrencyCode::RUB,
            Some(&rec)
        )
        .err()
        .is_some_and(|e| e.detail.contains("ERR_NPD_24M_FORMER_EMPLOYEE_BAN"))
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            &pid,
            bd("2026-03-01"),
            bd("2026-03-14"),
            50_000,
            CurrencyCode::RUB,
            Some(&rec)
        )
        .is_err()
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            &pid,
            bd("2026-03-01"),
            bd("2026-03-15"),
            50_000,
            CurrencyCode::RUB,
            Some(&rec)
        )
        .is_ok()
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            &pid,
            bd("2026-04-01"),
            bd("2026-04-15"),
            50_000,
            CurrencyCode::RUB,
            Some(&rec)
        )
        .is_err()
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            &pid,
            bd("2026-04-01"),
            bd("2026-04-15"),
            50_000,
            CurrencyCode::RUB,
            None
        )
        .is_err()
    );

    // Store confirmation + verify person INN binding + ZUP idempotency + double-reflection ban.
    let mut repo = MemRepo {
        persons: vec![HrPersonRecord {
            id: pid.clone(),
            hr_pii_vault_id: PrefixedUlid::generate("hpv").map_err(|e| e.to_string())?,
            snils_blind_idx: "a".repeat(64),
            inn_blind_idx: Some(idx),
            tax_residency_kind: "RESIDENT_RF".into(),
            is_eio_director: false,
            children_deduction_spec_jcs: "[]".into(),
        }],
        emps: vec![emp],
        ..MemRepo::default()
    };
    let stored = store_verified_npd_receipt(&mut repo, &ctx, &keys, rec, 1_774_900_000_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    assert_eq!(stored.amount, rub(50_000));

    let zcmd: ImportZupReflectionCommand = from_value(json!({
        "sourceSystem": "1C_ZUP_31", "documentRef": "REF-1", "documentVersion": 1,
        "periodMonth": "2026-03", "occurredOn": "2026-03-31", "currency": "RUB",
        "lines": [{"personId": pid, "employmentId": eid, "costAccountCode": "26",
                   "wage": {"currency": "RUB", "minor": "100000"},
                   "socialContrib": {"currency": "RUB", "minor": "30000"},
                   "traumaContrib": {"currency": "RUB", "minor": "200"},
                   "pitWithheld": {"currency": "RUB", "minor": "13000"}, "directionId": dir}]
    }))
    .map_err(|e| e.to_string())?;
    let f1 = import_zup_reflection(&mut repo, zcmd.clone(), 1_774_900_000_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    let f2 = import_zup_reflection(&mut repo, zcmd, 1_774_900_001_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    assert!(
        !f1.already_imported
            && f1.entry_ids.len() == 4
            && f2.already_imported
            && repo.posts.len() == 4
    );

    let pcmd: PostPayrollLiteCommand = from_value(json!({
        "personId": pid, "employmentId": eid, "inPeriodMonth": "2026-03", "forPeriodMonth": "2026-03",
        "forStartDate": "2026-03-01", "forEndDate": "2026-03-31", "kind": "ONE_TIME_BONUS",
        "currency": "RUB", "costAccountCode": "26", "flatGross": {"currency": "RUB", "minor": "20000"}
    })).map_err(|e| e.to_string())?;
    let dup = post_payroll_lite(&mut repo, &ctx, &keys, pcmd, 1_774_900_002_000)
        .now_or_never()
        .ok_or("y")?;
    assert!(
        dup.err()
            .is_some_and(|e| e.detail.contains("ERR_PAY_DOUBLE_REFLECTION"))
    );
    Ok(())
}
