//! Civil-date and lock-epoch invariants.
use aifina_core::{BusinessDate, canonicalize_jcs_string};
use aifina_ledger::domain::{
    periods::{
        five_date_vector::{FiveDateVector, quarter},
        period_lock_state_machine::{PeriodLockStateMachine, PeriodTransition},
    },
    settlement::{PeriodLockState, VatSheetKind},
};
use proptest::prelude::*;

#[test]
fn quarter_boundaries_match_fixed_wire_bytes() {
    for (date, period, month) in [
        ("2026-03-31", "2026-Q1", "2026-03"),
        ("2026-04-01", "2026-Q2", "2026-04"),
        ("2026-04-25", "2026-Q2", "2026-04"),
    ] {
        let day = BusinessDate::parse(date).expect("date");
        let v = FiveDateVector {
            economic_date: day,
            doc_signed_on: day,
            edo_received_on: None,
            occurred_on: day,
            tax_period_nu: quarter(day),
            vat_period: quarter(day),
            vat_sheet_kind: VatSheetKind::Main,
        };
        assert_eq!(v.posting_period(), month);
        assert_eq!(
            canonicalize_jcs_string(&v).expect("wire"),
            format!(
                r#"{{"docSignedOn":"{date}","economicDate":"{date}","edoReceivedOn":null,"occurredOn":"{date}","taxPeriodNu":"{period}","vatPeriod":"{period}","vatSheetKind":"main"}}"#
            )
        );
    }
}
#[test]
fn period_guard_conflicts_are_distinct_from_storage_failures() {
    use aifina_ledger::adapters::periods::storage::storage_problem;
    for marker in [
        "ERR_REOPEN_APPROVAL",
        "ERR_PERIOD_EPOCH",
        "ERR_PERIOD_TRANSITION",
    ] {
        let rejection = storage_problem(marker);
        assert_eq!(
            (rejection.status, rejection.code.as_str()),
            (409, "aifina.ledger.invalid_period_transition")
        );
    }
    for message in [
        "disk I/O error",
        "error returned from database: relation ERR_PERIOD_EPOCH does not exist",
    ] {
        let problem = storage_problem(message);
        assert_eq!(
            (problem.status, problem.code.as_str()),
            (500, "aifina.ledger.storage_error")
        );
    }
}

#[test]
fn stored_tax_evidence_faults_are_distinct_from_an_unconfigured_rate()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_ledger::adapters::periods::storage::decode_tax_rate;
    let date = BusinessDate::parse("2026-01-01")?;
    let missing = decode_tax_rate(None, "PROFIT_TAX", date)
        .err()
        .ok_or("missing rate was accepted")?;
    assert_eq!(
        (missing.status, missing.code.as_str()),
        (422, "aifina.ledger.missing_tax_rate")
    );
    let row = (
        "rul_01J00000000000000000000001".into(),
        1,
        5,
        "HALF_UP".into(),
        "damaged".into(),
        "base".into(),
        "2026-01-01".into(),
        None,
    );
    let corrupt = decode_tax_rate(Some(row), "PROFIT_TAX", date)
        .err()
        .ok_or("damaged provenance was accepted")?;
    assert_eq!(
        (corrupt.status, corrupt.code.as_str()),
        (500, "aifina.ledger.storage_error")
    );
    Ok(())
}

proptest! {
    #[test]
    fn epoch_cas_and_annual_seal(epoch in 1..i64::MAX){
        use PeriodLockState as S;
        use PeriodTransition as T;
        let apply=|s,expected,action|PeriodLockStateMachine::transition(s,epoch,expected,action);
        prop_assert_eq!(apply(S::Open,epoch,T::SoftClose).expect("close"),(S::SoftClosed,epoch+1));
        let stale=apply(S::Open,epoch-1,T::SoftClose).expect_err("stale epoch");
        prop_assert_eq!((stale.status,stale.code.as_str()),(409,"aifina.ledger.invalid_period_transition"));
        let quarantined=apply(S::SoftClosed,epoch,T::HardClose{quarantined:true});
        let quarantined=quarantined.expect_err("quarantine blocks close");
        prop_assert_eq!((quarantined.status,quarantined.code.as_str()),(409,"aifina.ledger.period_close_blocked_by_quarantine"));
        let approved=T::Reopen{approved:true,year_sealed:false};
        prop_assert_eq!(apply(S::HardClosed,epoch,approved).expect("reopen"),(S::SoftClosed,epoch+1));
        let sealed=apply(S::BfoApprovedSealed,epoch,T::Reopen{approved:true,year_sealed:false});
        let sealed=sealed.expect_err("annual seal is final");
        prop_assert_eq!((sealed.status,sealed.code.as_str()),(409,"aifina.ledger.sealed_bfo_immutable"));
    }
}
