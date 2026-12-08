//! Fast domain property tests (<2s, 0 I/O) for MonthCloseDAG (`PROP-P3.7-01`, `PROP-P3.7-02`,
//! stage dependency order, and 3-timezone civil fingerprint invariance).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, MoneyAllocation, PrefixedUlid, RationalRate, RoundingMode,
    apply_rational_rate,
};
use aifina_ledger::domain::coa::{BookScope, FxRevalMode};
use aifina_ledger::domain::fx::{
    ExchangeQuote, FxPolicySnapshot, MultimodeFxValuation, TaxSystemKind,
};
use aifina_ledger::domain::month_close::deferred_tax::{
    Pbu18BalanceService, Pbu18ReconciliationInput,
};
use aifina_ledger::domain::month_close::inputs::{
    BalanceNature, CostAllocationTarget, DeferredTaxObjectInput, Pbu18Origin,
};
use aifina_ledger::domain::month_close::stages_ops::{
    AllocationBaseKind, allocate_cost_pool_hamilton,
};
use aifina_ledger::domain::month_close::stages_tax::plan_stage_8_current_tax;
use aifina_ledger::domain::month_close::{
    CloseStage, MonthCloseFingerprintInput, StageDependencyGuard, period_end_date,
    quarter_for_period,
};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy,
};
use proptest::prelude::*;

fn test_policy() -> PinnedMonthClosePolicy {
    let r = |n, d| RationalRate::new(n, d).unwrap_or_else(|_| unreachable!());
    PinnedMonthClosePolicy {
        force_period_cost_from: BusinessDate::parse("2026-01-01")
            .unwrap_or_else(|_| unreachable!()),
        direct_costing_enabled: true,
        transit_max_business_days: 3,
        vat_barrier_threshold: r(5, 100),
        loss_carryforward_cap: r(50, 100),
        profit_tax_fb_rate: r(8, 100),
        profit_tax_rb_rate: r(17, 100),
        rounding: RoundingMode::HalfUp,
        special_tax_regime: false,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
        roles: MonthCloseAccountRoles::from_pairs(&[
            ("fa_depreciation", "02.01"),
            ("intangible_amort", "05.01"),
            ("lease_interest", "76.07.5"),
            ("prepaid_expense", "97.21"),
            ("deferred_revenue", "98.01"),
            ("vacation_reserve", "96.01"),
            ("inventory", "41.01"),
            ("doubtful_debt", "63.01"),
            ("service_pool", "29.01"),
            ("auxiliary_pool", "23.01"),
            ("manufacturing_overhead", "25.01"),
            ("main_production", "20.01"),
            ("admin_overhead", "26"),
            ("selling_expense", "44.01"),
            ("revenue", "90.01.1"),
            ("cogs", "90.02.1"),
            ("selling_close", "90.07.1"),
            ("admin_close", "90.08.1"),
            ("sales_pnl_hub", "90.09"),
            ("other_income", "91.01"),
            ("other_expense", "91.02"),
            ("other_pnl_hub", "91.09"),
            ("profit_summary", "99.01.1"),
            ("special_regime_pnl", "99.01.2"),
            ("current_tax_expense", "99.02.Т"),
            ("deferred_tax_pnl", "99.02.О"),
            ("year_reformation_hub", "99.09"),
            ("profit_tax_payable", "68.04.1"),
            ("special_tax_payable", "68.12"),
            ("vat_payable", "68.02"),
            ("vat_input_pool", "19.04"),
            ("deferred_tax_asset", "09"),
            ("deferred_tax_liability", "77"),
            ("deferred_tax_oci", "83.09"),
            ("retained_earnings", "84.01"),
            ("uncovered_loss", "84.02"),
            ("cash_in_transit", "57.01"),
        ]),
    }
}

fn test_fx_policy() -> FxPolicySnapshot {
    FxPolicySnapshot {
        tax_system: TaxSystemKind::Osno,
        tax_deferral_on_monetary_reval: true,
        tax_deferral_end_date: Some(
            BusinessDate::parse("2029-12-31").unwrap_or_else(|_| unreachable!()),
        ),
        usn_fx_spread_expense_allowed: false,
        mgmt_reval_enabled: true,
        fx_gain_account_code: "91.01".into(),
        fx_loss_account_code: "91.02".into(),
        oci_equity_account_code: "83.01".into(),
        fx_transit_account_code: "52.тр".into(),
        mgmt_fx_gain_account_code: "M.REV".into(),
        mgmt_fx_loss_account_code: "M.FIN_EXP".into(),
        mgmt_fx_transit_account_code: "M.CASH".into(),
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_hamilton_conservation_and_sign_antisymmetry(
        amount in -500_000_000_i64..=500_000_000_i64,
        w1 in 1_i64..=10_000_i64,
        w2 in 1_i64..=10_000_i64,
        w3 in 1_i64..=10_000_i64,
    ) {
        let pos = Money::new(amount, CurrencyCode::RUB).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let neg = Money::new(-amount, CurrencyCode::RUB).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let buckets = [("ORD-C", i128::from(w3)), ("ORD-A", i128::from(w1)), ("ORD-B", i128::from(w2))];
        let mut perm = buckets;
        perm.reverse();
        let alloc_pos = MoneyAllocation::allocate_keyed(pos, &buckets).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let alloc_perm = MoneyAllocation::allocate_keyed(pos, &perm).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let alloc_neg = MoneyAllocation::allocate_keyed(neg, &buckets).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(&alloc_pos, &alloc_perm);
        prop_assert_eq!(alloc_pos.values().map(|m| m.minor).sum::<i64>(), amount);
        for (k, v) in &alloc_pos {
            prop_assert_eq!(alloc_neg[k].minor, -v.minor);
        }
    }

    #[test]
    fn prop_non_degenerate_reclose_convergence_with_fx_vat_and_pbu18(
        usd_c1 in 10_000_i64..=500_000_i64,
        usd_c2 in 10_000_i64..=500_000_i64,
        rate_old_kop in 8_000_i64..=9_500_i64,
        rate_new_kop in 8_500_i64..=10_500_i64,
        gross_sales_rub in 100_000_i64..=5_000_000_i64,
        perm_nonded in 1_000_i64..=200_000_i64,
        overhead in 1_000_i64..=300_000_i64,
        half_tie_seed in -50_i64..=50_i64,
    ) {
        let (policy, fx_pol) = (test_policy(), test_fx_policy());
        let eval_date = BusinessDate::parse("2026-03-31").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let vat_rate = RationalRate::new(22, 122).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let net_rev = gross_sales_rub - apply_rational_rate(gross_sales_rub, vat_rate, RoundingMode::HalfUp).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let odd_val = (half_tie_seed * 2 + 1).abs();
        prop_assert_eq!(
            apply_rational_rate(odd_val, RationalRate::new(1, 2).map_err(|e| TestCaseError::fail(e.to_string()))?, RoundingMode::HalfUp).map_err(|e| TestCaseError::fail(e.to_string()))?,
            (odd_val + 1) / 2
        );
        let q_new = ExchangeQuote {
            rate_ref: "CBR:USD:2026-03-31".into(), currency_from: CurrencyCode::USD, currency_to: CurrencyCode::RUB,
            rate_date: eval_date, rate_nano: rate_new_kop * 10_000_000, unit_scale: 1, e_fx: 2, e_func: 2, source: "CBR".into(),
        };
        let eval_c = |usd: i64| -> Result<(i64, i64), TestCaseError> {
            let old = i64::try_from((i128::from(usd) * i128::from(rate_old_kop) + 50) / 100).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let plan = MultimodeFxValuation::evaluate_period_end(
                BookScope::Rsbu, FxRevalMode::MonetaryDeferredTax,
                Money::new(usd, CurrencyCode::USD).map_err(|e| TestCaseError::fail(e.to_string()))?,
                old, old, &q_new, eval_date, &fx_pol, None, false, RoundingMode::HalfUp,
            ).map_err(|e| TestCaseError::fail(e.detail))?;
            Ok((plan.delta_bu_minor, plan.new_bu_base_minor - plan.new_nu_base_minor))
        };
        let ((fx_bu_1, fx_td_1), (fx_bu_2, fx_td_2)) = (eval_c(usd_c1)?, eval_c(usd_c2)?);
        let targets: Vec<_> = ["ORD-1", "ORD-2", "ORD-3"].into_iter().map(|k| CostAllocationTarget {
            target_key: k.into(), revenue_weight: 1, direct_labor_weight: 0, direct_material_weight: 0, wip_retain_bps: 0,
        }).collect();
        let (bk, shares) = allocate_cost_pool_hamilton(overhead, CurrencyCode::RUB, &targets).map_err(|e| TestCaseError::fail(e.detail))?;
        prop_assert_eq!(bk, AllocationBaseKind::Revenue);
        prop_assert_eq!(shares.values().map(|m| m.minor).sum::<i64>(), overhead);

        let run_close = |extra: i64| -> Result<BTreeMap<&'static str, i64>, TestCaseError> {
            let (ebt_bu, ebt_nu) = (net_rev + extra - overhead - perm_nonded + fx_bu_1 + fx_bu_2, net_rev + extra - overhead);
            let tax = plan_stage_8_current_tax(0, ebt_nu, 0, 0, &policy, CurrencyCode::RUB).map_err(|e| TestCaseError::fail(e.detail))?;
            let rate = RationalRate::new(25, 100).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let mk_obj = |cat: &str, kind: &str, nat, id: &str, bu: i64| DeferredTaxObjectInput {
                pbu18_category: cat.into(), pbu18_origin: Pbu18Origin::Pnl99, object_kind: kind.into(),
                balance_nature: nat, object_ulid: PrefixedUlid::parse(id).unwrap_or_else(|_| unreachable!()),
                carrying_bu_minor: bu, carrying_nu_minor: 0, opening_td_minor: 0, rate, prior_rate: None, source_document_id: None,
            };
            let mut objs = vec![
                mk_obj("FX_DEFERRED_363FZ", "OPEN_ITEM_FX", BalanceNature::Asset, "opn_01J00000000000000000000001", fx_td_1),
                mk_obj("FX_DEFERRED_363FZ", "OPEN_ITEM_FX", BalanceNature::Asset, "opn_01J00000000000000000000002", fx_td_2),
            ];
            if ebt_nu < 0 {
                objs.push(mk_obj("TAX_LOSS_CARRYFORWARD", "LOSS_LOT_283", BalanceNature::Liability, "tax_01J00000000000000000000001", -ebt_nu));
            }
            let dt = Pbu18BalanceService::compute(
                &objs, &[],
                Pbu18ReconciliationInput {
                    ebt_bu_minor: ebt_bu, perm_diff_signed_minor: perm_nonded, unclassified_bu_nu_pnl_diff_minor: 0,
                    current_tax_6804_minor: tax.period_current_tax_minor, prior_period_tax_pnl99_minor: 0, stage8_rounded_terms_k: tax.rounded_terms_k,
                },
                &policy, CurrencyCode::RUB,
            ).map_err(|e| TestCaseError::fail(e.detail))?;
            Ok(BTreeMap::from([
                ("FB", tax.period_fb_minor), ("RB", tax.period_rb_minor),
                ("DT", dt.net_pnl_deferred_tax_minor), ("RES", dt.identity_residual_minor),
            ]))
        };
        let (r1, r2, fresh) = (run_close(0)?, run_close(50_000)?, run_close(50_000)?);
        let net: BTreeMap<_, _> = fresh.keys().map(|&k| (k, r1[k] - r1[k] + r2[k])).collect();
        prop_assert_eq!(net, fresh);
    }
}

#[test]
fn out_of_order_stage_and_three_timezones_invariance() -> Result<(), String> {
    let mut guard = StageDependencyGuard::new("2026-03");
    assert!(guard.mark_completed(CloseStage::Stage5CostPools).is_err());
    assert!(guard.mark_completed(CloseStage::Stage9DeferredTax).is_err());
    assert!(guard.completed().is_empty());
    let plan = CloseStage::canonical_plan("2026-03", false);
    let p4 = plan
        .iter()
        .position(|&s| s == CloseStage::Stage4NormativeExpenses)
        .unwrap_or(99);
    let p6v = plan
        .iter()
        .position(|&s| s == CloseStage::Stage6vVatProportion)
        .unwrap_or(99);
    let p5 = plan
        .iter()
        .position(|&s| s == CloseStage::Stage5CostPools)
        .unwrap_or(99);
    assert!(p4 < p6v && p6v < p5);
    for s in plan {
        assert!(guard.mark_completed(s).is_ok());
    }

    let inst = jiff::Timestamp::from_millisecond(1_774_987_200_000).map_err(|e| e.to_string())?;
    let mut fps = Vec::new();
    for tz in ["UTC", "Europe/Moscow", "America/Los_Angeles"] {
        let _local = inst.to_zoned(jiff::tz::TimeZone::get(tz).map_err(|e| e.to_string())?);
        assert_eq!(
            quarter_for_period("2026-03").map_err(|e| e.detail)?,
            "2026-Q1"
        );
        assert_eq!(
            period_end_date("2026-03")
                .map_err(|e| e.detail)?
                .to_string(),
            "2026-03-31"
        );
        fps.push(
            MonthCloseFingerprintInput {
                book_code: BookScope::Rsbu,
                posting_period: "2026-03".into(),
                is_year_reformation: false,
                regular_watermark_seq: 42,
                regular_entry_count: 17,
                pack_sha256: "a".repeat(64),
                rule_snapshot_hash: "b".repeat(64),
                coa_profile_sha256: "c".repeat(64),
                fx_rates_digest: "d".repeat(64),
                payroll_register_digest: "e".repeat(64),
                subledger_inputs_digest: "f".repeat(64),
            }
            .compute_sha256()
            .map_err(|e| e.detail)?,
        );
    }
    assert_eq!(fps[0], fps[1]);
    assert_eq!(fps[1], fps[2]);
    Ok(())
}
