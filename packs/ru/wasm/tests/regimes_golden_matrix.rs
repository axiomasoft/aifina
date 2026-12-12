//! Literal minor-unit results and rejection codes for the installed regime policies.
#![forbid(unsafe_code)]
#[path = "support/pbu.rs"]
mod pbu;
mod support;

use aifina_pack_ru_wasm::{
    json::{JVal, req_bool, req_str},
    math::PackErr,
    vat::DeltaOut,
};
use support::{metadata, minor, money, run};

fn posting(d: &DeltaOut, account: &str, base: i64, tax: i64) {
    assert_eq!(d.gl_account_code.as_deref(), Some(account));
    assert_eq!((d.base_minor, d.tax_minor), (base, tax.abs()));
    assert_eq!(d.sign, if tax < 0 { -1 } else { 1 });
}

fn rejected(code: &str, fields: &str, expected: &str) {
    assert!(
        matches!(run(code, fields), Err(e) if e.code == expected),
        "{expected}"
    );
}

#[test]
fn depreciation_groups_and_related_sales_at_five_year_boundary() -> Result<(), PackErr> {
    for (high, sale, years, deducted, recaptured, base, fb, rb) in [
        (false, false, 0, 10_000, 0, 990_000, 79_200, 168_300),
        (true, false, 0, 30_000, 0, 970_000, 77_600, 164_900),
        (false, true, 4, 0, 10_000, 1_010_000, 80_800, 171_700),
        (true, true, 4, 0, 30_000, 1_030_000, 82_400, 175_100),
        (true, true, 5, 0, 0, 1_000_000, 80_000, 170_000),
        (false, true, 6, 0, 0, 1_000_000, 80_000, 170_000),
    ] {
        let body = format!(
            r#""reporting_date":"2026-12-31","ytd_tax_base_before_adjustments":{},"depr_bonus_items":[{{"cost":{},"high_group":{high},"recapture_related_sale":{sale},"years_since_commissioning":{years}}}]"#,
            money(1_000_000),
            money(100_000)
        );
        let ds = run("RU_OSNO_PROFIT_25", &body)?;
        assert_eq!(ds.len(), 2);
        posting(&ds[0], "68.04.1", base, fb);
        posting(&ds[1], "68.04.1", base, rb);
        let m = metadata(&ds[0])?;
        assert_eq!(req_str(&m, "debit_account")?, "99.02.Т");
        assert_eq!(minor(&m, "depr_bonus_deducted")?, deducted);
        assert_eq!(minor(&m, "depr_bonus_recaptured")?, recaptured);
        assert_eq!(minor(&m, "taxable_base")?, base);
        assert_eq!(minor(&m, "total_tax_ytd")?, fb + rb);
    }
    let loss = format!(
        r#""reporting_date":"2026-12-31","ytd_tax_base_before_adjustments":{},"prior_assessed_fb":{},"prior_assessed_rb":{}"#,
        money(-10_000),
        money(800),
        money(1700)
    );
    let ds = run("RU_OSNO_PROFIT_25", &loss)?;
    posting(&ds[0], "68.04.1", 0, -800);
    posting(&ds[1], "68.04.1", 0, -1700);
    Ok(())
}

#[test]
fn deferred_tax_rate_changes_with_accounting_loss_and_negative_tax_basis() -> Result<(), PackErr> {
    // At 20% opening assets are 2,000 + 1,000 and liabilities 4,000.
    let positions = [[-100, 0, -6000], [200, 10_000, -2000], [-50, 9000, 0]];
    for (rate, net, revaluation, changes, conditional, permanent) in [
        (
            25,
            [-500, 1000, 1250],
            [500, -1000, 250],
            [750, -1000],
            -2500,
            2000,
        ),
        (
            5,
            [-1700, 3400, -550],
            [-1500, 3000, -750],
            [-2250, -3400],
            -500,
            -1200,
        ),
    ] {
        let ds = pbu::portfolio(rate, -10_000, positions)?;
        assert_eq!(pbu::channels(&ds)?, net);
        for (d, expected) in ds.iter().zip(revaluation) {
            let m = metadata(d)?;
            assert_eq!(minor(&m, "rate_change_net")?, expected);
            assert_eq!(minor(&m, "total_delta_ona")?, changes[0]);
            assert_eq!(minor(&m, "total_delta_ono")?, changes[1]);
        }
        let m = metadata(&ds[3])?;
        assert_eq!(ds[3].entry_kind, "BOOK_TAX_DIFF_PERM");
        posting(&ds[3], "99.02.О", 10_000, permanent);
        assert_eq!(minor(&m, "conditional_cit")?, conditional);
        assert_eq!(minor(&m, "permanent_tax_diff_pnl")?, permanent);
    }
    Ok(())
}

#[test]
fn appendix_weights_precede_headquarters_and_zero_weights_fail() -> Result<(), PackErr> {
    let code = "RU_OSNO_BRANCH_APP5";
    let fields = |a, b| {
        format!(
            r#""rb_tax_total":{},"branches":[{{"kpp":"770101001","oktmo":"45000000","is_head":true,"fot_or_headcount":"{a}","os_residual":{}}},{{"kpp":"780101001","oktmo":"40000000","is_head":false,"fot_or_headcount":"{b}","os_residual":{}}}]"#,
            money(2),
            money(0),
            money(0)
        )
    };
    let ds = run(code, &fields(1, 3))?;
    assert_eq!(ds.len(), 2);
    posting(&ds[0], "68.04.1", 2_500_000, 0);
    posting(&ds[1], "68.04.1", 7_500_000, 2);
    rejected(code, &fields(0, 0), "aifina.tax.invalid_input");
    rejected(
        code,
        &format!(r#""rb_tax_total":{},"branches":[]"#, money(0)),
        "aifina.tax.invalid_input",
    );
    Ok(())
}

#[test]
fn automated_tax_eligibility_floor_and_loss_pool() -> Result<(), PackErr> {
    let code = "RU_AUSN_MONTHLY";
    let body = |bank, hc, br, ytd, object: &str, expense, loss| {
        format!(
            r#""period_month":"2026-12","is_ausn_authorized_bank":{bank},"avg_headcount":{hc},"branches_count":{br},"ausn_object":"{object}","ytd_income_before_month":{},"prior_loss_pool":{},"operations":[{{"amount":{},"classification":"TAXABLE_INC"}},{{"amount":{},"classification":"TAXABLE_EXP"}}]"#,
            money(ytd),
            money(loss),
            money(100_000),
            money(expense)
        )
    };
    let eligibility = "aifina.tax.ausn_eligibility_violated";
    for (bank, hc, br, prior, error) in [
        (false, 5, 0, 0, "aifina.tax.ausn_bank_not_authorized"),
        (false, 6, 1, -1, "aifina.tax.ausn_bank_not_authorized"),
        (true, 6, 0, 0, eligibility),
        (true, 5, 1, 0, eligibility),
        (true, 5, 0, 5_999_900_001, eligibility),
    ] {
        rejected(code, &body(bank, hc, br, prior, "INCOME_8", 0, 0), error);
    }
    let profit = "INCOME_MINUS_EXP_20";
    for (object, expense, prior, base, ordinary, floor, due, used, carry) in [
        ("INCOME_8", 75_000, 0, 100_000, 8000, 0, 8000, 0, 0),
        (profit, 120_000, 5000, 0, 0, 3000, 3000, 0, 25_000),
        (profit, 90_000, 25_000, 0, 0, 3000, 3000, 10_000, 15_000),
        (
            profit, 10_000, 15_000, 75_000, 15_000, 3000, 15_000, 15_000, 0,
        ),
        (profit, 85_000, 0, 15_000, 3000, 3000, 3000, 0, 0),
    ] {
        let ds = run(
            code,
            &body(true, 5, 0, 5_999_900_000, object, expense, prior),
        )?;
        assert_eq!(ds.len(), 2);
        posting(&ds[0], "68.12", base, due);
        posting(&ds[1], "69.11", 295_900, 24_658);
        let m = metadata(&ds[0])?;
        assert_eq!(minor(&m, "ytd_income_after")?, 6_000_000_000);
        assert_eq!(minor(&m, "ordinary_tax")?, ordinary);
        assert_eq!(minor(&m, "min_tax")?, floor);
        assert_eq!(req_bool(&m, "min_tax_applied")?, floor > ordinary);
        assert_eq!(minor(&m, "loss_used")?, used);
        assert_eq!(minor(&m, "loss_carry_out")?, carry);
        assert_eq!(req_str(&m, "bank_markup_deadline_on")?, "2027-01-07");
    }
    Ok(())
}

#[test]
fn patent_due_dates_and_combined_income_caps() -> Result<(), PackErr> {
    let code = "RU_PSN_CROSS_LIMIT";
    let body = |year, end: &str, prior, cash| {
        format!(
            r#""tax_year":{year},"valid_from":"{year}-01-01","valid_to":"{year}-{end}","potential_annual_income":{},"prior_year_combined_income":{},"usn_cash_ytd":{},"psn_cash_ytd":{},"paid_patent":{}"#,
            money(3_650_000),
            money(prior),
            money(cash),
            money(200_000),
            money(12_345)
        )
    };
    for (end, due, first, date, second) in [
        ("03-31", 54_000, 54_000, "2026-03-31", 0),
        ("06-30", 108_600, 108_600, "2026-06-30", 0),
        ("07-01", 109_200, 36_400, "2026-03-31", 72_800),
        ("12-31", 219_000, 73_000, "2026-03-31", 146_000),
    ] {
        let ds = run(code, &body(2026, end, 0, 0))?;
        assert_eq!(ds.len(), 1);
        posting(&ds[0], "68.12", 3_650_000, due);
        let m = metadata(&ds[0])?;
        assert_eq!(minor(&m, "pay_1")?, first);
        assert_eq!(req_str(&m, "pay_1_due_on")?, date);
        assert_eq!(minor(&m, "pay_2")?, second);
        let last = if second == 0 {
            JVal::Null
        } else {
            JVal::Str(format!("2026-{end}"))
        };
        assert_eq!(m["pay_2_due_on"], last);
    }
    for (year, cap) in [
        (2026, 2_000_000_000),
        (2027, 1_500_000_000),
        (2028, 1_000_000_000),
    ] {
        rejected(
            code,
            &body(year, "12-31", cap + 1, 0),
            "aifina.tax.psn_cross_limit_breached",
        );
        let active = run(code, &body(year, "12-31", cap, cap - 200_000))?;
        let m = metadata(&active[0])?;
        assert_eq!(req_str(&m, "status")?, "ACTIVE");
        assert_eq!(minor(&m, "credit_paid_patent")?, 0);
        let ds = run(code, &body(year, "12-31", cap, cap - 199_999))?;
        assert_eq!(ds[0].entry_kind, "TURNOVER_BASIS");
        posting(&ds[0], "68.12", 200_000, 12_345);
        let m = metadata(&ds[0])?;
        assert_eq!(req_str(&m, "status")?, "LOST_RIGHT_RETRO_USN");
        assert_eq!(req_str(&m, "retro_from")?, format!("{year}-01-01"));
        assert_eq!(minor(&m, "reclassified_patent_income")?, 200_000);
        assert_eq!(minor(&m, "credit_paid_patent")?, 12_345);
    }
    Ok(())
}

#[test]
fn tourist_coverage_evidence_and_signed_storno() -> Result<(), PackErr> {
    let code = "RU_TOURIST_TAX";
    for (rate, net, tax, floor) in [
        (0, 500_000, 20_000, true),
        (2, 0, 0, false),
        (0, -500_000, -20_000, true),
        (2, -2_000_000, -40_000, false),
    ] {
        let fields = format!(
            r#""territory_code":"RU-SPE","tax_year":2026,"rate_num":{rate},"stay_days":2,"stay_net_ex_vat":{}"#,
            money(net)
        );
        let ds = run(code, &fields)?;
        posting(&ds[0], "68.16", net.abs(), tax);
        let m = metadata(&ds[0])?;
        assert_eq!(req_str(&m, "coverage_state")?, "VerifiedRateActive");
        assert_eq!(req_bool(&m, "floor_applied")?, floor);
        assert_eq!(minor(&m, "tax_amount")?, tax);
    }
    let conditional = r#""territory_code":"RU-KDA","tax_year":2026"#;
    rejected(code, conditional, "aifina.tax.exemption_evidence_required");
    rejected(
        code,
        r#""territory_code":"RU-PRI","tax_year":2026"#,
        "aifina.tax.territory_unverified_no_pack_coverage",
    );
    let doc = "doc_01J00000000000000000000001";
    let evidence = format!(r#"{conditional},"exemption_evidence_doc_ref":"{doc}""#);
    for (body, state, required) in [
        (evidence.as_str(), "ConditionalExemption", true),
        (
            r#""territory_code":"RU-MOW","tax_year":2026"#,
            "VerifiedNotIntroduced",
            false,
        ),
    ] {
        let ds = run(code, body)?;
        posting(&ds[0], "68.16", 0, 0);
        let m = metadata(&ds[0])?;
        assert_eq!(req_str(&m, "coverage_state")?, state);
        assert_eq!(req_bool(&m, "declaration_required")?, required);
        if required {
            assert_eq!(req_str(&m, "exemption_evidence_doc_ref")?, doc);
        }
    }
    Ok(())
}

#[test]
fn property_reconciliation_across_notification_cutover() -> Result<(), PackErr> {
    for (kind, account, message, discrepancy) in [
        ("PROPERTY_CADASTRAL", "68.08", 5001, 1),
        ("TRANSPORT", "68.07", 4998, -2),
        ("LAND", "68.06", 5000, 0),
    ] {
        for (date, suppress) in [("2026-12-31", false), ("2027-03-31", true)] {
            let fields = format!(
                r#""tax_kind":"{kind}","period_date":"{date}","cadastral_or_base":{},"rate_num":2,"rate_den":100,"period_fraction_num":1,"period_fraction_den":4,"fns_message_tax":{}"#,
                money(1_000_000),
                money(message)
            );
            let ds = run("RU_CORP_PROPERTY_VERIFY", &fields)?;
            posting(&ds[0], account, 1_000_000, 5000);
            let m = metadata(&ds[0])?;
            assert_eq!(minor(&m, "fns_discrepancy")?, discrepancy);
            assert_eq!(req_bool(&m, "suppress_knd_1110355")?, suppress);
        }
    }
    Ok(())
}
