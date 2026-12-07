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
proptest! {
    #[test]
    fn epoch_cas_and_annual_seal(epoch in 1..i64::MAX){
        use PeriodLockState as S;
        use PeriodTransition as T;
        let apply=|s,expected,action|PeriodLockStateMachine::transition(s,epoch,expected,action);
        prop_assert_eq!(apply(S::Open,epoch,T::SoftClose).expect("close"),(S::SoftClosed,epoch+1));
        prop_assert!(apply(S::Open,epoch-1,T::SoftClose).is_err());
        let quarantined=apply(S::SoftClosed,epoch,T::HardClose{quarantined:true});
        prop_assert!(quarantined.is_err());
        let approved=T::Reopen{approved:true,year_sealed:false};
        prop_assert_eq!(apply(S::HardClosed,epoch,approved).expect("reopen"),(S::SoftClosed,epoch+1));
        let sealed=apply(S::BfoApprovedSealed,epoch,T::Reopen{approved:true,year_sealed:false});
        prop_assert!(sealed.is_err());
    }
}
