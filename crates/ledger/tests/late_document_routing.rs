//! Exact statutory vectors, independent tax and book periods, and lineage conservation.
#![cfg(test)]
use aifina_core::{BusinessDate, CurrencyCode, Money, QtyMicro, RationalRate, RoundingMode};
use aifina_ledger::domain::{
    periods::{
        art54_profit_tax_barrier::{Art54ProfitTaxBarrier, TaxTreatment},
        delta_costing_allocator::{DeltaCostingAllocator, LotTransfer},
        late_document_router::{CorrectionOrigin, LateDocumentRouter},
        vat_registration::VatRouting,
    },
    settlement::{PeriodLockState, TaxPeriodLockState, VatSheetKind},
};
fn d(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("date")
}
fn m(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).expect("money")
}
fn rate(n: i64) -> RationalRate {
    RationalRate::new(n, 100).expect("rate")
}
#[test]
fn past_year_expense_and_income_at_each_barrier() {
    let mut policy = Art54ProfitTaxBarrier {
        original_base: m(1),
        current_base: m(1),
        original_rate: rate(20),
        current_rate: rate(25),
        paid_on: d("2025-03-28"),
        claim_years: 3,
        rounding: RoundingMode::HalfUp,
    };
    let original = d("2024-11-18");
    let detected = d("2026-05-18");
    let expense = m(10_000_000);
    let amended = TaxTreatment::Amended {
        base: m(-10_000_000),
        tax: m(-2_000_000),
    };
    let evaluate = |policy: &Art54ProfitTaxBarrier, date, amount| {
        policy
            .evaluate_past_year_expense(amount, original, date)
            .expect("assessment")
    };
    assert_eq!(evaluate(&policy, detected, expense), amended);
    assert_eq!(
        evaluate(&policy, detected, m(-expense.minor)),
        TaxTreatment::Amended {
            base: expense,
            tax: m(2_000_000)
        }
    );
    policy.current_rate = rate(20);
    assert_eq!(
        evaluate(&policy, d("2028-03-28"), expense),
        TaxTreatment::CurrentExpense(expense)
    );
    assert_eq!(evaluate(&policy, d("2028-03-29"), expense), amended);
    policy.original_base = m(0);
    assert_eq!(evaluate(&policy, detected, expense), amended);
    policy.original_base = m(1);
    policy.current_base = m(0);
    assert_eq!(evaluate(&policy, detected, expense), amended);
    policy.original_rate = rate(25);
    policy.current_rate = rate(25);
    policy.current_base = m(1);
    assert_eq!(
        policy
            .evaluate_past_year_expense(expense, d("2025-11-18"), detected)
            .expect("assessment"),
        TaxTreatment::CurrentExpense(expense)
    );
}
#[test]
fn statutory_materiality_threshold_is_inclusive() {
    for (simplified, amount, origin, year) in [
        (false, 9_999_999, CorrectionOrigin::ProfitAndLoss, None),
        (true, 10_000_000, CorrectionOrigin::ProfitAndLoss, None),
        (false, 10_000_000, CorrectionOrigin::Equity, Some(2024)),
    ] {
        let policy = LateDocumentRouter {
            materiality: m(10_000_000),
            simplified,
        };
        let result = policy
            .primary(
                m(amount),
                d("2024-11-18"),
                d("2026-05-18"),
                PeriodLockState::BfoApprovedSealed,
            )
            .expect("route");
        assert_eq!((result.origin, result.restatement_year), (origin, year));
    }
}
fn invoice() -> VatRouting {
    VatRouting {
        shipment: d("2026-02-01"),
        accepted: d("2026-02-01"),
        received: Some(d("2026-05-18")),
        registration: d("2026-05-18"),
        original_state: TaxPeriodLockState::FiledLocked,
        receipt_cutoff_day: 25,
        deduction_years: 3,
    }
}
#[test]
fn invoice_correction_is_independent_of_book_close() {
    use PeriodLockState::{HardClosed, Open};
    for (book, day) in [(Open, "2026-02-01"), (HardClosed, "2026-05-18")] {
        let mut v = invoice();
        let route = LateDocumentRouter {
            materiality: m(1),
            simplified: false,
        }
        .primary(m(500_000), v.shipment, v.registration, book)
        .expect("route");
        assert_eq!(route.occurred_on, d(day));
        use VatSheetKind::{AdditionalSheet, Main};
        for (state, original_sheet) in [
            (TaxPeriodLockState::Open, Main),
            (TaxPeriodLockState::FiledLocked, AdditionalSheet),
        ] {
            v.original_state = state;
            for buyer in [false, true] {
                let [cancel, replace] = v
                    .correct(m(500_000), m(1_100_000), buyer)
                    .expect("registrations");
                let filed = state == TaxPeriodLockState::FiledLocked;
                assert_eq!(
                    (cancel.period.as_str(), cancel.sheet, cancel.amount),
                    ("2026-Q1", original_sheet, m(-500_000))
                );
                assert_eq!(
                    replace.period,
                    if buyer && filed { "2026-Q2" } else { "2026-Q1" }
                );
                assert_eq!(replace.sheet, if buyer { Main } else { original_sheet });
                assert_eq!(replace.amount, m(1_100_000));
            }
        }
    }
}
#[test]
fn agreed_change_and_deduction_windows() {
    let mut v = invoice();
    v.shipment = d("2025-12-18");
    assert!(v.agreed_change(m(-10), v.registration, None).is_err());
    let row = v
        .agreed_change(m(-10), v.registration, Some(v.registration))
        .expect("authorized change");
    assert_eq!(
        (row.period.as_str(), row.sheet, row.tax_point_date_override),
        ("2026-Q2", VatSheetKind::Main, Some(v.shipment))
    );
    v = invoice();
    v.original_state = TaxPeriodLockState::Open;
    for (day, target) in [("2026-04-25", "2026-Q1"), ("2026-04-26", "2026-Q2")] {
        v.received = Some(d(day));
        assert_eq!(v.primary(m(100), true).expect("deduction").period, target);
    }
    v.received = None;
    assert!(v.primary(m(100), true).is_err());
    v.received = Some(d("2029-02-01"));
    v.registration = d("2029-02-01");
    assert!(v.primary(m(100), true).is_ok());
    v.registration = d("2029-02-02");
    assert!(v.primary(m(100), true).is_err());
}
#[test]
fn freight_follows_entire_lot_without_reposting() {
    let edge = |from, to, q| LotTransfer {
        from,
        to,
        quantity: QtyMicro(q),
    };
    let edges = [
        edge("lot", "warehouse", 500),
        edge("lot", "shipped", 500),
        edge("shipped", "sold", 200),
    ];
    let sinks = [
        ("warehouse", QtyMicro(500)),
        ("shipped", QtyMicro(300)),
        ("sold", QtyMicro(200)),
    ];
    let allocate = |edges: &[LotTransfer<'_>], sinks: &[(&str, QtyMicro)]| {
        DeltaCostingAllocator::allocate("lot", QtyMicro(1000), m(50_000_000), edges, sinks)
    };
    let result = allocate(&edges, &sinks).expect("complete lineage");
    assert_eq!(
        (result["warehouse"], result["shipped"], result["sold"]),
        (m(25_000_000), m(15_000_000), m(10_000_000))
    );
    assert!(allocate(&edges, &sinks[..2]).is_err());
    let cycle = [
        edge("lot", "warehouse", 1000),
        edge("warehouse", "shipped", 1000),
        edge("shipped", "warehouse", 1000),
    ];
    assert!(allocate(&cycle, &[("warehouse", QtyMicro(1000))]).is_err());
}
