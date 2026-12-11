//! 1,000-case property tests (`PROP-P3.6-01` & `PROP-P3.6-02`) across 5 currencies, 4 unit scales,
//! varying month-end counts, 2..=7 partial payments, carried VAT, and BU/NU convergence.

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
        fx_transit_account_code: "57.21".into(),
        mgmt_fx_gain_account_code: "7110".into(),
        mgmt_fx_loss_account_code: "7210".into(),
        mgmt_fx_transit_account_code: "1050".into(),
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    })
}

const CCYS: [(&str, u8); 5] = [("USD", 2), ("EUR", 2), ("CNY", 2), ("JPY", 0), ("KWD", 3)];
const SCALES: [i64; 4] = [1, 10, 100, 1_000];

fn month_end_date(step: usize) -> Result<BusinessDate, TestCaseError> {
    let year = 2026 + (step / 12);
    let month = (step % 12) + 1;
    let day = match month {
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    BusinessDate::parse(&format!("{year:04}-{month:02}-{day:02}"))
        .map_err(|e| TestCaseError::fail(e.to_string()))
}

fn mid_month_date(step: usize) -> Result<BusinessDate, TestCaseError> {
    let year = 2026 + (step / 12);
    let month = (step % 12) + 1;
    BusinessDate::parse(&format!("{year:04}-{month:02}-15"))
        .map_err(|e| TestCaseError::fail(e.to_string()))
}

fn partition_payments(orig_minor: i64, weights: &[u32]) -> Vec<i64> {
    let n = weights.len();
    let total_w: u128 = weights.iter().map(|&w| u128::from(w)).sum();
    let mut rem = orig_minor;
    let mut out = Vec::with_capacity(n);
    for (idx, &w) in weights.iter().enumerate() {
        let slots_left = i64::try_from(n - idx - 1).unwrap_or(0);
        if slots_left == 0 {
            out.push(rem);
            rem = 0;
        } else {
            let ideal = i64::try_from((i128::from(orig_minor) * i128::from(w)) / (total_w as i128))
                .unwrap_or(1);
            let pay = ideal.clamp(1, rem - slots_left);
            out.push(pay);
            rem -= pay;
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn prop_fx_telescopic_bu_nu_convergence_across_currencies(
        ccy_idx in 0usize..5,
        scale_idx in 0usize..4,
        orig_minor in 7i64..=5_000_000i64,
        vat_bps in 0i64..=2_200i64,
        pay_count in 2usize..=7,
        weights in prop::collection::vec(1u32..=100, 7),
        me_before_pay in prop::collection::vec(0usize..=2, 7),
        rates in prop::collection::vec(1_000_000_000i64..=400_000_000_000i64, 24),
    ) {
        let (code, e_fx) = CCYS[ccy_idx];
        let scale = SCALES[scale_idx];
        let pol = test_policy().map_err(TestCaseError::fail)?;
        let fccy = CurrencyCode::parse(code).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let rub = CurrencyCode::parse("RUB").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mkq = |d: BusinessDate, r: i64| ExchangeQuote {
            rate_ref: "q".into(),
            currency_from: fccy,
            currency_to: rub,
            rate_date: d,
            rate_nano: r,
            unit_scale: scale,
            e_fx,
            e_func: 2,
            source: "CBR".into(),
        };

        let init = FxRateResolver::convert_minor(
            orig_minor,
            e_fx,
            2,
            rates[0],
            scale,
            RoundingMode::HalfUp,
        )
        .map_err(|e| TestCaseError::fail(e.detail))?;
        let orig_vat = (orig_minor * vat_bps) / 10_000;
        let payments = partition_payments(orig_minor, &weights[..pay_count]);
        prop_assert_eq!(payments.len(), pay_count);
        prop_assert_eq!(payments.iter().sum::<i64>(), orig_minor);

        let mut open_f = orig_minor;
        let mut open_bu = init;
        let mut open_nu = init;
        let mut open_vat = orig_vat;
        let mut gl_bal = i128::from(init);
        let mut sum_bu = 0_i128;
        let mut sum_nu = 0_i128;
        let mut rate_cursor = 1usize;
        let mut month_cursor = 0usize;

        for (step, &pay) in payments.iter().enumerate() {
            for _ in 0..me_before_pay[step] {
                let d_me = month_end_date(month_cursor)?;
                let q_me = mkq(d_me, rates[rate_cursor % rates.len()]);
                rate_cursor += 1;
                month_cursor += 1;
                let p_me = MultimodeFxValuation::evaluate_period_end(
                    BookScope::Rsbu,
                    FxRevalMode::MonetaryDeferredTax,
                    Money::new(open_f, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?,
                    open_bu,
                    open_nu,
                    &q_me,
                    d_me,
                    &pol,
                    None,
                    false,
                    RoundingMode::HalfUp,
                )
                .map_err(|e| TestCaseError::fail(e.detail))?;
                prop_assert_eq!(p_me.delta_nu_realized_minor, 0);
                open_bu = p_me.new_bu_base_minor;
                gl_bal += i128::from(p_me.delta_bu_minor);
                sum_bu += i128::from(p_me.delta_bu_minor);
                sum_nu += i128::from(p_me.delta_nu_realized_minor);
                prop_assert!(open_bu >= 0 && open_nu >= 0 && open_vat >= 0);
            }

            let d_pay = mid_month_date(month_cursor + 1)?;
            let q_pay = mkq(d_pay, rates[rate_cursor % rates.len()]);
            rate_cursor += 1;
            month_cursor += 1;

            let open_f_m = Money::new(open_f, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let pay_m = Money::new(pay, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let vat_m = Money::new(open_vat, fccy).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let vat_slice = TelescopicVatAllocator::allocate_vat_slice(
                pay_m,
                open_f_m,
                vat_m,
                RoundingMode::HalfUp,
            )
            .map_err(|e| TestCaseError::fail(e.detail))?;
            let pl = MultimodeFxValuation::evaluate_settlement(
                BookScope::Rsbu,
                FxRevalMode::MonetaryDeferredTax,
                open_f_m,
                pay_m,
                Money::new(open_bu, rub).map_err(|e| TestCaseError::fail(e.to_string()))?,
                Money::new(open_nu, rub).map_err(|e| TestCaseError::fail(e.to_string()))?,
                &q_pay,
                d_pay,
                &pol,
                None,
                None,
                RoundingMode::HalfUp,
            )
            .map_err(|e| TestCaseError::fail(e.detail))?;

            open_f -= pay;
            open_bu = pl.new_bu_base_minor - pl.settled_bu_minor;
            open_nu = pl.new_nu_base_minor - pl.settled_nu_hist_minor;
            open_vat -= vat_slice.minor;
            gl_bal += i128::from(pl.delta_bu_minor) - i128::from(pl.settled_bu_minor);
            sum_bu += i128::from(pl.delta_bu_minor);
            sum_nu += i128::from(pl.delta_nu_realized_minor);
            prop_assert!(open_f >= 0 && open_bu >= 0 && open_nu >= 0 && open_vat >= 0);
        }
        prop_assert_eq!((open_f, open_bu, open_nu, open_vat), (0, 0, 0, 0));
        prop_assert_eq!(gl_bal, 0);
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
