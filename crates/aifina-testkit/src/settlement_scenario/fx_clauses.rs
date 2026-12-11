//! Shared Dual-DB assertions for UE `CBR_PLUS_PCT`, original payment denomination on `FIXED_RATE`,
//! multi-invoice Hamilton UE clearing, and contract-rule effective interval preservation.

use serde_json::{Value, json};

use crate::document_scenario::Call;

use super::checks::assert_money;
use super::fx::FxScenarioState;
use super::fx_conversion_checks::assert_account_turnover;
use super::fx_helpers::{fx_inv, fx_pay, seed_fx_party_contract};

/// Verifies single-applied `CBR_PLUS_PCT` partial settlement, `FIXED_RATE` dual-currency
/// preservation, multi-invoice Hamilton UE clearing, and April/May contract rule intervals.
pub(super) async fn verify_ue_clauses_and_multi_invoice(
    fx: &FxScenarioState,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    // 1. UE CBR_PLUS_PCT (+200 bps, shift -2 -> 91.00 * 1.02 = 92.82) partial settlement!
    let (pct_pay_eid, _) = dispatch(fx_pay(
        "fx-ue-pct-pay1",
        "AR",
        &fx.ue_pct_party,
        &fx.ue_pct_contract,
        &fx.dir,
        &fx.art,
        "2026-04-10",
        4_641_000,
        "RUB",
        "UE_CONTRACT_RATE",
        None,
        false,
    ))
    .await?;
    let pct_after = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.ue_pct_item_id}),
    )
    .await?;
    let pr = pct_after
        .as_array()
        .and_then(|a| a.first())
        .ok_or("ue_pct after partial")?;
    assert_money(&pr["openAmount"], "50000", "USD")?;
    assert_money(&pr["openBuBase"], "4641000", "RUB")?;
    assert_money(&pr["openNuBase"], "4590000", "RUB")?;
    let pct_aud = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": fx.ue_pct_item_id, "evalDate": "2026-04-10"}),
    )
    .await?;
    let pf = pct_aud
        .as_array()
        .and_then(|a| a.first())
        .ok_or("missing ue_pct 2026-04-10 audit")?;
    if pf["newRateNano"].as_i64() != Some(92_820_000_000) {
        return Err(format!("expected 92.82 effective rate, got {pf}"));
    }
    assert_money(&pf["deltaBu"], "-153000", "RUB")?;
    assert_money(&pf["deltaNuRealized"], "51000", "RUB")?;
    assert_money(&pf["settledNuHist"], "4590000", "RUB")?;
    let bu_e = query(
        "fin.journal_entry",
        json!({"entryId": pf["buEntryId"].as_str().ok_or("pct buEntryId")?}),
    )
    .await?;
    let bl = &bu_e["posting"]["entries"][0]["lines"][0];
    assert_money(&bl["leg"]["baseAmount"], "153000", "RUB")?;
    assert_money(&bl["nuAmount"], "0", "RUB")?;
    let nu_e = query(
        "fin.journal_entry",
        json!({"entryId": pf["nuEntryId"].as_str().ok_or("pct nuEntryId")?}),
    )
    .await?;
    let nl = &nu_e["posting"]["entries"][0]["lines"][0];
    assert_money(&nl["leg"]["baseAmount"], "0", "RUB")?;
    assert_money(&nl["nuAmount"], "51000", "RUB")?;
    let pct_pe = query("fin.journal_entry", json!({"entryId": pct_pay_eid})).await?;
    let pl = &pct_pe["posting"]["entries"][0]["lines"];
    assert_money(&pl[0]["leg"]["amount"], "4641000", "RUB")?;
    assert_money(&pl[1]["leg"]["amount"], "50000", "USD")?;

    // 2. UE FIXED_RATE preserves 8,900,000 RUB on bank/cash line & 100,000 USD on UE clearing!
    let (fix_pay_eid, _) = dispatch(fx_pay(
        "fx-ue-fix-pay",
        "AR",
        &fx.ue_fix_party,
        &fx.ue_fix_contract,
        &fx.dir,
        &fx.art,
        "2026-04-15",
        8_900_000,
        "RUB",
        "UE_CONTRACT_RATE",
        None,
        false,
    ))
    .await?;
    let fix_pe = query("fin.journal_entry", json!({"entryId": fix_pay_eid})).await?;
    for book_idx in [0usize, 1] {
        let lines = &fix_pe["posting"]["entries"][book_idx]["lines"];
        assert_money(&lines[0]["leg"]["amount"], "8900000", "RUB")?;
        assert_money(&lines[0]["leg"]["baseAmount"], "8900000", "RUB")?;
        assert_money(&lines[1]["leg"]["amount"], "100000", "USD")?;
        assert_money(&lines[1]["leg"]["baseAmount"], "8900000", "RUB")?;
    }
    let fix_batches = query(
        "fin.settlement_batches",
        json!({"openItemId": fx.ue_fix_item_id}),
    )
    .await?;
    let fb = fix_batches
        .as_array()
        .and_then(|a| a.first())
        .ok_or("missing ue_fix clearing batch")?;
    if !fb["batch"]["fxRealizedEntryId"].is_null() {
        return Err(format!(
            "fixed rate batch must have null fxRealizedEntryId: {fb}"
        ));
    }
    for leg in fb["legs"].as_array().ok_or("fix legs")? {
        assert_money(&leg["deltaAmount"], "-100000", "USD")?;
        assert_money(&leg["deltaBuBase"], "-8900000", "RUB")?;
    }

    // Each invoice rounds separately. Clearing a combined payment must also reconcile the journal.
    for (tag, clause, fixed_rate, turnover) in [
        ("ue-multi", "CBR_SPOT", None, "181"),
        ("ue-fixed-multi", "FIXED_RATE", Some(90_500_000_000), "182"),
    ] {
        let (mp, mc) =
            seed_fx_party_contract(dispatch, tag, "BUYER", "USD", clause, fixed_rate).await?;
        for idx in [1, 2] {
            dispatch(fx_inv(
                &format!("fx-{tag}-inv{idx}"),
                "AR",
                &mp,
                &mc,
                &fx.dir,
                &fx.art,
                "2026-04-11",
                1,
                "USD",
                "UE_CONTRACT_RATE",
            ))
            .await?;
        }
        let (multi_pe_id, _) = dispatch(fx_pay(
            &format!("fx-{tag}-pay"),
            "AR",
            &mp,
            &mc,
            &fx.dir,
            &fx.art,
            "2026-04-12",
            181,
            "RUB",
            "UE_CONTRACT_RATE",
            None,
            false,
        ))
        .await?;
        let multi_pe = query("fin.journal_entry", json!({"entryId": multi_pe_id})).await?;
        let ml = &multi_pe["posting"]["entries"][0]["lines"];
        assert_money(&ml[0]["leg"]["amount"], "181", "RUB")?;
        assert_money(&ml[1]["leg"]["amount"], "2", "USD")?;
        assert_money(&ml[1]["leg"]["baseAmount"], "181", "RUB")?;
        let multi_items = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": mp, "contractId": mc}),
        )
        .await?;
        let mut inv_id = None;
        let mut fx_deltas = Vec::new();
        for it in multi_items.as_array().ok_or("multi items")? {
            assert_money(&it["openAmount"], "0", "USD")?;
            assert_money(&it["openBuBase"], "0", "RUB")?;
            assert_money(&it["openNuBase"], "0", "RUB")?;
            if it["itemKind"].as_str() == Some("AR_INVOICE") {
                inv_id = it["id"].as_str().map(str::to_owned);
                let facts = query(
                    "fin.fx_revaluations",
                    json!({"bookCode":"RSBU", "openItemId": it["id"], "evalDate":"2026-04-12"}),
                )
                .await?;
                for fact in facts.as_array().ok_or("settlement FX facts")? {
                    fx_deltas.push((fact["deltaBu"].clone(), fact["deltaNuRealized"].clone()));
                }
            }
        }
        let residual = if fixed_rate.is_some() { "-1" } else { "1" };
        assert_eq!(fx_deltas.len(), 1);
        assert_money(&fx_deltas[0].0, residual, "RUB")?;
        assert_money(&fx_deltas[0].1, residual, "RUB")?;
        let multi_batches = query(
            "fin.settlement_batches",
            json!({"openItemId": inv_id.ok_or("multi inv id")?}),
        )
        .await?;
        let mb = multi_batches
            .as_array()
            .and_then(|a| a.first())
            .ok_or("missing multi clearing batch")?;
        let (mut dr_amt, mut dr_bu, mut cr_bu) = (0_i64, 0_i64, 0_i64);
        for leg in mb["legs"].as_array().ok_or("multi legs")? {
            let da: i64 = leg["deltaAmount"]["minor"]
                .as_str()
                .ok_or("da")?
                .parse()
                .map_err(|e| format!("{e}"))?;
            let db: i64 = leg["deltaBuBase"]["minor"]
                .as_str()
                .ok_or("db")?
                .parse()
                .map_err(|e| format!("{e}"))?;
            if leg["legRole"].as_str() == Some("DEBIT_OBLIGATION") {
                dr_amt += da;
                dr_bu += db;
            } else {
                cr_bu += db;
            }
        }
        if (dr_amt, dr_bu, cr_bu) != (-2, -181, -181) {
            return Err(format!(
                "multi-invoice UE clearing mismatch: dr_amt={dr_amt} dr_bu={dr_bu} cr_bu={cr_bu}"
            ));
        }
        assert_account_turnover(
            query,
            json!({"bookCode": "RSBU", "currency": "RUB", "partyId": mp, "contractId": mc}),
            "62.31",
            turnover,
            turnover,
            "0",
        )
        .await?;
    }

    // 4. Contract rule interval preservation: scheduling May amendment preserves April rule!
    let (ap, ac) =
        seed_fx_party_contract(dispatch, "ue-amend", "BUYER", "USD", "CBR_SPOT", None).await?;
    dispatch(Call::new(
        "ledger.fx.contract_rule.upsert",
        "fx-amend-apr",
        json!({"rule": {"contractId": ac, "clauseMode": "CBR_PLUS_PCT", "spreadBps": 200, "validFrom": "2026-04-01"}}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.fx.contract_rule.upsert",
        "fx-amend-may",
        json!({"rule": {"contractId": ac, "clauseMode": "CBR_PLUS_PCT", "spreadBps": 500, "validFrom": "2026-05-01"}}),
    ))
    .await?;
    dispatch(fx_inv(
        "fx-amend-inv-apr",
        "AR",
        &ap,
        &ac,
        &fx.dir,
        &fx.art,
        "2026-04-15",
        100_000,
        "USD",
        "UE_CONTRACT_RATE",
    ))
    .await?;
    dispatch(fx_inv(
        "fx-amend-inv-may",
        "AR",
        &ap,
        &ac,
        &fx.dir,
        &fx.art,
        "2026-05-10",
        100_000,
        "USD",
        "UE_CONTRACT_RATE",
    ))
    .await?;
    let amend_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ap, "contractId": ac}),
    )
    .await?;
    let find_by_date = |d: &str| -> Result<&Value, String> {
        amend_items
            .as_array()
            .and_then(|a| a.iter().find(|i| i["economicDate"].as_str() == Some(d)))
            .ok_or_else(|| format!("missing amend invoice for {d}"))
    };
    assert_money(&find_by_date("2026-04-15")?["origBuBase"], "9384000", "RUB")?;
    assert_money(
        &find_by_date("2026-05-10")?["origBuBase"],
        "10500000",
        "RUB",
    )
}
