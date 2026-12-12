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

#[test]
fn special_election_12q_and_first_exit_lock_matrix() {
    const LOCK: &str = "aifina.tax.usn_special_vat_lock_12q";
    let eval = |cur: &str, dt: &str, f: bool, u: bool, q: i64| {
        let p = format!(
            r#"{{"catalog_attrs":{CATALOG},"operation":"ASSESS","event_date":"{dt}","current_vat_mode":"{cur}","chosen_vat_mode":"GENERAL_22","cash_receipt":{{"minor":"0","currency":"RUB"}},"ytd_before_receipt":{{"minor":"0","currency":"RUB"}},"headcount":1,"residual_assets":{{"minor":"0","currency":"RUB"}},"first_special_election":{f},"exit_window_used":{u},"completed_special_quarters":{q}}}"#
        );
        let ds = dispatch_procedure(EVAL, &p)?;
        Ok::<_, PackErr>(as_obj(&parse_json(&ds[0].metadata_json)?, "m")?.clone())
    };
    for cur in ["USN_VAT_5", "USN_VAT_7"] {
        for (f, u, hi) in [(true, false, 13), (true, true, 13), (false, false, 12)] {
            for q in i64::from(u || !f)..=hi {
                let ok = q >= 12 || (f && !u && (1..=4).contains(&q));
                match (ok, eval(cur, "2026-10-01", f, u, q)) {
                    (true, Ok(o)) => {
                        let exp = (strval("GENERAL_22"), strval("2026-10-01"), JVal::Bool(true));
                        assert_eq!(
                            (&o["vat_mode"], &o["effective_from"], &o["regime_cut"]),
                            (&exp.0, &exp.1, &exp.2)
                        );
                    }
                    (false, Err(e)) => assert_eq!(e.code, LOCK),
                    (a, r) => panic!("allowed={a} q={q}: {r:?}"),
                }
            }
        }
    }
    for d in ["2026-01-01", "2026-04-01", "2026-07-01", "2026-10-01"] {
        let o = eval("USN_VAT_5", d, true, false, 2).expect("q");
        assert_eq!(o["effective_from"], strval(d));
    }
    for d in ["2026-10-02", "2026-11-01", "2026-02-01", "2026-05-15"] {
        let err = eval("USN_VAT_5", d, true, false, 2).expect_err("bad");
        assert_eq!(err.code, LOCK);
    }
}

#[test]
fn error_precedence_usn_loss_overrides_12q_lock_and_rate_stepups() {
    let cat = parse_json(CATALOG).expect("cat");
    let c = as_obj(&cat, "c").expect("c");
    let pol = req_obj(req_obj(c, "usn").expect("u"), "policy").expect("p");
    let y26 = req_obj(req_obj(c, "usn_year").expect("y"), "2026").expect("26");
    let p = |o, k| req_str(o, k).expect(k).parse::<i128>().expect("i128");
    let (dn, dd) = (p(y26, "deflator_num"), p(y26, "deflator_den"));
    let sc = |k| i64::try_from((p(pol, k) * dn + dd / 2) / dd).expect("i64");
    let (al, hl) = (sc("asset_base_minor"), sc("hard_base_minor"));
    let hc = p(pol, "headcount_limit") as i64;
    let (ph, ex) = (
        p(y26, "prior_hard_minor") as i64,
        p(y26, "exemption_minor") as i64,
    );
    let run = |op: &str, dt: &str, [ytd, ast, pr, h]: [i64; 4], extra: &str| {
        let pj = if pr > 0 {
            format!(r#","prior_year_income":{{"minor":"{pr}","currency":"RUB"}}"#)
        } else {
            String::new()
        };
        let req = format!(
            r#"{{"catalog_attrs":{CATALOG},"operation":"{op}","event_date":"{dt}","cash_receipt":{{"minor":"0","currency":"RUB"}},"ytd_before_receipt":{{"minor":"{ytd}","currency":"RUB"}},"headcount":{h},"residual_assets":{{"minor":"{ast}","currency":"RUB"}}{pj}{extra}}}"#
        );
        let ds = dispatch_procedure(EVAL, &req)?;
        Ok::<_, PackErr>(as_obj(&parse_json(&ds[0].metadata_json)?, "m")?.clone())
    };
    let lk = r#","current_vat_mode":"USN_VAT_5","chosen_vat_mode":"GENERAL_22","first_special_election":true,"exit_window_used":false,"completed_special_quarters":6"#;
    let e6 = run("ASSESS", "2026-10-01", [0, 0, 0, 1], lk).expect_err("q6");
    assert_eq!(e6.code, "aifina.tax.usn_special_vat_lock_12q");
    let o = run("ASSESS", "2026-10-01", [0, 0, 0, hc + 1], lk).expect("loss");
    assert_eq!(o["vat_mode"], strval("OSNO"));
    assert_eq!(o["effective_from"], strval("2026-10-01"));
    assert_eq!(
        (&o["lost_usn"], &o["regime_cut"]),
        (&JVal::Bool(true), &JVal::Bool(true))
    );
    let base = r#","current_vat_mode":"EXEMPT_145","chosen_vat_mode":"USN_VAT_5""#;
    let cases = [
        (
            "ASSESS",
            "2026-08-19",
            [ex + 1, al, 0, 1],
            "USN_VAT_5",
            "2026-09-01",
            false,
        ),
        (
            "ASSESS",
            "2026-08-19",
            [ex + 1, al + 1, 0, 1],
            "OSNO",
            "2026-08-01",
            true,
        ),
        (
            "ASSESS",
            "2026-12-15",
            [hl + 1, 0, 0, 1],
            "OSNO",
            "2026-12-01",
            true,
        ),
        (
            "ASSESS",
            "2026-12-15",
            [ex + 1, 0, 0, 1],
            "USN_VAT_5",
            "2027-01-01",
            false,
        ),
        (
            "ONBOARD",
            "2026-01-15",
            [0, 0, ph + 1, 1],
            "OSNO",
            "2026-01-01",
            true,
        ),
    ];
    for (op, dt, a, em, ee, lost) in cases {
        let out = run(op, dt, a, base).expect(dt);
        assert_eq!(out["vat_mode"], strval(em));
        assert_eq!(out["effective_from"], strval(ee));
        assert_eq!(out["lost_usn"], JVal::Bool(lost));
    }
    for yr in ["2028-06-01", "2029-01-01"] {
        assert!(run("ASSESS", yr, [0, 0, 0, hc + 10], base).is_err());
    }
}
