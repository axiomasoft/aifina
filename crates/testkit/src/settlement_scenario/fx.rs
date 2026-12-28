//! Shared Dual-DB multi-mode FX revaluation, UE clause, advance locking, and USN spread scenario.

use serde_json::{Value, json};

use crate::document_scenario::Call;

pub use super::checks::assert_money;
use super::checks::{find_open_item, id, vat_basis};
use super::fx_helpers::{STAGE2_RUNS, fx_inv, seed_fx_party_contract};
pub use super::fx_helpers::{
    fx_pay, fx_policy_call, legacy_p34_open_item_sqlite_ddl, seed_fx_reference_sql,
};

/// Persisted FX handles carried across a mid-cycle host restart (between month-end and settlements).
pub struct FxScenarioState {
    /// Direction ID.
    pub dir: String,
    /// Article ID.
    pub art: String,
    /// Golden `FX-363FZ-005` AR party ID.
    pub ar_party: String,
    /// Golden `FX-363FZ-005` AR contract ID.
    pub ar_contract: String,
    /// Golden `FX-363FZ-005` AR open item ID.
    pub ar_item_id: String,
    /// Reverse AP party ID.
    pub ap_party: String,
    /// Reverse AP contract ID.
    pub ap_contract: String,
    /// UE `FIXED_RATE` party ID.
    pub ue_fix_party: String,
    /// UE `FIXED_RATE` contract ID.
    pub ue_fix_contract: String,
    /// UE `FIXED_RATE` invoice open item ID.
    pub ue_fix_item_id: String,
    /// UE `CBR_PLUS_PCT` party ID.
    pub ue_pct_party: String,
    /// UE `CBR_PLUS_PCT` contract ID.
    pub ue_pct_contract: String,
    /// UE `CBR_PLUS_PCT` invoice open item ID.
    pub ue_pct_item_id: String,
    /// UE `CBR_SPOT` final-tail party ID.
    pub ue_tail_party: String,
    /// UE `CBR_SPOT` final-tail contract ID.
    pub ue_tail_contract: String,
    /// Dedicated `FX-363FZ-005` party for concurrent race & BU/NU fault-injection atomicity tests.
    pub atomicity_party: String,
    /// Dedicated `FX-363FZ-005` contract for concurrent race & BU/NU fault-injection atomicity tests.
    pub atomicity_contract: String,
    /// Dedicated `FX-363FZ-005` open item revalued to 95M BU / 90M NU for atomicity & race tests.
    pub atomicity_item_id: String,
    /// Stage 2 month-end close call replayed after host restart.
    pub replay_reval_call: Call,
    /// Stage 2 close run ID persisted before restart.
    pub close_run_id: String,
    /// First Stage 2 `fin_fx_revaluation` fact ID for direct WORM/RLS guards.
    pub sample_fact_id: String,
    /// First `fin_contract_fx_rule` ID for direct RLS guards.
    pub sample_rule_id: String,
}

/// Payment targeting the shared invoice used by the FX atomicity scenarios.
pub fn target_pay(fx: &FxScenarioState, idem: &str, day: &str, amt: i64) -> Call {
    let mut call = fx_pay(
        idem,
        "AR",
        &fx.atomicity_party,
        &fx.atomicity_contract,
        &fx.dir,
        &fx.art,
        day,
        amt,
        "USD",
        "MONETARY_SPOT",
        None,
        false,
    );
    call.body["targetInvoiceId"] = Value::String(fx.atomicity_item_id.clone());
    call
}

/// Runs FX Part 1 BEFORE host restart: missing-policy fail, OSNO policy pin, `FX-363FZ-005` AR/AP
/// open items, frozen `62.22` advance + `90_250_000` shipment, UE clauses (`FIXED_RATE`, `CBR_PLUS_PCT`
/// + shift), forced non-monetary rejection, missing-rate rejection, and Stage 2 month-end close + rerun.
pub async fn exercise_fx_before_restart(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    dir: &str,
    art: &str,
) -> Result<FxScenarioState, String> {
    if dispatch(Call::new(
        "ledger.fx.revalue",
        "fx-no-policy",
        json!({"bookCode": "RSBU", "trigger": "MONTH_END_STAGE2", "evalDate": "2026-03-31", "functionalCurrency": "RUB", "rounding": "HALF_UP"}),
    ))
    .await
    .is_ok()
    {
        return Err("revaluation without pinned FX policy must fail".into());
    }
    dispatch(fx_policy_call("fx-pol-osno", "OSNO", false)).await?;

    let (ar_party, ar_contract) =
        seed_fx_party_contract(&mut dispatch, "ar-363", "BUYER", "USD", "NONE", None).await?;
    dispatch(fx_inv(
        "fx-ar-inv",
        "AR",
        &ar_party,
        &ar_contract,
        dir,
        art,
        "2026-03-10",
        1_000_000,
        "USD",
        "MONETARY_SPOT",
    ))
    .await?;
    let ar_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ar_party, "contractId": ar_contract}),
    )
    .await?;
    let ar_item = find_open_item(
        ar_items.as_array().ok_or("ar arr")?,
        "AR_INVOICE",
        "1000000",
    )?;
    let ar_item_id = ar_item["id"].as_str().ok_or("ar item id")?.to_owned();
    assert_money(&ar_item["origBuBase"], "90000000", "RUB")?;
    assert_money(&ar_item["openNuBase"], "90000000", "RUB")?;

    let (ap_party, ap_contract) =
        seed_fx_party_contract(&mut dispatch, "ap-363", "SUPPLIER", "USD", "NONE", None).await?;
    dispatch(fx_inv(
        "fx-ap-bill",
        "AP",
        &ap_party,
        &ap_contract,
        dir,
        art,
        "2026-03-10",
        1_000_000,
        "USD",
        "MONETARY_SPOT",
    ))
    .await?;

    let (adv_p, adv_c) =
        seed_fx_party_contract(&mut dispatch, "adv-6222", "BUYER", "USD", "NONE", None).await?;
    dispatch(fx_pay(
        "fx-adv-5k",
        "AR",
        &adv_p,
        &adv_c,
        dir,
        art,
        "2026-03-01",
        500_000,
        "USD",
        "ADVANCE_HISTORICAL_LOCKED",
        Some(vat_basis(0, 1, true)?),
        false,
    ))
    .await?;
    dispatch(fx_inv(
        "fx-ship-10k",
        "AR",
        &adv_p,
        &adv_c,
        dir,
        art,
        "2026-03-12",
        1_000_000,
        "USD",
        "MONETARY_SPOT",
    ))
    .await?;
    let adv_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": adv_p, "contractId": adv_c}),
    )
    .await?;
    let ship = find_open_item(
        adv_items.as_array().ok_or("adv arr")?,
        "AR_INVOICE",
        "1000000",
    )?;
    assert_money(&ship["origBuBase"], "90250000", "RUB")?;
    assert_money(&ship["origNuBase"], "90250000", "RUB")?;

    let (ue_fix_party, ue_fix_contract) = seed_fx_party_contract(
        &mut dispatch,
        "ue-fix",
        "BUYER",
        "USD",
        "FIXED_RATE",
        Some(89_000_000_000),
    )
    .await?;
    let sample_rule_id = id("fxr")?;
    dispatch(Call::new(
        "ledger.fx.contract_rule.upsert",
        "fx-rule-fix",
        json!({"rule": {"id": sample_rule_id, "contractId": ue_fix_contract, "clauseMode": "FIXED_RATE", "fixedRateNano": 89_000_000_000_i64, "validFrom": "2026-01-01"}}),
    ))
    .await?;
    dispatch(fx_inv(
        "fx-ue-fix-inv",
        "AR",
        &ue_fix_party,
        &ue_fix_contract,
        dir,
        art,
        "2026-03-10",
        100_000,
        "USD",
        "UE_CONTRACT_RATE",
    ))
    .await?;
    let fix_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ue_fix_party, "contractId": ue_fix_contract}),
    )
    .await?;
    let ue_fix_item_id = find_open_item(
        fix_items.as_array().ok_or("fix arr")?,
        "AR_INVOICE",
        "100000",
    )?["id"]
        .as_str()
        .ok_or("ue fix item id")?
        .to_owned();

    let (ue_pct_party, ue_pct_contract) = seed_fx_party_contract(
        &mut dispatch,
        "ue-pct",
        "BUYER",
        "USD",
        "CBR_PLUS_PCT",
        None,
    )
    .await?;
    dispatch(Call::new(
        "ledger.fx.contract_rule.upsert",
        "fx-rule-pct",
        json!({"rule": {"contractId": ue_pct_contract, "clauseMode": "CBR_PLUS_PCT", "rateDateShiftDays": -2, "spreadBps": 200, "validFrom": "2026-01-01"}}),
    ))
    .await?;
    dispatch(fx_inv(
        "fx-ue-pct-inv",
        "AR",
        &ue_pct_party,
        &ue_pct_contract,
        dir,
        art,
        "2026-03-12",
        100_000,
        "USD",
        "UE_CONTRACT_RATE",
    ))
    .await?;
    let pct_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ue_pct_party, "contractId": ue_pct_contract}),
    )
    .await?;
    let pct_inv = find_open_item(
        pct_items.as_array().ok_or("pct arr")?,
        "AR_INVOICE",
        "100000",
    )?;
    let ue_pct_item_id = pct_inv["id"].as_str().ok_or("ue pct item id")?.to_owned();
    assert_money(&pct_inv["origBuBase"], "9180000", "RUB")?;

    let (atomicity_party, atomicity_contract) =
        seed_fx_party_contract(&mut dispatch, "atom-363", "BUYER", "USD", "NONE", None).await?;
    dispatch(fx_inv(
        "fx-atom-inv",
        "AR",
        &atomicity_party,
        &atomicity_contract,
        dir,
        art,
        "2026-03-10",
        1_000_000,
        "USD",
        "MONETARY_SPOT",
    ))
    .await?;
    let atom_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": atomicity_party, "contractId": atomicity_contract}),
    )
    .await?;
    let atomicity_item_id = find_open_item(
        atom_items.as_array().ok_or("atom arr")?,
        "AR_INVOICE",
        "1000000",
    )?["id"]
        .as_str()
        .ok_or("atom item id")?
        .to_owned();

    let (ue_tail_party, ue_tail_contract) =
        seed_fx_party_contract(&mut dispatch, "ue-tail", "BUYER", "USD", "CBR_SPOT", None).await?;
    dispatch(fx_inv(
        "fx-ue-tail-inv",
        "AR",
        &ue_tail_party,
        &ue_tail_contract,
        dir,
        art,
        "2026-03-10",
        100_000,
        "USD",
        "UE_CONTRACT_RATE",
    ))
    .await?;

    for (idem, eval_date, acct) in [
        ("fx-force-6222", "2026-03-31", "62.22"),
        ("fx-missing-rate", "2026-02-01", "52"),
    ] {
        if dispatch(Call::new(
            "ledger.fx.revalue",
            idem,
            json!({
                "bookCode": "RSBU", "trigger": "ACCOUNT_OPERATION", "evalDate": eval_date,
                "functionalCurrency": "RUB", "includeOpenItems": false, "rounding": "HALF_UP",
                "spotTargets": [{"accountCode": acct, "currency": "USD", "directionId": dir, "articleId": art}]
            }),
        ))
        .await
        .is_ok()
        {
            return Err(format!("negative FX revalue case `{idem}` must fail"));
        }
    }

    let [run1, run2] = STAGE2_RUNS;
    let stage2_call = |idem: &str, run: &str| {
        Call::new(
            "ledger.fx.revalue",
            idem,
            json!({
                "bookCode": "RSBU", "trigger": "MONTH_END_STAGE2", "evalDate": "2026-03-31",
                "functionalCurrency": "RUB", "closeRunId": run, "rounding": "HALF_UP"
            }),
        )
    };
    dispatch(stage2_call("fx-me-run1", run1)).await?;
    let replay_reval_call = stage2_call("fx-me-run2", run2);
    dispatch(replay_reval_call.clone()).await?;

    let ar_post = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": ar_item_id}),
    )
    .await?;
    let ar_row = ar_post
        .as_array()
        .and_then(|a| a.first())
        .ok_or("ar after me")?;
    assert_money(&ar_row["origBuBase"], "90000000", "RUB")?;
    assert_money(&ar_row["openBuBase"], "95000000", "RUB")?;
    assert_money(&ar_row["openNuBase"], "90000000", "RUB")?;

    let audit = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": ar_item_id, "closeRunId": run2}),
    )
    .await?;
    let (reversal, fact) = super::fx_helpers::rerun_facts(&audit)?;
    assert_money(&reversal["deltaBu"], "-5000000", "RUB")?;
    assert_money(&fact["deltaBu"], "5000000", "RUB")?;
    assert_money(&fact["deltaNuRealized"], "0", "RUB")?;
    if fact["buEntryId"].as_str().is_none() || !fact["nuEntryId"].is_null() {
        return Err(format!("expected BU-only month-end entry, got {fact}"));
    }
    let sample_fact_id = fact["id"].as_str().ok_or("fact id")?.to_owned();

    super::fx_conversion_checks::verify_month_end_ue_and_currency_guard(
        &mut dispatch,
        &mut query,
        &ue_pct_item_id,
        run2,
    )
    .await?;

    dispatch(stage2_call("fx-me-run2-dupkey", run2)).await?;
    let audit_after = query(
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": ar_item_id, "closeRunId": run2}),
    )
    .await?;
    if audit_after != audit {
        return Err(format!("duplicate run2 created extra facts: {audit_after}"));
    }

    Ok(FxScenarioState {
        dir: dir.to_owned(),
        art: art.to_owned(),
        ar_party,
        ar_contract,
        ar_item_id,
        ap_party,
        ap_contract,
        ue_fix_party,
        ue_fix_contract,
        ue_fix_item_id,
        ue_pct_party,
        ue_pct_contract,
        ue_pct_item_id,
        ue_tail_party,
        ue_tail_contract,
        atomicity_party,
        atomicity_contract,
        atomicity_item_id,
        replay_reval_call,
        close_run_id: run2.to_owned(),
        sample_fact_id,
        sample_rule_id,
    })
}
