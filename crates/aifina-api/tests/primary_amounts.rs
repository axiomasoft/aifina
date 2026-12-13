//! Independent primary-document arithmetic and receipt boundary oracles.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, CurrencyCode, Money, QtyScaled11, RationalRate, RoundingMode};
use aifina_docs::{
    model::{Amounts, BuyerAcceptCode, PrimaryDocument},
    posting::{CreditMode, PrimaryDocRecorder, ReceiptPolicy, ReceiptVat},
    scaled_qty_price::{calc_net_minor, validate_document},
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use proptest::{prelude::*, test_runner::TestRunner};
use serde_json::Value;

type Check = Result<(), Box<dyn std::error::Error>>;
const UNIT: i128 = 100_000_000_000;

fn document() -> Result<PrimaryDocument, serde_json::Error> {
    let mut v: Value = serde_json::from_str(include_str!(
        "../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    serde_json::from_value(v["document"].take())
}

#[test]
fn scaled_invoices_and_accepted_quantities() -> Check {
    let mut doc = document()?;
    let mut runner = TestRunner::deterministic();
    let cases = (1..=UNIT, 1..=UNIT, 0..=100_i128, 0..6_usize, any::<bool>());
    let rates = [(22, 100), (22, 122), (10, 100), (7, 100), (5, 100), (0, 1)];
    for _ in 0..1000 {
        use proptest::strategy::ValueTree;
        let (q, p, percent, index, negative) = cases
            .new_tree(&mut runner)
            .map_err(|e| e.to_string())?
            .current();
        let qty = if negative { -q } else { q };
        let accepted = qty * percent / 100;
        let (n, d) = rates[index];
        let currency = if index.is_multiple_of(2) {
            CurrencyCode::RUB
        } else {
            CurrencyCode::USD
        };
        // Independent half-up oracle on unsigned operands, then restore sign.
        let expected = |v: i128| -> Result<Amounts, Box<dyn std::error::Error>> {
            let divisor = UNIT * UNIT / 100;
            let net = (v.abs() * p + divisor / 2) / divisor;
            let tax = (net * i128::from(n) + i128::from(d) / 2) / i128::from(d);
            let money = |x: i128| {
                Money::new(
                    i64::try_from(x * v.signum()).expect("bounded price"),
                    currency,
                )
            };
            Ok(Amounts {
                net: money(net)?,
                vat: money(tax)?,
                gross: money(net + tax)?,
            })
        };
        let l = &mut doc.lines[0];
        l.qty_scaled_11 = QtyScaled11(qty);
        l.accepted_qty_scaled_11 = Some(QtyScaled11(accepted));
        l.price_scaled_11 = QtyScaled11(p);
        l.vat_rate = RationalRate::new(n, d)?;
        l.totals = expected(qty)?;
        doc.header.totals = expected(qty)?;
        doc.header.buyer_accept_code = Some(if qty == accepted {
            BuyerAcceptCode::Full
        } else {
            BuyerAcceptCode::Partial
        });
        doc.header.accepted_on = Some(doc.header.economic_date);
        assert_eq!(
            l.amounts_for(QtyScaled11(accepted), currency, 2)?,
            expected(accepted)?
        );
        validate_document(&doc)?;
    }
    Ok(())
}

#[test]
fn signed_rounding_limits_and_currency() -> Check {
    use RoundingMode::*;
    for (mode, positive, negative) in [
        (HalfUp, 3, -3),
        (HalfEven, 2, -2),
        (Floor, 2, -3),
        (Ceil, 3, -2),
        (WholeUnitHalfUp, 0, 0),
    ] {
        for (q, minor) in [(UNIT, positive), (-UNIT, negative)] {
            assert_eq!(
                calc_net_minor(QtyScaled11(q), QtyScaled11(2_500_000_000), mode)?,
                minor
            );
        }
    }
    for (q, p) in [
        (i128::MIN, 0),
        (10_i128.pow(28) - 1, UNIT * 2),
        (UNIT, 10_i128.pow(28) - 1),
    ] {
        assert!(calc_net_minor(QtyScaled11(q), QtyScaled11(p), HalfUp).is_err());
    }
    let mut doc = document()?;
    doc.lines[0].totals.gross.currency = CurrencyCode::USD;
    assert_eq!(
        validate_document(&doc).expect_err("mixed currency").code,
        "aifina.validation.invalid_payload"
    );
    assert!(
        PrimaryDocRecorder::check_cash_limit(
            Money::zero(CurrencyCode::USD),
            Money::zero(CurrencyCode::RUB)
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn partial_acceptance_across_year_and_cutoff() -> Check {
    let mut doc = document()?;
    let date = BusinessDate::parse;
    let h = &mut doc.header;
    h.economic_date = date("2026-12-31")?;
    h.doc_signed_on = h.economic_date;
    h.accepted_on = Some(h.economic_date);
    h.buyer_accept_code = Some(BuyerAcceptCode::Partial);
    let money = |n| Money::new(n, CurrencyCode::RUB);
    h.totals = Amounts {
        net: money(10_000)?,
        vat: money(2_200)?,
        gross: money(12_200)?,
    };
    let line = &mut doc.lines[0];
    line.qty_scaled_11 = QtyScaled11(100 * UNIT);
    line.price_scaled_11 = QtyScaled11(UNIT);
    line.accepted_qty_scaled_11 = Some(QtyScaled11(92 * UNIT));
    line.totals = h.totals;
    let mut policy = ReceiptPolicy {
        registration: date("2027-01-26")?,
        original_state: TaxPeriodLockState::Open,
        receipt_cutoff_day: 25,
        deduction_years: 3,
        credit: CreditMode::FullCredit,
    };
    for (received, period) in [("2027-01-25", "2026-Q4"), ("2027-01-26", "2027-Q1")] {
        doc.header.edo_received_on = Some(date(received)?);
        let receipt = PrimaryDocRecorder::receipt(&doc, &policy)?;
        assert_eq!(receipt.cost, money(9200)?);
        assert!(
            matches!(receipt.vat,ReceiptVat::Deductible(row) if row.period==period && row.amount.minor==2024)
        );
    }
    doc.header.edo_received_on = Some(date("2027-01-25")?);
    policy.original_state = TaxPeriodLockState::FiledLocked;
    let locked = PrimaryDocRecorder::receipt(&doc, &policy)?;
    assert!(matches!(locked.vat,ReceiptVat::Deductible(row) if row.period=="2027-Q1"));
    policy.credit = CreditMode::NoCredit;
    let receipt = PrimaryDocRecorder::receipt(&doc, &policy)?;
    assert_eq!(receipt.cost, money(11224)?);
    assert_eq!(receipt.vat, ReceiptVat::IncludedInCost(money(2024)?));
    Ok(())
}
