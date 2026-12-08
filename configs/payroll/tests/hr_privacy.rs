//! HR privacy tests: `k >= 3`, `<= 50%` dominance, executive secret, sticky fiscal-year
//! reconstruction, dual-key vault separation, and fail-closed `AuditReadObligation`.

#![forbid(unsafe_code)]

use aifina_authz::{
    AuditReadTx, PersonaId, PersonaRoleRegistry, ReadAuditEntry, SensitivityLevel, SubjectSnapshot,
    UserRoleAssignment, execute_fail_closed_audited_read,
};
use aifina_config_payroll::domain::{
    M1PayrollLiteCalculator, encrypt_dual_slot_pii, tenant_blind_index,
};
use aifina_config_payroll::ports::FiscalYearPayrollRow;
use aifina_core::{ActorKind, OrgId, ProblemDetails};
use aifina_org::pii_vault::BlindIndexFieldKind;
use std::collections::BTreeSet;

struct MockTx(bool);
impl AuditReadTx for MockTx {
    fn insert_read_audit(&mut self, _: &ReadAuditEntry) -> Result<(), ProblemDetails> {
        if self.0 {
            Err(
                ProblemDetails::from_code("aifina.authz.audit_write_failed", "fail")
                    .with_status(503),
            )
        } else {
            Ok(())
        }
    }
    fn commit(self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    fn rollback(self) {}
}

#[test]
fn sticky_fiscal_year_aggregation_enforces_k3_dominance_and_executive_secret() {
    let org = OrgId::generate();
    let mk = |m: &str, d: &str, p: &str, g: i64, s: bool| FiscalYearPayrollRow {
        org_id: org.clone(),
        in_period_month: m.into(),
        direction_id: Some(d.into()),
        cost_account: "20".into(),
        person_id: p.into(),
        gross_minor: g,
        is_executive_secret: s,
    };
    let rows = vec![
        mk("2026-01", "dA", "p1", 100, false),
        mk("2026-01", "dA", "p2", 100, false),
        mk("2026-02", "dA", "p1", 100, false),
        mk("2026-02", "dA", "p2", 100, false),
        mk("2026-02", "dA", "p3", 100, false),
        mk("2026-02", "dB", "p4", 800, false),
        mk("2026-02", "dB", "p5", 100, false),
        mk("2026-02", "dB", "p6", 100, false),
        mk("2026-02", "dC", "p7", 100, true),
        mk("2026-02", "dC", "p8", 100, false),
        mk("2026-02", "dC", "p9", 100, false),
        mk("2026-02", "dD", "p10", 100, false),
        mk("2026-02", "dD", "p11", 100, false),
        mk("2026-02", "dD", "p12", 100, false),
    ];
    let b =
        M1PayrollLiteCalculator::aggregate_with_sticky_fiscal_year(&org, 2026, "2026-02", &rows);
    assert!(b.iter().any(|x| x.direction_id.as_deref() == Some("dD")
        && !x.rolled_up
        && x.total_gross_minor == 300));
    assert!(
        !b.iter()
            .any(|x| matches!(x.direction_id.as_deref(), Some("dA" | "dB" | "dC")))
    );
    assert_eq!(
        b.iter()
            .find(|x| x.direction_id.is_none() && x.rolled_up)
            .map(|x| x.total_gross_minor),
        Some(1_600)
    );
}

#[test]
fn dual_slot_vault_isolation_and_fail_closed_audit_read() -> Result<(), String> {
    let (oa, ob, bik) = (OrgId::generate(), OrgId::generate(), [0x44; 32]);
    let ia = tenant_blind_index(&oa, &bik, BlindIndexFieldKind::Snils11, "112-233-445 95")
        .map_err(|e| e.detail)?;
    let ib = tenant_blind_index(&ob, &bik, BlindIndexFieldKind::Snils11, "112-233-445 95")
        .map_err(|e| e.detail)?;
    assert_ne!(ia, ib);
    let (oct, sct) = encrypt_dual_slot_pii(
        &oa,
        "sub_01J0000000000000000000001",
        &[0x10; 32],
        &[0x20; 32],
        b"{\"p\":1}",
        b"{\"fullName\":\"Secret\"}",
    )
    .map_err(|e| e.detail)?;
    assert!(oct != sct && !String::from_utf8_lossy(&sct).contains("Secret"));

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let uid = "usr_01J0000000000000000000001";
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "ura_01J0000000000000000000001".into(),
            org_id: oa.clone(),
            user_id: uid.into(),
            role_id: PersonaId::HrPayroll.builtin_role_key().into(),
            granted_by: "usr_01J0000000000000000000000".into(),
            grant_reason: "t".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;
    let snap = SubjectSnapshot::compile(
        &reg,
        &oa,
        uid,
        ActorKind::Human,
        false,
        PersonaId::HrPayroll,
        vec!["*".into()],
        BTreeSet::new(),
        1_774_900_000,
    )
    .map_err(|e| e.to_string())?;

    let run = |fail| {
        execute_fail_closed_audited_read(
            MockTx(fail),
            &snap,
            None,
            "hr_pii_vault",
            "hpv_1",
            SensitivityLevel::PiiSubject,
            "rest",
            1_774_900_000_000,
            |_| Ok(("PII".to_owned(), 1)),
        )
    };
    assert!(run(true).is_err());
    assert_eq!(run(false).map_err(|e| e.detail)?, "PII");
    Ok(())
}
