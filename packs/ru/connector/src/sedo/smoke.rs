use super::{Message, Phase, transition};
use aifina_config_payroll::application::earnings::{Event, Snapshot};
use aifina_core::{BusinessDate, PrefixedUlid};
#[path = "../../../../../crates/aifina-rs/crates/aifina-testkit/fixtures/payroll/earnings.rs"]
mod fixture;
use crate::release_candidate::prepare_release;
use aifina_config_payroll::application::earnings::{EarningsMonth, EarningsPart, SickCase};
use aifina_core::{CurrencyCode, DateRange, Money};
#[test]
fn closed_case_calculates_employer_days() -> Result<(), Box<dyn std::error::Error>> {
    let (_, pack) = prepare_release("2026.10.0", vec![])?.parse()?;
    let rule = &pack.catalog_attrs["employer_benefits"]["2026"];
    let c = CurrencyCode::RUB;
    let amount = |n| Money::new(n, c);
    for (key, n) in [("cap_y2", 222500000), ("cap_y1", 275900000)] {
        assert_eq!(serde_json::from_str::<Money>(&rule[key])?, amount(n)?);
    }
    let id = PrefixedUlid::generate("eln")?;
    let date = BusinessDate::parse("2026-01-09")?;
    let apply = |s, m| transition(&id, s, m, ([1; 32], None), date);
    let open = apply(None, Message::Certificate(Phase::Open))?;
    let closed = apply(open.state, Message::Certificate(Phase::Certified))?;
    let period = DateRange::new(date, date.checked_add_days(4)?)?;
    for (cause, expense) in [("01", 2048220), ("09", 0)] {
        let case = SickCase {
            cause: cause.into(),
            years: [amount(222500001)?, amount(275900000)?],
            tenure_months: 96,
            prior_days: 0,
        };
        let plan = fixture::with_snapshot(&id, period, Event::Sickness(case), |s| {
            closed.employer_plan(s, &pack.catalog_attrs, [8; 32])
        })?
        .ok_or("missing benefit")?;
        assert_eq!(plan.amounts, (amount(682740)?, amount(expense)?));
        assert_eq!(plan.contribution_bases, (amount(0)?, amount(0)?));
    }
    Ok(())
}
