//! Shared end-to-end settlement scenario exercised on BOTH PG 19 and encrypted SQLite hosts.

mod checks;
mod post_restart;

use crate::document_scenario::Call;
use checks::{
    MANAGEMENT, STATUTORY, assert_money, find_open_item, id, invoice_call, payment_call,
    run_negative_wire_and_guard_checks, seed_party_contract, vat_basis,
    verify_extra_dim_permutation,
};
use serde_json::{Value, json};

/// Persisted handles carried across a mid-tranche host restart.
pub struct SettlementScenario {
    /// Direction ID seeded for all test postings.
    pub dir: String,
    /// Article ID seeded for all test postings.
    pub art: String,
    /// AR telescopic advance party & contract.
    pub ar_tel_party: String,
    /// AR telescopic contract ID.
    pub ar_tel_contract: String,
    /// AP telescopic advance party & contract.
    pub ap_tel_party: String,
    /// AP telescopic contract ID.
    pub ap_tel_contract: String,
    /// Transitional 20/120 advance party & contract.
    pub trans_party: String,
    /// Transitional contract ID.
    pub trans_contract: String,
    /// Tranche-1 call replayed after restart for idempotency & conflict checks.
    pub replay_call: Call,
    /// Entry ID returned by Tranche-1 before restart.
    pub replay_entry_id: String,
    /// Dedicated race-target party for PG 19 `PROP-P3.4-02` (20 concurrent invoices).
    pub race_party: String,
    /// Dedicated race-target contract with `12_200_000` advance.
    pub race_contract: String,
    /// Primary AR open item ID from direct-on-pay for direct SQL / RLS tests.
    pub ar_direct_item_id: String,
    /// Primary AR settlement batch ID for direct SQL WORM tests.
    pub ar_direct_batch_id: String,
    /// Retro-reclass contract ID for HTTP / balance checks.
    pub rc_party: String,
    /// Retro-reclass contract ID.
    pub rc_contract: String,
}

/// Runs Part 1 BEFORE host restart: CoA bootstrap, Mode 1 (AR/AP), Tranche 1 of Mode 2 (AR/AP),
/// Mode 3 (`retro_reclass` AR/AP with OSV verification), extra-dim permutation reuse, and negative guards.
pub async fn exercise_before_restart(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<SettlementScenario, String> {
    for (name, profile) in [("statutory", STATUTORY), ("management", MANAGEMENT)] {
        dispatch(Call::new(
            "coa.profile.bootstrap",
            name,
            json!({"profileJcs": profile, "currency": "RUB", "effectiveOn": "2026-01-01"}),
        ))
        .await?;
    }
    let dir = id("dir")?;
    let art = id("art")?;
    dispatch(Call::new(
        "org.direction.create",
        "dir",
        json!({"id": dir, "name": "Ops"}),
    ))
    .await?;
    dispatch(Call::new(
        "org.article.create",
        "art",
        json!({"id": art, "name": "Sales", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}),
    ))
    .await?;

    verify_extra_dim_permutation(&mut dispatch, &mut query).await?;

    // 1. Mode 1 (`direct_on_pay`) AR + AP.
    let (ar_p, ar_c) = seed_party_contract(&mut dispatch, "ar-m1", "BUYER").await?;
    let (ar_inv_entry, _) = dispatch(invoice_call(
        "ar-m1-inv",
        "AR",
        &ar_p,
        &ar_c,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        10_000_000,
        None,
        None,
    ))
    .await?;
    dispatch(payment_call(
        "ar-m1-pay",
        "AR",
        &ar_p,
        &ar_c,
        &dir,
        &art,
        "2026-03-05",
        "2026-03-05",
        15_000_000,
        Some(vat_basis("AR", 22, 122, false)?),
        None,
    ))
    .await?;
    let ar_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ar_p, "contractId": ar_c}),
    )
    .await?;
    let ar_arr = ar_items.as_array().ok_or("expected open_items array")?;
    let ar_inv = find_open_item(ar_arr, "AR_INVOICE", "10000000")?;
    let ar_adv = find_open_item(ar_arr, "AR_ADVANCE", "5000000")?;
    assert_money(&ar_inv["openAmount"], "0", "RUB")?;
    assert_money(&ar_adv["openAmount"], "5000000", "RUB")?;
    assert_money(&ar_adv["openVat"], "901639", "RUB")?;
    let ar_direct_item_id = ar_inv["id"].as_str().ok_or("missing item id")?.to_owned();
    let batches = query("fin.settlement_batches", json!({})).await?;
    let ar_direct_batch_id = batches
        .as_array()
        .and_then(|a| a.first())
        .and_then(|b| b["batch"]["id"].as_str())
        .ok_or("missing batch id")?
        .to_owned();

    let (ap_p, ap_c) = seed_party_contract(&mut dispatch, "ap-m1", "SUPPLIER").await?;
    dispatch(invoice_call(
        "ap-m1-bill",
        "AP",
        &ap_p,
        &ap_c,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        10_000_000,
        None,
        None,
    ))
    .await?;
    dispatch(payment_call(
        "ap-m1-pay",
        "AP",
        &ap_p,
        &ap_c,
        &dir,
        &art,
        "2026-03-05",
        "2026-03-05",
        15_000_000,
        Some(vat_basis("AP", 22, 122, false)?),
        None,
    ))
    .await?;
    let ap_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": ap_p, "contractId": ap_c}),
    )
    .await?;
    let ap_adv = find_open_item(
        ap_items.as_array().ok_or("ap array")?,
        "AP_ADVANCE",
        "5000000",
    )?;
    assert_money(&ap_adv["openVat"], "901639", "RUB")?;

    // 2. Mode 2 (`clearing_entry`) — open AR/AP telescopic + transitional advances, post Tranche 1 BEFORE restart!
    let (ar_tel_party, ar_tel_contract) =
        seed_party_contract(&mut dispatch, "ar-tel", "BUYER").await?;
    dispatch(payment_call(
        "ar-tel-adv",
        "AR",
        &ar_tel_party,
        &ar_tel_contract,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        1_000_000,
        Some(vat_basis("AR", 22, 122, false)?),
        None,
    ))
    .await?;
    let replay_call = invoice_call(
        "ar-tel-t1",
        "AR",
        &ar_tel_party,
        &ar_tel_contract,
        &dir,
        &art,
        "2026-03-02",
        "2026-03-02",
        333_333,
        None,
        None,
    );
    let (replay_entry_id, replayed) = dispatch(replay_call.clone()).await?;
    if replayed {
        return Err("first tranche 1 dispatch must not be replayed".to_owned());
    }

    let (ap_tel_party, ap_tel_contract) =
        seed_party_contract(&mut dispatch, "ap-tel", "SUPPLIER").await?;
    dispatch(payment_call(
        "ap-tel-adv",
        "AP",
        &ap_tel_party,
        &ap_tel_contract,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        1_000_000,
        Some(vat_basis("AP", 22, 122, false)?),
        None,
    ))
    .await?;
    dispatch(invoice_call(
        "ap-tel-t1",
        "AP",
        &ap_tel_party,
        &ap_tel_contract,
        &dir,
        &art,
        "2026-03-02",
        "2026-03-02",
        333_333,
        None,
        None,
    ))
    .await?;

    let (trans_party, trans_contract) =
        seed_party_contract(&mut dispatch, "trans", "BUYER").await?;
    dispatch(payment_call(
        "trans-adv",
        "AR",
        &trans_party,
        &trans_contract,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        12_000_000,
        Some(vat_basis("AR", 20, 120, false)?),
        None,
    ))
    .await?;

    // 3. Mode 3 (`retro_reclass`) open-period 4-leg AR & AP + OSV check.
    let (rc_party, rc_contract) = seed_party_contract(&mut dispatch, "rc-ar", "BUYER").await?;
    dispatch(payment_call(
        "rc-ar-pay",
        "AR",
        &rc_party,
        &rc_contract,
        &dir,
        &art,
        "2026-03-15",
        "2026-03-15",
        12_200_000,
        Some(vat_basis("AR", 22, 122, false)?),
        None,
    ))
    .await?;
    dispatch(invoice_call(
        "rc-ar-late-inv",
        "AR",
        &rc_party,
        &rc_contract,
        &dir,
        &art,
        "2026-03-10",
        "2026-03-10",
        12_200_000,
        None,
        None,
    ))
    .await?;
    let bal = query("fin.settlement_balances", json!({"bookCode": "RSBU", "currency": "RUB", "partyId": rc_party, "contractId": rc_contract})).await?;
    let bal_rows = bal.as_array().ok_or("expected settlement_balances array")?;
    for (code, exp_dr, exp_cr, exp_net) in [
        ("51", "12200000", "0", "12200000"),
        ("62.01", "12200000", "12200000", "0"),
        ("62.02", "0", "0", "0"),
        ("76.АВ", "0", "0", "0"),
    ] {
        if let Some(row) = bal_rows
            .iter()
            .find(|r| r["accountCode"].as_str() == Some(code))
        {
            assert_money(&row["turnoverDr"], exp_dr, "RUB")?;
            assert_money(&row["turnoverCr"], exp_cr, "RUB")?;
            assert_money(&row["netBalance"], exp_net, "RUB")?;
        } else if exp_dr != "0" || exp_cr != "0" {
            return Err(format!("missing OSV row for account {code} in {bal}"));
        }
    }

    let (rc_ap_p, rc_ap_c) = seed_party_contract(&mut dispatch, "rc-ap", "SUPPLIER").await?;
    dispatch(payment_call(
        "rc-ap-pay",
        "AP",
        &rc_ap_p,
        &rc_ap_c,
        &dir,
        &art,
        "2026-03-15",
        "2026-03-15",
        12_200_000,
        Some(vat_basis("AP", 22, 122, false)?),
        None,
    ))
    .await?;
    dispatch(invoice_call(
        "rc-ap-late-bill",
        "AP",
        &rc_ap_p,
        &rc_ap_c,
        &dir,
        &art,
        "2026-03-10",
        "2026-03-10",
        12_200_000,
        None,
        None,
    ))
    .await?;

    // 4. Negative wire, missing VAT rollback, cross-currency, and storno-of-allocated guard checks.
    run_negative_wire_and_guard_checks(
        &mut dispatch,
        &mut query,
        &ar_p,
        &ar_c,
        &dir,
        &art,
        &ar_inv_entry,
    )
    .await?;

    // 5. Seed race-target advance (`12_200_000`) for PG `PROP-P3.4-02`.
    let (race_party, race_contract) = seed_party_contract(&mut dispatch, "race", "BUYER").await?;
    dispatch(payment_call(
        "race-adv",
        "AR",
        &race_party,
        &race_contract,
        &dir,
        &art,
        "2026-03-01",
        "2026-03-01",
        12_200_000,
        Some(vat_basis("AR", 22, 122, false)?),
        None,
    ))
    .await?;

    Ok(SettlementScenario {
        dir,
        art,
        ar_tel_party,
        ar_tel_contract,
        ap_tel_party,
        ap_tel_contract,
        trans_party,
        trans_contract,
        replay_call,
        replay_entry_id,
        race_party,
        race_contract,
        ar_direct_item_id,
        ar_direct_batch_id,
        rc_party,
        rc_contract,
    })
}
