use super::mock_repo::{MemRepo, MockEgress, bd, rub, test_ctx};
use aifina_config_payroll::application::egress_verify::{
    ConfirmNpdReceiptCommand, confirm_npd_receipt_via_egress, verify_npd_attestation_hmac,
};
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_config_payroll::application::payroll::{
    ImportZupReflectionCommand, PostPayrollLiteCommand, import_zup_reflection, post_payroll_lite,
    store_verified_npd_receipt,
};
use aifina_config_payroll::domain::{NpdSelfEmployedGate, tenant_blind_index};
use aifina_config_payroll::ports::{HrEmploymentRecord, HrPersonRecord};
use aifina_core::{CurrencyCode, PrefixedUlid};
use aifina_org::pii_vault::BlindIndexFieldKind;
use futures_util::FutureExt;
use serde_json::{from_value, json};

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
