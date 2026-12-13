//! Run the statutory payroll vectors against the release procedures and earnings planner.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_config_payroll::application::earnings::{
    EarningsMonth, EarningsPart, Event, Snapshot, calculate,
};
use aifina_core::{BusinessDate, DateRange, Money, PrefixedUlid, canonicalize_jcs_string};
use aifina_testkit::month_close_fixtures::rub_json;
use serde_json::{Value, json};
#[path = "../../aifina-testkit/fixtures/payroll/earnings.rs"]
mod fixture;

fn minor(v: &Value) -> i64 {
    serde_json::from_value::<Money>(v.clone()).unwrap().minor
}

#[test]
fn statutory_payroll_corpus() -> Result<(), Box<dyn std::error::Error>> {
    let release =
        aifina_pack_ru_pack_builder::release_candidate::prepare_release("2026.10.0", vec![])?;
    let (_, pack) = release.parse()?;
    let attrs = &pack.catalog_attrs;
    let procedure = |key, mut batch: Value| {
        batch["catalog_attrs"] = json!(attrs);
        batch["currency"] = json!("RUB");
        aifina_pack_ru_wasm::dispatch_procedure(key, &canonicalize_jcs_string(&batch).unwrap())
            .unwrap()
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/statutory_harness/vectors");
    for (family, want) in [
        ("06_ndfl_5step_rksn_deductions", 32),
        ("08_avg_earnings_540_fssp_99", 24),
    ] {
        let mut count = 0;
        for file in std::fs::read_dir(root.join(family))? {
            let v: Value = serde_json::from_slice(&std::fs::read(file?.path())?)?;
            let id = v["id"].as_str().unwrap();
            let expected = &v["expected_registers"];
            let f = &v["commands"][0]["facts"];
            let actual = match v["commands"][0]["op"].as_str().unwrap() {
                "pay.severance" => {
                    let day = BusinessDate::parse("2026-01-01")?;
                    let daily = minor(&f["daily"]);
                    let annual = serde_json::from_value(f["working_days"].clone())?;
                    let source = PrefixedUlid::generate("doc")?;
                    let gross = fixture::with_snapshot(
                        &source,
                        DateRange::new(day, day)?,
                        Event::Severance(0, annual),
                        |s| {
                            let mut months = s.months.to_vec();
                            for m in &mut months {
                                m.parts[0].amounts = (
                                    Money::new(daily * 30, s.currency).unwrap(),
                                    Money::new(0, s.currency).unwrap(),
                                );
                            }
                            calculate(
                                &Snapshot {
                                    months: &months,
                                    event: Event::Severance(0, annual),
                                    reserve: None,
                                    ..*s
                                },
                                attrs,
                                [3; 32],
                            )
                            .unwrap()
                            .amounts
                            .1
                        },
                    );
                    if id == "PAY-SEVERANCE-006" {
                        assert_eq!(gross.minor, 711504);
                    }
                    assert_eq!(json!(gross), expected["severance"], "{id}");
                    count += 1;
                    continue;
                }
                "pay.withhold" => {
                    let claim = match f["limit_percent"].as_i64().unwrap() {
                        20 => "EMPLOYER_OFFSET",
                        50 => "GENERAL_DEBT",
                        70 => "ALIMONY_CHILDREN",
                        _ => panic!("{id}"),
                    };
                    let deltas = procedure(
                        "RU_PAYROLL_GARNISHMENT",
                        json!({
                            "payout_date":"2026-01-20","income_code":"1","net_event":f["net_pay"],"net_mtd":f["net_pay"],
                            "prior_withheld_mtd":rub_json(0),"subsistence":{"regional_pm":f["protected"]},
                            "orders":[{"order_id":PrefixedUlid::generate("ord")?,"claim_kind":claim,"share_bps":7000,
                            "remaining_debt":f["claim"],"preserve_subsistence_pm":minor(&f["protected"])>0}]
                        }),
                    );
                    let summary = deltas
                        .iter()
                        .find(|r| r.entry_kind == "GARNISHMENT_SUMMARY")
                        .unwrap();
                    assert_eq!(
                        deltas
                            .iter()
                            .filter(|r| r.entry_kind == "GARNISHMENT_WITHHOLDING")
                            .map(|r| r.tax_minor)
                            .sum::<i64>(),
                        summary.tax_minor
                    );
                    summary.tax_minor
                }
                op @ ("pit.annual" | "payroll.month_close") => {
                    let mut total = 0;
                    let annual = op == "pit.annual";
                    let mut prior = json!({"calculated":{},"credit":{},"gross_ytd":{},"deduction_ytd":{},"gross_month":{},"deduction_month":{}});
                    for command in v["commands"].as_array().unwrap() {
                        let facts = &command["facts"];
                        let (date, bases, children) = if annual {
                            let name = if facts["base"] == "MAIN" {
                                "RES_MAIN_5STEP"
                            } else {
                                "2006"
                            };
                            ("2026-01-20", json!({(name):facts["income"]}), 0)
                        } else {
                            (
                                facts["payoutDate"].as_str().unwrap(),
                                json!({"RES_MAIN_5STEP":facts["mainGrossMonthMinor"],"2006":facts["rksnCode2006MonthMinor"]}),
                                2,
                            )
                        };
                        prior["period_month"] = json!(&date[..7]);
                        let rows = procedure(
                            "RU_PAYROLL_CASH_WITHHOLDING",
                            json!({"cash_date":date,"cash_bases":bases,"children":children,"prior":prior}),
                        );
                        let mut tax = 0;
                        for row in rows.iter().filter(|r| r.entry_kind == "TAX_WITHHELD") {
                            let m: Value = serde_json::from_str(&row.metadata_json)?;
                            let kbk = m["kbk"].as_str().unwrap();
                            tax += row.tax_minor;
                            if !annual {
                                let field = if m["base_group"] == "RES_MAIN_5STEP" {
                                    "withheldMainByKbkMinor"
                                } else {
                                    "withheldRksnByKbkMinor"
                                };
                                assert_eq!(
                                    rub_json(row.tax_minor),
                                    facts[field][kbk],
                                    "{id} {date}"
                                );
                                assert_eq!(m["payment_due"], facts["ensPaymentDueDate"]);
                                let old = &prior["calculated"][kbk];
                                prior["calculated"][kbk] = rub_json(
                                    row.tax_minor + if old.is_null() { 0 } else { minor(old) },
                                );
                            }
                        }
                        if !annual {
                            assert_eq!(rub_json(tax), facts["totalWithheldMonthMinor"]);
                            prior["gross_ytd"] = json!({"RES_MAIN_5STEP":facts["mainGrossYtdMinor"],"RES_RKSN_2STEP":facts["rksnBaseYtdMinor"]});
                            prior["deduction_ytd"] = json!({"RES_MAIN_5STEP":rub_json(420000)});
                        }
                        total += tax;
                    }
                    total
                }
                _ => panic!("{id}"),
            };
            let field = if id.starts_with("NDFL") {
                "totalAnnualNdflWithheldMinor"
            } else {
                "withheld"
            };
            assert_eq!(rub_json(actual), expected[field], "{id}");
            count += 1;
        }
        assert_eq!(count, want);
    }
    Ok(())
}
