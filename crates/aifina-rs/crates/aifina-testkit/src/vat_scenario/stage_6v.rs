//! Shared Stage 6V quarterly close WASM Art. 170 + NMA monthly split + Section 3 ruble rounding E2E.

use std::collections::BTreeMap;

use aifina_core::PartyId;
use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{close_elections_json, new_id, primary_memo_payload, rub_json};

const STATUTORY_COA: &str =
    include_str!("../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT_COA: &str =
    include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

/// Bootstrapped GL context providing resolved account version IDs and default close dimensions.
pub struct GlBootstrap {
    /// Direction ID for Stage 6V close inputs.
    pub dir: String,
    /// Article ID for Stage 6V close inputs.
    pub art: String,
    /// Resolved RSBU/MGMT account version IDs keyed by code.
    pub versions: BTreeMap<String, String>,
}

/// Bootstraps RSBU + MGMT CoA, month-close policy, and posts live 2026-03 revenue, `19.04`, `19.02`,
/// and `76.AV -> 68.02` (`11,500,040`) so Stage 6V exercises NMA `19.02` + Section 3 rounding (`+40` / `-50`).
pub async fn bootstrap_gl(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<GlBootstrap, String> {
    for (tag, profile) in [
        ("vat-coa-rsbu", STATUTORY_COA),
        ("vat-coa-mgmt", MANAGEMENT_COA),
    ] {
        write(Call::new(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs": profile, "currency": "RUB", "effectiveOn": "2024-01-01"}),
        ))
        .await?;
    }
    let (dir, art, party, contract) = (
        new_id("dir")?,
        new_id("art")?,
        PartyId::generate().to_string(),
        new_id("cnt")?,
    );
    write(Call::new(
        "org.direction.create",
        "vat-mc-dir",
        json!({"id": dir, "name": "VatCloseOps"}),
    ))
    .await?;
    write(Call::new("org.article.create", "vat-mc-art", json!({"id": art, "name": "VatCloseArt", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}))).await?;
    write(Call::new(
        "party.create",
        "vat-mc-party",
        json!({"id": party, "kind": "org", "name": "VatCloseParty"}),
    ))
    .await?;
    write(Call::new("party.contract.create", "vat-mc-cnt", json!({"id": contract, "partyId": party, "number": "VC-1", "signedOn": "2026-01-01", "currency": "RUB", "contractKind": "SUPPLIER", "fxClauseMode": "NONE", "fxSpreadBps": 0}))).await?;
    let mut elec = close_elections_json();
    (elec["vat5pctRuleEnabled"], elec["vatOsMonthlyProportion"]) = (json!(true), json!(true));
    write(Call::new(
        "ledger.month_close.policy.configure",
        "vat-mc-policy",
        json!({"effectiveOn": "2026-03-31", "elections": elec}),
    ))
    .await?;

    let (mut vref, mut versions) = (BTreeMap::new(), BTreeMap::new());
    for (book, code) in [
        ("RSBU", "62.01"),
        ("RSBU", "90.01.1"),
        ("RSBU", "19.04"),
        ("RSBU", "19.02"),
        ("RSBU", "08.04"),
        ("RSBU", "60.01"),
        ("RSBU", "68.02"),
        ("RSBU", "76.АВ"),
        ("RSBU", "91.01"),
        ("RSBU", "91.02"),
        ("MGMT", "M.AR"),
        ("MGMT", "M.REV"),
        ("MGMT", "M.VAT_REC"),
        ("MGMT", "M.VAT_PAY"),
        ("MGMT", "M.AP"),
    ] {
        let p = query("coa.account.as_of", json!({"bookScope": book, "code": code, "slice": {"validOn": "2026-03-31", "knownAtMs": 4_000_000_000_000_i64}})).await?;
        let id = p["id"]
            .as_str()
            .ok_or_else(|| format!("missing {book}:{code}"))?
            .to_owned();
        vref.insert(code, id.clone());
        versions.insert(code.to_owned(), id);
    }
    let post = |tag, dt, dr: &str, cr: &str, mdr: &str, mcr: &str, bu: i64, nu: i64| {
        let mut b = primary_memo_payload(
            &vref, dt, "2026-Q1", &dir, &art, &party, &contract, dr, cr, mdr, mcr, bu, nu, None,
        );
        let slots = |c: &str| match c {
            "60.01" | "62.01" | "76.АВ" | "M.AP" | "M.AR" => {
                json!({"partyId": party, "contractId": contract})
            }
            "19.02" | "19.04" | "68.02" | "M.VAT_REC" | "M.VAT_PAY" => json!({}),
            _ => json!({"directionId": dir, "articleId": art}),
        };
        for (ei, codes) in [(0, [dr, cr]), (1, [mdr, mcr])] {
            for (li, c) in codes.into_iter().enumerate() {
                b["entries"][ei]["lines"][li]["leg"]["hotSlots"] = slots(c);
            }
        }
        Call::new("ledger.post_manual_memo", tag, b)
    };
    for (tag, dt, dr, cr, mdr, mcr, bu, nu) in [
        (
            "vat-mc-rev-2026-03",
            "2026-03-20",
            "62.01",
            "90.01.1",
            "M.AR",
            "M.REV",
            20_000_000,
            20_000_000,
        ),
        (
            "vat-mc-vat19-2026-03",
            "2026-03-22",
            "19.04",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            6_600_000,
            0,
        ),
        (
            "vat-mc-vat1902-2026-03",
            "2026-03-22",
            "19.02",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            1_000_000,
            0,
        ),
        (
            "vat-mc-vat68-2026-03",
            "2026-03-25",
            "76.АВ",
            "68.02",
            "M.VAT_REC",
            "M.VAT_PAY",
            11_500_040,
            0,
        ),
    ] {
        write(post(tag, dt, dr, cr, mdr, mcr, bu, nu)).await?;
    }
    Ok(GlBootstrap { dir, art, versions })
}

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
    assert_eq!(
        (
            &ls[0]["leg"]["accountVersionId"],
            &ls[1]["leg"]["accountVersionId"],
            &ls[0]["leg"]["baseAmount"]["minor"]
        ),
        (&json!(dr), &json!(cr), &json!(minor))
    );
    assert_eq!(
        (
            &ls[0]["nuAmount"]["minor"],
            &ls[1]["nuAmount"]["minor"],
            &ls[0]["taxDiffCode"]
        ),
        (&json!("0"), &json!("0"), &json!(diff))
    );
    Ok(())
}

/// Exercises production `ledger.month_close.run` Stage 6V across 3 runs:
/// `80,000 ppm` + month-1 NMA (`19.02 -> 08.04`) + `+40` kop rounding, `42,000 ppm` with disabled 5%
/// election, and `42,000 ppm` with enabled 5% election + opposite `-50` kop rounding + idempotent noops.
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
    Ok(())
}
