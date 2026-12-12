//! Cross-period USN advances, IP carry-forwards, relocation/OKVED 4176-r, and FA disposal matrix.
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::json::{JObj, JVal, as_obj, parse_json, req_minor_str, req_obj, req_str};
use aifina_pack_ru_wasm::{dispatch_procedure, math::PackErr};
const CAT: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
const ROOT: &str = "tax_01J00000000000000000000009";
fn run(p: &str, f: u8, a: [i64; 5], reg: &str) -> Result<JObj, PackErr> {
    let b = ["INCOME", "INCOME_LESS_EXPENSE"][usize::from(f & 1)];
    let (ie, emp, [i, e, pr, ep, ca]) = (f & 2 != 0, f & 4 != 0, a);
    let s = format!(
        r#"{{"catalog_attrs":{CAT},"tax_year":2026,"period":"{p}","basis":"{b}","ytd_income":{{"minor":"{i}","currency":"RUB"}},"ytd_expense":{{"minor":"{e}","currency":"RUB"}},"prior_advances":{{"minor":"{pr}","currency":"RUB"}},"employee_contributions_paid":{{"minor":"{ep}","currency":"RUB"}},"additional_carry_in":{{"minor":"{ca}","currency":"RUB"}},"individual_entrepreneur":{ie},"has_employees":{emp}{reg}}}"#
    );
    let ds = dispatch_procedure("RU_USN_TAX_AND_IP_CALC", &s)?;
    Ok(as_obj(&parse_json(&ds[0].metadata_json)?, "m")?.clone())
}
fn mv<const N: usize>(o: &JObj, ks: [&str; N]) -> Result<[i64; N], PackErr> {
    let mut out = [0; N];
    for (dst, k) in out.iter_mut().zip(ks) {
        *dst = req_minor_str(req_obj(o, k)?, "minor")?;
    }
    Ok(out)
}
#[test]
fn cross_period_advances_negative_due_and_annual_minimum_only_in_year() {
    let ks = ["advance_due", "ytd_assessed", "annual_minimum"];
    let chk = |p, i: i64, e: i64, pr: i64, exp: [i64; 3]| {
        let a = [i * 100_000, e * 100_000, pr * 100_000, 0, 0];
        let o = run(p, 1, a, "").expect(p);
        assert_eq!(mv(&o, ks).expect(p), exp.map(|x| x * 100_000));
    };
    chk("Q1", 100, 60, 0, [6, 6, 0]);
    chk("H1", 120, 100, 6, [-3, 3, 0]);
    chk("9M", 200, 200, 3, [-3, 0, 0]);
    chk("YEAR", 200, 200, 3, [-1, 2, 2]);
    let o = run("YEAR", 3, [100_000_000, 50_000_000, 0, 0, 500_000], "").expect("0%");
    let k2 = ["ytd_assessed", "additional_used", "additional_unclaimed"];
    assert_eq!(mv(&o, k2).expect("k2"), [7_500_000, 0, 700_000]);
}
#[test]
fn ip_additional_cap_carry_forward_and_employee_floor_cap_on_odd_tie() {
    let cat = parse_json(CAT).expect("cat");
    let c = as_obj(&cat, "c").expect("c");
    let y = req_obj(req_obj(c, "usn_year").expect("y"), "2026").expect("26");
    let fix: i64 = req_str(y, "ip_fixed_minor").expect("f").parse().expect("i");
    let max: i64 = req_str(y, "ip_max_minor").expect("m").parse().expect("i");
    let k2 = ["ytd_assessed", "additional_used", "additional_unclaimed"];
    let of = run("Q1", 4, [50, 0, 0, 10, 0], "").expect("fl");
    assert_eq!(mv(&of, ["ytd_assessed"]).expect("fl"), [2]);
    let rem = 6_000_000 - fix;
    let o1 = run("Q1", 2, [100_000_000, 0, 0, 0, 100_000], "").expect("ip");
    assert_eq!(mv(&o1, k2).expect("ip"), [0, rem, 800_000 - rem]);
    let oh = run("YEAR", 2, [10_000_000_000, 0, 0, 0, 0], "").expect("max");
    assert_eq!(mv(&oh, k2).expect("max"), [600_000_000 - fix - max, max, 0]);
    assert!(run("Q1", 0, [0, 0, 0, 0, 1], "").is_err());
    assert!(run("Q1", 0, [0, 0, 0, 1, 0], "").is_err());
}
#[test]
fn relocation_quarantine_okved_4176r_exclusions_and_federal_floors() {
    let reg = |ok: &str, nr: i64, pr: i64, rel: Option<i64>| {
        let r = rel.map_or_else(String::new, |y| format!(r#","relocation_year":{y}"#));
        format!(
            r#","regional_election":{{"okved":"{ok}","new_rate_num":{nr},"previous_rate_num":{pr}{r}}}"#
        )
    };
    let n = [1_000_000, 0, 0, 0, 0];
    let chk = |y, pr, nr, exp| {
        let o = run("YEAR", 0, n, &reg("62.01", nr, pr, Some(y))).expect("rel");
        let a = mv(&o, ["advance_due"]).expect("adv");
        assert!(o["rate_num"] == JVal::Int(exp) && a == [exp * 10_000]);
    };
    chk(2026, 6, 1, 6);
    chk(2025, 6, 1, 6);
    chk(2024, 6, 1, 6);
    chk(2023, 6, 1, 1);
    chk(2025, 2, 5, 5);
    for ex in ["64.92.6", "65.11", "65.30", "92.11", "04.11"] {
        let o = run("YEAR", 0, n, &reg(ex, 1, 6, Some(2020))).expect("ex");
        assert_eq!(o["rate_num"], JVal::Int(6));
    }
    for bad in ["62", "62.1", "62.01.1.1", "AB.01", "6201"] {
        assert!(run("YEAR", 0, n, &reg(bad, 1, 6, None)).is_err());
    }
    for (f, br, pr) in [(0, 0, 6), (0, 7, 6), (1, 4, 15), (1, 16, 15)] {
        assert!(run("YEAR", f, n, &reg("62.01", br, pr, None)).is_err());
    }
    assert!(run("YEAR", 0, n, &reg("62.01", 1, 6, Some(2027))).is_err());
}
#[test]
fn fa_disposal_anniversary_3y_and_10y_exact_boundaries() {
    let fa = |life: i64, ev: &str, disp: &str| {
        let p = format!(
            r#"{{"catalog_attrs":{CAT},"rows":[{{"category":"FA_QUARTERLY_SHARE","root_cost_lot_id":"{ROOT}","event_date":"{ev}","commissioned_on":"2026-01-15","paid_on":"2026-01-20","recognized":{{"minor":"0","currency":"RUB"}},"paid_cost":{{"minor":"400000","currency":"RUB"}},"useful_life_months":{life},"pre_transition_asset":false,"recapture_start_on":"2026-06-15","disposed_on":"{disp}"}}]}}"#
        );
        dispatch_procedure("RU_USN_KUDIR_LATTICE", &p)
    };
    for (l, y) in [(36, 2029), (180, 2029), (181, 2036), (240, 2036)] {
        let (ev, bef, ex) = (
            format!("{y}-06-30"),
            format!("{y}-06-14"),
            format!("{y}-06-15"),
        );
        let code = fa(l, &ev, &bef).expect_err("early").code;
        assert_eq!(code, "aifina.tax.usn_fa_early_disposal_recapture");
        assert!(fa(l, &ev, &ex).is_ok() && fa(l, "2027-12-31", "2028-01-01").is_ok());
    }
}
