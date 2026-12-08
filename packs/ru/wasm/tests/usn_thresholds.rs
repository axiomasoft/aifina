//! Effective dates, exemption proof and cumulative tax invariants.
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::math::PackErr;
use aifina_pack_ru_wasm::{
    dispatch_procedure,
    json::{JObj, JVal, as_obj, parse_json, req_obj, req_str, to_jcs_string},
};

const CATALOG: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");

fn money(v: i64) -> JVal {
    JVal::Object(JObj::from([
        ("currency".into(), JVal::Str("RUB".into())),
        ("minor".into(), JVal::Str(v.to_string())),
    ]))
}
fn strval(v: &str) -> JVal {
    JVal::Str(v.into())
}

fn threshold() -> Result<JObj, PackErr> {
    Ok(JObj::from([
        ("catalog_attrs".into(), parse_json(CATALOG)?),
        ("operation".into(), strval("ASSESS")),
        ("event_date".into(), strval("2026-10-22")),
        ("current_vat_mode".into(), strval("EXEMPT_145")),
        ("chosen_vat_mode".into(), strval("USN_VAT_5")),
        ("ytd_before_receipt".into(), money(0)),
        ("cash_receipt".into(), money(0)),
        ("headcount".into(), JVal::Int(1)),
        ("residual_assets".into(), money(0)),
    ]))
}

fn calculate(code: &str, batch: &JObj) -> Result<JObj, PackErr> {
    let deltas = dispatch_procedure(code, &to_jcs_string(&JVal::Object(batch.clone())))?;
    Ok(as_obj(&parse_json(&deltas[0].metadata_json)?, "metadata")?.clone())
}
const EVAL: &str = "RU_USN_THRESHOLD_EVAL";
const TAX: &str = "RU_USN_TAX_AND_IP_CALC";

#[test]
fn dated_bands_are_strict_and_loss_precedes_the_next_month_election() {
    let mut b = threshold().expect("threshold snapshot");
    for (year, five, hard) in [
        (2026, 27_250_000_000, 49_050_000_000),
        (2027, 28_825_000_000, 51_885_000_000),
    ] {
        b.insert("event_date".into(), strval(&format!("{year}-10-22")));
        for (cap, current, below, above) in [
            (2_000_000_000, "EXEMPT_145", "EXEMPT_145", "USN_VAT_5"),
            (five, "USN_VAT_5", "USN_VAT_5", "USN_VAT_7"),
            (hard, "USN_VAT_7", "USN_VAT_7", "OSNO"),
        ] {
            b.insert("current_vat_mode".into(), strval(current));
            for delta in [-1, 0, 1] {
                b.insert("ytd_before_receipt".into(), money(cap + delta));
                let result = calculate(EVAL, &b).expect("threshold");
                assert_eq!(
                    req_str(&result, "vat_mode").expect("mode"),
                    if delta > 0 { above } else { below }
                );
                if delta > 0 {
                    assert_eq!(
                        result["effective_from"],
                        strval(&format!(
                            "{year}-{}",
                            if above == "OSNO" { "10-01" } else { "11-01" }
                        ))
                    );
                }
            }
        }
    }
    b.insert("event_date".into(), strval("2026-12-12"));
    b.insert("headcount".into(), JVal::Int(131));
    assert_eq!(
        calculate(EVAL, &b).expect("current month")["effective_from"],
        strval("2026-12-01")
    );
    b.insert("event_date".into(), strval("2028-01-01"));
    assert!(calculate(EVAL, &b).is_err());
}

#[test]
fn onboarding_requires_confirmed_excess_and_receipts_exclude_output_vat() {
    let mut b = threshold().expect("threshold snapshot");
    b.insert("operation".into(), strval("ONBOARD"));
    for proof in [JVal::Null, money(1_200_000_000), money(2_000_000_000)] {
        b.insert("ytd_before_receipt".into(), proof);
        assert_eq!(
            calculate(EVAL, &b).expect_err("automatic exemption").code,
            "aifina.tax.usn_vat_exemption_automatic_below_threshold"
        );
    }
    b.insert("prior_year_income".into(), money(2_400_000_000));
    for (mode, credit) in [("USN_VAT_5", "NO_CREDIT"), ("GENERAL_22", "FULL_CREDIT")] {
        b.insert("chosen_vat_mode".into(), strval(mode));
        assert_eq!(
            calculate(EVAL, &b).expect("eligible")["deduction_mode"],
            strval(credit)
        );
    }
    b = threshold().expect("threshold snapshot");
    b.insert("current_vat_mode".into(), strval("USN_VAT_5"));
    b.insert("cash_receipt".into(), money(10_500_000));
    assert_eq!(
        calculate(EVAL, &b).expect("included VAT")["net_receipt"],
        money(10_000_000)
    );
    b.insert("chosen_vat_mode".into(), strval("GENERAL_22"));
    b.insert("event_date".into(), strval("2026-10-01"));
    b.insert("first_special_election".into(), JVal::Bool(true));
    b.insert("exit_window_used".into(), JVal::Bool(false));
    for (q, allowed) in [(4, true), (5, false), (11, false), (12, true)] {
        b.insert("completed_special_quarters".into(), JVal::Int(q));
        assert_eq!(calculate(EVAL, &b).is_ok(), allowed);
    }
}

#[test]
fn annual_minimum_advances_and_contribution_limits() {
    let mut b = JObj::from([
        (
            "catalog_attrs".into(),
            parse_json(CATALOG).expect("catalog"),
        ),
        ("tax_year".into(), JVal::Int(2026)),
        ("period".into(), strval("YEAR")),
        ("basis".into(), strval("INCOME_LESS_EXPENSE")),
        ("ytd_income".into(), money(100_000_000)),
        ("ytd_expense".into(), money(100_000_000)),
        ("prior_advances".into(), money(200_000)),
        ("employee_contributions_paid".into(), money(0)),
        ("additional_carry_in".into(), money(0)),
        ("individual_entrepreneur".into(), JVal::Bool(true)),
        ("has_employees".into(), JVal::Bool(false)),
    ]);
    assert_eq!(
        calculate(TAX, &b).expect("annual")["advance_due"],
        money(800_000)
    );
    b.insert("period".into(), strval("H1"));
    b.insert("basis".into(), strval("INCOME"));
    let result = calculate(TAX, &b).expect("IP");
    assert_eq!(result["advance_due"], money(-200_000));
    assert_eq!(result["additional_unclaimed"], money(439_000));
    b.insert("has_employees".into(), JVal::Bool(true));
    let result = calculate(TAX, &b).expect("employees");
    assert_eq!(result["advance_due"], money(2_800_000));
    assert_eq!(
        req_str(
            req_obj(&result, "additional_unclaimed").expect("money"),
            "minor"
        )
        .expect("minor"),
        "700000"
    );
}

#[test]
fn prior_band_uses_its_own_deflator_and_region_quarantine_expires_after_three_periods() {
    let mut b = threshold().expect("threshold snapshot");
    b.insert("event_date".into(), strval("2027-01-01"));
    b.insert("operation".into(), strval("ONBOARD"));
    b.insert("prior_year_income".into(), money(28_000_000_000));
    b.insert("chosen_vat_mode".into(), strval("USN_VAT_7"));
    assert_eq!(
        calculate(EVAL, &b).expect("prior 2026 band")["vat_mode"],
        strval("USN_VAT_7")
    );
    let mut tax = JObj::from([
        (
            "catalog_attrs".into(),
            parse_json(CATALOG).expect("catalog"),
        ),
        ("tax_year".into(), JVal::Int(2026)),
        ("period".into(), strval("Q1")),
        ("basis".into(), strval("INCOME")),
        ("ytd_income".into(), money(100_000)),
        ("ytd_expense".into(), money(0)),
        ("prior_advances".into(), money(0)),
        ("employee_contributions_paid".into(), money(0)),
        ("additional_carry_in".into(), money(0)),
        ("individual_entrepreneur".into(), JVal::Bool(false)),
        ("has_employees".into(), JVal::Bool(false)),
    ]);
    for (moved, code, expected) in [
        (2025, "62.01", 6000),
        (2023, "62.01", 1000),
        (2023, "64.92.6", 6000),
    ] {
        tax.insert(
            "regional_election".into(),
            JVal::Object(JObj::from([
                ("okved".into(), strval(code)),
                ("new_rate_num".into(), JVal::Int(1)),
                ("previous_rate_num".into(), JVal::Int(6)),
                ("relocation_year".into(), JVal::Int(moved)),
            ])),
        );
        assert_eq!(
            calculate(TAX, &tax).expect("regional tax")["advance_due"],
            money(expected)
        );
    }
}
