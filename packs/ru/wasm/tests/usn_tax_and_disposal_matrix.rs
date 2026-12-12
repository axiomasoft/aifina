//! Cross-period USN advances, IP carry-forwards, relocation/OKVED 4176-r, and FA disposal matrix.
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::json::{JObj, JVal, as_obj, parse_json, req_obj, req_str};
use aifina_pack_ru_wasm::{dispatch_procedure, math::PackErr};

const CAT: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
const TAX: &str = "RU_USN_TAX_AND_IP_CALC";
const LAT: &str = "RU_USN_KUDIR_LATTICE";
const ROOT: &str = "tax_01J00000000000000000000009";

fn run(p: &str, exp_b: bool, a: [i64; 5], ie: bool, emp: bool, reg: &str) -> Result<JObj, PackErr> {
    let b = if exp_b {
        "INCOME_LESS_EXPENSE"
    } else {
        "INCOME"
    };
    let (i, e, pr, ep, ca) = (a[0], a[1], a[2], a[3], a[4]);
    let s = format!(
        r#"{{"catalog_attrs":{CAT},"tax_year":2026,"period":"{p}","basis":"{b}","ytd_income":{{"minor":"{i}","currency":"RUB"}},"ytd_expense":{{"minor":"{e}","currency":"RUB"}},"prior_advances":{{"minor":"{pr}","currency":"RUB"}},"employee_contributions_paid":{{"minor":"{ep}","currency":"RUB"}},"additional_carry_in":{{"minor":"{ca}","currency":"RUB"}},"individual_entrepreneur":{ie},"has_employees":{emp}{reg}}}"#
    );
    let ds = dispatch_procedure(TAX, &s)?;
    Ok(as_obj(&parse_json(&ds[0].metadata_json)?, "m")?.clone())
}
fn eq(o: &JObj, k: &str, v: i64) {
    let minor = req_obj(o, k).and_then(|m| req_str(m, "minor"));
    assert_eq!(minor.ok(), Some(v.to_string().as_str()));
}

#[test]
fn cross_period_advances_negative_due_and_annual_minimum_only_in_year() {
    let cases = [
        ("Q1", 10_000_000, 6_000_000, 0, 600_000, 600_000, 0),
        ("H1", 12_000_000, 10_000_000, 600_000, -300_000, 300_000, 0),
        ("9M", 20_000_000, 20_000_000, 300_000, -300_000, 0, 0),
        (
            "YEAR", 20_000_000, 20_000_000, 300_000, -100_000, 200_000, 200_000,
        ),
    ];
    for (p, inc, exp, prior, due, ytd, min) in cases {
        let o = run(p, true, [inc, exp, prior, 0, 0], false, false, "").expect(p);
        eq(&o, "advance_due", due);
        eq(&o, "ytd_assessed", ytd);
        eq(&o, "annual_minimum", min);
    }
    let a = [100_000_000, 50_000_000, 0, 0, 500_000];
    let o = run("YEAR", true, a, true, false, "").expect("0%");
    eq(&o, "ytd_assessed", 7_500_000);
    eq(&o, "additional_used", 0);
    eq(&o, "additional_unclaimed", 700_000);
}

#[test]
fn ip_additional_cap_carry_forward_and_employee_floor_cap_on_odd_tie() {
    let cat = parse_json(CAT).expect("cat");
    let c = as_obj(&cat, "c").expect("c");
    let y = req_obj(req_obj(c, "usn_year").expect("y"), "2026").expect("26");
    let fix: i64 = req_str(y, "ip_fixed_minor")
        .expect("f")
        .parse()
        .expect("i64");
    let max: i64 = req_str(y, "ip_max_minor").expect("m").parse().expect("i64");

    let odd = run("Q1", false, [50, 0, 0, 10, 0], false, true, "").expect("floor");
    eq(&odd, "ytd_assessed", 2);
    let o1 = run(
        "Q1",
        false,
        [100_000_000, 0, 0, 0, 100_000],
        true,
        false,
        "",
    )
    .expect("ip");
    let rem = 6_000_000 - fix;
    eq(&o1, "ytd_assessed", 0);
    eq(&o1, "additional_used", rem);
    eq(&o1, "additional_unclaimed", 800_000 - rem);
    let oh = run("YEAR", false, [10_000_000_000, 0, 0, 0, 0], true, false, "").expect("max");
    eq(&oh, "additional_used", max);
    eq(&oh, "additional_unclaimed", 0);
    eq(&oh, "ytd_assessed", 600_000_000 - fix - max);
    assert!(run("Q1", false, [0, 0, 0, 0, 1], false, false, "").is_err());
    assert!(run("Q1", false, [0, 0, 0, 1, 0], false, false, "").is_err());
}

#[test]
fn relocation_quarantine_okved_4176r_exclusions_and_federal_floors() {
    let reg = |ok: &str, nr: i64, pr: i64, rel: Option<i64>| {
        let r = rel
            .map(|y| format!(r#","relocation_year":{y}"#))
            .unwrap_or_default();
        format!(
            r#","regional_election":{{"okved":"{ok}","new_rate_num":{nr},"previous_rate_num":{pr}{r}}}"#
        )
    };
    let n = [1_000_000, 0, 0, 0, 0];
    let q = [
        (2026, 6, 1, 6),
        (2025, 6, 1, 6),
        (2024, 6, 1, 6),
        (2023, 6, 1, 1),
        (2025, 2, 5, 5),
    ];
    for (reloc, pr, nr, exp) in q {
        let r = reg("62.01", nr, pr, Some(reloc));
        let o = run("YEAR", false, n, false, false, &r).expect("rel");
        assert_eq!(o["rate_num"], JVal::Int(exp));
        eq(&o, "advance_due", exp * 10_000);
    }
    for excl in ["64.92.6", "65.11", "65.30", "92.11", "04.11"] {
        let r = reg(excl, 1, 6, Some(2020));
        assert_eq!(
            run("YEAR", false, n, false, false, &r).expect("ex")["rate_num"],
            JVal::Int(6)
        );
    }
    for bad in ["62", "62.1", "62.01.1.1", "AB.01", "6201"] {
        assert!(run("YEAR", false, n, false, false, &reg(bad, 1, 6, None)).is_err());
    }
    for (eb, br, pr) in [(false, 0, 6), (false, 7, 6), (true, 4, 15), (true, 16, 15)] {
        assert!(run("YEAR", eb, n, false, false, &reg("62.01", br, pr, None)).is_err());
    }
    assert!(
        run(
            "YEAR",
            false,
            n,
            false,
            false,
            &reg("62.01", 1, 6, Some(2027))
        )
        .is_err()
    );
}

#[test]
fn fa_disposal_anniversary_3y_and_10y_exact_boundaries() {
    let fa = |life: i64, ev: &str, disp: &str| {
        let p = format!(
            r#"{{"catalog_attrs":{CAT},"rows":[{{"category":"FA_QUARTERLY_SHARE","root_cost_lot_id":"{ROOT}","event_date":"{ev}","commissioned_on":"2026-01-15","paid_on":"2026-01-20","recognized":{{"minor":"0","currency":"RUB"}},"paid_cost":{{"minor":"400000","currency":"RUB"}},"useful_life_months":{life},"pre_transition_asset":false,"recapture_start_on":"2026-06-15","disposed_on":"{disp}"}}]}}"#
        );
        dispatch_procedure(LAT, &p)
    };
    let cases = [
        (36, "2029-06-30", "2029-06-14", "2029-06-15"),
        (180, "2029-06-30", "2029-06-14", "2029-06-15"),
        (181, "2036-06-30", "2036-06-14", "2036-06-15"),
        (240, "2036-06-30", "2036-06-14", "2036-06-15"),
    ];
    for (life, ev, bef, ex) in cases {
        let e = fa(life, ev, bef).expect_err("early");
        assert_eq!(e.code, "aifina.tax.usn_fa_early_disposal_recapture");
        assert!(fa(life, ev, ex).is_ok() && fa(life, "2027-12-31", "2028-01-01").is_ok());
    }
}
