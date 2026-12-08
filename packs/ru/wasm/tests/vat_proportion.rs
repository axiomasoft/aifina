//! Fast pure unit & 1,000-case property tests for Art. 170 p. 4 / 4.1 5% VAT proportion (< 2s).

#![forbid(unsafe_code)]

use aifina_pack_ru_wasm::vat::dispatch_procedure;
use aifina_pack_ru_wasm::vat::separate_5pct_ppm::{
    Account19Item, Account19Pool, Art170BatchSnapshot, Art170CoaProfile, Art170Policy,
    MonthlyShipment, QuarterlyExpensesExVat, QuarterlyShipmentsExVat, evaluate_art170_5pct,
};
use proptest::prelude::*;

fn item(id: &str, pool: Account19Pool, month: u8, os: bool, vat: i64, acc: &str) -> Account19Item {
    Account19Item {
        entry_id: id.into(),
        pool,
        month_in_quarter: month,
        is_os_nma: os,
        vat_minor: vat,
        target_cost_account: acc.into(),
    }
}

fn make_snap(
    period: &str,
    exp: (i64, i64, i64),
    rev: (i64, i64),
    monthly: Vec<MonthlyShipment>,
    items: Vec<Account19Item>,
) -> Art170BatchSnapshot {
    Art170BatchSnapshot {
        period: period.into(),
        deduction_mode: "PROPORTIONAL_CREDIT".into(),
        barrier_ppm: 50_000,
        ppm_scale: 1_000_000,
        share_nano_scale: 1_000_000_000,
        rounding_mode: "HALF_UP".into(),
        coa_profile: Art170CoaProfile {
            vat_payable: "68.02".into(),
            vat_input_overhead: "19.04".into(),
            vat_input_os: "19.01".into(),
            cost_adjustment_default: "26".into(),
        },
        policy: Art170Policy {
            apply_5pct_rule: true,
            overhead_expense_split_by_shipment: false,
            os_monthly_proportion: true,
            allow_zero_expense_base: false,
            allow_zero_revenue_base: false,
        },
        quarterly_expenses_ex_vat: QuarterlyExpensesExVat {
            direct_taxable_minor: exp.0,
            direct_exempt_minor: exp.1,
            general_overhead_minor: exp.2,
        },
        quarterly_shipments_ex_vat: QuarterlyShipmentsExVat {
            taxable_rf_and_art148_minor: rev.0,
            exempt_art149_minor: rev.1,
            monthly_breakdown: monthly,
        },
        account19_items: items,
    }
}

#[test]
fn art170_exact_boundaries_48k_50k_50001_and_half_up_25000001() {
    let cases = [
        (48_000_000, 952_000_000, 48_000, true, 6_600_000, 5_500_000),
        (25_000_000, 475_000_000, 50_000, true, 6_600_000, 5_500_000),
        (25_000_001, 474_999_999, 50_000, false, 5_280_000, 6_820_000),
        (50_001_000, 949_999_000, 50_001, false, 5_280_000, 6_820_000),
    ];
    for (exm, tax, exp_ppm, exp_within, exp_ded, exp_cost) in cases {
        let items = vec![
            item(
                "d1",
                Account19Pool::DirectExempt,
                1,
                false,
                5_500_000,
                "20.01",
            ),
            item(
                "d2",
                Account19Pool::SharedOverhead,
                2,
                false,
                6_600_000,
                "26",
            ),
        ];
        let s = make_snap(
            "2026-Q1",
            (tax, exm, 0),
            (800_000_000, 200_000_000),
            vec![],
            items,
        );
        let r = evaluate_art170_5pct(&s).expect("eval");
        assert_eq!(r.ratio_exempt_ppm, exp_ppm);
        assert_eq!(r.is_within_5pct_barrier, exp_within);
        assert_eq!(r.vat_deducted_minor, exp_ded);
        assert_eq!(r.vat_to_cost_minor, exp_cost);
    }
}

#[test]
fn e2e_08_flow02_golden_vectors_42k_and_80k_ppm() {
    let j42 = r#"{"period":"2026-Q1","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01","cost_adjustment_default":"26"},"policy":{"apply_5pct_rule":true,"overhead_expense_split_by_shipment":false,"os_monthly_proportion":true},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"958000000","direct_exempt_minor":"42000000","general_overhead_minor":"0"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"1600000000","exempt_art149_minor":"400000000","monthly_breakdown":[]},"account19_items":[{"entry_id":"doc_10","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":false,"vat_minor":"6600000","target_cost_account":"26"}]}"#;
    let d42 = dispatch_procedure("ru.vat.art170_5pct", j42).expect("42k");
    assert_eq!((d42[0].tax_minor, d42[1].tax_minor), (6_600_000, 0));

    let j80 = j42
        .replace("\"958000000\"", "\"920000000\"")
        .replace("\"42000000\"", "\"80000000\"")
        .replace("2026-Q1", "2026-Q2");
    let d80 = dispatch_procedure("ru.vat.art170_5pct", &j80).expect("80k");
    assert_eq!((d80[0].tax_minor, d80[1].tax_minor), (5_280_000, 1_320_000));
    assert!(
        d80[1]
            .metadata_json
            .contains("\"deductible_share_nano\":800000000")
    );
    assert!(d80[1].metadata_json.contains("\"ratio_exempt_ppm\":80000"));
    assert!(d80[1].metadata_json.contains("\"nu_synced\":true"));
}

#[test]
fn os_nma_monthly_proportion_policy_toggle_and_missing_base_422() {
    let monthly = vec![
        MonthlyShipment {
            month: 1,
            taxable_minor: 90_000_000,
            exempt_minor: 10_000_000,
        },
        MonthlyShipment {
            month: 2,
            taxable_minor: 50_000_000,
            exempt_minor: 50_000_000,
        },
    ];
    let items = vec![
        item(
            "m1",
            Account19Pool::SharedOverhead,
            1,
            true,
            1_000_000,
            "08.04",
        ),
        item(
            "m3",
            Account19Pool::SharedOverhead,
            3,
            true,
            1_000_000,
            "08.04",
        ),
    ];
    let mut snap = make_snap(
        "2026-Q2",
        (900_000_000, 100_000_000, 0),
        (800_000_000, 200_000_000),
        monthly,
        items,
    );
    let out = evaluate_art170_5pct(&snap).expect("monthly OS");
    assert_eq!(out.item_splits[0].deductible_minor, 900_000);
    assert_eq!(out.item_splits[0].to_cost_minor, 100_000);
    assert_eq!(out.item_splits[1].deductible_minor, 800_000);
    assert_eq!(out.item_splits[1].to_cost_minor, 200_000);

    snap.quarterly_expenses_ex_vat.direct_exempt_minor = 10_000_000;
    snap.policy.apply_5pct_rule = false;
    assert!(
        !evaluate_art170_5pct(&snap)
            .expect("disabled")
            .is_within_5pct_barrier
    );

    snap.quarterly_expenses_ex_vat = QuarterlyExpensesExVat {
        direct_taxable_minor: 0,
        direct_exempt_minor: 0,
        general_overhead_minor: 0,
    };
    assert_eq!(
        evaluate_art170_5pct(&snap).expect_err("zero exp").code,
        "aifina.ledger.vat170_missing_base"
    );

    snap.policy.allow_zero_expense_base = true;
    snap.quarterly_shipments_ex_vat = QuarterlyShipmentsExVat {
        taxable_rf_and_art148_minor: 0,
        exempt_art149_minor: 0,
        monthly_breakdown: vec![],
    };
    assert_eq!(
        evaluate_art170_5pct(&snap).expect_err("zero rev").code,
        "aifina.ledger.vat170_missing_base"
    );

    snap.policy.allow_zero_revenue_base = true;
    let ok = evaluate_art170_5pct(&snap).expect("allowed zero rev");
    assert_eq!(
        (
            ok.ratio_exempt_ppm,
            ok.is_within_5pct_barrier,
            ok.vat_deducted_minor,
            ok.vat_to_cost_minor
        ),
        (0, false, 0, 2_000_000)
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_art170_conservation_and_scale_invariance(
        dt_exp in 1_000_i64..=10_000_000_i64,
        de_exp in 0_i64..=2_000_000_i64,
        k in 2_i64..=1_000_i64,
        rt in 1_000_i64..=50_000_000_i64,
        re in 0_i64..=50_000_000_i64,
        v_dt in 0_i64..=5_000_000_i64,
        v_de in 0_i64..=5_000_000_i64,
        v_sh in 1_i64..=5_000_000_i64,
    ) {
        let items = || vec![
            item("dt", Account19Pool::DirectTaxable, 1, false, v_dt, "41.01"),
            item("de", Account19Pool::DirectExempt, 2, false, v_de, "20.01"),
            item("sh", Account19Pool::SharedOverhead, 3, false, v_sh, "26"),
        ];
        let a = evaluate_art170_5pct(&make_snap("2026-Q2", (dt_exp, de_exp, 0), (rt, re), vec![], items())).expect("a");
        let b = evaluate_art170_5pct(&make_snap("2026-Q2", (dt_exp * k, de_exp * k, 0), (rt, re), vec![], items())).expect("b");
        let c = evaluate_art170_5pct(&make_snap("2026-Q2", (dt_exp, de_exp, 0), (rt + 123_456, re + 789_012), vec![], items())).expect("c");

        for (v, s) in [v_dt, v_de, v_sh].into_iter().zip(&a.item_splits) {
            prop_assert_eq!(s.deductible_minor + s.to_cost_minor, v);
        }
        prop_assert_eq!(a.vat_deducted_minor + a.vat_to_cost_minor, a.pool_19_total_minor);
        prop_assert_eq!((a.item_splits[1].deductible_minor, a.item_splits[1].to_cost_minor), (0, v_de));
        prop_assert_eq!((a.is_within_5pct_barrier, a.ratio_exempt_ppm), (b.is_within_5pct_barrier, b.ratio_exempt_ppm));
        prop_assert_eq!(a.is_within_5pct_barrier, c.is_within_5pct_barrier);
    }
}
