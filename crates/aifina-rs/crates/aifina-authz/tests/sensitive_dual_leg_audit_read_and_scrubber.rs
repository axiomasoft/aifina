//! Property (`proptest`) & boundary tests for dual-leg `is_sensitive` FLS, `OverlaySandbox`
//! parity, `k >= 3` + `2*max <= total` `i128` payroll disclosure, fail-closed `AuditRead` (`Δ1`),
//! and streaming chunk-safe `PiiScrubber` (`P2.4 §4.3`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::time::Instant;

use aifina_authz::{
    AuditReadTx, BankStatementRow, ERR_SENSITIVE_SCOPE_DENIED, JournalLineRow,
    MandatorySecurityRewriter, PayrollAccrualInput, PersonaId, PersonaRoleRegistry, PiiScrubber,
    QuerySecurityMode, ReadAuditEntry, SensitivityLevel, StickyPayrollRouter, SubjectSnapshot,
    UserRoleAssignment, execute_fail_closed_audited_read, guard_mcp_payroll_sample,
};
use aifina_core::{ActorKind, CurrencyCode, Money, OrgId, ProblemDetails, SessionId};
use proptest::prelude::*;

fn org1() -> OrgId {
    OrgId::parse("org_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

fn compile_persona_snap(
    persona: PersonaId,
    grants: BTreeSet<String>,
) -> Result<SubjectSnapshot, String> {
    let org = org1();
    let now = 1_775_000_000i64;
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let valid_to = if persona == PersonaId::ExternalAuditor {
        Some(now + 30 * 86_400)
    } else {
        None
    };
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "a1".to_owned(),
            org_id: org.clone(),
            user_id: "usr_1".to_owned(),
            role_id: persona.builtin_role_key().to_owned(),
            valid_from_secs: now - 10,
            valid_to_secs: valid_to,
            granted_by: "sys".to_owned(),
            grant_reason: "test".to_owned(),
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;
    SubjectSnapshot::compile(
        &reg,
        &org,
        "usr_1",
        ActorKind::Human,
        false,
        persona,
        vec!["*".to_owned()],
        grants,
        now,
    )
    .map_err(|e| e.to_string())
}

#[derive(Default)]
struct MockAuditTx {
    entries: Vec<ReadAuditEntry>,
    fail_insert: bool,
    fail_commit: bool,
    committed: bool,
    rolled_back: bool,
}

impl AuditReadTx for &mut MockAuditTx {
    fn insert_read_audit(&mut self, entry: &ReadAuditEntry) -> Result<(), ProblemDetails> {
        if self.fail_insert {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected authz_read_audit insert failure",
            ));
        }
        self.entries.push(entry.clone());
        Ok(())
    }

    fn commit(self) -> Result<(), ProblemDetails> {
        if self.fail_commit {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected commit failure",
            ));
        }
        self.committed = true;
        Ok(())
    }

    fn rollback(self) {
        self.rolled_back = true;
    }
}

proptest! {
    #[test]
    fn prop_dual_leg_fls_preserves_balance_and_blocks_counterleg(
        dept_sizes in prop::collection::vec(1usize..=5, 1..=4),
        base_amt in 10_000i64..=1_000_000i64,
    ) {
        let rub = CurrencyCode::RUB;
        let mut lines = Vec::new();
        // One visible non-sensitive entry (Dr 51 / Cr 62).
        lines.push(JournalLineRow {
            entry_id: "je_vis_1".to_owned(),
            line_id: "jl_1".to_owned(),
            account_code: "51".to_owned(),
            direction_id: None,
            debit: Money { minor: base_amt, currency: rub },
            credit: Money::zero(rub),
            is_sensitive_entry: false,
            is_executive_secret: false,
            executive_resource_id: None,
        });
        lines.push(JournalLineRow {
            entry_id: "je_vis_1".to_owned(),
            line_id: "jl_2".to_owned(),
            account_code: "62".to_owned(),
            direction_id: None,
            debit: Money::zero(rub),
            credit: Money { minor: base_amt, currency: rub },
            is_sensitive_entry: false,
            is_executive_secret: false,
            executive_resource_id: None,
        });

        // Sensitive payroll entries Dr 26 / Cr 70 and dividend Dr 84 / Cr 75.
        for (idx, _sz) in dept_sizes.iter().enumerate() {
            let eid = format!("je_sens_{idx}");
            let amt = base_amt + i64::try_from(idx).unwrap_or(0) * 1000;
            lines.push(JournalLineRow {
                entry_id: eid.clone(),
                line_id: format!("jl_d_{idx}"),
                account_code: if idx % 2 == 0 { "26" } else { "84" }.to_owned(),
                direction_id: Some(format!("dir_{idx}")),
                debit: Money { minor: amt, currency: rub },
                credit: Money::zero(rub),
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            });
            lines.push(JournalLineRow {
                entry_id: eid,
                line_id: format!("jl_c_{idx}"),
                account_code: if idx % 2 == 0 { "70" } else { "75" }.to_owned(),
                direction_id: Some(format!("dir_{idx}")),
                debit: Money::zero(rub),
                credit: Money { minor: amt, currency: rub },
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            });
        }

        for persona in [PersonaId::PrimaryAccountant, PersonaId::BankTreasuryOperator] {
            let snap = compile_persona_snap(persona, BTreeSet::new()).map_err(TestCaseError::fail)?;
            for mode in [
                QuerySecurityMode { is_sandbox: false, is_export: false },
                QuerySecurityMode { is_sandbox: true, is_export: false },
                QuerySecurityMode { is_sandbox: false, is_export: true },
            ] {
                let res = MandatorySecurityRewriter::filter_journal_lines(&snap, mode, &lines);
                prop_assert_eq!(res.total_debit_minor, res.total_credit_minor);
                prop_assert_eq!(res.total_debit_minor, i128::from(base_amt));
                prop_assert!(res.obligations.masked_sensitive_rows);
                prop_assert!(res.visible_lines.iter().all(|l| l.account_code != "26" && l.account_code != "84" && l.account_code != "70" && l.account_code != "75"));
            }
        }
    }

    #[test]
    fn prop_streaming_scrubber_matches_single_shot_on_arbitrary_splits(
        split1 in 0usize..=120,
        split2 in 0usize..=120,
    ) {
        let ses = SessionId::parse("ses_01J00000000000000000000001").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let text = "Выплата Иванов Иван Петрович ИНН 500100732259 СНИЛС 112-233-445 95 паспорт 45 12 123456 р/с 40817810099100001234 и юрлицо ИНН 7707083893 р/с 40702810900000001234";

        let mut single = PiiScrubber::new(ses.clone(), &["Иванов Иван Петрович"]).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let single_out = single.scrub_str(text);

        let mut stream = PiiScrubber::new(ses, &["Иванов Иван Петрович"])
            .map_err(|e| TestCaseError::fail(e.to_string()))?
            .into_streaming();
        let mut p1 = split1.min(text.len());
        while p1 > 0 && !text.is_char_boundary(p1) { p1 -= 1; }
        let mut p2 = (p1 + split2).min(text.len());
        while p2 > p1 && !text.is_char_boundary(p2) { p2 -= 1; }

        let mut assembled = String::new();
        assembled.push_str(&stream.push_chunk(&text[..p1]));
        assembled.push_str(&stream.push_chunk(&text[p1..p2]));
        assembled.push_str(&stream.push_chunk(&text[p2..]));
        let (tail, _, _) = stream.finish();
        assembled.push_str(&tail);

        prop_assert_eq!(assembled, single_out.text);
    }
}

#[test]
fn executive_grants_bank_propagation_payroll_boundaries_and_audit_read_delta1() -> Result<(), String>
{
    // 1. Bank row matched-payroll sensitivity propagation + executive secret grant check.
    let rub = CurrencyCode::RUB;
    let bank_rows = vec![
        BankStatementRow {
            row_id: "imp_1".to_owned(),
            amount: Money {
                minor: 500_000,
                currency: rub,
            },
            purpose: "Salary batch".to_owned(),
            matched_payroll_run_id: Some("pay_run_1".to_owned()),
            is_sensitive: false,
            matched_sensitive_payroll: true,
            is_executive_secret: false,
            executive_resource_id: None,
        },
        BankStatementRow {
            row_id: "imp_2".to_owned(),
            amount: Money {
                minor: 200_000,
                currency: rub,
            },
            purpose: "Office rent".to_owned(),
            matched_payroll_run_id: None,
            is_sensitive: false,
            matched_sensitive_payroll: false,
            is_executive_secret: false,
            executive_resource_id: None,
        },
    ];
    let snap_pa = compile_persona_snap(PersonaId::PrimaryAccountant, BTreeSet::new())?;
    let bank_res = MandatorySecurityRewriter::filter_bank_rows(
        &snap_pa,
        QuerySecurityMode {
            is_sandbox: false,
            is_export: false,
        },
        &bank_rows,
    );
    assert_eq!(bank_res.visible_rows.len(), 1);
    assert_eq!(bank_res.visible_rows[0].row_id, "imp_2");
    assert!(bank_res.obligations.masked_sensitive_rows);

    let dd_err = MandatorySecurityRewriter::guard_drill_down(&snap_pa, true, false, None)
        .err()
        .ok_or_else(|| "expected ERR_SENSITIVE_SCOPE_DENIED".to_owned())?;
    assert_eq!(dd_err.code, ERR_SENSITIVE_SCOPE_DENIED);

    // Executive secret needs matching authz_resource_grant even with payroll.sensitive.read.
    let snap_hr_no_grant = compile_persona_snap(PersonaId::HrPayroll, BTreeSet::new())?;
    assert!(
        MandatorySecurityRewriter::guard_drill_down(
            &snap_hr_no_grant,
            true,
            true,
            Some("pay_exec_1")
        )
        .is_err()
    );
    let mut grants = BTreeSet::new();
    grants.insert("pay_exec_1".to_owned());
    let snap_hr_with_grant = compile_persona_snap(PersonaId::HrPayroll, grants)?;
    assert!(
        MandatorySecurityRewriter::guard_drill_down(
            &snap_hr_with_grant,
            true,
            true,
            Some("pay_exec_1")
        )
        .is_ok()
    );

    // 2. Payroll disclosure exact boundaries: repeated rows for 1 person, exactly 3 people,
    //    exactly 50%, just over 50%, and sticky fiscal-year-end rollup.
    let org = org1();
    let mut router = StickyPayrollRouter::default();
    let row = |dir: &str, person: &str, gross: i64| PayrollAccrualInput {
        org_id: org.clone(),
        fiscal_year: 2026,
        direction_id: Some(dir.to_owned()),
        cost_account: "20".to_owned(),
        person_id: person.to_owned(),
        gross_minor: gross,
        is_executive_secret: false,
    };

    // Repeated rows for 1 person -> distinct_people == 1 (< 3) -> rolls up!
    let rep_out = router.aggregate_summary(&[
        row("dir_rep", "p_1", 100_000),
        row("dir_rep", "p_1", 100_000),
        row("dir_rep", "p_1", 100_000),
    ]);
    assert_eq!(rep_out.len(), 1);
    assert!(rep_out[0].direction_id.is_none() && rep_out[0].rolled_up);

    // Exactly 3 people AND exactly 50% (500k + 250k + 250k = 1M, 2*500k == 1M) -> NOT rolled up!
    let ok_out = router.aggregate_summary(&[
        row("dir_ok", "p_1", 500_000),
        row("dir_ok", "p_2", 250_000),
        row("dir_ok", "p_3", 250_000),
    ]);
    assert_eq!(ok_out.len(), 1);
    assert_eq!(ok_out[0].direction_id.as_deref(), Some("dir_ok"));
    assert!(!ok_out[0].rolled_up);

    // Just over 50%: 500_001 + 250_000 + 250_000 = 1_000_001 -> 2 * 500_001 > 1_000_001 -> rolls up!
    let dom_out = router.aggregate_summary(&[
        row("dir_dom", "p_1", 500_001),
        row("dir_dom", "p_2", 250_000),
        row("dir_dom", "p_3", 250_000),
    ]);
    assert!(dom_out[0].direction_id.is_none() && dom_out[0].rolled_up);

    // Sticky through fiscal year-end: next month dir_dom has 3 equal people -> STILL rolled up!
    let sticky_out = router.aggregate_summary(&[
        row("dir_dom", "p_1", 300_000),
        row("dir_dom", "p_2", 300_000),
        row("dir_dom", "p_3", 300_000),
    ]);
    assert!(sticky_out[0].direction_id.is_none() && sticky_out[0].rolled_up);

    // 3. AuditRead Δ1: fail on insert OR commit -> 0 protected bytes returned!
    let snap_aud = compile_persona_snap(PersonaId::ExternalAuditor, BTreeSet::new())?;
    let mut tx_ok = MockAuditTx::default();
    let res_ok = execute_fail_closed_audited_read(
        &mut tx_ok,
        &snap_aud,
        None,
        "rpt_definition_line",
        "rpt_1",
        SensitivityLevel::Commercial,
        "rest_export",
        1_775_000_000_000,
        |_| Ok(("secret_csv_bytes".to_owned(), 1)),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(res_ok, "secret_csv_bytes");
    assert!(tx_ok.committed);
    assert_eq!(tx_ok.entries.len(), 1);

    let mut tx_fail_ins = MockAuditTx {
        fail_insert: true,
        ..Default::default()
    };
    assert!(
        execute_fail_closed_audited_read(
            &mut tx_fail_ins,
            &snap_hr_no_grant,
            None,
            "pay_gl_subledger_link",
            "pay_1",
            SensitivityLevel::ExecutivePayroll,
            "web_ui",
            1_775_000_000_000,
            |_| Ok(("sensitive_payroll_row".to_owned(), 1)),
        )
        .is_err()
    );
    assert!(tx_fail_ins.rolled_back && !tx_fail_ins.committed);

    let mut tx_fail_commit = MockAuditTx {
        fail_commit: true,
        ..Default::default()
    };
    assert!(
        execute_fail_closed_audited_read(
            &mut tx_fail_commit,
            &snap_aud,
            None,
            "rpt_definition_line",
            "rpt_2",
            SensitivityLevel::Commercial,
            "rest_export",
            1_775_000_000_000,
            |_| Ok(("export_stream".to_owned(), 10)),
        )
        .is_err()
    );
    assert!(!tx_fail_commit.committed);
    Ok(())
}

#[test]
fn pii_scrubber_performance_corporate_preservation_and_mcp_block() -> Result<(), String> {
    let ses = SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let mut scrubber =
        PiiScrubber::new(ses, &["Петров Пётр Петрович"]).map_err(|e| e.to_string())?;

    let sample = "Сотрудник Петров Пётр Петрович, ИНН ФЛ 500100732259, СНИЛС 112-233-445 95, \
                  паспорт 45 12 123456, карта 4276380012345679, счёт 40817810099100001234; \
                  контрагент ООО Ромашка ИНН 7707083893, р/с 40702810900000001234.";
    let out = scrubber.scrub_str(sample);
    assert!(out.text.contains("[[PERSON_01]]"));
    assert!(out.text.contains("[[INN_FL_01]]"));
    assert!(out.text.contains("[[SNILS_01]]"));
    assert!(out.text.contains("[[PASSPORT_01]]"));
    assert!(out.text.contains("[[CARD_PAN_01]]"));
    assert!(out.text.contains("[[ACCOUNT_FL_01]]"));
    // Corporate INN (10 digits) and 40702* account MUST be preserved verbatim!
    assert!(out.text.contains("7707083893"));
    assert!(out.text.contains("40702810900000001234"));
    // Reversible session-local restoration.
    assert_eq!(scrubber.restore_tokens(&out.text), sample);

    // Performance budget: < 0.4 ms (400 us) on 4 KB text.
    let mut text_4kb = String::with_capacity(4200);
    while text_4kb.len() < 4096 {
        text_4kb.push_str(sample);
        text_4kb.push(' ');
    }
    let t0 = Instant::now();
    let res_4kb = scrubber.scrub_str(&text_4kb);
    let elapsed_us = t0.elapsed().as_micros();
    println!("METRIC scrubber_4kb_us={elapsed_us}");
    assert!(res_4kb.replacements > 0);
    assert!(
        elapsed_us < 400,
        "PiiScrubber 4KB took {elapsed_us}us >= 400us SLA"
    );

    // MCP payroll sample block for < 3 distinct people.
    assert!(guard_mcp_payroll_sample(2).is_err());
    assert!(guard_mcp_payroll_sample(3).is_ok());
    Ok(())
}
