//! Fast unit tests for `VatBooks1137Service`: 4-date cutoff across 3 timezones, Rule of 25th,
//! 3-year window, OS/NMA lock, cumulative cap, carryover ban, Section 3 rounding, and Stage 6V bridge.

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, CurrencyCode, Money, RationalRate, RoundingMode};
use aifina_ledger::domain::month_close::inputs::{
    Vat170Input, Vat170MonthlyRevenueInput, Vat170ObjectItemInput, Vat170PoolKind,
};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_pack_ru_connector::ports::{RuVatPackConfig, RuVatSheetKind};
use aifina_pack_ru_connector::vat::stage_6v_bridge::{
    build_art170_batch_from_close_input, finalize_stage_6v_with_rounding,
};
use aifina_pack_ru_connector::vat::vat_books_1137_service::{
    DeductionClaimCheck, DeductionOriginKind, FourDateCutoffInput, VatBooks1137Service,
};
use aifina_pack_ru_wasm::vat::separate_5pct_ppm::{
    evaluate_art170_5pct, parse_snapshot, run_procedure,
};

#[expect(clippy::expect_used, reason = "test fixture helper")]
fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid RUB money")
}
#[expect(clippy::expect_used, reason = "test fixture helper")]
fn date(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("valid date")
}

#[test]
fn four_date_cutoff_three_timezones_25th_26th_ukd_consent_and_locked_409() {
    let svc = VatBooks1137Service::new(RuVatPackConfig::bundled_signed_pack().expect("pack"));
    let cut = |i: &FourDateCutoffInput| svc.evaluate_four_date_cutoff(i);
    let err_c = |i: &FourDateCutoffInput| cut(i).expect_err("err").code;
    let ts = jiff::Timestamp::from_second(1_777_152_600)
        .expect("ts")
        .as_millisecond();
    let base = FourDateCutoffInput {
        title_transfer_date: date("2026-03-28"),
        physical_receipt_date: date("2026-03-31"),
        sf_received_at_ms: ts,
        org_tz_offset_minutes: 0,
        buyer_consent_at_ms: None,
        is_ukd_decrease: false,
        target_vat_period: "2026-Q1".into(),
        target_sheet_kind: RuVatSheetKind::Main,
        period_lock_status: TaxPeriodLockState::Open,
    };
    let u = cut(&base).expect("UTC Apr 25");
    assert!(u.resolved_vat_period == "2026-Q1" && u.resolved_sheet_kind == RuVatSheetKind::Main);
    assert_eq!(u.sf_received_local_date, date("2026-04-25"));

    for tz in [180, 600] {
        let mut inp = base.clone();
        inp.org_tz_offset_minutes = tz;
        assert_eq!(err_c(&inp), "aifina.tax.deduction_period_too_early");
        inp.target_sheet_kind = RuVatSheetKind::AdditionalSheet;
        assert_eq!(err_c(&inp), "aifina.tax.deduction_period_too_early");
        inp.target_sheet_kind = RuVatSheetKind::Main;
        inp.target_vat_period = "2026-Q2".into();
        assert_eq!(cut(&inp).expect("q2").resolved_vat_period, "2026-Q2");
    }

    let mut apr = base.clone();
    (apr.title_transfer_date, apr.physical_receipt_date) = (date("2026-04-05"), date("2026-04-10"));
    let em = cut(&apr).expect_err("pre-acc main");
    assert!(em.status == 422 && em.code == "aifina.tax.deduction_period_too_early");
    apr.target_sheet_kind = RuVatSheetKind::AdditionalSheet;
    assert_eq!(err_c(&apr), "aifina.tax.deduction_period_too_early");

    let mut locked = base.clone();
    locked.period_lock_status = TaxPeriodLockState::FiledLocked;
    let err = cut(&locked).expect_err("locked");
    assert!(err.status == 409 && err.code == "aifina.tax.period_locked");
    // Combined locked main + too-early period must return 409 period_locked BEFORE 422 deduction_period_too_early.
    let mut le_in = apr.clone();
    (le_in.target_sheet_kind, le_in.period_lock_status) =
        (RuVatSheetKind::Main, TaxPeriodLockState::FiledLocked);
    let le = cut(&le_in).expect_err("locked+early");
    assert!(le.status == 409 && le.code == "aifina.tax.period_locked");
    locked.target_sheet_kind = RuVatSheetKind::AdditionalSheet;
    let add = cut(&locked).expect("additional");
    assert!(add.resolved_sheet_kind == RuVatSheetKind::AdditionalSheet && add.supplement_no == 1);

    let mut ukd = base;
    ukd.is_ukd_decrease = true;
    assert_eq!(err_c(&ukd), "aifina.tax.missing_buyer_consent");
    ukd.buyer_consent_at_ms = Some(ts);
    assert_eq!(err_c(&ukd), "aifina.tax.buyer_consent_period_mismatch");
    ukd.target_vat_period = "2026-Q2".into();
    assert!(cut(&ukd).is_ok());
}

#[test]
fn deduction_window_os_lock_cap_carryover_section3_rounding_and_stage6v_bridge() {
    let svc = VatBooks1137Service::new(RuVatPackConfig::bundled_signed_pack().expect("pack"));
    let clm = |c: &DeductionClaimCheck| svc.validate_deduction_claim(c);
    let mut claim = DeductionClaimCheck {
        origin_kind: DeductionOriginKind::FixedOrIntangibleAsset,
        source_period: "2026-Q1".into(),
        claim_period: "2029-Q1".into(),
        orig_acceptance_date: date("2026-03-31"),
        window_expires_on: None,
        claim_date: date("2029-03-31"),
        orig_vat: rub(2_200_000),
        cum_deducted: rub(0),
        claim: rub(2_200_000),
        no_partial_split: true,
    };
    clm(&claim).expect("full OS 3y");
    let mut pinned = claim.clone();
    (pinned.orig_acceptance_date, pinned.window_expires_on) =
        (date("2027-06-30"), Some(date("2029-03-31")));
    clm(&pinned).expect("pinned last eligible day allowed");
    pinned.claim_date = date("2029-04-01");
    assert_eq!(
        clm(&pinned).expect_err("pinned window").code,
        "aifina.tax.vat_deduction_window_expired"
    );

    claim.claim = rub(1_100_000);
    let oe = clm(&claim).expect_err("partial OS");
    assert!(oe.status == 422 && oe.code == "aifina.tax.vat_os_partial_deduction_forbidden");

    (claim.claim, claim.claim_date) = (rub(2_200_000), date("2029-04-01"));
    assert_eq!(
        clm(&claim).expect_err("3y+1d").code,
        "aifina.tax.vat_deduction_window_expired"
    );

    (claim.origin_kind, claim.no_partial_split, claim.claim_date) = (
        DeductionOriginKind::StandardPurchase,
        false,
        date("2026-06-30"),
    );
    (claim.cum_deducted, claim.claim) = (rub(1_500_000), rub(700_001));
    let ce = clm(&claim).expect_err("cap");
    assert!(ce.status == 422 && ce.code == "aifina.tax.vat_deduction_cap_exceeded");

    use DeductionOriginKind::{AdvanceVat76, TaxAgent76Na, UkdAdjustment};
    for kind in [AdvanceVat76, TaxAgent76Na, UkdAdjustment] {
        let mut c = claim.clone();
        (c.origin_kind, c.cum_deducted, c.claim, c.claim_period) =
            (kind, rub(0), rub(100_000), "2026-Q2".into());
        assert_eq!(
            clm(&c).expect_err("carry").code,
            "aifina.tax.vat_carryover_not_allowed"
        );
    }

    let rp = svc
        .plan_section3_ruble_rounding(rub(3_000_040))
        .expect("p")
        .expect("e");
    assert!(
        rp.debit_account == "68.02"
            && rp.credit_account == "91.01"
            && rp.amount == rub(40)
            && rp.nu_amount_minor == 0
    );
    let rn = svc
        .plan_section3_ruble_rounding(rub(3_000_050))
        .expect("n")
        .expect("e");
    assert!(
        rn.debit_account == "91.02"
            && rn.credit_account == "68.02"
            && rn.amount == rub(50)
            && rn.nu_amount_minor == 0
    );
    assert!(
        svc.plan_section3_ruble_rounding(rub(3_000_000))
            .expect("ex")
            .is_none()
    );

    let snap = parse_snapshot(r#"{"period":"2026-Q2","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01","cost_adjustment_default":"26"},"policy":{"apply_5pct_rule":true,"overhead_expense_split_by_shipment":false,"os_monthly_proportion":true},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"920000000","direct_exempt_minor":"80000000","general_overhead_minor":"0"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"1600000000","exempt_art149_minor":"400000000","monthly_breakdown":[]},"account19_items":[{"entry_id":"doc_1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":false,"vat_minor":"6600000","target_cost_account":"26"}]}"#).expect("snap");
    let p = svc
        .build_stage_6v_plan(
            &snap,
            &evaluate_art170_5pct(&snap).expect("art170"),
            CurrencyCode::RUB,
        )
        .expect("6v");
    assert!(
        p.snapshot.deductible_6802_minor == 5_280_000
            && p.snapshot.capitalized_cost_minor == 1_320_000
    );
    assert!(p.total_non_deductible_cost_minor == 1_320_000 && p.entries.len() == 2);
    assert!(p.entries[1].base_minor == 1_320_000 && p.entries[1].nu_minor == 1_320_000);

    let ms_in = parse_snapshot(r#"{"period":"2026-Q2","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01","cost_adjustment_default":"26"},"policy":{"apply_5pct_rule":true,"overhead_expense_split_by_shipment":false,"os_monthly_proportion":false},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"90","direct_exempt_minor":"10","general_overhead_minor":"100"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"800","exempt_art149_minor":"200","monthly_breakdown":[]},"account19_items":[{"entry_id":"os1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":true,"vat_minor":"1000000","target_cost_account":"08.04"},{"entry_id":"ov1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":false,"vat_minor":"500000","target_cost_account":"26"}]}"#).expect("mix");
    let mix = svc
        .build_stage_6v_plan(
            &ms_in,
            &evaluate_art170_5pct(&ms_in).expect("mix out"),
            CurrencyCode::RUB,
        )
        .expect("mix 6v");
    assert!(
        mix.snapshot.direct_exempt_cost_minor == 10
            && mix.snapshot.allocated_ohr_exempt_minor == 10
    );
    assert!(
        mix.snapshot.total_aggregate_cost_minor == 200
            && mix.snapshot.exempt_cost_share_ppm == 100_000
    );
    let pairs: Vec<_> = mix
        .entries
        .iter()
        .map(|e| {
            (
                e.debit_account_code.as_str(),
                e.credit_account_code.as_str(),
                e.base_minor,
                e.nu_minor,
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [
            ("68.02", "19.01", 800_000, 0),
            ("68.02", "19.04", 400_000, 0),
            ("08.04", "19.01", 200_000, 200_000),
            ("26", "19.04", 100_000, 100_000)
        ]
    );
}

#[test]
fn stage6v_bridge_propagates_nma_monthly_elections_and_section3_rounding() {
    let pack = RuVatPackConfig::bundled_signed_pack().expect("pack");
    let rate = |n, d| RationalRate::new(n, d).expect("rate");
    let pol = PinnedMonthClosePolicy {
        force_period_cost_from: date("2026-01-01"),
        direct_costing_enabled: false,
        vat_fallbacks: Default::default(),
        transit_max_business_days: 3,
        vat_barrier_threshold: rate(5, 100),
        loss_carryforward_cap: rate(50, 100),
        profit_tax_fb_rate: rate(8, 100),
        profit_tax_rb_rate: rate(17, 100),
        normative_fot_cap_rate: rate(4, 100),
        normative_rev_cap_rate: rate(1, 100),
        rounding: RoundingMode::HalfUp,
        loss_carryforward_rounding: RoundingMode::HalfUp,
        normative_fot_rounding: RoundingMode::HalfUp,
        normative_rev_rounding: RoundingMode::HalfUp,
        special_tax_regime: false,
        vat_5pct_rule_enabled: false,
        vat_os_monthly_proportion: true,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
        roles: MonthCloseAccountRoles::from_pairs(&[]),
    };
    let mk_item = |id: &str, m, is_nma, vat_minor| Vat170ObjectItemInput {
        entry_id: id.into(),
        pool: Vat170PoolKind::SharedOverhead,
        month_in_quarter: m,
        is_os_nma: is_nma,
        is_nma,
        vat_minor,
        input_vat_account: None,
        target_cost_account: None,
    };
    let input = Vat170Input {
        taxable_only_vat_minor: 0,
        exempt_only_vat_minor: 0,
        mixed_pool_vat_minor: 7_600_000,
        taxable_revenue_minor: 1_600_000_000,
        exempt_revenue_minor: 400_000_000,
        direct_exempt_cost_minor: 42_000_000,
        allocated_ohr_exempt_minor: 0,
        total_aggregate_cost_minor: 1_000_000_000,
        zero_cost_policy_basis: None,
        zero_revenue_policy_basis: None,
        monthly_revenues: vec![Vat170MonthlyRevenueInput {
            month: 1,
            taxable_revenue_minor: 500_000_000,
            exempt_revenue_minor: 500_000_000,
        }],
        object_items: vec![
            mk_item("ovh", 3, false, 6_600_000),
            mk_item("nma-m1", 1, true, 1_000_000),
        ],
    };
    let (snap, jcs) =
        build_art170_batch_from_close_input("2026-Q1", &input, &pol, &pack).expect("batch");
    let meta = &run_procedure(&jcs).expect("run art170")[0].metadata_json;

    let (plan_dn, pend_dn) = finalize_stage_6v_with_rounding(
        "2026-Q1",
        &input,
        &pack,
        &snap,
        meta,
        CurrencyCode::RUB,
        8_900_040,
    )
    .expect("dn");
    assert!(!pend_dn.outcome.is_within_5pct_barrier);
    assert_eq!(
        (
            pend_dn.outcome.vat_deducted_minor,
            pend_dn.outcome.vat_to_cost_minor
        ),
        (5_780_000, 1_820_000)
    );
    assert!(
        plan_dn
            .entries
            .iter()
            .any(|e| e.debit_account_code == "08.04"
                && e.credit_account_code == "19.02"
                && e.base_minor == 500_000)
    );
    let rd = plan_dn.entries.last().expect("rnd dn");
    assert_eq!(
        (
            rd.debit_account_code.as_str(),
            rd.credit_account_code.as_str(),
            rd.base_minor,
            rd.nu_minor,
            rd.tax_diff_code.as_deref()
        ),
        ("68.02", "91.01", 40, 0, Some("PERM_ART251_EXEMPT"))
    );

    let (plan_up, _) = finalize_stage_6v_with_rounding(
        "2026-Q1",
        &input,
        &pack,
        &snap,
        meta,
        CurrencyCode::RUB,
        8_900_050,
    )
    .expect("up");
    let ru = plan_up.entries.last().expect("rnd up");
    assert_eq!(
        (
            ru.debit_account_code.as_str(),
            ru.credit_account_code.as_str(),
            ru.base_minor,
            ru.nu_minor,
            ru.tax_diff_code.as_deref()
        ),
        ("91.02", "68.02", 50, 0, Some("PERM_ART270_NONDED"))
    );

    let (plan_eq, _) = finalize_stage_6v_with_rounding(
        "2026-Q1",
        &input,
        &pack,
        &snap,
        meta,
        CurrencyCode::RUB,
        8_900_000,
    )
    .expect("eq");
    assert_eq!(plan_eq.entries.len() + 1, plan_dn.entries.len());
}
