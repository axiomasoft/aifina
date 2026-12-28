use super::*;
use crate::{adapters::PayrollHandler, application::hr::HrVaultKeys};
use aifina_ports::ports::payroll::{PayCalcRegisterRecord, PayrollCommandHandler, adjustment::*};

fn id(prefix: &str) -> PrefixedUlid {
    PrefixedUlid::generate(prefix).expect("fixture id")
}
fn rub(major: i64) -> Money {
    Money::new(major * 100, CurrencyCode::RUB).expect("fixture money")
}
const MAIN: &str = "RES_MAIN_5STEP";
const REGIONAL: &str = "RES_RKSN_2STEP";
fn catalog() -> CatalogAttributes {
    const DATA: &str = include_str!("../../../../packs/ru/release/payroll_components.json");
    serde_json::from_str(DATA).expect("release catalog")
}
fn employment() -> HrEmploymentRecord {
    serde_json::from_value(serde_json::json!({
        "id":id("emp"),"personId":id("pty"),"directionId":id("dir"),"employmentKind":"PRIMARY_TD",
        "fteFractionBps":10000,"rkStatutoryBps":11000,"snStatutoryBps":0,"isExecutiveSecret":false,"hiredOn":"2026-01-01"
    })).expect("fixture employment")
}
fn plan(
    operation: Adjustment<'_>,
    employment: &HrEmploymentRecord,
    attrs: &CatalogAttributes,
) -> Result<AdjustmentEffects, ProblemDetails> {
    let org = OrgId::generate();
    let handler = PayrollHandler::new(HrVaultKeys::derive_from_host_secret(&[1; 32]));
    let plan = handler.plan_adjustment(&AdjustmentSnapshot {
        org: &org,
        employment,
        active_policy: (&org, [7; 32], attrs),
        operation,
    })?;
    assert_eq!(plan.pack_sha256, [7; 32]);
    Ok(plan.effects)
}

#[test]
fn late_absence_displaces_salary_once() -> Result<(), Box<dyn std::error::Error>> {
    let employment = employment();
    let source = id("rev");
    let first = BusinessDate::parse("2026-06-01")?;
    let schedule: Vec<_> = (0..20)
        .map(|d| (first.checked_add_days(d).expect("day"), 540..1020))
        .collect();
    let mut events = Vec::new();
    for (kind, shifts) in [("work", 20), ("vacation", 3), ("sickness", 3)] {
        let source = id("doc");
        for shift in &schedule[..shifts] {
            events.push(TimeEvent {
                source: source.clone(),
                kind: kind.into(),
                shift: shift.clone(),
            });
        }
    }
    events.push(events[2].clone());
    let salary_row: PayCalcRegisterRecord = serde_json::from_value(serde_json::json!({
        "id":id("pcr"),"personId":employment.person_id,"employmentId":employment.id,"inPeriodMonth":"2026-06","forPeriodMonth":"2026-06",
        "forStartDate":first,"forEndDate":schedule[19].0,"componentClass":"TIME_BASED","componentCode":"SALARY",
        "priorityBand":10,"pitIncomeCode":"2000","pitBaseGroup":MAIN,"isRetroDelta":false,"isSuperseded":false,
        "workedDaysMilli":20000,"amountMinor":rub(100000).minor,"isSensitiveEntry":true
    }))?;
    let mut history = vec![(CurrencyCode::RUB, salary_row.clone())];
    let rk = RationalRate::new(employment.rk_statutory_bps, 10_000)?;
    let supplements = BTreeMap::from([
        ("RK_STAT".into(), rk),
        ("LOCAL".into(), RationalRate::new(1, 20)?),
    ]);
    let attrs = catalog();
    let calculate = |history: &[_], events: &[_]| {
        let revision = Revision {
            revision: (&source, "2026-07", "2026-06"),
            district: None,
            salary: rub(100000),
            schedule: &schedule,
            events,
            supplements: &supplements,
            history,
        };
        plan(Adjustment::Retro(revision), &employment, &attrs)
    };
    let AdjustmentEffects::Retro { deltas, owners, .. } = calculate(&history, &events)? else {
        return Err("expected revision".into());
    };
    assert_eq!(owners.len(), 20);
    for (owner, leave) in &owners[..3] {
        assert_eq!((owner.kind.as_str(), leave.len()), ("sickness", 1));
    }
    assert_eq!(deltas.len(), 3);
    for delta in deltas {
        match delta.component.as_str() {
            "SALARY" => {
                assert_eq!((delta.amount, delta.worked_milli), (rub(-15000), -3000));
                assert_eq!(delta.predecessor.as_ref(), Some(&salary_row.id));
            }
            "LOCAL" => assert_eq!((delta.amount, delta.group.as_str()), (rub(4250), MAIN)),
            "RK_STAT" => assert_eq!((delta.amount, delta.group.as_str()), (rub(8500), REGIONAL)),
            _ => return Err("unexpected component".into()),
        }
        let mut row = salary_row.clone();
        row.id = id("pcr");
        row.component_code = delta.component;
        row.pit_base_group = delta.group;
        row.amount_minor = delta.amount.minor;
        row.worked_days_milli = delta.worked_milli;
        row.in_period_month = "2026-07".into();
        row.is_retro_delta = true;
        row.displaces_entry_id = delta.predecessor;
        history.push((CurrencyCode::RUB, row));
    }
    assert!(
        matches!(calculate(&history,&events)?, AdjustmentEffects::Retro{deltas,..} if deltas.is_empty())
    );
    let mut conflicting = events.last().expect("work event").clone();
    conflicting.kind = "maternity".into();
    events.push(conflicting);
    assert!(matches!(calculate(&history,&events), Err(e) if e.status == 409));
    Ok(())
}

#[test]
fn tranche_limits_and_signed_groups() -> Result<(), Box<dyn std::error::Error>> {
    let employment = employment();
    let debt = id("doc");
    let date = BusinessDate::parse("2026-07-15")?;
    let bases = [
        (MAIN.into(), rub(40000)),
        (MAIN.into(), rub(-50000)),
        (REGIONAL.into(), rub(20000)),
    ];
    let consent = OffsetAuthority {
        kind: "VOLUNTARY_OFFSET".into(),
        subject: (employment.person_id.clone(), debt.clone()),
        dates: date..=date,
        remaining: rub(3000),
    };
    let mut attrs = catalog();
    let payment = |authority| {
        Adjustment::Tranche(Payment {
            date,
            actual: rub(5000),
            planned_minor: rub(20000).minor,
            prior_paid_minor: 0,
            bases: &bases,
            paid_and_accrued: (rub(13000).minor, rub(10000).minor),
            debt: (&debt, rub(3000).minor),
            withholding: ("exceptional", 0),
            prior_offset_minor: 0,
            authority,
        })
    };
    for (authority, taken) in [(None, 0), (Some(&consent), 1000)] {
        let AdjustmentEffects::Tranche {
            cash_bases,
            carry,
            net,
            offset,
            balance,
        } = plan(payment(authority), &employment, &attrs)?
        else {
            return Err("expected tranche".into());
        };
        assert_eq!(cash_bases[MAIN], rub(0));
        assert_eq!(cash_bases[REGIONAL], rub(5000));
        assert_eq!(carry[&format!("pit.carry_neg::{MAIN}")], rub(-10000));
        assert_eq!((net, offset), (rub(5000 - taken), rub(taken)));
        let expected = ("70.retro_advance".into(), rub(3000 - taken), rub(-taken));
        assert_eq!(balance, expected);
    }
    attrs.remove("payroll_events");
    assert!(matches!(plan(payment(None),&employment,&attrs),Err(e) if e.status==422));
    Ok(())
}
