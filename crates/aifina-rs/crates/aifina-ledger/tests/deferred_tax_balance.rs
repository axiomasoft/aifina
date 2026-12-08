//! Golden E2E-05, E2E-06, 2-period PBU 18/02 lifecycle, Stage 6V boundary, and Stage 0 precheck tests.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid, RationalRate, RoundingMode};
use aifina_ledger::domain::month_close::deferred_tax::{
    Pbu18BalanceService, Pbu18ReconciliationInput,
};
use aifina_ledger::domain::month_close::inputs::{
    BalanceNature, CostAllocationTarget, CostClosingInput, DeferredTaxObjectInput, Pbu18Origin,
    PrecheckFacts, PriorDeferredTaxBalance, Vat170Input,
};
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::domain::month_close::stages_ops::{
    AllocationBaseKind, plan_stage_5_6_cost_closing, plan_stage_7_financial_result,
};
use aifina_ledger::domain::month_close::stages_tax::{
    plan_stage_6v_vat_proportion, plan_stage_8_current_tax, plan_stage_11_year_reformation,
};
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;

const POLICY_JSON: &str = r#"{
  "forcePeriodCostFrom":"2026-01-01","directCostingEnabled":false,"transitMaxBusinessDays":3,
  "vatBarrierThreshold":{"num":5,"den":100},"lossCarryforwardCap":{"num":50,"den":100},
  "profitTaxFbRate":{"num":8,"den":100},"profitTaxRbRate":{"num":17,"den":100},
  "normativeFotCapRate":{"num":4,"den":100},"normativeRevCapRate":{"num":1,"den":100},
  "rounding":"HALF_UP","specialTaxRegime":false,
  "packSha256":"1111111111111111111111111111111111111111111111111111111111111111",
  "ruleSnapshotHash":"2222222222222222222222222222222222222222222222222222222222222222",
  "roles":{"bindings":{
    "fa_depreciation":"02.01","intangible_amort":"05.01","lease_interest":"76.07.5",
    "prepaid_expense":"97.21","deferred_revenue":"98.01","vacation_reserve":"96.01",
    "inventory":"41.01","doubtful_debt":"63.01","service_pool":"29.01",
    "auxiliary_pool":"23.01","manufacturing_overhead":"25.01","main_production":"20.01",
    "admin_overhead":"26","selling_expense":"44.01","revenue":"90.01.1",
    "cogs":"90.02.1","selling_close":"90.07.1","admin_close":"90.08.1",
    "sales_pnl_hub":"90.09","other_income":"91.01","other_expense":"91.02",
    "other_pnl_hub":"91.09","profit_summary":"99.01.1","special_regime_pnl":"99.01.2",
    "current_tax_expense":"99.02.Т","deferred_tax_pnl":"99.02.О","year_reformation_hub":"99.09",
    "profit_tax_payable":"68.04.1","special_tax_payable":"68.12","vat_payable":"68.02",
    "vat_input_pool":"19.04","deferred_tax_asset":"09","deferred_tax_liability":"77",
    "deferred_tax_oci":"83.09","retained_earnings":"84.01","uncovered_loss":"84.02",
    "cash_in_transit":"57.01","tax_norm_clearing":"76.02"
  }}
}"#;

fn pol() -> PinnedMonthClosePolicy {
    serde_json::from_str(POLICY_JSON).unwrap_or_else(|_| unreachable!())
}
fn rr(n: i64, d: i64) -> RationalRate {
    RationalRate::new(n, d).unwrap_or_else(|_| unreachable!())
}
fn bd(s: &str) -> BusinessDate {
    BusinessDate::parse(s).unwrap_or_else(|_| unreachable!())
}
fn uid(p: &str, n: u32) -> PrefixedUlid {
    PrefixedUlid::parse(&format!("{p}_01J0000000000000000{n:07}"))
        .unwrap_or_else(|_| unreachable!())
}
fn rec(ebt: i64, perm: i64, unc: i64, cur: i64, k: i32) -> Pbu18ReconciliationInput {
    Pbu18ReconciliationInput {
        ebt_bu_minor: ebt,
        perm_diff_signed_minor: perm,
        unclassified_bu_nu_pnl_diff_minor: unc,
        current_tax_6804_minor: cur,
        prior_period_tax_pnl99_minor: 0,
        stage8_rounded_terms_k: k,
    }
}
fn dt_obj(
    c: &str,
    o: Pbu18Origin,
    n: BalanceNature,
    i: u32,
    bu: i64,
    op: i64,
    pr: Option<RationalRate>,
) -> DeferredTaxObjectInput {
    let (k, px) = if n == BalanceNature::Asset {
        ("FA_ASSET", "ast")
    } else {
        ("PROVISION_96", "prv")
    };
    DeferredTaxObjectInput {
        pbu18_category: c.into(),
        pbu18_origin: o,
        object_kind: k.into(),
        balance_nature: n,
        object_ulid: uid(px, i),
        carrying_bu_minor: bu,
        carrying_nu_minor: 0,
        opening_td_minor: op,
        rate: rr(25, 100),
        prior_rate: pr,
        source_document_id: None,
    }
}
fn pb(c: &str, o: Pbu18Origin, o77: i64) -> PriorDeferredTaxBalance {
    PriorDeferredTaxBalance {
        pbu18_category: c.into(),
        pbu18_origin: o,
        rate: rr(25, 100),
        opening_ona_09_minor: 0,
        opening_ono_77_minor: o77,
    }
}
fn tgt(k: &str, rv: i64, lb: i64, mt: i64) -> CostAllocationTarget {
    CostAllocationTarget {
        target_key: k.into(),
        revenue_weight: rv,
        direct_labor_weight: lb,
        direct_material_weight: mt,
        wip_retain_bps: 0,
        direct_20_bu_minor: 0,
        direct_20_nu_minor: 0,
    }
}

#[test]
fn golden_e2e_05_and_06_month_close_three_channel_pbu18_and_reformation() -> Result<(), String> {
    let (p, cur) = (pol(), CurrencyCode::RUB);
    let cin = CostClosingInput {
        overhead_25_bu_minor: 1_000_000,
        overhead_25_nu_minor: 1_000_000,
        admin_26_bu_minor: 2_000_000,
        admin_26_nu_minor: 500_000,
        targets: vec![
            tgt("ORD-1", 1, 0, 0),
            tgt("ORD-2", 1, 0, 0),
            tgt("ORD-3", 1, 0, 0),
        ],
        ..CostClosingInput::default()
    };
    let cp =
        plan_stage_5_6_cost_closing(&cin, 0, 0, bd("2026-03-31"), &p, cur).map_err(|e| e.detail)?;
    assert_eq!(
        (
            cp.overhead_25_bu_shares["ORD-1"],
            cp.overhead_25_bu_shares["ORD-2"]
        ),
        (333_334, 333_333)
    );
    let c26 = cp
        .entries
        .iter()
        .find(|e| e.credit_account_code == "26")
        .ok_or("no 26")?;
    assert_eq!(
        (
            c26.debit_account_code.as_str(),
            c26.base_minor,
            c26.nu_minor
        ),
        ("90.08.1", 2_000_000, 500_000)
    );
    let s7 =
        plan_stage_7_financial_result(4_000_000, 7_000_000, 6_500_000, 2_500_000, &p.roles, cur)
            .map_err(|e| e.detail)?;
    assert_eq!(s7.len(), 2);
    let tax = plan_stage_8_current_tax(0, 9_500_000, 0, 0, &p, cur).map_err(|e| e.detail)?;
    assert_eq!(
        (
            tax.period_current_tax_minor,
            tax.period_fb_minor,
            tax.period_rb_minor
        ),
        (2_375_000, 760_000, 1_615_000)
    );

    let objs = vec![
        dt_obj(
            "FA_DEPR",
            Pbu18Origin::Pnl99,
            BalanceNature::Asset,
            1,
            28_500_000,
            30_000_000,
            None,
        ),
        dt_obj(
            "FX_363",
            Pbu18Origin::Pnl99,
            BalanceNature::Asset,
            2,
            4_000_000,
            0,
            None,
        ),
        dt_obj(
            "OCI",
            Pbu18Origin::Oci83,
            BalanceNature::Asset,
            3,
            10_000_000,
            0,
            None,
        ),
        dt_obj(
            "EQ84",
            Pbu18Origin::Equity84,
            BalanceNature::Liability,
            4,
            4_000_000,
            0,
            None,
        ),
    ];
    let r_in = rec(
        10_500_000,
        1_500_000,
        0,
        tax.period_current_tax_minor,
        tax.rounded_terms_k,
    );
    let dt = Pbu18BalanceService::compute(
        &objs,
        &[pb("FA_DEPR", Pbu18Origin::Pnl99, 7_500_000)],
        r_in,
        &p,
        cur,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(
        (
            dt.net_pnl_deferred_tax_minor,
            dt.net_oci_deferred_tax_minor,
            dt.net_equity_deferred_tax_minor
        ),
        (625_000, 2_500_000, -1_000_000)
    );
    assert_eq!(
        (
            dt.theoretical_tax_minor,
            dt.actual_pnl_tax_expense_minor,
            dt.identity_residual_minor
        ),
        (3_000_000, 3_000_000, 0)
    );
    assert_eq!(10_500_000 - dt.actual_pnl_tax_expense_minor, 7_500_000);

    let bals: BTreeMap<String, i64> = serde_json::from_str(
        r#"{"90.01.1":240000000,"90.03":-43278689,"90.02.1":-120000000,"90.08.1":-24000000,"90.09":-52721311,"91.01":18000000,"91.02":-8000000,"91.09":-10000000,"99.01.1":62721311,"99.02.Т":-14500000,"99.02.О":-1500000}"#,
    ).map_err(|e| e.to_string())?;
    let rp =
        plan_stage_11_year_reformation("2026-12", &bals, &p.roles, cur).map_err(|e| e.detail)?;
    assert_eq!(
        (
            rp.net_annual_result_minor,
            rp.closing_balances_after["84.01"]
        ),
        (46_721_311, 46_721_311)
    );
    assert!(
        rp.closing_balances_after
            .iter()
            .filter(|(k, _)| k.starts_with("90.") || k.starts_with("91.") || k.starts_with("99."))
            .all(|(_, &v)| v == 0)
    );
    assert!(plan_stage_11_year_reformation("2026-11", &bals, &p.roles, cur).is_err());
    Ok(())
}

#[test]
fn pbu18_two_period_edge_cases_300_objects_rate_change_and_6v() -> Result<(), String> {
    let (p, cur) = (pol(), CurrencyCode::RUB);
    let mix = [
        dt_obj(
            "M",
            Pbu18Origin::Pnl99,
            BalanceNature::Asset,
            10,
            100,
            0,
            None,
        ),
        dt_obj(
            "M",
            Pbu18Origin::Pnl99,
            BalanceNature::Liability,
            10,
            100,
            0,
            None,
        ),
    ];
    let mp = Pbu18BalanceService::compute(&mix, &[], rec(0, 0, 0, 0, 0), &p, cur)
        .map_err(|e| e.detail)?;
    assert_eq!(
        (
            mp.balances[0].target_ono_77_minor,
            mp.balances[0].target_ona_09_minor
        ),
        (25, 25)
    );

    let many: Vec<_> = (1..=300u32)
        .map(|i| {
            dt_obj(
                "FL",
                Pbu18Origin::Pnl99,
                BalanceNature::Asset,
                i,
                3_334,
                0,
                None,
            )
        })
        .collect();
    let fp = Pbu18BalanceService::compute(&many, &[], rec(1_000_200, 0, 0, 0, 0), &p, cur)
        .map_err(|e| e.detail)?;
    let sum_i: i64 = fp.items.iter().map(|i| i.deferred_tax_minor).sum();
    assert_eq!(
        (
            fp.balances[0].target_ono_77_minor,
            sum_i,
            fp.rounded_terms_count
        ),
        (250_050, 250_050, 2)
    );

    let dis = Pbu18BalanceService::compute(
        &[],
        &[pb("FL", Pbu18Origin::Pnl99, 250_050)],
        rec(0, 0, 0, 250_050, 1),
        &p,
        cur,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(dis.balances[0].delta_ono_77_minor, -250_050);

    let rco = [
        dt_obj(
            "RP",
            Pbu18Origin::Pnl99,
            BalanceNature::Asset,
            501,
            1_000_000,
            1_000_000,
            Some(rr(20, 100)),
        ),
        dt_obj(
            "RO",
            Pbu18Origin::Oci83,
            BalanceNature::Asset,
            502,
            1_000_000,
            1_000_000,
            Some(rr(20, 100)),
        ),
        dt_obj(
            "RE",
            Pbu18Origin::Equity84,
            BalanceNature::Asset,
            503,
            1_000_000,
            1_000_000,
            Some(rr(20, 100)),
        ),
    ];
    let rcp_in = [
        pb("RP", Pbu18Origin::Pnl99, 200_000),
        pb("RO", Pbu18Origin::Oci83, 200_000),
        pb("RE", Pbu18Origin::Equity84, 200_000),
    ];
    let rcp = Pbu18BalanceService::compute(&rco, &rcp_in, rec(0, 0, 0, 0, 0), &p, cur)
        .map_err(|e| e.detail)?;
    assert!(
        rcp.balances
            .iter()
            .all(|b| b.rate_change_remeasure_minor == 50_000)
    );

    let c = |r| Pbu18BalanceService::compute(&[], &[], r, &p, cur);
    assert!(
        c(rec(100_000, 0, 5_000, 25_000, 1))
            .err()
            .is_some_and(|e| e.detail.contains("ERR_UNCLASSIFIED_BU_NU_DIFF"))
    );
    assert!(c(rec(100_000, 0, 0, 24_999, 1)).is_ok());
    assert!(
        c(rec(100_000, 0, 0, 24_998, 1))
            .err()
            .is_some_and(|e| e.detail.contains("ERR_PBU18_RECONCILIATION_MISMATCH"))
    );

    for (ex, pass) in [(49_999, true), (50_000, true), (50_001, false)] {
        let vin = Vat170Input {
            taxable_only_vat_minor: 10_000,
            exempt_only_vat_minor: 5_000,
            mixed_pool_vat_minor: 100_000,
            taxable_revenue_minor: 800_000,
            exempt_revenue_minor: 200_000,
            direct_exempt_cost_minor: ex,
            allocated_ohr_exempt_minor: 0,
            total_aggregate_cost_minor: 1_000_000,
            zero_revenue_policy_basis: None,
            zero_cost_policy_basis: None,
            ..Vat170Input::default()
        };
        let vp = plan_stage_6v_vat_proportion("2026-Q1", &vin, &p, cur).map_err(|e| e.detail)?;
        assert_eq!(
            (
                vp.snapshot.barrier_5pct_passed,
                vp.total_non_deductible_cost_minor
            ),
            (pass, if pass { 5_000 } else { 25_000 })
        );
    }
    let fbi = CostClosingInput {
        overhead_25_bu_minor: 300,
        overhead_25_nu_minor: 300,
        targets: vec![tgt("A", 0, 1, 9), tgt("B", 0, 2, 1)],
        ..CostClosingInput::default()
    };
    let fb =
        plan_stage_5_6_cost_closing(&fbi, 0, 0, bd("2026-03-31"), &p, cur).map_err(|e| e.detail)?;
    assert_eq!(
        (
            fb.base_used,
            fb.overhead_25_bu_shares["A"],
            fb.overhead_25_bu_shares["B"]
        ),
        (AllocationBaseKind::DirectLabor, 100, 200)
    );
    let pf = PrecheckFacts {
        open_transit_5701: vec![("TR-5701-STUCK".into(), bd("2026-03-20"))],
        missing_object_schedules: vec!["ast_1".into()],
        ..PrecheckFacts::default()
    };
    let rep = PrecheckAuditEngine::evaluate("2026-03", bd("2026-03-31"), 3, &pf);
    assert!(
        !rep.passed
            && rep
                .require_passed()
                .err()
                .is_some_and(|e| e.detail.contains("TR-5701-STUCK"))
    );
    let _ = RoundingMode::HalfUp;
    Ok(())
}
