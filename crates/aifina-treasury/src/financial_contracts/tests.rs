use super::*;
use crate::payment_calendar::{
    AccountDay, AccountRestriction, CalendarCell, IntercompanyLeg,
    PaymentCalendarMatrixService as Calendar, TransferPair,
};
use ContractSide::{Borrower, Lender};
use FinancialContractKind::*;
use RoundingMode::*;
use aifina_core::{CurrencyCode, OrgId};
use std::collections::BTreeMap;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SIDES: [(FinancialContractKind, ContractSide); 8] = [
    (TermLoan, Borrower),
    (CreditLine, Borrower),
    (Overdraft, Borrower),
    (LeasingFsbu25, Borrower),
    (DepositCallable, Lender),
    (DepositIrrevocable, Lender),
    (IntercompanyLoan, Borrower),
    (IntercompanyLoan, Lender),
];

fn cash(n: i64) -> Test<Money> {
    Ok(Money::new(n, CurrencyCode::EUR)?)
}

fn id(n: u64) -> Test<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts("sch", 1, 0, n)?)
}

fn terms(
    kind: FinancialContractKind,
    side: ContractSide,
) -> Test<FinancialContractScheduleService> {
    Ok(FinancialContractScheduleService {
        kind,
        side,
        start: BusinessDate::new(2023, 12, 31)?,
        maturity: BusinessDate::new(2024, 3, 31)?,
        opening: cash(1_000_000)?,
        rate_nano: 180_000_000,
        day_basis: 360,
        rounding: HalfEven,
    })
}

#[test]
fn actual_days_on_opening_balances_across_year_and_leap_month() -> Test {
    // February 28, March 1, March 31. Only the locked deposit keeps its full principal.
    let dates = [
        BusinessDate::new(2024, 2, 28)?,
        BusinessDate::new(2024, 3, 1)?,
        BusinessDate::new(2024, 3, 31)?,
    ];
    const EXPECT: [(u16, [i64; 3], [i64; 3]); 3] = [
        (360, [29500, 1000, 11250], [29500, 1000, 15000]),
        (365, [29096, 986, 11096], [29096, 986, 14795]),
        (366, [29016, 984, 11066], [29016, 984, 14754]),
    ];
    for (kind, side) in SIDES {
        let mut contract = terms(kind, side)?;
        for (basis, amortizing, locked) in EXPECT {
            contract.day_basis = basis;
            let (principal, interest) = if kind == DepositIrrevocable {
                ([0, 0, 1_000_000], locked)
            } else {
                ([0, 250_000, 750_000], amortizing)
            };
            let rows = contract.schedule(&[
                (id(1)?, dates[0], cash(0)?),
                (id(2)?, dates[1], cash(principal[1])?),
                (id(3)?, dates[2], cash(principal[2])?),
            ])?;
            assert_eq!(rows.len(), 3);
            let mut opening = 1_000_000_i128;
            for (i, days) in [59, 2, 30].into_iter().enumerate() {
                let numerator = opening
                    .checked_mul(180_000_000)
                    .and_then(|n| n.checked_mul(days))
                    .ok_or("interest overflow")?;
                assert_eq!(
                    div_rounded(numerator, 1_000_000_000 * i128::from(basis), HalfEven)?,
                    i128::from(interest[i])
                );
                opening = opening
                    .checked_sub(i128::from(principal[i]))
                    .ok_or("principal overflow")?;
                let row = &rows[i];
                let gross = principal[i] + interest[i];
                let signed = if side == Borrower { -gross } else { gross };
                assert_eq!(
                    (row.day, row.principal, row.interest, row.movement.cash),
                    (
                        dates[i],
                        cash(principal[i])?,
                        cash(interest[i])?,
                        cash(signed)?
                    ),
                    "{kind:?} {side:?} {basis}"
                );
                assert_eq!(row.movement.id, id(u64::try_from(i)? + 1)?);
                assert_eq!(row.movement.statutory_priority_21, 5);
            }
            assert_eq!(opening, 0);
        }
    }
    Ok(())
}

#[test]
fn installment_rounding_precedes_direction() -> Test {
    for (kind, side) in SIDES {
        let mut contract = terms(kind, side)?;
        contract.maturity = BusinessDate::new(2024, 1, 1)?;
        for (mode, amount, expected) in [
            (HalfUp, 1000, 1),
            (Ceil, 1000, 1),
            (HalfEven, 1000, 0),
            (Floor, 1000, 0),
            (HalfEven, 3000, 2),
            (WholeUnitHalfUp, 98000, 0),
            (WholeUnitHalfUp, 100000, 100),
            (WholeUnitHalfUp, 102000, 100),
        ] {
            contract.rounding = mode;
            contract.opening = cash(amount)?;
            let rows = contract.schedule(&[(id(1)?, contract.maturity, cash(amount)?)])?;
            assert_eq!(rows[0].interest, cash(expected)?);
            let gross = amount + expected;
            assert_eq!(
                rows[0].movement.cash,
                cash(if side == Borrower { -gross } else { gross })?
            );
        }
    }
    Ok(())
}

fn invalid_result<T>(result: Result<T, ProblemDetails>) -> Test {
    let e = result.err().ok_or("invalid input admitted")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    Ok(())
}

#[test]
fn invalid_terms_and_installments_are_rejected_for_each_instrument() -> Test {
    for (kind, side) in SIDES {
        let mut c = terms(kind, side)?;
        let end = c.maturity;
        let first = BusinessDate::new(2024, 2, 29)?;
        let full = [(id(1)?, end, cash(1_000_000)?)];
        invalid_result(c.schedule(&[]))?;
        for day in [c.start, end.checked_add_days(1)?] {
            invalid_result(c.schedule(&[(id(1)?, day, cash(0)?)]))?;
        }
        for (key, day) in [
            (1, first.checked_add_days(1)?),
            (2, first),
            (2, first.checked_add_days(-1)?),
        ] {
            invalid_result(c.schedule(&[(id(1)?, first, cash(0)?), (id(key)?, day, cash(0)?)]))?;
        }
        for value in [
            cash(-1)?,
            cash(1_000_001)?,
            cash(999_999)?,
            Money::new(1_000_000, CurrencyCode::USD)?,
        ] {
            invalid_result(c.schedule(&[(id(1)?, end, value)]))?;
        }
        if kind != IntercompanyLoan {
            c.side = if side == Lender { Borrower } else { Lender };
            invalid_result(c.schedule(&full))?;
            c.side = side;
        }
        c.day_basis = 0;
        invalid_result(c.schedule(&full))?;
        c.day_basis = 360;
        c.rate_nano = -1;
        invalid_result(c.schedule(&full))?;
        c.rate_nano = 0;
        c.opening = cash(0)?;
        invalid_result(c.schedule(&[(id(1)?, end, cash(0)?)]))?;
        c.opening = cash(999_999_999_999_999)?;
        c.rate_nano = i64::MAX;
        c.start = BusinessDate::new(1900, 1, 1)?;
        invalid_result(c.schedule(&[(id(1)?, end, c.opening)]))?;
    }
    Ok(())
}

#[test]
fn redemption_one_day_before_maturity_requires_callable_terms() -> Test {
    let mut c = terms(DepositIrrevocable, Lender)?;
    let early = [(id(1)?, BusinessDate::new(2024, 3, 30)?, cash(1_000_000)?)];
    invalid_result(c.schedule(&early))?;
    c.kind = DepositCallable;
    assert_eq!(c.schedule(&early)?[0].movement.cash, cash(1_045_000)?);
    Ok(())
}

fn cell(org: u64, account: u64) -> Test<CalendarCell> {
    Ok(CalendarCell {
        day: BusinessDate::new(2024, 3, 31)?,
        org_id: OrgId::from_parts(1, 0, org),
        bnk_account_id: PrefixedUlid::from_parts("bnk", 1, 0, account)?,
    })
}

#[test]
fn earmarked_debits_require_matching_contract_and_sort_before_gap_funding() -> Test {
    let contract = |n| PrefixedUlid::from_parts("ctr", 1, 0, n);
    let inputs = |link: Option<PrefixedUlid>, priority| -> Test<_> {
        let mut movements = Vec::new();
        for (key, tier) in [(1, 5), (2, 3), (3, priority), (4, 1), (5, 4)] {
            movements.push(CalendarMovement {
                id: id(key)?,
                statutory_priority_21: tier,
                priority_bucket: 0,
                cash: cash(-10_000_000)?,
                earmarked_contract: link.clone(),
            });
        }
        Ok(BTreeMap::from([
            (
                cell(1, 1)?,
                AccountDay {
                    opening: cash(10_000_000)?,
                    restriction: AccountRestriction::Earmarked(contract(1)?),
                    movements,
                },
            ),
            (
                cell(1, 2)?,
                AccountDay {
                    opening: cash(200_000_000)?,
                    restriction: AccountRestriction::Operating,
                    movements: vec![],
                },
            ),
        ]))
    };
    for link in [None, Some(contract(2)?)] {
        let e = Calendar::project(inputs(link, 2)?)
            .err()
            .ok_or("unlinked debit")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.treasury.earmarked_igk_violation")
        );
    }
    for priority in [0, 6] {
        invalid_result(Calendar::project(inputs(Some(contract(1)?), priority)?))?;
    }
    let result = Calendar::project(inputs(Some(contract(1)?), 2)?)?;
    let dest = cell(1, 1)?;
    let source = cell(1, 2)?;
    let ids: Vec<_> = result.cells[&dest]
        .movements
        .iter()
        .map(|m| &m.id)
        .collect();
    assert_eq!(ids, [&id(4)?, &id(3)?, &id(2)?, &id(5)?, &id(1)?]);
    assert_eq!(result.closing[&dest], cash(-40_000_000)?);
    assert_eq!(result.closing[&source], cash(200_000_000)?);
    assert_eq!(result.local_account_gaps[&dest], cash(40_000_000)?);
    assert_eq!(result.transfers.len(), 1);
    let pair = &result.transfers[0];
    assert_eq!((&pair.source, &pair.destination), (&source, &dest));
    assert_eq!(
        (pair.debit_cash, pair.credit_cash),
        (cash(-40_000_000)?, cash(40_000_000)?)
    );
    assert_eq!(TransferPair::CLEARING_ACCOUNT, "57.01");
    Ok(())
}

#[test]
fn reciprocal_scheduled_legs_eliminate_once_and_only_at_exact_value() -> Test {
    let leg = |side, org, other, ledger: &str| -> Test<IntercompanyLeg> {
        let c = terms(IntercompanyLoan, side)?;
        let rows = c.schedule(&[(id(org)?, c.maturity, cash(1_000_000)?)])?;
        Ok(IntercompanyLeg {
            cell: cell(org, org)?,
            other_org: OrgId::from_parts(1, 0, other),
            contract: PrefixedUlid::from_parts("ctr", 1, 0, 1)?,
            ledger_account: ledger.into(),
            cash: rows[0].movement.cash,
        })
    };
    let mut legs = [
        leg(Lender, 1, 2, "58.03")?,
        leg(Borrower, 2, 1, "66.03")?,
        leg(Lender, 1, 2, "58.03")?,
    ];
    assert_eq!(
        (legs[0].cash, legs[1].cash),
        (cash(1_045_500)?, cash(-1_045_500)?)
    );
    assert!(Calendar::eliminate_vgo(&legs[..2]).is_empty());
    let remaining = Calendar::eliminate_vgo(&legs);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].cash, cash(1_045_500)?);
    legs[1].cash = cash(-1_045_499)?;
    assert_eq!(Calendar::eliminate_vgo(&legs).len(), 3);
    legs[1].cash = cash(-1_045_500)?;
    legs[1].contract = PrefixedUlid::from_parts("ctr", 1, 0, 2)?;
    assert_eq!(Calendar::eliminate_vgo(&legs).len(), 3);
    Ok(())
}
