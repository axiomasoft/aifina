//! Fast domain property tests (<2s, 0 I/O) for MonthCloseDAG (`PROP-P3.7-01`, `PROP-P3.7-02`,
//! real `reverse_full_entry` re-close convergence, stage order, and 3-timezone civil dates).

#![forbid(unsafe_code)]

#[path = "support/month_close_policy.rs"]
mod close_policy;
#[path = "month_close_convergence/harness.rs"]
mod harness;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, MoneyAllocation, RationalRate, RoundingMode,
    apply_rational_rate,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::fx::ExchangeQuote;
use aifina_ledger::domain::month_close::inputs::CostAllocationTarget;
use aifina_ledger::domain::month_close::stages_ops::{
    AllocationBaseKind, allocate_cost_pool_hamilton,
};
use aifina_ledger::domain::month_close::{
    CloseStage, MonthCloseFingerprintInput, StageDependencyGuard, period_end_date,
    quarter_for_period,
};
use aifina_ledger::domain::periods::five_date_vector::quarter as civil_quarter;
use harness::{LedgerHarness, test_fx_policy, test_policy};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_hamilton_conservation_and_sign_antisymmetry(
        amount in -500_000_000_i64..=500_000_000_i64,
        w1 in 1_i64..=10_000_i64, w2 in 1_i64..=10_000_i64, w3 in 1_i64..=10_000_i64,
    ) {
        let pos = Money::new(amount, CurrencyCode::RUB).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let neg = Money::new(-amount, CurrencyCode::RUB).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let b = [("ORD-C", i128::from(w3)), ("ORD-A", i128::from(w1)), ("ORD-B", i128::from(w2))];
        let mut rev = b;
        rev.reverse();
        let ap = MoneyAllocation::allocate_keyed(pos, &b).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let am = MoneyAllocation::allocate_keyed(pos, &rev).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let an = MoneyAllocation::allocate_keyed(neg, &b).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(&ap, &am);
        prop_assert_eq!(ap.values().map(|m| m.minor).sum::<i64>(), amount);
        for (k, v) in &ap { prop_assert_eq!(an[k].minor, -v.minor); }
    }

    #[test]
    fn prop_reclose_with_real_red_storno_converges_to_fresh_close(
        usd_c1 in 10_000_i64..=500_000_i64, usd_c2 in 10_000_i64..=500_000_i64,
        rate_old_kop in 8_000_i64..=9_500_i64, rate_new_kop in 8_500_i64..=10_500_i64,
        gross_sales in 100_000_i64..=5_000_000_i64, late_sales in 10_000_i64..=500_000_i64,
        perm_nonded in 1_000_i64..=200_000_i64, overhead in 1_000_i64..=300_000_i64,
        half_seed in -50_i64..=50_i64,
    ) {
        let (policy, fx_pol) = (test_policy(), test_fx_policy());
        let eval_date = BusinessDate::parse("2026-03-31").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let vat = RationalRate::new(22, 122).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let net_rev = gross_sales - apply_rational_rate(gross_sales, vat, RoundingMode::HalfUp).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let odd = (half_seed * 2 + 1).abs();
        prop_assert_eq!(apply_rational_rate(odd, RationalRate::new(1, 2).map_err(|e| TestCaseError::fail(e.to_string()))?, RoundingMode::HalfUp).map_err(|e| TestCaseError::fail(e.to_string()))?, (odd + 1) / 2);
        let q = ExchangeQuote {
            rate_ref: "CBR:USD:2026-03-31".into(), currency_from: CurrencyCode::USD, currency_to: CurrencyCode::RUB,
            rate_date: eval_date, rate_nano: rate_new_kop * 10_000_000, unit_scale: 1, e_fx: 2, e_func: 2, source: "CBR".into(),
        };
        let old = |u: i64| i64::try_from((i128::from(u) * i128::from(rate_old_kop) + 50) / 100).unwrap_or(0);
        let fx = vec![
            ("opn_01J00000000000000000000001".into(), usd_c1, old(usd_c1), old(usd_c1)),
            ("opn_01J00000000000000000000002".into(), usd_c2, old(usd_c2), old(usd_c2)),
        ];
        let tgts: Vec<_> = ["ORD-1", "ORD-2", "ORD-3"].into_iter().map(|k| CostAllocationTarget {
            target_key: k.into(), revenue_weight: 1, direct_labor_weight: 0, direct_material_weight: 0,
            wip_retain_bps: 0, direct_20_bu_minor: 0, direct_20_nu_minor: 0,
        }).collect();
        let (bk, sh) = allocate_cost_pool_hamilton(overhead, CurrencyCode::RUB, &tgts).map_err(|e| TestCaseError::fail(e.detail))?;
        prop_assert_eq!(bk, AllocationBaseKind::Revenue);
        prop_assert_eq!(sh.values().map(|m| m.minor).sum::<i64>(), overhead);

        let seed = |h: &mut LedgerHarness| -> Result<(), TestCaseError> {
            h.post(None, "62.01", "90.01.1", net_rev, net_rev, None).map_err(TestCaseError::fail)?;
            h.post(None, "25.01", "60.01", overhead, overhead, None).map_err(TestCaseError::fail)?;
            h.post(None, "26", "60.01", perm_nonded, 0, Some("PERM_ART270_NONDED")).map_err(TestCaseError::fail)?;
            Ok(())
        };
        let (mut reclose, mut fresh) = (LedgerHarness::new(fx.clone()), LedgerHarness::new(fx));
        seed(&mut reclose)?;
        let _ = reclose.execute_close(1, &q, eval_date, &policy, &fx_pol, &tgts).map_err(TestCaseError::fail)?;
        reclose.post(None, "62.01", "90.01.1", late_sales, late_sales, None).map_err(TestCaseError::fail)?;
        reclose.reverse_run(1, false).map_err(TestCaseError::fail)?;
        let r2 = reclose.execute_close(2, &q, eval_date, &policy, &fx_pol, &tgts).map_err(TestCaseError::fail)?;

        seed(&mut fresh)?;
        fresh.post(None, "62.01", "90.01.1", late_sales, late_sales, None).map_err(TestCaseError::fail)?;
        let fr = fresh.execute_close(1, &q, eval_date, &policy, &fx_pol, &tgts).map_err(TestCaseError::fail)?;

        prop_assert_eq!(r2, fr);
        prop_assert_eq!(reclose.net_balances(), fresh.net_balances());
        prop_assert_eq!(reclose.fx_open_items, fresh.fx_open_items);
    }
}

#[test]
fn broken_reversal_detected_and_three_timezones_derive_identical_civil_dates() -> Result<(), String>
{
    let (policy, fx_pol) = (test_policy(), test_fx_policy());
    let eval_date = BusinessDate::parse("2026-03-31").map_err(|e| e.to_string())?;
    let q = ExchangeQuote {
        rate_ref: "CBR:USD:2026-03-31".into(),
        currency_from: CurrencyCode::USD,
        currency_to: CurrencyCode::RUB,
        rate_date: eval_date,
        rate_nano: 95_000_000_000,
        unit_scale: 1,
        e_fx: 2,
        e_func: 2,
        source: "CBR".into(),
    };
    let fx = vec![(
        "opn_01J00000000000000000000001".into(),
        100_000,
        9_000_000,
        9_000_000,
    )];
    let tgts = vec![CostAllocationTarget {
        target_key: "ORD-1".into(),
        revenue_weight: 1,
        direct_labor_weight: 0,
        direct_material_weight: 0,
        wip_retain_bps: 0,
        direct_20_bu_minor: 0,
        direct_20_nu_minor: 0,
    }];
    let (mut broken, mut fresh) = (LedgerHarness::new(fx.clone()), LedgerHarness::new(fx));
    for h in [&mut broken, &mut fresh] {
        h.post(None, "62.01", "90.01.1", 1_000_000, 1_000_000, None)?;
        h.post(None, "25.01", "60.01", 200_000, 200_000, None)?;
    }
    broken.execute_close(1, &q, eval_date, &policy, &fx_pol, &tgts)?;
    broken.post(None, "62.01", "90.01.1", 100_000, 100_000, None)?;
    broken.reverse_run(1, true)?;
    let _ = broken.execute_close(2, &q, eval_date, &policy, &fx_pol, &tgts);
    fresh.post(None, "62.01", "90.01.1", 100_000, 100_000, None)?;
    fresh.execute_close(1, &q, eval_date, &policy, &fx_pol, &tgts)?;
    assert_ne!(broken.net_balances(), fresh.net_balances());

    let mut guard = StageDependencyGuard::new("2026-03");
    assert!(guard.mark_completed(CloseStage::Stage5CostPools).is_err());
    assert!(guard.completed().is_empty());
    let plan = CloseStage::canonical_plan("2026-03", false);
    let pos = |st| plan.iter().position(|&s| s == st).unwrap_or(99);
    assert!(pos(CloseStage::Stage4NormativeExpenses) < pos(CloseStage::Stage6vVatProportion));
    assert!(pos(CloseStage::Stage6vVatProportion) < pos(CloseStage::Stage5CostPools));
    for s in plan {
        assert!(guard.mark_completed(s).is_ok());
    }

    let midday_utc =
        jiff::Timestamp::from_millisecond(1_774_958_400_000).map_err(|e| e.to_string())?;
    let mut derived = Vec::new();
    for tz in ["UTC", "Europe/Moscow", "America/Los_Angeles"] {
        let local = midday_utc.to_zoned(jiff::tz::TimeZone::get(tz).map_err(|e| e.to_string())?);
        let d = BusinessDate::new(local.year(), local.month(), local.day())
            .map_err(|e| e.to_string())?;
        let period = format!("{:04}-{:02}", d.inner().year(), d.inner().month());
        let qtr = quarter_for_period(&period).map_err(|e| e.detail)?;
        assert_eq!(qtr, civil_quarter(d));
        let end = period_end_date(&period).map_err(|e| e.detail)?;
        let fp = fingerprint_input(&period)
            .compute_sha256()
            .map_err(|e| e.detail)?;
        derived.push((period, qtr, end.to_string(), fp));
    }
    assert_eq!(derived[0], derived[1]);
    assert_eq!(derived[1], derived[2]);
    assert_eq!(
        (
            derived[0].0.as_str(),
            derived[0].1.as_str(),
            derived[0].2.as_str()
        ),
        ("2026-03", "2026-Q1", "2026-03-31")
    );
    Ok(())
}

fn fingerprint_input(period: &str) -> MonthCloseFingerprintInput {
    MonthCloseFingerprintInput {
        book_code: BookScope::Rsbu,
        posting_period: period.to_owned(),
        is_year_reformation: false,
        regular_watermark_seq: 42,
        regular_entry_count: 17,
        quarter_vat_turnover: None,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
        coa_profile_sha256: "c".repeat(64),
        fx_rates_digest: "d".repeat(64),
        payroll_register_digest: "e".repeat(64),
        subledger_inputs_digest: "f".repeat(64),
    }
}

#[test]
fn quarterly_fingerprint_tracks_offsetting_postings_with_the_same_payable_balance()
-> Result<(), String> {
    use aifina_core::WireMoney;
    use aifina_ledger::domain::month_close::QuarterVatTurnover;

    let mut input = fingerprint_input("2026-03");
    let legacy = serde_json::to_value(&input).map_err(|e| e.to_string())?;
    assert!(legacy.get("quarterVatTurnover").is_none());
    let turnover = QuarterVatTurnover {
        pack_sha256: input.pack_sha256.clone(),
        last_sequence: 123,
        line_count: 7,
        balance: WireMoney::new(25, CurrencyCode::RUB),
    };
    input.quarter_vat_turnover = Some(turnover.clone());
    let original = input.compute_sha256().map_err(|e| e.detail)?;
    input.quarter_vat_turnover = Some(QuarterVatTurnover {
        last_sequence: 125,
        line_count: 9,
        ..turnover
    });
    let revised = input.compute_sha256().map_err(|e| e.detail)?;
    assert_ne!(original, revised);
    assert_eq!(input.compute_sha256().map_err(|e| e.detail)?, revised);
    Ok(())
}
