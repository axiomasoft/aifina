//! Shared verified contract and twelve full economic months for payroll and pack smoke tests.
use super::{EarningsMonth, EarningsPart, Event, Snapshot};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, JournalEntryId, Money, PrefixedUlid, RationalRate,
};
pub(super) fn with_snapshot<T>(
    source: &PrefixedUlid,
    period: DateRange,
    event: Event,
    run: impl FnOnce(&mut Snapshot<'_>) -> T,
) -> T {
    let id = |prefix| PrefixedUlid::generate(prefix).expect("id");
    let employment=serde_json::from_value(serde_json::json!({"id":id("emp"),"personId":id("pty"),"directionId":id("dir"),"employmentKind":"PRIMARY_TD","fteFractionBps":10000,"rkStatutoryBps":10000,"snStatutoryBps":0,"isExecutiveSecret":false,"hiredOn":"2012-01-01"})).expect("contract");
    let c = CurrencyCode::RUB;
    let amount = |n| Money::new(n, c).expect("amount");
    let unit = RationalRate::new(1, 1).expect("unit rate");
    let part = EarningsPart {
        amounts: (amount(15000000), amount(5000000)),
        index: unit,
        earned: unit,
        bonus_period: None,
    };
    let months = (1..=12)
        .map(|m| {
            let start = BusinessDate::new(2025, m, 1).expect("calendar");
            EarningsMonth {
                start,
                calendar_days: start.inner().days_in_month() as u8,
                working_units: 30,
                parts: vec![part.clone()],
            }
        })
        .collect::<Vec<_>>();
    run(&mut Snapshot {
        source: (source, &JournalEntryId::generate()),
        employment: &employment,
        period,
        currency: c,
        months: &months,
        event,
        reserve: None,
    })
}
