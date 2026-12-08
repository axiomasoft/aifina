//! Fast pure tests and 1,000-case proptests for 2025 <-> 2026 VAT transitions, KKT FFD 1.2,
//! and Art. 161 / 174.2 tax-agent duties (< 2s, no Docker).

#![forbid(unsafe_code)]

use aifina_pack_ru_wasm::math::{RoundingMode, div_rounded_i128};
use aifina_pack_ru_wasm::vat::dispatch_procedure;
use aifina_pack_ru_wasm::vat::fiscal_reconciler::evaluate_fiscal_reconcile;
use aifina_pack_ru_wasm::vat::tax_agent_161::evaluate_tax_agent;
use aifina_pack_ru_wasm::vat::transition_2025_2026::evaluate_transition;
use proptest::prelude::*;

const COA: &str = r#"{"vat_payable":"68.02","vat_advance_received":"76.АВ","vat_tax_agent_clearing":"76.НА","vat_tax_agent_payable":"68.32"}"#;
const KKT: &str = r#"[{"code":1,"vat_rate_code":"20"},{"code":2,"vat_rate_code":"10"},{"code":3,"vat_rate_code":"20/120"},{"code":4,"vat_rate_code":"10/110"},{"code":5,"vat_rate_code":"0"},{"code":6,"vat_rate_code":"WITHOUT_VAT"},{"code":7,"vat_rate_code":"5"},{"code":8,"vat_rate_code":"7"},{"code":9,"vat_rate_code":"5/105"},{"code":10,"vat_rate_code":"7/107"},{"code":11,"vat_rate_code":"22"},{"code":12,"vat_rate_code":"22/122"}]"#;

#[test]
fn transition_all_4_cases_match_flow02_kopeck_golden_vectors() {
    // Case 1: Advance 2025 + 2% topup KSF closes 76.AV to 0
    let s1 = format!(
        r#"{{"scenario":"ADVANCE_WITH_RATE_TOPUP","orig_advance_gross_minor":"12000000","orig_advance_vat_minor":"2000000","topup_tax_minor":"200000","orig_advance_sf_no":"А-2025-15","orig_advance_sf_date":"2025-12-15","topup_ksf_no":"КСФ-2026-01","topup_ksf_date":"2026-01-14","kvo_advance":"02","kvo_shipment":"01","kvo_advance_deduction":"22","coa_profile":{COA}}}"#
    );
    let c1 = evaluate_transition(&s1).expect("case 1");
    assert_eq!(
        (
            c1.shipment_vat_minor,
            c1.nu_revenue_minor,
            c1.advance_deduction_minor,
            c1.budget_topup_minor,
            c1.residual_advance_vat_minor
        ),
        (2_200_000, 10_000_000, 2_200_000, 0, 0)
    );
    assert_eq!(c1.line_5b_refs.len(), 2);
    assert_eq!(
        (
            c1.deltas.len(),
            c1.deltas[0].tax_minor,
            c1.deltas[2].tax_minor
        ),
        (3, 200_000, 2_200_000)
    );

    // Case 2: Fixed price no topup (22/122 -> 2_163_934, NU 9_836_066, deduction 2_000_000, topup 163_934)
    let s2 = format!(
        r#"{{"scenario":"ADVANCE_FIXED_PRICE_NO_TOPUP","shipment_gross_minor":"12000000","open_advance_vat_minor":"2000000","new_calc_rate_num":22,"new_calc_rate_den":122,"rounding_mode":"HALF_UP","orig_advance_sf_no":"А-2025-15","orig_advance_sf_date":"2025-12-15","kvo_shipment":"01","kvo_advance_deduction":"22","coa_profile":{COA}}}"#
    );
    let c2 = evaluate_transition(&s2).expect("case 2");
    assert_eq!(
        (
            c2.shipment_vat_minor,
            c2.nu_revenue_minor,
            c2.advance_deduction_minor,
            c2.budget_topup_minor,
            c2.residual_advance_vat_minor
        ),
        (2_163_934, 9_836_066, 2_000_000, 163_934, 0)
    );

    // Case 3: Postpay 2026 -> 0 entries
    let c3 = evaluate_transition(r#"{"scenario":"SHIPMENT_PRE_CHANGE_POSTPAY"}"#).expect("case 3");
    assert!(c3.deltas.is_empty());

    // Case 4: UKD -2_400_000 to 2025 -> archival 20% (-400_000), buyer cols 14a/17a = 2_000_000 / 400_000
    let s4b = format!(
        r#"{{"scenario":"RETURN_OR_UKD_PRE_CHANGE","delta_gross_minor":"-2400000","orig_calc_rate_num":20,"orig_calc_rate_den":120,"rounding_mode":"HALF_UP","orig_shipment_date":"2025-12-18","actor_side":"BUYER","kvo_code":"18","coa_profile":{COA}}}"#
    );
    let b = evaluate_transition(&s4b).expect("buyer UKD");
    assert_eq!(b.tax_point_date_override.as_deref(), Some("2025-12-18"));
    assert_eq!(
        (
            b.col_14a_pre_change_base_minor,
            b.col_17a_pre_change_vat_minor
        ),
        (2_000_000, 400_000)
    );
    let s = evaluate_transition(&s4b.replace("\"BUYER\"", "\"SELLER\"")).expect("seller UKD");
    assert_eq!(
        (s.col_14a_pre_change_base_minor, s.deltas[0].tax_minor),
        (0, 400_000)
    );
}

#[test]
fn fiscal_reconciler_b2c_and_b2b_exact_line_count_boundaries() {
    let b2c = format!(
        r#"{{"mode":"B2C_SUMMARY","kvo_code":"26","tag_1199_code":12,"gross_minor":"12200000","tag_1200_vat_minor":"2200000","kkt_1199_catalog":{KKT},"coa_profile":{COA}}}"#
    );
    let res = evaluate_fiscal_reconcile(&b2c).expect("B2C");
    assert!(
        res.allow_null_invoice
            && res.vat_rate_code == "22/122"
            && res.accepted_vat_minor == 2_200_000
    );

    let b2b = format!(
        r#"{{"mode":"B2B_CONSOLIDATED_UPD","kvo_code":"01","tag_1199_code":11,"line_count":5,"vat_receipt_minor":"2200005","vat_upd_minor":"2200000","gross_upd_minor":"12200000","kkt_1199_catalog":{KKT},"coa_profile":{COA}}}"#
    );
    let ok = evaluate_fiscal_reconcile(&b2b).expect("line_count ok");
    assert_eq!((ok.allow_null_invoice, ok.rounding_delta_minor), (false, 5));
    assert_eq!(
        evaluate_fiscal_reconcile(&b2b.replace("2200005", "2200006"))
            .expect_err("line_count+1")
            .code,
        "aifina.tax.kkt_rounding_tolerance_exceeded"
    );
}

#[test]
fn tax_agent_161_covers_state_rent_usn_exempt_and_scrap_p8() {
    let usn = format!(
        r#"{{"operation_kind":"STATE_RENT_OR_FOREIGN","taxpayer_regime":"USN_EXEMPT_145","date_basis":"payment","tax_point_date":"2026-04-15","gross_minor":"12200000","calc_rate_num":22,"calc_rate_den":122,"rounding_mode":"HALF_UP","has_deduction_right":false,"sales_kvo":"06","purchase_kvo":null,"coa_profile":{COA}}}"#
    );
    let r1 = evaluate_tax_agent(&usn).expect("USN exempt");
    assert_eq!(
        (r1.vat_minor, r1.deductible_vat_minor, r1.deltas.len()),
        (2_200_000, 0, 1)
    );
    assert_eq!(r1.deltas[0].gl_account_code.as_deref(), Some("68.32"));

    let osno = usn.replace("USN_EXEMPT_145", "OSNO").replace(
        "\"has_deduction_right\":false,\"sales_kvo\":\"06\",\"purchase_kvo\":null",
        "\"has_deduction_right\":true,\"sales_kvo\":\"06\",\"purchase_kvo\":\"45\"",
    );
    let r2 = evaluate_tax_agent(&osno).expect("OSNO agent");
    assert_eq!(
        (
            r2.deductible_vat_minor,
            r2.purchase_kvo.as_deref(),
            r2.deltas.len()
        ),
        (2_200_000, Some("45"), 2)
    );

    for (basis, skvo, pkvo) in [
        ("advance", "41", "43"),
        ("shipment", "42", "44"),
        ("advance", "58", "60"),
        ("shipment", "52", "54"),
    ] {
        let scrap = format!(
            r#"{{"operation_kind":"SCRAP_HIDES_PAPER_COPPER_P8","taxpayer_regime":"USN_5","date_basis":"{basis}","tax_point_date":"2026-05-10","gross_minor":"6100000","calc_rate_num":22,"calc_rate_den":122,"rounding_mode":"HALF_UP","has_deduction_right":true,"sales_kvo":"{skvo}","purchase_kvo":"{pkvo}","coa_profile":{COA}}}"#
        );
        let d = dispatch_procedure("RU_VAT_TAX_AGENT_161", &scrap).expect("p8");
        assert_eq!(
            (d.len(), d[0].tax_minor, d[1].tax_minor),
            (2, 1_100_000, 1_100_000)
        );
    }
}

#[test]
fn rejects_floating_point_json_and_zero_denominator() {
    assert!(
        evaluate_transition(
            r#"{"scenario":"ADVANCE_FIXED_PRICE_NO_TOPUP","new_calc_rate_num":22.5}"#
        )
        .is_err()
    );
    assert!(div_rounded_i128(100, 0, RoundingMode::HalfUp).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_transition_fixed_price_zero_76av_residual_and_exact_conservation(
        gross in 100_i64..=50_000_000_000_i64,
        old_num in prop_oneof![Just(20_i64), Just(10_i64), Just(5_i64), Just(7_i64)],
        new_num in prop_oneof![Just(22_i64), Just(10_i64), Just(5_i64), Just(7_i64)],
    ) {
        let (old_den, new_den) = (100 + old_num, 100 + new_num);
        let open_vat = i64::try_from(
            div_rounded_i128(i128::from(gross) * i128::from(old_num), i128::from(old_den), RoundingMode::HalfUp).expect("div")
        ).expect("i64");
        let snap = format!(
            r#"{{"scenario":"ADVANCE_FIXED_PRICE_NO_TOPUP","shipment_gross_minor":"{gross}","open_advance_vat_minor":"{open_vat}","new_calc_rate_num":{new_num},"new_calc_rate_den":{new_den},"rounding_mode":"HALF_UP","orig_advance_sf_no":"A-1","orig_advance_sf_date":"2025-12-20","kvo_shipment":"01","kvo_advance_deduction":"22","coa_profile":{COA}}}"#
        );
        let out = evaluate_transition(&snap).expect("transition");
        prop_assert_eq!(out.residual_advance_vat_minor, 0);
        prop_assert_eq!(out.advance_deduction_minor, open_vat);
        prop_assert_eq!(out.nu_revenue_minor + out.shipment_vat_minor, gross);
        prop_assert_eq!(out.advance_deduction_minor + out.budget_topup_minor, out.shipment_vat_minor);
        prop_assert!(!out.line_5b_refs.is_empty());
    }
}
