use super::*;
use aifina_core::canonicalize_jcs_string;
use aifina_pack_ru_wasm::{dispatch_procedure, vat::DeltaOut};

const CASH: &str = "RU_PAYROLL_CASH_WITHHOLDING";
const CONTRIB: &str = "RU_PAYROLL_MONTHLY_CONTRIBUTIONS";
const MAIN: &str = "RES_MAIN_5STEP";
const NORTH: &str = "RES_RKSN_2STEP";
const ORG: &str = "org_01J00000000000000000000001";
const PERSON: &str = "pty_01J00000000000000000000001";

fn catalog() -> Result<Value, Box<dyn std::error::Error>> {
    let candidate = prepare_release("2026.10.0", vec![])?;
    let (manifest, data) = candidate.parse()?;
    assert_eq!(
        manifest.wasm_module_sha256,
        Some(hex::encode(Sha256::digest(
            candidate.module.as_ref().expect("component")
        )))
    );
    Ok(json!(data.catalog_attrs))
}

fn money(minor: i64) -> Value {
    json!({"minor":minor.to_string(),"currency":"RUB"})
}

fn run(code: &str, facts: &Value) -> Vec<(DeltaOut, Value)> {
    let wire = canonicalize_jcs_string(facts).expect("canonical facts");
    dispatch_procedure(code, &wire)
        .expect("payroll procedure")
        .into_iter()
        .map(|d| {
            let m: Value = serde_json::from_str(&d.metadata_json).expect("delta metadata");
            assert_eq!(
                canonicalize_jcs_string(&m).expect("canonical metadata"),
                d.metadata_json
            );
            assert!(d.tax_minor >= 0 && d.base_minor >= 0);
            (d, m)
        })
        .collect()
}

fn prior(month: &str) -> Value {
    json!({"period_month":month,"gross_ytd":{},"gross_month":{},"deduction_ytd":{},
        "deduction_month":{},"calculated":{},"credit":{}})
}

fn taxes(rows: &[(DeltaOut, Value)]) -> BTreeMap<&str, i64> {
    rows.iter()
        .filter(|(d, _)| d.entry_kind == "TAX_WITHHELD")
        .map(|(d, m)| (m["kbk"].as_str().expect("KBK"), d.tax_minor))
        .collect()
}

#[test]
fn cash_withholding_by_budget_code() -> Result<(), Box<dyn std::error::Error>> {
    let mut batch = json!({"currency":"RUB","cash_date":"2026-01-20","children":2,
        "catalog_attrs":catalog()?,"cash_bases":{(MAIN):money(40_000_000),"2006":money(48_000_000)},
        "prior":prior("2026-01")});
    let baseline: Value =
        serde_json::from_str(include_str!("../../../atcp/baseline/payroll_catalog.json"))?;
    let [main1, main2, main3, main4, main5, north1, north2] = [
        "MAIN_STEP1_13PCT",
        "MAIN_STEP2_15PCT",
        "MAIN_STEP3_18PCT",
        "MAIN_STEP4_20PCT",
        "MAIN_STEP5_22PCT",
        "RKSN_2006_STEP1_13PCT",
        "RKSN_2006_STEP2_15PCT",
    ]
    .map(|key| baseline["kbk"][key].as_str().expect("inventory KBK"));
    let dividends: [Value; 2] = serde_json::from_str(
        batch["catalog_attrs"]["payroll_pit_steps"]["RES_DIV_2STEP"]["brackets"]
            .as_str()
            .expect("dividend inventory"),
    )?;
    let [div1, div2] = dividends
        .each_ref()
        .map(|row| row["kbk"].as_str().expect("dividend KBK"));
    let jan = run(CASH, &batch);
    let deductions = |rows: &[(DeltaOut, Value)]| {
        rows.iter()
            .filter(|(d, _)| d.entry_kind == "PIT_DEDUCTION")
            .map(|(d, _)| i64::from(d.sign) * d.base_minor)
            .sum::<i64>()
    };
    assert_eq!(deductions(&jan), 420_000);
    assert_eq!(
        taxes(&jan),
        BTreeMap::from([(main1, 5_145_400), (north1, 6_240_000)])
    );
    batch["prior"]["gross_ytd"] = json!({(MAIN):money(40_000_000),(NORTH):money(48_000_000)});
    batch["prior"]["deduction_ytd"][MAIN] = money(420_000);
    batch["prior"]["calculated"] = json!({(main1):money(5_145_400),(north1):money(6_240_000)});
    batch["prior"]["period_month"] = json!("2026-02");
    batch["cash_date"] = json!("2026-02-20");
    let feb = run(CASH, &batch);
    assert_eq!(deductions(&feb), 0);
    assert_eq!(taxes(&feb)[main1], 5_200_000);

    batch["cash_date"] = json!("2026-01-28");
    batch["prior"]["period_month"] = json!("2026-01");
    batch["prior"]["gross_month"] = batch["prior"]["gross_ytd"].clone();
    batch["prior"]["deduction_month"] = batch["prior"]["deduction_ytd"].clone();
    assert_eq!(deductions(&run(CASH, &batch)), -420_000);

    batch["cash_date"] = json!("2026-11-20");
    batch["prior"] = prior("2026-11");
    batch["prior"]["gross_ytd"] = json!({(MAIN):money(3_930_000_000),(NORTH):money(530_000_000)});
    batch["prior"]["deduction_ytd"][MAIN] = money(420_000);
    batch["prior"]["calculated"] = json!({
        (main1):money(31_200_000),(main2):money(39_000_000),
        (main3):money(270_000_000),(main4):money(385_916_000),
        (north1):money(65_000_000),(north2):money(4_500_000)});
    batch["cash_bases"] = json!({(MAIN):money(1_300_000_000),(NORTH):money(30_000_000)});
    assert_eq!(
        taxes(&run(CASH, &batch)),
        BTreeMap::from([
            (main4, 214_084_000),
            (main5, 50_507_600),
            (north2, 4_500_000)
        ])
    );
    batch["cash_date"] = json!("2026-12-28");
    batch["prior"] = prior("2026-12");
    batch["cash_bases"] = json!({"RES_DIV_2STEP":money(250_000_000)});
    let dec = run(CASH, &batch);
    assert_eq!(
        taxes(&dec),
        BTreeMap::from([(div1, 31_200_000), (div2, 1_500_000)])
    );
    for (_, m) in dec {
        assert_eq!(m["ens_window"], "34/13");
        assert_eq!(m["payment_due"], "2026-12-30");
        assert_eq!(m["notification_due"], "2026-12-30");
    }
    batch["prior"]["calculated"][div2] = money(1_600_000);
    let credit = run(CASH, &batch);
    let (d, m) = credit
        .iter()
        .find(|(_, m)| m["kbk"] == div2)
        .expect("overwithholding");
    assert_eq!(d.tax_minor, 0);
    assert_eq!(m["credit"], money(100_000));
    batch["prior"]["calculated"][div2] = money(1_500_000);
    batch["prior"]["credit"][div2] = m["credit"].clone();
    batch["cash_bases"]["RES_DIV_2STEP"] = money(251_000_000);
    assert_eq!(taxes(&run(CASH, &batch))[div2], 50_000);
    batch["cash_bases"]["RES_DIV_2STEP"]["currency"] = json!("USD");
    assert!(dispatch_procedure(CASH, &canonicalize_jcs_string(&batch)?).is_err());
    Ok(())
}

#[test]
fn monthly_contribution_buckets() -> Result<(), Box<dyn std::error::Error>> {
    let row = |amount, gph, insured| {
        json!({"org_id":ORG,"person_id":PERSON,"for_period_month":"2026-11",
        "taxable":money(amount),"injury_earnings":money(amount),"is_gph":gph,"gph_trauma_insured":insured})
    };
    let mut batch = json!({"org_id":ORG,"person_id":PERSON,"for_period_month":"2026-11",
        "currency":"RUB","catalog_attrs":catalog()?,"prior":{"year":2026,"base_ytd":money(295_000_000),"deficit":money(0)},
        "earnings":[row(8_000_000,false,false),row(2_000_000,true,true)],
        "employer_profile":{"is_sme":true,"primary_okved":"26.20","share_verified":true,"total_income":money(100),
        "profile_income":money(84),"injury_rate_num":2,"injury_rate_den":1000}});
    let rows = run(CONTRIB, &batch);
    let bases = |rows: &[(DeltaOut, Value)]| {
        rows[..4]
            .iter()
            .map(|(d, _)| d.base_minor)
            .collect::<Vec<_>>()
    };
    assert_eq!(bases(&rows), [2_900_000, 1_163_950, 0, 5_936_050]);
    assert_eq!(
        rows[..4].iter().map(|(d, _)| d.tax_minor).sum::<i64>(),
        1_936_164
    );
    assert_eq!(rows[4].0.tax_minor, 20_000);
    assert_eq!(rows[4].0.gl_account_code.as_deref(), Some("69.11"));
    batch["employer_profile"]["profile_income"] = money(68);
    batch["earnings"][1]["gph_trauma_insured"] = json!(false);
    let general = run(CONTRIB, &batch);
    assert_eq!(bases(&general), [2_900_000, 7_100_000, 0, 0]);
    assert_eq!(general[4].0.tax_minor, 16_000);
    batch["earnings"] = json!([row(-750, false, false)]);
    let deficit = run(CONTRIB, &batch);
    assert_eq!(bases(&deficit), [0; 4]);
    assert_eq!(deficit[0].1["deficit"], money(750));
    batch["prior"]["deficit"] = deficit[0].1["deficit"].clone();
    batch["earnings"] = json!([row(1000, false, false)]);
    assert_eq!(bases(&run(CONTRIB, &batch)), [250, 0, 0, 0]);
    batch["catalog_attrs"]["payroll_statutory"]["2026"]["injury_rounding"] = json!("FLOOR");
    assert!(dispatch_procedure(CONTRIB, &canonicalize_jcs_string(&batch)?).is_err());
    Ok(())
}
