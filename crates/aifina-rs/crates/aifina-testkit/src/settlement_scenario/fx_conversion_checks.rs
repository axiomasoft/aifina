//! Shared Dual-DB assertions for functional-currency guards, automatic in-transaction `52`
//! spot revaluation during currency conversions, and statutory `57.01` transit turnover/balance.

use aifina_core::DocumentId;
use serde_json::{Value, json};

use crate::document_scenario::Call;

use super::checks::{assert_money, id};
use super::fx::FxScenarioState;
use super::fx_helpers::{fx_policy_call, money_val};

pub(super) async fn assert_account_turnover(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    filters: Value,
    code: &str,
    exp_dr: &str,
    exp_cr: &str,
    exp_net: &str,
) -> Result<(), String> {
    let bal = query("fin.settlement_balances", filters).await?;
    let row = bal
        .as_array()
        .and_then(|a| a.iter().find(|r| r["accountCode"].as_str() == Some(code)))
        .ok_or_else(|| format!("missing settlement_balances row for `{code}` in {bal}"))?;
    assert_money(&row["turnoverDr"], exp_dr, "RUB")?;
    assert_money(&row["turnoverCr"], exp_cr, "RUB")?;
    assert_money(&row["netBalance"], exp_net, "RUB")
}

/// Verifies single-applied `CBR_PLUS_PCT` month-end valuation and rejects EUR functional-currency
/// mismatch on RUB-carried open items before posting.
pub(super) async fn verify_month_end_ue_and_currency_guard(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ue_pct_item_id: &str,
    close_run_id: &str,
) -> Result<(), String> {
    let pct_post = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": ue_pct_item_id}),
    )
    .await?;
    let pct_row = pct_post
        .as_array()
        .and_then(|a| a.first())
        .ok_or("pct after me")?;
    assert_money(&pct_row["origBuBase"], "9180000", "RUB")?;
    assert_money(&pct_row["openBuBase"], "9435000", "RUB")?;
    assert_money(&pct_row["openNuBase"], "9180000", "RUB")?;
    let pct_aud = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": ue_pct_item_id, "closeRunId": close_run_id}),
    )
    .await?;
    let (reversal, pf) = super::fx_helpers::rerun_facts(&pct_aud)?;
    assert_money(&reversal["deltaBu"], "-255000", "RUB")?;
    if pf["newRateNano"].as_i64() != Some(94_350_000_000) {
        return Err(format!("expected single-applied rate 94.35, got {pf}"));
    }
    assert_money(&pf["deltaBu"], "255000", "RUB")?;
    assert_money(&pf["deltaNuRealized"], "0", "RUB")?;
    let pf_eid = pf["buEntryId"].as_str().ok_or("ue_pct buEntryId")?;
    let pf_entry = query("fin.journal_entry", json!({"entryId": pf_eid})).await?;
    let line0 = &pf_entry["posting"]["entries"][0]["lines"][0];
    assert_money(&line0["leg"]["baseAmount"], "255000", "RUB")?;
    assert_money(&line0["nuAmount"], "0", "RUB")?;

    let aud_before = query("fin.fx_revaluations", json!({"bookCode": "RSBU"})).await?;
    if dispatch(Call::new(
        "ledger.fx.revalue",
        "fx-me-eur-mismatch",
        json!({
            "bookCode": "RSBU", "trigger": "MONTH_END_STAGE2", "evalDate": "2026-03-31",
            "functionalCurrency": "EUR", "closeRunId": id("run")?, "rounding": "HALF_UP"
        }),
    ))
    .await
    .is_ok()
    {
        return Err("revaluation into EUR on RUB-carried open items must fail".into());
    }
    let aud_after = query("fin.fx_revaluations", json!({"bookCode": "RSBU"})).await?;
    if aud_after.as_array().map(Vec::len) != aud_before.as_array().map(Vec::len) {
        return Err("functional currency mismatch must not persist audit rows".into());
    }
    Ok(())
}

/// Verifies spot functional-currency guard, automatic `52` spot revaluation inside `convert_currency`
/// (both OSNO EUR and USN USD), and statutory `57.01` transit turnover/closing balance.
pub(super) async fn verify_spot_guards_and_conversions(
    fx: &FxScenarioState,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    // 1. Reject spot functional currency mismatch (EUR against RUB-carried account 52)!
    let aud_pre_spot = query("fin.fx_revaluations", json!({"bookCode": "RSBU"})).await?;
    if dispatch(Call::new(
        "ledger.fx.revalue",
        "fx-spot-eur-mismatch",
        json!({
            "bookCode": "RSBU", "trigger": "ACCOUNT_OPERATION", "evalDate": "2026-04-20",
            "functionalCurrency": "EUR", "includeOpenItems": false, "rounding": "HALF_UP",
            "spotTargets": [{"accountCode": "52", "currency": "USD", "directionId": fx.dir, "articleId": fx.art}]
        }),
    ))
    .await
    .is_ok()
    {
        return Err("spot revaluation into EUR on RUB-carried 52 must fail".into());
    }
    let aud_post_spot = query("fin.fx_revaluations", json!({"bookCode": "RSBU"})).await?;
    if aud_post_spot.as_array().map(Vec::len) != aud_pre_spot.as_array().map(Vec::len) {
        return Err("spot currency mismatch must not persist audit rows".into());
    }

    let conv_call = |idem: &str, side: &str, date: &str, f_amt: i64, f_ccy: &str, bank: i64| {
        Call::new(
            "ledger.fx.convert",
            idem,
            json!({
                "documentId": DocumentId::generate().to_string(),
                "side": side, "dealDate": date,
                "foreignAmount": money_val(f_amt, f_ccy), "bankAmount": money_val(bank, "RUB"),
                "rounding": "HALF_UP", "directionId": fx.dir, "articleId": fx.art
            }),
        )
    };

    // 2. OSNO EUR conversion: seed 52 EUR @ 98.00, sell @ 102.00 -> automatic in-TX spot reval & 57.01 transit!
    dispatch(conv_call(
        "fx-conv-eur-buy",
        "BUY_FOREIGN",
        "2026-03-01",
        100_000,
        "EUR",
        9_800_000,
    ))
    .await?;
    let m03 = json!({"bookCode": "RSBU", "currency": "RUB", "periodId": "2026-03"});
    assert_account_turnover(query, m03.clone(), "57.01", "9800000", "9800000", "0").await?;
    dispatch(conv_call(
        "fx-conv-eur-sell",
        "SELL_FOREIGN",
        "2026-03-31",
        10_000,
        "EUR",
        1_030_000,
    ))
    .await?;
    let eur_aud = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "evalDate": "2026-03-31", "currency": "EUR"}),
    )
    .await?;
    let ef = eur_aud
        .as_array()
        .filter(|a| a.len() == 1)
        .and_then(|a| a.first())
        .ok_or_else(|| format!("expected 1 automatic EUR spot reval row, got {eur_aud}"))?;
    assert_money(&ef["prevBuBase"], "9800000", "RUB")?;
    assert_money(&ef["newBuBase"], "10200000", "RUB")?;
    assert_money(&ef["deltaBu"], "400000", "RUB")?;
    assert_money(&ef["deltaNuRealized"], "400000", "RUB")?;
    let eur_je = query(
        "fin.journal_entry",
        json!({"entryId": ef["buEntryId"].as_str().ok_or("eur spot buEntryId")?}),
    )
    .await?;
    let el0 = &eur_je["posting"]["entries"][0]["lines"][0];
    assert_money(&el0["leg"]["baseAmount"], "400000", "RUB")?;
    assert_money(&el0["nuAmount"], "400000", "RUB")?;
    assert_account_turnover(query, m03, "57.01", "10830000", "10830000", "0").await?;

    // 3. USN Income-Expense USD conversions: automatic in-TX spot reval (+9.5M BU, 0 NU) & 57.01 transit!
    dispatch(fx_policy_call("fx-pol-usn-on", "USN_INCOME_EXPENSE", true)).await?;
    dispatch(conv_call(
        "fx-conv-buy-loss-on",
        "BUY_FOREIGN",
        "2026-05-10",
        100,
        "USD",
        10_100,
    ))
    .await?;
    let usd_spot = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "evalDate": "2026-05-10", "currency": "USD"}),
    )
    .await?;
    let sf = usd_spot
        .as_array()
        .filter(|a| a.len() == 1)
        .and_then(|a| a.first())
        .ok_or_else(|| format!("expected 1 automatic USD spot reval row, got {usd_spot}"))?;
    assert_money(&sf["prevBuBase"], "90500000", "RUB")?;
    assert_money(&sf["newBuBase"], "100000000", "RUB")?;
    assert_money(&sf["deltaBu"], "9500000", "RUB")?;
    assert_money(&sf["deltaNuRealized"], "0", "RUB")?;
    let usd_je = query(
        "fin.journal_entry",
        json!({"entryId": sf["buEntryId"].as_str().ok_or("usd spot buEntryId")?}),
    )
    .await?;
    let ul0 = &usd_je["posting"]["entries"][0]["lines"][0];
    assert_money(&ul0["leg"]["baseAmount"], "9500000", "RUB")?;
    assert_money(&ul0["nuAmount"], "0", "RUB")?;
    let m05 = json!({"bookCode": "RSBU", "currency": "RUB", "periodId": "2026-05"});
    assert_account_turnover(query, m05.clone(), "57.01", "10100", "10100", "0").await?;

    dispatch(conv_call(
        "fx-conv-sell-gain",
        "SELL_FOREIGN",
        "2026-05-10",
        100,
        "USD",
        10_100,
    ))
    .await?;
    assert_account_turnover(query, m05.clone(), "57.01", "20200", "20200", "0").await?;

    dispatch(conv_call(
        "fx-conv-parity",
        "SELL_FOREIGN",
        "2026-05-10",
        100,
        "USD",
        10_000,
    ))
    .await?;
    assert_account_turnover(query, m05.clone(), "57.01", "30200", "30200", "0").await?;

    dispatch(fx_policy_call(
        "fx-pol-usn-off",
        "USN_INCOME_EXPENSE",
        false,
    ))
    .await?;
    dispatch(conv_call(
        "fx-conv-buy-loss-off",
        "BUY_FOREIGN",
        "2026-05-10",
        100,
        "USD",
        10_100,
    ))
    .await?;
    assert_account_turnover(query, m05, "57.01", "40300", "40300", "0").await
}
