//! Additional shared E2E checks: USD/EUR base-currency readback, Hamilton tie-break,
//! order-independent retro_reclass VAT + unallocation, and genuine post-first-leg rollback.

use crate::document_scenario::Call;
use aifina_core::DocumentId;
use serde_json::{Value, json};

use super::checks::{
    assert_money, find_open_item, invoice_call, payment_call, seed_party_contract, vat_basis,
};

pub(super) async fn verify_fx_base_currency_readback(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    dir: &str,
    art: &str,
) -> Result<(), String> {
    let (p_fx, c_fx) = seed_party_contract(dispatch, "fx-usd-eur", "BUYER").await?;
    dispatch(Call::new(
        "settlement.invoice.post",
        "fx-usd-eur-inv",
        json!({
            "documentId": DocumentId::generate().to_string(),
            "side": "AR",
            "partyId": p_fx,
            "contractId": c_fx,
            "economicDate": "2026-03-01",
            "occurredOn": "2026-03-01",
            "functionalCurrency": "EUR",
            "amount": {"minor": "10000", "currency": "USD"},
            "buBase": {"minor": "9200", "currency": "EUR"},
            "nuBase": {"minor": "9200", "currency": "EUR"},
            "fxSettlementMode": "MONETARY_SPOT",
            "rounding": "HALF_UP",
            "directionId": dir,
            "articleId": art
        }),
    ))
    .await?;
    let items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p_fx, "contractId": c_fx}),
    )
    .await?;
    let arr = items.as_array().ok_or("fx open_items array")?;
    let item = find_open_item(arr, "AR_INVOICE", "10000")?;
    assert_money(&item["origAmount"], "10000", "USD")?;
    assert_money(&item["openAmount"], "10000", "USD")?;
    assert_money(&item["origBuBase"], "9200", "EUR")?;
    assert_money(&item["openBuBase"], "9200", "EUR")?;
    assert_money(&item["origNuBase"], "9200", "EUR")?;
    assert_money(&item["openNuBase"], "9200", "EUR")?;
    Ok(())
}

pub(super) async fn verify_hamilton_multi_recipient_clearing(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    dir: &str,
    art: &str,
) -> Result<(), String> {
    let (p, c) = seed_party_contract(dispatch, "ham-3", "BUYER").await?;
    for (tag, day) in [
        ("1", "2026-03-12"),
        ("2", "2026-03-10"),
        ("3", "2026-03-11"),
    ] {
        dispatch(invoice_call(
            &format!("ham-inv-{tag}"),
            "AR",
            &p,
            &c,
            dir,
            art,
            day,
            day,
            100,
            None,
            None,
        ))
        .await?;
    }
    let pre_items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p, "contractId": c}),
    )
    .await?;
    let mut inv_ids: Vec<String> = pre_items
        .as_array()
        .ok_or("ham items")?
        .iter()
        .filter_map(|i| i["id"].as_str().map(ToOwned::to_owned))
        .collect();
    inv_ids.sort();
    let lowest_id = inv_ids.first().ok_or("missing ham inv id")?.clone();

    dispatch(payment_call(
        "ham-pay",
        "AR",
        &p,
        &c,
        dir,
        art,
        "2026-03-01",
        "2026-03-01",
        300,
        Some(vat_basis(1, 300, false)?),
        None,
    ))
    .await?;

    let batches = query("fin.settlement_batches", json!({})).await?;
    let mut seen = 0_usize;
    for b in batches.as_array().ok_or("ham batches")? {
        let Some(legs) = b["legs"].as_array() else {
            continue;
        };
        if legs.len() != 2 {
            continue;
        }
        let inv_id = legs[0]["openItemId"].as_str().unwrap_or("");
        if !inv_ids.iter().any(|x| x == inv_id) {
            continue;
        }
        seen += 1;
        let expected_vat = if inv_id == lowest_id { "-1" } else { "0" };
        assert_money(&legs[1]["deltaVat"], expected_vat, "RUB")?;
    }
    if seen != 3 {
        return Err(format!("expected 3 Hamilton clearing batches, saw {seen}"));
    }
    Ok(())
}

pub(super) async fn verify_retro_reclass_vat_and_unalloc(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    dir: &str,
    art: &str,
) -> Result<(), String> {
    let (p, c) = seed_party_contract(dispatch, "rc-ord", "BUYER").await?;
    dispatch(payment_call(
        "rc-ord-pay",
        "AR",
        &p,
        &c,
        dir,
        art,
        "2026-03-15",
        "2026-03-15",
        3_000,
        Some(vat_basis(22, 122, false)?),
        None,
    ))
    .await?;
    dispatch(invoice_call(
        "rc-ord-inv",
        "AR",
        &p,
        &c,
        dir,
        art,
        "2026-03-01",
        "2026-03-01",
        1_012,
        None,
        None,
    ))
    .await?;

    let items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p, "contractId": c}),
    )
    .await?;
    let arr = items.as_array().ok_or("rc-ord items")?;
    let adv = find_open_item(arr, "AR_ADVANCE", "3000")?;
    let inv = find_open_item(arr, "AR_INVOICE", "1012")?;
    let inv_id = inv["id"].as_str().ok_or("inv id")?.to_owned();
    assert_money(&adv["openAmount"], "1988", "RUB")?;
    assert_money(&adv["openVat"], "358", "RUB")?;

    let batches = query("fin.settlement_batches", json!({})).await?;
    let rc_bid = batches
        .as_array()
        .ok_or("batches")?
        .iter()
        .find(|b| {
            b["batch"]["allocationMode"].as_str() == Some("retro_reclass")
                && b["legs"]
                    .as_array()
                    .is_some_and(|ls| ls.iter().any(|l| l["openItemId"].as_str() == Some(&inv_id)))
        })
        .and_then(|b| b["batch"]["id"].as_str())
        .ok_or("missing retro_reclass batch")?
        .to_owned();

    dispatch(Call::new(
        "settlement.batch.unallocate",
        "rc-ord-unalloc",
        json!({"batchId": rc_bid, "occurredOn": "2026-03-16", "reason": "reverse_retro"}),
    ))
    .await?;

    let items_after = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p, "contractId": c}),
    )
    .await?;
    let arr_after = items_after.as_array().ok_or("after items")?;
    assert_money(
        &find_open_item(arr_after, "AR_INVOICE", "1012")?["openAmount"],
        "1012",
        "RUB",
    )?;
    let adv_after = find_open_item(arr_after, "AR_ADVANCE", "3000")?;
    assert_money(&adv_after["openAmount"], "3000", "RUB")?;
    assert_money(&adv_after["openVat"], "541", "RUB")?;

    let bal = query(
        "fin.settlement_balances",
        json!({"bookCode": "RSBU", "currency": "RUB", "partyId": p, "contractId": c}),
    )
    .await?;
    let rows = bal.as_array().ok_or("rc-ord balances")?;
    for (code, exp_net) in [
        ("51", "3000"),
        ("62.01", "1012"),
        ("62.02", "-3000"),
        ("76.АВ", "541"),
    ] {
        let row = rows
            .iter()
            .find(|r| r["accountCode"].as_str() == Some(code))
            .ok_or_else(|| format!("missing balance row {code} after retro_reclass unalloc"))?;
        assert_money(&row["netBalance"], exp_net, "RUB")?;
    }
    Ok(())
}

pub(super) async fn verify_post_first_leg_rollback(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    dir: &str,
    art: &str,
) -> Result<(), String> {
    // Supersede 76.АВ to expire on 2026-05-01 so April legs commit while May VAT deduction fails mid-TX.
    let av_76 = query(
        "coa.account.as_of",
        json!({"bookScope": "RSBU", "code": "76.АВ", "slice": {"validOn": "2026-03-01", "knownAtMs": 4_000_000_000_000_i64}}),
    )
    .await?;
    dispatch(Call::new(
        "coa.account.version.supersede",
        "rb-expire-76av",
        json!({
            "accountId": av_76["accountId"],
            "previousVersionId": av_76["id"],
            "code": "76.АВ",
            "bookScope": "RSBU",
            "nameI18n": {"en": "Advance VAT Output (bounded)"},
            "parentPath": av_76["parentPath"],
            "accountClass": "balance",
            "accountKind": "active",
            "isPostable": true,
            "disallowNegativeBalance": false,
            "isTaxTracked": false,
            "fxRevalMode": "none",
            "deferredTaxCategory": "excluded",
            "subkontoSchema": {"requiredDims": ["PARTY", "CONTRACT"], "turnoversOnly": false},
            "reportingRole": "payable_vat_contra",
            "valid": {"validFrom": "2026-01-01", "validTo": "2026-05-01"}
        }),
    ))
    .await?;

    let (p_rb, c_rb) = seed_party_contract(dispatch, "rb-mid", "BUYER").await?;
    dispatch(invoice_call(
        "rb-inv-1",
        "AR",
        &p_rb,
        &c_rb,
        dir,
        art,
        "2026-04-02",
        "2026-04-02",
        100_000,
        None,
        None,
    ))
    .await?;
    dispatch(invoice_call(
        "rb-inv-2",
        "AR",
        &p_rb,
        &c_rb,
        dir,
        art,
        "2026-05-05",
        "2026-05-05",
        100_000,
        None,
        None,
    ))
    .await?;

    // Fails AFTER payment journal, advance VAT journal, AR_ADVANCE insert, and Batch 1 (inv-1)!
    for key in ["rb-after-first-leg", "rb-audit-no-receipt"] {
        let failed = dispatch(payment_call(
            key,
            "AR",
            &p_rb,
            &c_rb,
            dir,
            art,
            "2026-04-01",
            "2026-04-01",
            200_000,
            Some(vat_basis(22, 122, false)?),
            None,
        ))
        .await;
        if failed.is_ok() {
            return Err(format!(
                "mid-TX rollback case `{key}` must fail on second leg VAT"
            ));
        }
    }

    // Verify 0 residue: both invoices OPEN at 100k, 0 advances, 0 batches, 0 turnover on 51/62.02/76.АВ!
    let items = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p_rb, "contractId": c_rb}),
    )
    .await?;
    let arr = items.as_array().ok_or("rb items")?;
    if arr.len() != 2 {
        return Err(format!(
            "expected exactly 2 open items after rollback, got {arr:?}"
        ));
    }
    let mut rb_ids = Vec::with_capacity(2);
    for it in arr {
        if it["itemKind"].as_str() != Some("AR_INVOICE") || it["status"].as_str() != Some("OPEN") {
            return Err(format!("unexpected item state after rollback: {it}"));
        }
        assert_money(&it["openAmount"], "100000", "RUB")?;
        if let Some(id) = it["id"].as_str() {
            rb_ids.push(id.to_owned());
        }
    }
    let batches = query("fin.settlement_batches", json!({})).await?;
    let leaked_batch = batches.as_array().is_some_and(|bs| {
        bs.iter().any(|b| {
            b["legs"].as_array().is_some_and(|ls| {
                ls.iter().any(|l| {
                    l["openItemId"]
                        .as_str()
                        .is_some_and(|id| rb_ids.iter().any(|r| r == id))
                })
            })
        })
    });
    if leaked_batch {
        return Err("rollback leaked settlement batch touching rb-inv-1/rb-inv-2".to_owned());
    }
    let bal = query(
        "fin.settlement_balances",
        json!({"bookCode": "RSBU", "currency": "RUB", "partyId": p_rb, "contractId": c_rb}),
    )
    .await?;
    for row in bal.as_array().ok_or("rb bal")? {
        if matches!(row["accountCode"].as_str(), Some("51" | "62.02" | "76.АВ")) {
            assert_money(&row["turnoverDr"], "0", "RUB")?;
            assert_money(&row["turnoverCr"], "0", "RUB")?;
        }
    }

    // Retrying the failed idempotency key with a valid 100k payment must succeed with replayed == false!
    let (_, replayed) = dispatch(payment_call(
        "rb-after-first-leg",
        "AR",
        &p_rb,
        &c_rb,
        dir,
        art,
        "2026-04-01",
        "2026-04-01",
        100_000,
        Some(vat_basis(22, 122, false)?),
        None,
    ))
    .await?;
    if replayed {
        return Err(
            "retried idempotency key after rollback must not replay a stale receipt".to_owned(),
        );
    }
    Ok(())
}
