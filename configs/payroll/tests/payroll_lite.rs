//! Fast unit tests for `M1 HR Lite`: person!=employment dedup, EFS-1 deadlines, salary proration,
//! hourly, bonus, GPH, NPD 24m ban + receipt, and idempotent ZUP reflection import.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_config_payroll::application::hr::{
    HireEmploymentCommand, HrVaultKeys, SubmitSignedEfs1Command, hire_employment,
    submit_signed_efs1,
};
use aifina_config_payroll::application::payroll::{
    ImportZupReflectionCommand, PostPayrollLiteCommand, import_zup_reflection, post_payroll_lite,
};
use aifina_config_payroll::domain::{
    M1PayrollLiteCalculator, NpdSelfEmployedGate, SalaryProrationInput, compute_efs1_deadline_ms,
    tenant_blind_index,
};
use aifina_config_payroll::ports::{
    HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord,
    PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting, VerifiedNpdReceiptProof,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, JournalEntryId, OrgId, PrefixedUlid,
    ProblemDetails, RoundingMode, SessionId, TenantCtx, TenantId,
};
use aifina_org::pii_vault::BlindIndexFieldKind;
use aifina_ports::HumanActorProof;
use futures_util::FutureExt;
use serde_json::{from_value, json};

#[derive(Default)]
struct MemRepo {
    vaults: Vec<HrPiiVaultRecord>,
    persons: Vec<HrPersonRecord>,
    emps: Vec<HrEmploymentRecord>,
    efs1: Vec<HrEfs1OutboxRecord>,
    reg: Vec<PayCalcRegisterRecord>,
    posts: Vec<SensitivePayrollPosting>,
    imports: BTreeMap<String, String>,
    nw: Vec<BusinessDate>,
}

impl PayrollRepo for MemRepo {
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        Ok(match q {
            PayrollRepoQuery::FindPersonByBlindIdx { snils, inn } => PayrollRepoAnswer::Person(
                self.persons
                    .iter()
                    .find(|p| {
                        p.snils_blind_idx == snils || (inn.is_some() && p.inn_blind_idx == inn)
                    })
                    .cloned(),
            ),
            PayrollRepoQuery::LoadPersonEmployments(pid) => PayrollRepoAnswer::Employments(
                self.emps
                    .iter()
                    .filter(|e| e.person_id == pid)
                    .cloned()
                    .collect(),
            ),
            PayrollRepoQuery::LoadEmployment(id) => {
                PayrollRepoAnswer::Employment(self.emps.iter().find(|e| e.id == id).cloned())
            }
            PayrollRepoQuery::LoadNonWorkingDates(_, _) => {
                PayrollRepoAnswer::Dates(self.nw.clone())
            }
            PayrollRepoQuery::LoadEngineMode => PayrollRepoAnswer::EngineMode("M1_LITE".into()),
            PayrollRepoQuery::HasReflectionConflict {
                person_id,
                month,
                is_zup,
            } => PayrollRepoAnswer::Bool(self.reg.iter().any(|r| {
                r.person_id == person_id
                    && r.in_period_month == month
                    && (r.source_import_key.is_some() != is_zup)
            })),
            PayrollRepoQuery::FindImportDigest(k) => {
                PayrollRepoAnswer::OptString(self.imports.get(&k).cloned())
            }
        })
    }

    async fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        _: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        match m {
            PayrollRepoMutation::InsertVaultAndPerson(v, p) => {
                self.vaults.push(v);
                self.persons.push(p);
            }
            PayrollRepoMutation::InsertStaffingSlot(_) => {}
            PayrollRepoMutation::InsertEmploymentAndEfs1(e, f) => {
                self.emps.push(e);
                self.efs1.push(f);
            }
            PayrollRepoMutation::TerminateEmploymentAndEfs1(id, d, f) => {
                if let Some(e) = self.emps.iter_mut().find(|e| e.id == id) {
                    e.terminated_on = Some(d);
                }
                self.efs1.push(f);
            }
            PayrollRepoMutation::InsertPayRegisterRow(r) => {
                if let (Some(k), Some(d)) = (&r.source_import_key, &r.source_import_digest) {
                    self.imports.insert(k.clone(), d.clone());
                }
                self.reg.push(r);
            }
            PayrollRepoMutation::PostSensitiveEntry(p) => {
                self.posts.push(p);
                return Ok(PayrollRepoReceipt::Entry(JournalEntryId::generate()));
            }
            PayrollRepoMutation::MarkEfs1SignedSent(id, r) => {
                if let Some(e) = self.efs1.iter_mut().find(|e| e.id == id) {
                    e.status = "SIGNED_SENT".into();
                    e.xml_vaulter_ref = Some(r);
                }
            }
        }
        Ok(PayrollRepoReceipt::Ack)
    }
}

fn bd(s: &str) -> BusinessDate {
    BusinessDate::parse(s).unwrap_or_else(|_| unreachable!())
}

fn test_ctx() -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "builtin.payroll_specialist".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
    }
}

#[test]
fn salary_proration_golden_40000_90000_50000_and_hourly() -> Result<(), String> {
    let run = |sal, norm, h1, tot| {
        let inp = SalaryProrationInput {
            monthly_salary_minor: sal,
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
            r.advance_first_half_minor,
            r.monthly_gross_minor,
            r.remainder_before_withholding_minor
        ),
        (40_000, 90_000, 50_000)
    );
    let h = run(200_000, 160, 72, 152)?;
    assert_eq!(
        (
            h.advance_first_half_minor,
            h.monthly_gross_minor,
            h.remainder_before_withholding_minor
        ),
        (90_000, 190_000, 100_000)
    );
    Ok(())
}

#[test]
fn hire_concurrent_dedup_efs1_deadlines_and_human_actor_proof() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys {
        bik_master: [0x11; 32],
        operational_dek: [0x22; 32],
        statutory_dek: [0x33; 32],
    };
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
    assert!(
        !r1.person_reused
            && r2.person_reused
            && r1.person_id == r2.person_id
            && r1.employment_id != r2.employment_id
    );
    assert_eq!(
        (repo.persons.len(), repo.emps.len(), repo.efs1.len()),
        (1, 2, 2)
    );
    assert_eq!(
        r1.efs1_deadline_ts,
        compute_efs1_deadline_ms("HIRE", bd("2026-03-06"), &repo.nw).map_err(|e| e.detail)?
    );
    assert!(
        compute_efs1_deadline_ms("ДИСТ", bd("2026-03-06"), &[]).is_err()
            && compute_efs1_deadline_ms("НДОМ", bd("2026-03-06"), &[]).is_err()
    );

    let no_p = SubmitSignedEfs1Command {
        efs1_id: r1.efs1_outbox_id.clone(),
        xml_vaulter_ref: "c1".into(),
        human_actor_proof: None,
    };
    assert!(
        submit_signed_efs1(&mut repo, &ctx, no_p, 1_772_800_010_000)
            .now_or_never()
            .ok_or("y")?
            .is_err()
    );
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: SessionId::generate(),
        proof_token: "tok".into(),
        issued_at_epoch_seconds: 1_772_800_005,
        max_age_seconds: 300,
    };
    let ok_p = SubmitSignedEfs1Command {
        efs1_id: r1.efs1_outbox_id,
        xml_vaulter_ref: "c1".into(),
        human_actor_proof: Some(proof),
    };
    assert!(
        submit_signed_efs1(&mut repo, &ctx, ok_p, 1_772_800_010_000)
            .now_or_never()
            .ok_or("y")?
            .is_ok()
    );
    Ok(())
}

#[test]
fn npd_24m_ban_and_zup_reflection_idempotency() -> Result<(), String> {
    let ctx = test_ctx();
    let idx = tenant_blind_index(
        &ctx.org_id,
        &[0x11; 32],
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
    let mk_p = |d| VerifiedNpdReceiptProof {
        receipt_uuid: "npd-1".into(),
        payee_inn_blind_idx: idx.clone(),
        issued_on: d,
        amount_minor: 50_000,
        status: "VALID".into(),
        proof_sha256: "b".repeat(64),
    };
    let es = std::slice::from_ref(&emp);
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            bd("2025-09-15"),
            50_000,
            Some(&mk_p(bd("2025-09-15")))
        )
        .err()
        .is_some_and(|e| e.detail.contains("ERR_NPD_24M_FORMER_EMPLOYEE_BAN"))
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            bd("2026-03-14"),
            50_000,
            Some(&mk_p(bd("2026-03-14")))
        )
        .is_err()
    );
    assert!(
        NpdSelfEmployedGate::check_payout(
            es,
            &idx,
            bd("2026-03-15"),
            50_000,
            Some(&mk_p(bd("2026-03-15")))
        )
        .is_ok()
    );
    assert!(NpdSelfEmployedGate::check_payout(es, &idx, bd("2026-04-15"), 50_000, None).is_err());

    let mut repo = MemRepo {
        emps: vec![emp],
        ..MemRepo::default()
    };
    let cmd: ImportZupReflectionCommand = from_value(json!({
        "sourceSystem": "1C_ZUP_31", "documentRef": "REF-1", "documentVersion": 1,
        "periodMonth": "2026-03", "occurredOn": "2026-03-31", "currency": "RUB",
        "lines": [{"personId": pid, "employmentId": eid, "costAccountCode": "26",
                   "wageMinor": 100_000, "socialContribMinor": 30_000, "traumaContribMinor": 200,
                   "pitWithheldMinor": 13_000, "directionId": dir}]
    }))
    .map_err(|e| e.to_string())?;
    let f1 = import_zup_reflection(&mut repo, cmd.clone(), 1_774_900_000_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    let f2 = import_zup_reflection(&mut repo, cmd, 1_774_900_001_000)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    assert!(
        !f1.already_imported
            && f1.entry_ids.len() == 4
            && f2.already_imported
            && f2.entry_ids.is_empty()
            && repo.posts.len() == 4
    );

    let pcmd: PostPayrollLiteCommand = from_value(json!({
        "personId": pid, "employmentId": eid, "inPeriodMonth": "2026-03", "forPeriodMonth": "2026-03",
        "forStartDate": "2026-03-01", "forEndDate": "2026-03-31", "kind": "ONE_TIME_BONUS",
        "currency": "RUB", "costAccountCode": "26", "flatGrossMinor": 20_000
    })).map_err(|e| e.to_string())?;
    let dup = post_payroll_lite(&mut repo, &ctx, pcmd, 1_774_900_002_000)
        .now_or_never()
        .ok_or("y")?;
    assert!(
        dup.err()
            .is_some_and(|e| e.detail.contains("ERR_PAY_DOUBLE_REFLECTION"))
    );
    Ok(())
}
