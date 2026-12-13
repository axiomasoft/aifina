//! Every durable prefix, including the lost acknowledgement of a pivot.
#![forbid(unsafe_code)]
use aifina_api::copilots::sagas::{
    AccountingSagaOrchestrator, Recovery, SameOrNextOpenPeriod,
    canonical_sagas_s01_s06::canonical_sagas,
};
use aifina_core::BusinessDate;
use aifina_ledger::domain::settlement::PeriodLockState::{
    BfoApprovedSealed, HardClosed, Open, SoftClosed,
};

#[test]
fn recovery_by_committed_prefix() -> Result<(), Box<dyn std::error::Error>> {
    let expected: [(&str, &[&str]); 6] = [
        (
            "S01",
            &["undo[]", "undo[prepare]", "retry print", "complete"],
        ),
        ("S02", &["undo[]", "undo[]", "retry balances", "complete"]),
        (
            "S03",
            &["undo[]", "undo[prepare]", "undo[prepare]", "complete"],
        ),
        ("S04", &["undo[]", "undo[]", "retry reconcile", "complete"]),
        ("S05", &["undo[]", "undo[]", "complete"]),
        (
            "S06",
            &[
                "undo[]",
                "undo[reserve]",
                "undo[prepare,reserve]",
                "retry print",
                "complete",
            ],
        ),
    ];
    for (spec, (code, prefixes)) in canonical_sagas().iter().zip(expected) {
        let planner = AccountingSagaOrchestrator::prepare(spec)?;
        assert_eq!(spec.scenario_code, code);
        assert_eq!(spec.steps.len() + 1, prefixes.len());
        for (n, want) in prefixes.iter().enumerate() {
            let got = match planner.on_failure(n)? {
                Recovery::Complete => "complete".to_owned(),
                Recovery::Retry(step) => format!("retry {}", step.step_id),
                Recovery::Compensate(steps) => format!(
                    "undo[{}]",
                    steps
                        .iter()
                        .map(|s| s.step_id.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                ),
            };
            assert_eq!(got, *want, "{code} at {n}");
        }
        let err = planner
            .on_failure(prefixes.len())
            .err()
            .ok_or("accepted prefix overflow")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (400, "aifina.validation.invalid_payload")
        );
    }
    Ok(())
}

#[test]
fn rewind_requires_an_open_calendar() -> Result<(), Box<dyn std::error::Error>> {
    let before = BusinessDate::parse("2026-02-28")?;
    let day = BusinessDate::parse("2026-03-15")?;
    let next = BusinessDate::parse("2026-04-01")?;
    let later = BusinessDate::parse("2026-05-01")?;
    for (state, want) in [
        (Open, day),
        (SoftClosed, next),
        (HardClosed, next),
        (BfoApprovedSealed, next),
    ] {
        assert_eq!(
            SameOrNextOpenPeriod::route(
                day,
                [(later, Open), (before, Open), (next, Open), (day, state)]
            ),
            Some(want)
        );
    }
    assert_eq!(
        SameOrNextOpenPeriod::route(day, [(before, Open), (next, SoftClosed)]),
        None
    );
    assert_eq!(SameOrNextOpenPeriod::route(day, []), None);
    Ok(())
}
