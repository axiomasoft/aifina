use super::*;
use aifina_core::scan_json_strict;
use serde::Deserialize;

#[derive(Deserialize)]
struct Vector {
    expected_registers: Registers,
}

#[derive(Deserialize)]
struct Registers {
    schedule: Vec<Expected>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    #[serde(rename = "monthNo")]
    month: usize,
    #[serde(rename = "paymentDate")]
    date: BusinessDate,
    #[serde(rename = "grossPaymentMinor")]
    gross: Money,
    #[serde(rename = "netPaymentMinor")]
    net: Money,
    #[serde(rename = "vat22Minor")]
    vat: Money,
    #[serde(rename = "openingNetLiabilityMinor")]
    opening: Money,
    #[serde(rename = "interestExpense91_02Minor")]
    interest: Money,
    #[serde(rename = "principalReductionMinor")]
    principal: Money,
    #[serde(rename = "closingNetLiabilityMinor")]
    closing: Money,
    #[serde(rename = "closing76_07_1Minor")]
    gross_due: Money,
    #[serde(rename = "closing76_07_5Minor")]
    unearned: Money,
    #[serde(rename = "closing76_07_9Minor")]
    future_vat: Money,
    #[serde(rename = "rouDepreciation02_03Minor")]
    depreciation: Money,
    #[serde(rename = "rouRemainingNbvMinor")]
    carrying: Money,
}

#[test]
fn statutory_monthly_schedule_and_subaccounts() -> Result {
    let raw = include_bytes!(
        "../../../../tools/statutory_harness/vectors/05_fsbu25_lease_fsbu6_28_4/FSBU25-36M-DISCOUNT-001.json"
    );
    scan_json_strict(raw).map_err(|_| AssetError::Invalid("invalid fixture JSON"))?;
    let vector: Vector =
        serde_json::from_slice(raw).map_err(|_| AssetError::Invalid("fixture schema"))?;
    let expected = vector.expected_registers.schedule;
    assert_eq!(expected.len(), 36);

    let mut from = BusinessDate::new(2026, 1, 1)?;
    let terms = LeaseTerms {
        start: from,
        installments: (1..=36)
            .map(|m| {
                let until = BusinessDate::new(2026 + m / 12, (1 + m % 12) as i8, 1)?;
                Ok(invoice(until, 10_000_000, 2_200_000))
            })
            .collect::<Result<_>>()?,
        mode: Discounted,
        timing: Arrears,
        discount: MonthlyNominal(RationalRate::new(18, 100)?),
        rounding: HalfUp,
    };
    let mut lease = recognize(contract(terms)?)?.lease;
    assert_eq!(lease.periods().len(), 36);
    assert_eq!(lease.balances(), balances(276_606_843, 276_606_843));
    assert_eq!(lease.periods()[0].interest, cash(4_149_103));
    assert_eq!(lease.periods()[35].interest, cash(147_779));
    let (mut gross, mut discount, mut vat) =
        (cash(439_200_000), cash(83_393_157), cash(79_200_000));
    let mut rou = cash(276_606_843);
    for (i, e) in expected.iter().enumerate() {
        let until = e.date.checked_add_days(1)?;
        assert_eq!(e.month, i + 1);
        let row = &lease.periods()[i];
        let opening = LeaseBalances {
            rou,
            liability: e.opening,
        };
        let closing = LeaseBalances {
            rou: e.carrying,
            liability: e.closing,
        };
        assert_eq!(
            *row,
            LeasePeriod {
                from,
                payment: Installment {
                    until,
                    net: e.net,
                    vat: e.vat
                },
                opening,
                closing,
                interest: e.interest,
                principal: e.principal,
                depreciation: e.depreciation,
            },
            "month {}",
            e.month
        );
        let invoice = row.payment.net.checked_add(row.payment.vat)?;
        assert_eq!(invoice, e.gross);
        gross = gross.checked_sub(invoice)?;
        discount = discount.checked_sub(row.interest)?;
        vat = vat.checked_sub(row.payment.vat)?;
        assert_eq!(
            (gross, discount, vat),
            (e.gross_due, e.unearned, e.future_vat)
        );
        assert_eq!(gross.checked_sub(discount)?.checked_sub(vat)?, e.closing);
        lease = lease.accrue(accrue(until)?)?.lease;
        assert_eq!(lease.balances(), closing);
        let end = (i + 13).min(36);
        let current = e.closing.checked_sub(expected[end - 1].closing)?;
        assert_eq!(lease.current_principal()?, current);
        check_pair(&lease, opening, closing)?;
        rou = e.carrying;
        from = until;
    }
    assert_eq!((gross, discount, vat), (cash(0), cash(0), cash(0)));
    assert_eq!(lease.balances(), balances(0, 0));
    Ok(())
}
