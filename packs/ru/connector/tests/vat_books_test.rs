//! Fast unit tests for `VatBooks1137Service`: 4-date cutoff across 3 timezones, Rule of 25th,
//! 3-year window, OS/NMA lock, cumulative cap, carryover ban, Section 3 rounding, and Stage 6V bridge.

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, CurrencyCode, Money};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_pack_ru_connector::ports::{RuVatPackConfig, RuVatSheetKind};
use aifina_pack_ru_connector::vat::vat_books_1137_service::{
    DeductionClaimCheck, DeductionOriginKind, FourDateCutoffInput, VatBooks1137Service,
};
use aifina_pack_ru_wasm::vat::separate_5pct_ppm::{evaluate_art170_5pct, parse_snapshot};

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
    let ts_2026_04_25_2130z = jiff::Timestamp::from_second(1_777_152_600)
        .expect("ts")
        .as_millisecond();

    let base = FourDateCutoffInput {
        title_transfer_date: date("2026-03-28"),
        physical_receipt_date: date("2026-03-31"),
        sf_received_at_ms: ts_2026_04_25_2130z,
        org_tz_offset_minutes: 0,
        buyer_consent_at_ms: None,
        is_ukd_decrease: false,
        target_vat_period: "2026-Q1".into(),
        target_sheet_kind: RuVatSheetKind::Main,
        period_lock_status: TaxPeriodLockState::Open,
    };

    let utc = svc.evaluate_four_date_cutoff(&base).expect("UTC Apr 25");
    assert_eq!(utc.resolved_vat_period, "2026-Q1");
    assert_eq!(utc.resolved_sheet_kind, RuVatSheetKind::Main);
    assert_eq!(utc.sf_received_local_date, date("2026-04-25"));

    for tz in [180, 600] {
        let mut inp = base.clone();
        inp.org_tz_offset_minutes = tz;
        assert_eq!(
            svc.evaluate_four_date_cutoff(&inp)
                .expect("tz")
                .resolved_vat_period,
            "2026-Q2"
        );
    }

    let mut locked = base.clone();
    locked.period_lock_status = TaxPeriodLockState::FiledLocked;
    let err = svc.evaluate_four_date_cutoff(&locked).expect_err("locked");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.tax.period_locked")
    );

    locked.target_sheet_kind = RuVatSheetKind::AdditionalSheet;
    let add = svc.evaluate_four_date_cutoff(&locked).expect("additional");
    assert_eq!(
        (add.resolved_sheet_kind, add.supplement_no),
        (RuVatSheetKind::AdditionalSheet, 1)
    );

    let mut ukd = base;
    ukd.is_ukd_decrease = true;
    assert_eq!(
        svc.evaluate_four_date_cutoff(&ukd)
            .expect_err("no consent")
            .code,
        "aifina.tax.missing_buyer_consent"
    );
    ukd.buyer_consent_at_ms = Some(ts_2026_04_25_2130z);
    assert_eq!(
        svc.evaluate_four_date_cutoff(&ukd)
            .expect_err("late consent")
            .code,
        "aifina.tax.buyer_consent_period_mismatch"
    );
    ukd.target_vat_period = "2026-Q2".into();
    assert!(svc.evaluate_four_date_cutoff(&ukd).is_ok());
}

#[test]
fn deduction_window_os_lock_cap_carryover_section3_rounding_and_stage6v_bridge() {
    let svc = VatBooks1137Service::new(RuVatPackConfig::bundled_signed_pack().expect("pack"));

    let mut claim = DeductionClaimCheck {
        origin_kind: DeductionOriginKind::FixedOrIntangibleAsset,
        source_period: "2026-Q1".into(),
        claim_period: "2029-Q1".into(),
        orig_acceptance_date: date("2026-03-31"),
        claim_date: date("2029-03-31"),
        orig_vat: rub(2_200_000),
        cum_deducted: rub(0),
        claim: rub(2_200_000),
        no_partial_split: true,
    };
    svc.validate_deduction_claim(&claim)
        .expect("full OS within 3y");

    claim.claim = rub(1_100_000);
    let os_err = svc
        .validate_deduction_claim(&claim)
        .expect_err("partial OS");
    assert_eq!(
        (os_err.status, os_err.code.as_str()),
        (422, "aifina.tax.vat_os_partial_deduction_forbidden")
    );

    claim.claim = rub(2_200_000);
    claim.claim_date = date("2029-04-01");
    assert_eq!(
        svc.validate_deduction_claim(&claim)
            .expect_err("3y+1d")
            .code,
        "aifina.tax.vat_deduction_window_expired"
    );

    claim.origin_kind = DeductionOriginKind::StandardPurchase;
    claim.no_partial_split = false;
    claim.claim_date = date("2026-06-30");
    claim.cum_deducted = rub(1_500_000);
    claim.claim = rub(700_001);
    let cap_err = svc.validate_deduction_claim(&claim).expect_err("cap");
    assert_eq!(
        (cap_err.status, cap_err.code.as_str()),
        (422, "aifina.tax.vat_deduction_cap_exceeded")
    );

    for kind in [
        DeductionOriginKind::AdvanceVat76,
        DeductionOriginKind::TaxAgent76Na,
        DeductionOriginKind::UkdAdjustment,
    ] {
        let mut c = claim.clone();
        c.origin_kind = kind;
        c.cum_deducted = rub(0);
        c.claim = rub(100_000);
        c.claim_period = "2026-Q2".into();
        assert_eq!(
            svc.validate_deduction_claim(&c)
                .expect_err("carryover")
                .code,
            "aifina.tax.vat_carryover_not_allowed"
        );
    }

    let rp = svc
        .plan_section3_ruble_rounding(rub(3_000_040))
        .expect("pos")
        .expect("entry");
    assert_eq!(
        (
            rp.debit_account.as_str(),
            rp.credit_account.as_str(),
            rp.amount,
            rp.nu_amount_minor
        ),
        ("68.02", "91.01", rub(40), 0)
    );
    let rn = svc
        .plan_section3_ruble_rounding(rub(3_000_050))
        .expect("neg")
        .expect("entry");
    assert_eq!(
        (
            rn.debit_account.as_str(),
            rn.credit_account.as_str(),
            rn.amount,
            rn.nu_amount_minor
        ),
        ("91.02", "68.02", rub(50), 0)
    );
    assert!(
        svc.plan_section3_ruble_rounding(rub(3_000_000))
            .expect("exact")
            .is_none()
    );

    let snap = parse_snapshot(r#"{"period":"2026-Q2","deduction_mode":"PROPORTIONAL_CREDIT","barrier_ppm":50000,"ppm_scale":1000000,"share_nano_scale":1000000000,"rounding_mode":"HALF_UP","coa_profile":{"vat_payable":"68.02","vat_input_overhead":"19.04","vat_input_os":"19.01","cost_adjustment_default":"26"},"policy":{"apply_5pct_rule":true,"overhead_expense_split_by_shipment":false,"os_monthly_proportion":true},"quarterly_expenses_ex_vat":{"direct_taxable_minor":"920000000","direct_exempt_minor":"80000000","general_overhead_minor":"0"},"quarterly_shipments_ex_vat":{"taxable_rf_and_art148_minor":"1600000000","exempt_art149_minor":"400000000","monthly_breakdown":[]},"account19_items":[{"entry_id":"doc_1","pool":"SHARED_OVERHEAD","month_in_quarter":3,"is_os_nma":false,"vat_minor":"6600000","target_cost_account":"26"}]}"#).expect("snap");
    let out = evaluate_art170_5pct(&snap).expect("art170");
    let plan = svc
        .build_stage_6v_plan(&snap, &out, CurrencyCode::RUB)
        .expect("6v");
    assert_eq!(
        (
            plan.snapshot.deductible_6802_minor,
            plan.snapshot.capitalized_cost_minor,
            plan.total_non_deductible_cost_minor
        ),
        (5_280_000, 1_320_000, 1_320_000)
    );
    assert_eq!(
        (
            plan.entries.len(),
            plan.entries[1].base_minor,
            plan.entries[1].nu_minor
        ),
        (2, 1_320_000, 1_320_000)
    );
}
