use super::*;
#[path = "../../../../../crates/aifina-rs/crates/aifina-testkit/fixtures/payroll/earnings.rs"]
mod fixture;
use aifina_core::BusinessDate;
#[test]
fn northern_leave_and_severance() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let source = PrefixedUlid::generate("doc")?;
    let date = BusinessDate::parse("2026-01-01")?;
    let period = DateRange::new(date, date.checked_add_days(13)?)?;
    let data = include_str!("../../../../../packs/ru/release/payroll_components.json");
    let catalog = serde_json::from_str(data).map_err(invalid)?;
    let year = WorkingYear {
        start: date,
        exclusions: (0, 0),
        annual_days: 28,
        credited_milli: 0,
        balances: (14000, 0),
        settlement: None,
    };
    fixture::with_snapshot(&source, period, Event::Vacation(14, year), |snapshot| {
        let plan = calculate(snapshot, &catalog, [7; 32])?;
        let amount = |n| Money::new(n, snapshot.currency);
        assert_eq!(plan.amounts, (amount(511945)?, amount(7167230)?));
        let expected = [("2012", 4778153, 14000), ("2006", 2389077, 0)];
        assert_eq!(plan.rows.len(), expected.len());
        for (row, want) in plan.rows.iter().zip(expected) {
            assert_eq!(row.pit_income_code, want.0);
            assert_eq!((row.amount_minor, row.worked_days_milli), (want.1, want.2));
            assert_eq!(row.posted_entry_id.as_ref(), Some(snapshot.source.1));
        }
        assert_eq!(plan.leave.expect("leave movement").used_milli, 14000);
        snapshot.event = Event::Severance(21, 247);
        let plan = calculate(snapshot, &catalog, [7; 32])?;
        assert_eq!(plan.amounts, (amount(500000)?, amount(10291667)?));
        Ok(())
    })
}
