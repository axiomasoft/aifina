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
        is_nma: false,
        vat_minor: vat,
        input_vat_account: None,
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
            vat_input_nma: Some("19.02".into()),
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
    use Account19Pool::{DirectExempt, SharedOverhead};
    let cases = [
        (48_000_000, 952_000_000, 48_000, true, 6_600_000, 5_500_000),
        (25_000_000, 475_000_000, 50_000, true, 6_600_000, 5_500_000),
        (25_000_001, 474_999_999, 50_000, false, 5_280_000, 6_820_000),
        (50_001_000, 949_999_000, 50_001, false, 5_280_000, 6_820_000),
    ];
    for (exm, tax, ppm, within, ded, cost) in cases {
        let items = vec![
            item("d1", DirectExempt, 1, false, 5_500_000, "20.01"),
            item("d2", SharedOverhead, 2, false, 6_600_000, "26"),
        ];
        let s = make_snap(
            "2026-Q1",
            (tax, exm, 0),
            (800_000_000, 200_000_000),
            vec![],
            items,
        );
        let r = evaluate_art170_5pct(&s).expect("eval");
        assert!(r.ratio_exempt_ppm == ppm && r.is_within_5pct_barrier == within);
        assert!(r.vat_deducted_minor == ded && r.vat_to_cost_minor == cost);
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
    let meta = &d80[1].metadata_json;
    assert!(meta.contains("\"deductible_share_nano\":800000000"));
    assert!(meta.contains("\"ratio_exempt_ppm\":80000") && meta.contains("\"nu_synced\":true"));
}

#[test]
fn os_nma_monthly_proportion_policy_toggle_and_missing_base_422() {
    use Account19Pool::SharedOverhead;
    let eval = evaluate_art170_5pct;
    let err = |s: &Art170BatchSnapshot| eval(s).expect_err("err").code;
    let m = |month, taxable_minor, exempt_minor| MonthlyShipment {
        month,
        taxable_minor,
        exempt_minor,
    };
    let items = vec![
        item("m1", SharedOverhead, 1, true, 1_000_000, "08.04"),
        item("m3", SharedOverhead, 3, true, 1_000_000, "08.04"),
    ];
    let mb = vec![m(1, 90_000_000, 10_000_000), m(2, 50_000_000, 50_000_000)];
    let mut s = make_snap(
        "2026-Q2",
        (900_000_000, 100_000_000, 0),
        (800_000_000, 200_000_000),
        mb,
        items,
    );
    let o = eval(&s).expect("monthly OS");
    let sp = |i: usize| {
        (
            o.item_splits[i].deductible_minor,
            o.item_splits[i].to_cost_minor,
        )
    };
    assert_eq!((sp(0), sp(1)), ((900_000, 100_000), (800_000, 200_000)));

    s.quarterly_expenses_ex_vat.direct_exempt_minor = 10_000_000;
    s.policy.apply_5pct_rule = false;
    assert!(!eval(&s).expect("disabled").is_within_5pct_barrier);

    s.quarterly_expenses_ex_vat = QuarterlyExpensesExVat {
        direct_taxable_minor: 0,
        direct_exempt_minor: 0,
        general_overhead_minor: 0,
    };
    assert_eq!(err(&s), "aifina.ledger.vat170_missing_base");

    s.policy.allow_zero_expense_base = true;
    s.quarterly_shipments_ex_vat = QuarterlyShipmentsExVat {
        taxable_rf_and_art148_minor: 0,
        exempt_art149_minor: 0,
        monthly_breakdown: vec![],
    };
    assert_eq!(err(&s), "aifina.ledger.vat170_missing_base");

    s.policy.allow_zero_revenue_base = true;
    let ok = eval(&s).expect("allowed zero rev");
    assert!(ok.ratio_exempt_ppm == 0 && !ok.is_within_5pct_barrier);
    assert!(ok.vat_deducted_minor == 0 && ok.vat_to_cost_minor == 2_000_000);
}

#[test]
fn art170_absent_revenue_before_5pct_missing_month_ohr_and_grouped_accounts() {
    use Account19Pool::SharedOverhead;
    let eval = evaluate_art170_5pct;
    let err = |s: &Art170BatchSnapshot| eval(s).expect_err("err").code;

    let sh = vec![item("s1", SharedOverhead, 3, false, 100_000, "26")];
    let mut zrev = make_snap("2026-Q2", (1_000_000, 0, 0), (0, 0), vec![], sh);
    assert_eq!(err(&zrev), "aifina.ledger.vat170_missing_base");
    zrev.policy.allow_zero_revenue_base = true;
    let z = eval(&zrev).expect("zrev cost");
    assert!(
        !z.is_within_5pct_barrier && z.vat_deducted_minor == 0 && z.vat_to_cost_minor == 100_000
    );

    let items_m = vec![
        item("os1", SharedOverhead, 1, true, 1_000_000, "08.04"),
        item("ov3", SharedOverhead, 3, false, 1_000_000, "26"),
    ];
    let mut ma = make_snap(
        "2026-Q2",
        (900_000_000, 100_000_000, 0),
        (800_000_000, 200_000_000),
        vec![],
        items_m,
    );
    assert_eq!(err(&ma), "aifina.ledger.vat170_missing_base");
    ma.policy.allow_zero_revenue_base = true;
    let mo = eval(&ma).expect("m1 cost");
    let msp = |i: usize| {
        (
            mo.item_splits[i].deductible_minor,
            mo.item_splits[i].to_cost_minor,
        )
    };
    assert_eq!((msp(0), msp(1)), ((0, 1_000_000), (800_000, 200_000)));

    let os3 = vec![item("os3", SharedOverhead, 3, true, 1_000_000, "08.04")];
    let ohr = eval(&make_snap(
        "2026-Q2",
        (90, 10, 100),
        (800_000_000, 200_000_000),
        vec![],
        os3,
    ))
    .expect("ohr");
    assert!(ohr.allocated_ohr_exempt_minor == 10 && ohr.ratio_exempt_ppm == 100_000);
    assert_eq!(ohr.item_splits[0].input_vat_account, "19.01");

    let no_def = r#"{"period":"2026-Q2","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01"},"policy":{"apply_5pct_rule":true},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"90","direct_exempt_minor":"10","general_overhead_minor":"100"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"800","exempt_art149_minor":"200","monthly_breakdown":[]},"account19_items":[]}"#;
    assert!(dispatch_procedure("ru.vat.art170_5pct", no_def).is_err());

    let grp = r#"{"period":"2026-Q2","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01","cost_adjustment_default":"26"},"policy":{"apply_5pct_rule":true,"os_monthly_proportion":false},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"90","direct_exempt_minor":"10","general_overhead_minor":"100"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"800","exempt_art149_minor":"200","monthly_breakdown":[]},"account19_items":[{"entry_id":"a1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":true,"vat_minor":"1000000","target_cost_account":"08.04"},{"entry_id":"o1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":false,"vat_minor":"500000","target_cost_account":"26"}]}"#;
    let ds = dispatch_procedure("ru.vat.art170_5pct", grp).expect("grouped");
    assert_eq!(ds.len(), 4);
    assert!(ds[2].gl_account_code.as_deref() == Some("08.04") && ds[2].tax_minor == 200_000);
    assert!(ds[2].metadata_json.contains("\"credit_account\":\"19.01\""));
    assert!(ds[3].gl_account_code.as_deref() == Some("26") && ds[3].tax_minor == 100_000);
    assert!(ds[3].metadata_json.contains("\"credit_account\":\"19.04\""));

    // Distinguish OS (19.01) vs NMA (19.02) when input_vat_account is omitted.
    let mut nma_item = item("nma1", SharedOverhead, 3, true, 1_000_000, "08.05");
    nma_item.is_nma = true;
    let os_item = item("os2", SharedOverhead, 3, true, 1_000_000, "08.04");
    let nma_out = eval(&make_snap(
        "2026-Q2",
        (90, 10, 100),
        (800_000_000, 200_000_000),
        vec![],
        vec![os_item, nma_item],
    ))
    .expect("os vs nma");
    assert_eq!(nma_out.item_splits[0].input_vat_account, "19.01");
    assert_eq!(nma_out.item_splits[1].input_vat_account, "19.02");

    // KND1151001 rollup procedure accepts filing_batch::Batch shape and rejects invalid shapes.
    let batch_jcs = r#"{"boxes":{"RU:VAT:S3:L010:TAX":{"currency":"RUB","minor":"2200000"}},"cells":{"S3":{"L010":{"currency":"RUB","minor":"2200000"}}},"history":[],"rows":[]}"#;
    let knd_deltas = dispatch_procedure("ru.vat.knd1151001_rollup", batch_jcs).expect("knd rollup");
    assert!(knd_deltas.is_empty());
    assert!(dispatch_procedure("ru.vat.knd1151001_rollup", r#"{"bad":1}"#).is_err());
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
