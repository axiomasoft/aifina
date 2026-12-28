//! Shared Stage 6V quarterly close WASM Art. 170 + NMA monthly split + Section 3 ruble rounding E2E.

mod gl;
pub use gl::{GlBootstrap, bootstrap_gl};

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{close_elections_json, rub_json};

fn assert_rounding(
    entry: &Value,
    dr: &str,
    cr: &str,
    minor: &str,
    diff: &str,
) -> Result<(), String> {
    let ls = entry["posting"]["entries"][0]["lines"]
        .as_array()
        .ok_or("missing rounding GL lines")?;
    assert_eq!(ls.len(), 2);
    for (line, (side, account)) in ls.iter().zip([("debit", dr), ("credit", cr)]) {
        assert_eq!(line["leg"]["side"], side);
        assert_eq!(line["leg"]["accountVersionId"], account);
        assert_eq!(line["leg"]["baseAmount"]["minor"], minor);
        assert_eq!(line["nuAmount"]["minor"], "0");
    }
    assert_eq!(ls[0]["taxDiffCode"], diff);
    Ok(())
}

/// Exercises the quarterly elections, monthly NMA split and Section 3 rounding.
/// A backdated January posting replaces the March close once. Subsequent calls reuse that result.
pub async fn exercise_stage_6v_close(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    gl: &GlBootstrap,
) -> Result<(), String> {
    let stage_in = |exempt: i64, ovh: i64| {
        json!({
            "bookCode": "RSBU", "postingPeriod": "2026-03",
            "stageData": {
                "vat170": {
                    "taxableOnlyVatMinor": rub_json(0), "exemptOnlyVatMinor": rub_json(0),
                    "mixedPoolVatMinor": rub_json(ovh + 1_000_000),
                    "taxableRevenueMinor": rub_json(1_600_000_000), "exemptRevenueMinor": rub_json(400_000_000),
                    "directExemptCostMinor": rub_json(exempt), "allocatedOhrExemptMinor": rub_json(0),
                    "totalAggregateCostMinor": rub_json(1_000_000_000),
                    "monthlyRevenues": [{"month": 1, "taxableRevenueMinor": "500000000", "exemptRevenueMinor": "500000000"}],
                    "objectItems": [
                        {"entryId": "vat19-ovh-q1", "pool": "SHARED_OVERHEAD", "monthInQuarter": 3, "isOsNma": false, "isNma": false, "vatMinor": ovh.to_string()},
                        {"entryId": "vat19-nma-m1", "pool": "SHARED_OVERHEAD", "monthInQuarter": 1, "isOsNma": true, "isNma": true, "vatMinor": "1000000"}
                    ]
                },
                "defaultDirectionId": gl.dir, "defaultArticleId": gl.art
            }
        })
    };
    let set_pol = |tag, allow_5: bool| {
        let mut e = close_elections_json();
        (e["vat5pctRuleEnabled"], e["vatOsMonthlyProportion"]) = (json!(allow_5), json!(true));
        Call::new(
            "ledger.month_close.policy.configure",
            tag,
            json!({"effectiveOn": "2026-03-31", "elections": e}),
        )
    };
    let run_close = |tag| {
        Call::new(
            "ledger.month_close.run",
            tag,
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
        )
    };

    // Run 1: 80,000 ppm + month-1 NMA 19.02 -> 08.04 (500,000) + Section 3 +40 kop (68.02 -> 91.01) + noop.
    write(Call::new(
        "ledger.month_close.inputs.set",
        "vat-mc-inputs-80k",
        stage_in(80_000_000, 6_600_000),
    ))
    .await?;
    write(run_close("vat-mc-run-80k")).await?;
    write(run_close("vat-mc-run-80k-noop")).await?;
    assert_eq!(
        query(
            "fin.month_close_run",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"})
        )
        .await?["runs"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let p1 = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let r1 = p1["rows"].as_array().ok_or("missing separate_prop")?;
    assert_eq!(r1.len(), 1);
    assert_eq!(
        (
            &r1[0]["ratioExemptPpm"],
            &r1[0]["isWithin5pctBarrier"],
            &r1[0]["vatDeducted"]["minor"],
            &r1[0]["vatToCost"]["minor"]
        ),
        (
            &json!(80_000),
            &json!(false),
            &json!("5780000"),
            &json!("1820000")
        )
    );
    let rnd1 = query(
        "fin.journal_entry",
        json!({"entryId": r1[0]["adjustmentEntryId"]}),
    )
    .await?;
    assert_rounding(
        &rnd1,
        &gl.versions["68.02"],
        &gl.versions["91.01"],
        "40",
        "PERM_ART251_EXEMPT",
    )?;

    let tb = query("fin.trial_balance", json!({"currency": "RUB"})).await?;
    let tb_sum = |acc: &str, side: &str| -> i64 {
        tb.as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["bookCode"] == "RSBU" && x["accountVersionId"] == gl.versions[acc])
            .filter_map(|x| x[side]["minor"].as_str()?.parse::<i64>().ok())
            .sum()
    };
    assert_eq!(
        (tb_sum("08.04", "turnoverDr"), tb_sum("19.02", "turnoverCr")),
        (500_000, 1_000_000)
    );

    // Run 2: 42,000 ppm with disabled 5% election -> STILL splits.
    write(set_pol("vat-mc-pol-no5pct", false)).await?;
    write(Call::new(
        "ledger.month_close.inputs.set",
        "vat-mc-inputs-42k-no5",
        stage_in(42_000_000, 6_600_000),
    ))
    .await?;
    write(run_close("vat-mc-run-42k-no5")).await?;
    let p2 = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let r2 = p2["rows"].as_array().ok_or("missing run2")?;
    assert_eq!(r2.len(), 2);
    assert_eq!(
        (
            &r2[1]["ratioExemptPpm"],
            &r2[1]["isWithin5pctBarrier"],
            &r2[1]["vatDeducted"]["minor"],
            &r2[1]["vatToCost"]["minor"]
        ),
        (
            &json!(42_000),
            &json!(false),
            &json!("5780000"),
            &json!("1820000")
        )
    );

    // Run 3: re-enable 5% election at 42,000 ppm -> vatToCost=0 + opposite rounding -50 kop (91.02 -> 68.02) + noop.
    write(set_pol("vat-mc-pol-yes5pct", true)).await?;
    write(Call::new(
        "ledger.month_close.inputs.set",
        "vat-mc-inputs-42k-yes5",
        stage_in(42_000_000, 6_599_990),
    ))
    .await?;
    write(run_close("vat-mc-run-42k-yes5")).await?;
    write(run_close("vat-mc-run-42k-noop")).await?;
    let rs = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let runs = rs["runs"].as_array().ok_or("missing runs3")?;
    assert_eq!(
        (
            runs.len(),
            &runs[0]["status"],
            &runs[1]["status"],
            &runs[2]["status"]
        ),
        (
            3,
            &json!("SUPERSEDED"),
            &json!("SUPERSEDED"),
            &json!("SUCCEEDED")
        )
    );
    let p3 = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let r3 = p3["rows"].as_array().ok_or("missing run3")?;
    assert_eq!(r3.len(), 3);
    let rnd3 = query(
        "fin.journal_entry",
        json!({"entryId": r3[2]["adjustmentEntryId"]}),
    )
    .await?;
    assert_rounding(
        &rnd3,
        &gl.versions["91.02"],
        &gl.versions["68.02"],
        "50",
        "PERM_ART270_NONDED",
    )?;
    let run_filter = json!({"bookCode": "RSBU", "postingPeriod": "2026-03"});
    let prop_filter = json!({"vatPeriod": "2026-Q1"});
    let vat_accounts = ["76.АВ", "68.02", "M.VAT_REC", "M.VAT_PAY"];
    write(gl.memo("vat-next-quarter", "2026-04-01", vat_accounts, 7, 0)?).await?;
    write(gl.memo(
        "vat-other-account",
        "2026-01-31",
        ["19.04", "60.01", "M.VAT_REC", "M.AP"],
        12,
        0,
    )?)
    .await?;
    write(run_close("vat-mc-unchanged-scope")).await?;
    assert_eq!(query("fin.month_close_run", run_filter.clone()).await?, rs);

    // The January adjustment moves the pre-rounding balance from 50 to 75 kopecks past a ruble.
    write(gl.memo("vat-payable-january", "2026-01-31", vat_accounts, 25, 0)?).await?;
    write(run_close("vat-mc-backdated")).await?;
    let replaced = query("fin.month_close_run", run_filter.clone()).await?;
    let runs = replaced["runs"].as_array().ok_or("missing replacement")?;
    assert_eq!(runs.len(), 4);
    assert_eq!(runs[2]["status"], "SUPERSEDED");
    assert_eq!(runs[3]["status"], "SUCCEEDED");
    assert_eq!(runs[3]["supersededRunId"], runs[2]["id"]);
    assert_ne!(runs[3]["inputFingerprint"], runs[2]["inputFingerprint"]);
    let props = query("ru.vat.separate_prop", prop_filter.clone()).await?;
    let rows = props["rows"]
        .as_array()
        .ok_or("missing revised VAT snapshot")?;
    assert_eq!(rows.len(), 4);
    let entry = query(
        "fin.journal_entry",
        json!({"entryId": rows[3]["adjustmentEntryId"]}),
    )
    .await?;
    assert_rounding(
        &entry,
        &gl.versions["91.02"],
        &gl.versions["68.02"],
        "25",
        "PERM_ART270_NONDED",
    )?;

    let balances = query("fin.trial_balance", json!({"currency":"RUB"})).await?;
    let (_, replayed) = write(run_close("vat-mc-backdated-noop")).await?;
    assert!(
        !replayed,
        "fresh key must execute the close fingerprint check"
    );
    assert_eq!(query("fin.month_close_run", run_filter).await?, replaced);
    assert_eq!(query("ru.vat.separate_prop", prop_filter).await?, props);
    assert_eq!(
        query("fin.trial_balance", json!({"currency": "RUB"})).await?,
        balances
    );
    Ok(())
}
