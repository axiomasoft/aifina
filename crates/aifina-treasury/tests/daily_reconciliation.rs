//! Independent settled movement and sealed ledger differences.
#![forbid(unsafe_code)]
use aifina_core::{CurrencyCode, MoneyError, WireMoney};
use aifina_treasury::reconciler::DailyBalanceReconciler;

#[test]
fn movement_and_gl_differences_keep_their_signs_and_currency() -> Result<(), MoneyError> {
    for ccy in [CurrencyCode::RUB, CurrencyCode::EUR] {
        let wire = |n| WireMoney::new(n, ccy);
        for (opening, inflow, outflow, close, gl, movement, ledger, status) in [
            (0, 0, 0, 0, 0, 0, 0, "RECONCILED"),
            (-500, 725, 25, 200, 200, 0, 0, "RECONCILED"),
            (-500, 725, 25, 201, 201, -1, 0, "GAP_DETECTED"),
            (100, 0, 150, -50, -51, 0, 1, "GAP_DETECTED"),
            (100, 0, 150, -60, -40, 10, -20, "GAP_DETECTED"),
        ] {
            let result = DailyBalanceReconciler::reconcile(
                wire(opening),
                wire(inflow),
                wire(outflow),
                wire(close),
                wire(gl),
            )?;
            assert_eq!(
                (
                    result.movement_variance,
                    result.gl_variance,
                    result.status()
                ),
                (wire(movement), wire(ledger), status)
            );
        }
        let check =
            |[a, b, c, d, e]: [WireMoney; 5]| DailyBalanceReconciler::reconcile(a, b, c, d, e);
        for index in 1..5 {
            let mut args = [wire(0); 5];
            args[index] = WireMoney::new(0, CurrencyCode::USD);
            assert!(matches!(
                check(args),
                Err(MoneyError::CurrencyMismatch { .. })
            ));
        }
        for index in [1, 2] {
            let mut args = [wire(0); 5];
            args[index] = wire(-1);
            assert!(matches!(check(args), Err(MoneyError::AmountOutOfRange(-1))));
        }
        for amounts in [[i64::MAX, 1, 0, 0, 0], [0, 0, 0, 1, i64::MIN]] {
            assert!(matches!(
                check(amounts.map(wire)),
                Err(MoneyError::Overflow)
            ));
        }
    }
    Ok(())
}
