//! Domain verification for Stage 3/7 opposite-sign BU/NU movements + reversals, Stage 4
//! normative tax-ledger adjustments on payroll cap shifts, Stage 5 per-order WIP retention,
//! and Stage 6V zero-cost-base barrier enforcement.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, QtyMicro, RationalRate, RoundingMode,
};
use aifina_ledger::domain::coa::{BookScope, LegInput, LegSide};
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::journal::storno::{StornoMode, reverse_full_entry};
use aifina_ledger::domain::journal::{JournalEntry, JournalLine, JournalPair};
use aifina_ledger::domain::month_close::PlannedCloseEntry;
use aifina_ledger::domain::month_close::deferred_tax::{
    Pbu18BalanceService, Pbu18ReconciliationInput,
};
use aifina_ledger::domain::month_close::inputs::{
    CostAllocationTarget, CostClosingInput, DoubtfulDebtInput, NormativeExpenseInput, Vat170Input,
};
use aifina_ledger::domain::month_close::stages_ops::{
    evaluate_stage_4_normative_expenses, plan_stage_3_doubtful_debt, plan_stage_5_6_cost_closing,
    plan_stage_7_financial_result,
};
use aifina_ledger::domain::month_close::stages_tax::{
    plan_stage_6v_vat_proportion, plan_stage_8_current_tax,
};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy,
};

fn policy() -> PinnedMonthClosePolicy {
    let r = |n, d| RationalRate::new(n, d).unwrap_or_else(|_| unreachable!());
    PinnedMonthClosePolicy {
        force_period_cost_from: BusinessDate::parse("2026-01-01")
            .unwrap_or_else(|_| unreachable!()),
        direct_costing_enabled: false,
        transit_max_business_days: 3,
        vat_barrier_threshold: r(5, 100),
        loss_carryforward_cap: r(50, 100),
        profit_tax_fb_rate: r(8, 100),
        profit_tax_rb_rate: r(17, 100),
        normative_fot_cap_rate: r(4, 100),
        normative_rev_cap_rate: r(1, 100),
        rounding: RoundingMode::HalfUp,
        special_tax_regime: false,
        vat_5pct_rule_enabled: true,
        vat_os_monthly_proportion: true,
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
            ("tax_norm_clearing", "76.02"),
        ]),
    }
}

fn to_journal_entry(
    p: &PlannedCloseEntry,
    ids: &BTreeMap<String, PrefixedUlid>,
) -> Result<JournalEntry, String> {
    let bm = Money::new(p.base_minor, p.currency).map_err(|e| e.to_string())?;
    let nm = Money::new(p.nu_minor, p.currency).map_err(|e| e.to_string())?;
    let mk = |code: &str, side: LegSide| JournalLine {
        leg: LegInput {
            account_version_id: ids[code].clone(),
            side,
            amount: bm,
            base_amount: bm,
            hot_slots: HotDimensionSlots::default(),
            extra_dims: BTreeMap::new(),
        },
        nu_amount: nm,
        qty_micro: QtyMicro(0),
        dimension_set_id: None,
        pbu18_origin: p.pbu18_origin.clone(),
        tax_diff_code: p.tax_diff_code.clone(),
        tax_calculation_id: None,
    };
    Ok(JournalEntry {
        book_code: BookScope::Rsbu,
        occurred_on: None,
        lines: vec![
            mk(&p.debit_account_code, LegSide::Debit),
            mk(&p.credit_account_code, LegSide::Credit),
        ],
        pairs: vec![JournalPair {
            debit_line_no: 1,
            credit_line_no: 2,
            base_amount: bm,
            nu_amount: nm,
        }],
    })
}

fn apply_entries(
    entries: &[JournalEntry],
    code_by_id: &BTreeMap<PrefixedUlid, String>,
    balances: &mut BTreeMap<String, (i64, i64)>,
) {
    for e in entries {
        for l in &e.lines {
            let code = &code_by_id[&l.leg.account_version_id];
            let slot = balances.entry(code.clone()).or_default();
            if l.leg.side == LegSide::Credit {
                slot.0 += l.leg.base_amount.minor;
                slot.1 += l.nu_amount.minor;
            } else {
                slot.0 -= l.leg.base_amount.minor;
                slot.1 -= l.nu_amount.minor;
            }
        }
    }
}

#[test]
fn opposite_sign_bu_nu_stage3_and_stage7_preserve_both_legs_and_reverse() -> Result<(), String> {
    let pol = policy();
    let cur = CurrencyCode::RUB;
    let mut ids = BTreeMap::new();
    let mut code_by_id = BTreeMap::new();
    for (idx, code) in ["90.09", "91.09", "99.01.1", "91.01", "91.02", "63.01"]
        .into_iter()
        .enumerate()
    {
        let u = PrefixedUlid::parse(&format!("acv_01J{idx:023}")).map_err(|e| e.to_string())?;
        ids.insert(code.to_owned(), u.clone());
        code_by_id.insert(u, code.to_owned());
    }

    // Stage 7: sales BU profit +100, NU loss -40; other BU loss -75, NU profit +30.
    let s7 =
        plan_stage_7_financial_result(100, -40, -75, 30, &pol.roles, cur).map_err(|e| e.detail)?;
    assert_eq!(
        s7.len(),
        4,
        "opposite-sign BU and NU must emit two independent balanced entries per hub"
    );
    let je7: Vec<JournalEntry> = s7
        .iter()
        .map(|p| to_journal_entry(p, &ids))
        .collect::<Result<_, _>>()?;
    let mut bals = BTreeMap::from([
        ("90.09".to_owned(), (100_i64, -40_i64)),
        ("91.09".to_owned(), (-75_i64, 30_i64)),
        ("99.01.1".to_owned(), (0_i64, 0_i64)),
    ]);
    apply_entries(&je7, &code_by_id, &mut bals);
    assert_eq!(
        bals["90.09"],
        (0, 0),
        "Stage 7 must zero both BU and NU on 90"
    );
    assert_eq!(
        bals["91.09"],
        (0, 0),
        "Stage 7 must zero both BU and NU on 91"
    );
    assert_eq!(
        bals["99.01.1"],
        (25, -10),
        "99.01.1 must carry both +25 BU and -10 NU"
    );
    let rev7: Vec<JournalEntry> = je7
        .iter()
        .map(|e| reverse_full_entry(e, StornoMode::RedNegative).map_err(|x| x.detail))
        .collect::<Result<_, _>>()?;
    apply_entries(&rev7, &code_by_id, &mut bals);
    assert_eq!(
        bals["90.09"],
        (100, -40),
        "Red Storno must restore exact 90 BU & NU"
    );
    assert_eq!(
        bals["91.09"],
        (-75, 30),
        "Red Storno must restore exact 91 BU & NU"
    );
    assert_eq!(bals["99.01.1"], (0, 0), "Red Storno must zero 99.01.1");

    // Stage 3: BU reserve increases +100 (100->200), NU reserve decreases -40 (100->60).
    let d_in = [DoubtfulDebtInput {
        party_id: PrefixedUlid::parse("pty_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        overdue_ar_minor: 200,
        counter_ap_minor: 140,
        bu_rate: RationalRate::new(1, 1).map_err(|e| e.to_string())?,
        nu_rate: RationalRate::new(1, 1).map_err(|e| e.to_string())?,
        current_bu_reserve_minor: 100,
        current_nu_reserve_minor: 100,
    }];
    let s3 = plan_stage_3_doubtful_debt(&d_in, &pol.roles, cur, RoundingMode::HalfUp)
        .map_err(|e| e.detail)?;
    assert_eq!(
        s3.len(),
        2,
        "opposite-sign reserve BU/NU delta must emit 2 groups"
    );
    let je3: Vec<JournalEntry> = s3
        .iter()
        .map(|p| to_journal_entry(p, &ids))
        .collect::<Result<_, _>>()?;
    let mut r_bal = BTreeMap::from([("63.01".to_owned(), (100_i64, 100_i64))]);
    apply_entries(&je3, &code_by_id, &mut r_bal);
    assert_eq!(
        r_bal["63.01"],
        (200, 60),
        "reserve 63.01 must reach (200 BU, 60 NU)"
    );
    let rev3: Vec<JournalEntry> = je3
        .iter()
        .map(|e| reverse_full_entry(e, StornoMode::RedNegative).map_err(|x| x.detail))
        .collect::<Result<_, _>>()?;
    apply_entries(&rev3, &code_by_id, &mut r_bal);
    assert_eq!(
        r_bal["63.01"],
        (100, 100),
        "Red Storno must restore opening reserve"
    );
    Ok(())
}

#[test]
fn stage4_payroll_cap_shift_changes_tax_ledger_and_stage9_reconciliation() -> Result<(), String> {
    let pol = policy();
    let cur = CurrencyCode::RUB;
    let item = [NormativeExpenseInput {
        norm_code: "NORMATIVE_4PCT_FOT".into(),
        ytd_actual_bu_minor: 100_000,
        ytd_base_minor: 1_000_000,
        already_admitted_nu_minor: 0,
        period_booked_nu_minor: 0,
    }];
    let eval_with_fot = |live_fot: i64| -> Result<(i64, i64, i64), String> {
        let s4 = evaluate_stage_4_normative_expenses(&item, live_fot, &pol, cur)
            .map_err(|e| e.detail)?;
        assert_eq!(s4.entries.len(), 1);
        assert_eq!(
            s4.entries[0].tax_diff_code.as_deref(),
            Some("PERM_ART264_CAP_EXCESS")
        );
        // Primary doc booked Dr 91.02 BU=100_000 NU=0 (PERM_ART264_CAP_EXCESS), revenue=1_000_000.
        let ebt_bu = 1_000_000 - 100_000;
        let ebt_nu = 1_000_000 - s4.total_period_admitted_nu_minor;
        let perm_signed = 100_000 - s4.total_period_admitted_nu_minor;
        let s8 = plan_stage_8_current_tax(0, ebt_nu, 0, 0, &pol, cur).map_err(|e| e.detail)?;
        let s9 = Pbu18BalanceService::compute(
            &[],
            &[],
            Pbu18ReconciliationInput {
                ebt_bu_minor: ebt_bu,
                perm_diff_signed_minor: perm_signed,
                unclassified_bu_nu_pnl_diff_minor: 0,
                current_tax_6804_minor: s8.period_current_tax_minor,
                prior_period_tax_pnl99_minor: 0,
                stage8_rounded_terms_k: s8.rounded_terms_k,
            },
            &pol,
            cur,
        )
        .map_err(|e| e.detail)?;
        Ok((
            s4.total_period_admitted_nu_minor,
            s8.period_current_tax_minor,
            s9.identity_residual_minor,
        ))
    };
    let (adm1, tax1, res1) = eval_with_fot(0)?;
    let (adm2, tax2, res2) = eval_with_fot(1_000_000)?;
    assert_eq!((adm1, tax1, res1), (40_000, 240_000, 0));
    assert_eq!((adm2, tax2, res2), (80_000, 230_000, 0));
    assert!(
        tax2 < tax1,
        "higher payroll FOT raises 4% cap and lowers current profit tax"
    );
    Ok(())
}

#[test]
fn stage5_per_order_wip_retention_and_stage6v_zero_cost_base_gate() -> Result<(), String> {
    let pol = policy();
    let cur = CurrencyCode::RUB;
    let end = BusinessDate::parse("2026-03-31").map_err(|e| e.to_string())?;
    let c_in = CostClosingInput {
        overhead_25_bu_minor: 100,
        overhead_25_nu_minor: 100,
        targets: vec![
            CostAllocationTarget {
                target_key: "ORD-RETAIN".into(),
                revenue_weight: 90,
                direct_labor_weight: 0,
                direct_material_weight: 0,
                wip_retain_bps: 10_000,
                direct_20_bu_minor: 0,
                direct_20_nu_minor: 0,
            },
            CostAllocationTarget {
                target_key: "ORD-CLOSE".into(),
                revenue_weight: 10,
                direct_labor_weight: 0,
                direct_material_weight: 0,
                wip_retain_bps: 0,
                direct_20_bu_minor: 0,
                direct_20_nu_minor: 0,
            },
        ],
        ..CostClosingInput::default()
    };
    let cp = plan_stage_5_6_cost_closing(&c_in, 0, 0, end, &pol, cur).map_err(|e| e.detail)?;
    assert_eq!(cp.retained_wip_bu_minor, 90);
    assert_eq!(cp.retained_wip_nu_minor, 90);
    assert_eq!(cp.retained_wip_by_target_bu.get("ORD-RETAIN"), Some(&90));
    let cogs = cp
        .entries
        .iter()
        .find(|e| e.debit_account_code == "90.02.1")
        .ok_or("missing COGS entry")?;
    assert_eq!((cogs.base_minor, cogs.nu_minor), (10, 10));
    assert_eq!(cogs.analytic_key.as_deref(), Some("ORD-CLOSE"));

    // Stage 6V: nonzero mixed VAT with total_aggregate_cost_minor == 0 must fail closed without policy basis.
    let v_no_basis = Vat170Input {
        mixed_pool_vat_minor: 100_000,
        taxable_revenue_minor: 800_000,
        exempt_revenue_minor: 200_000,
        total_aggregate_cost_minor: 0,
        zero_cost_policy_basis: None,
        ..Vat170Input::default()
    };
    let err = plan_stage_6v_vat_proportion("2026-Q1", &v_no_basis, &pol, cur)
        .err()
        .ok_or("expected vat170_missing_base")?;
    assert_eq!(err.code, "aifina.ledger.vat170_missing_base");

    // With an explicit policy basis, it must NOT grant full 5% deduction; it falls back to revenue split.
    let mut v_with_basis = v_no_basis;
    v_with_basis.zero_cost_policy_basis = Some("POLICY_REVENUE_PROPORTION".into());
    let vp =
        plan_stage_6v_vat_proportion("2026-Q1", &v_with_basis, &pol, cur).map_err(|e| e.detail)?;
    assert!(!vp.snapshot.barrier_5pct_passed);
    assert_eq!(
        (
            vp.snapshot.deductible_6802_minor,
            vp.snapshot.capitalized_cost_minor
        ),
        (80_000, 20_000)
    );
    Ok(())
}
