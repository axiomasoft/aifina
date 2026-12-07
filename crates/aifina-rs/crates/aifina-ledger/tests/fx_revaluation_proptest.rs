//! 1,000-case property tests (`PROP-P3.6-01` & `PROP-P3.6-02`) across 5 currencies & 4 unit scales.

use aifina_core::{BusinessDate, CurrencyCode, Money, RoundingMode};
use aifina_ledger::domain::coa::{BookScope, FxRevalMode};
use aifina_ledger::domain::fx::{
    ExchangeQuote, FxPolicySnapshot, FxRateResolver, MultimodeFxValuation, TaxSystemKind,
};
use aifina_ledger::domain::settlement::TelescopicVatAllocator;
use proptest::prelude::*;

fn test_policy() -> Result<FxPolicySnapshot, String> {
    Ok(FxPolicySnapshot {
        tax_system: TaxSystemKind::Osno,
        tax_deferral_on_monetary_reval: true,
        tax_deferral_end_date: Some(BusinessDate::parse("2029-12-31").map_err(|e| e.to_string())?),
        usn_fx_spread_expense_allowed: false,
        mgmt_reval_enabled: false,
        fx_gain_account_code: "91.01".into(),
        fx_loss_account_code: "91.02".into(),
        oci_equity_account_code: "83.01".into(),
        fx_transit_account_code: "57.02".into(),
        mgmt_fx_gain_account_code: "7110".into(),
        mgmt_fx_loss_account_code: "7210".into(),
        mgmt_fx_transit_account_code: "1050".into(),
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    })
}

const CCYS: [(&str, u8, i64); 5] = [
    ("USD", 2, 1),
    ("EUR", 2, 1),
    ("CNY", 2, 10),
    ("JPY", 0, 100),
    ("KWD", 3, 1_000),
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn prop_fx_telescopic_bu_nu_convergence_across_currencies(
        ccy_idx in 0usize..5,
        orig_minor in 10i64..=5_000_000i64,
        r0 in 1_000_000_000i64..=400_000_000_000i64,
        r1 in 1_000_000_000i64..=400_000_000_000i64,
        r2 in 1_000_000_000i64..=400_000_000_000i64,
        r3 in 1_000_000_000i64..=400_000_000_000i64,
        frac1 in 1u32..=90,
        frac2 in 1u32..=90,
    ) {
        let (code, e_fx, scale) = CCYS[ccy_idx];
        let pol = test_policy().map_err(TestCaseError::fail)?;
        let fccy = CurrencyCode::parse(code).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let rub = CurrencyCode::parse("RUB").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mkq = |d: &str, r: i64| -> Result<ExchangeQuote, TestCaseError> {
            Ok(ExchangeQuote {
                rate_ref: "q".into(), currency_from: fccy, currency_to: rub,
                rate_date: BusinessDate::parse(d).map_err(|e| TestCaseError::fail(e.to_string()))?,
                rate_nano: r, unit_scale: scale, e_fx, e_func: 2, source: "CBR".into(),
            })
        };
        let (q1, q2, q3) = (mkq("2026-03-31", r1)?, mkq("2026-04-10", r2)?, mkq("2026-04-20", r3)?);
        let init = FxRateResolver::convert_minor(orig_minor, e_fx, 2, r0, scale, RoundingMode::HalfUp).map_err(|e| TestCaseError::fail(e.detail))?;
        let (mut open_f, mut open_bu, mut open_nu, mut sum_bu, mut sum_nu) = (orig_minor, init, init, 0_i128, 0_i128);
        let d_me = BusinessDate::parse("2026-03-31").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let p_me = MultimodeFxValuation::evaluate_period_end(
            BookScope::Rsbu, FxRevalMode::MonetaryDeferredTax, Money::new(open_f, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?,
            open_bu, open_nu, &q1, d_me, &pol, None, false, RoundingMode::HalfUp,
        ).map_err(|e| TestCaseError::fail(e.detail))?;
        open_bu = p_me.new_bu_base_minor;
        sum_bu += i128::from(p_me.delta_bu_minor);
        sum_nu += i128::from(p_me.delta_nu_realized_minor);
        prop_assert_eq!(p_me.delta_nu_realized_minor, 0);

        let p1 = ((orig_minor * i64::from(frac1)) / 100).clamp(1, orig_minor);
        let rem1 = orig_minor - p1;
        let p2 = if rem1 > 1 { ((rem1 * i64::from(frac2)) / 100).clamp(1, rem1 - 1) } else { rem1 };
        let p3 = orig_minor - p1 - p2;
        for (pay, q, d_s) in [(p1, &q2, "2026-04-10"), (p2, &q3, "2026-04-20"), (p3, &q3, "2026-04-25")] {
            if pay <= 0 { continue; }
            let d = BusinessDate::parse(d_s).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let pl = MultimodeFxValuation::evaluate_settlement(
                BookScope::Rsbu, FxRevalMode::MonetaryDeferredTax,
                Money::new(open_f, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?,
                Money::new(pay, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?,
                Money::new(open_bu, rub).map_err(|e| TestCaseError::fail(e.to_string()))?,
                Money::new(open_nu, rub).map_err(|e| TestCaseError::fail(e.to_string()))?,
                q, d, &pol, None, None, RoundingMode::HalfUp,
            ).map_err(|e| TestCaseError::fail(e.detail))?;
            open_f -= pay;
            open_bu = pl.new_bu_base_minor - pl.settled_bu_minor;
            open_nu = pl.new_nu_base_minor - pl.settled_nu_hist_minor;
            sum_bu += i128::from(pl.delta_bu_minor);
            sum_nu += i128::from(pl.delta_nu_realized_minor);
            prop_assert!(open_bu >= 0 && open_nu >= 0);
        }
        prop_assert_eq!((open_f, open_bu, open_nu), (0, 0, 0));
        prop_assert_eq!(sum_bu, sum_nu);
    }

    #[test]
    fn prop_hamilton_equal_weight_permutation_invariance(total in 1i64..=1_000_000i64, weight in 1i128..=10_000i128) {
        let rub = CurrencyCode::parse("RUB").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let m = Money::new(total, rub).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let a = TelescopicVatAllocator::allocate_batch_shares(m, &[("oit_a", weight), ("oit_b", weight), ("oit_c", weight)]).map_err(|e| TestCaseError::fail(e.detail))?;
        let b = TelescopicVatAllocator::allocate_batch_shares(m, &[("oit_c", weight), ("oit_a", weight), ("oit_b", weight)]).map_err(|e| TestCaseError::fail(e.detail))?;
        prop_assert_eq!(a, b);
    }
}
