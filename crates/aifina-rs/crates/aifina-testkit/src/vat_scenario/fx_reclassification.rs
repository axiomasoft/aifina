//! A later payment becomes postpayment when an earlier shipment uses the original advance.

use super::fixtures::{
    BUYER_PARTY, RECLASS_ADVANCE_A, RECLASS_ADVANCE_B, RECLASS_CONTRACT, RECLASS_EARLIER,
    RECLASS_SHIPMENT,
};
use super::fx_rewind::{clear, matched, registered, settlement_invoice};
use super::{VatEvidence, ccy};
use crate::document_scenario::Call;
use serde_json::{Value, json};

fn rows(view: &Value) -> Result<&[Value], String> {
    view.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "semantic rows missing".to_owned())
}

async fn open_positions(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    query("fin.open_items", json!({"contractId":RECLASS_CONTRACT})).await
}

async fn balance(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    item: &str,
    expected: i64,
) -> Result<(), String> {
    let pos = open_positions(query).await?;
    let ledgers = query("ru.vat.advance_ledger", json!({"partyId":BUYER_PARTY})).await?;
    let l = rows(&ledgers["rows"])?
        .iter()
        .find(|r| r["openItemId"] == item)
        .ok_or("VAT advance missing")?;
    let p = rows(&pos)?
        .iter()
        .find(|r| r["id"] == item)
        .ok_or("settlement advance missing")?;
    assert_eq!(l["openVat"], ccy("USD", expected));
    assert_eq!(p["openVat"], l["openVat"]);
    Ok(())
}

pub(super) async fn exercise(
    ev: &VatEvidence,
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let unit = (&*ev.filing_unit_id, RECLASS_CONTRACT);
    let (a, ai) = registered(
        ev,
        write,
        query,
        RECLASS_CONTRACT,
        (RECLASS_ADVANCE_A, "RC-A", "2026-04-11"),
    )
    .await?;
    write(settlement_invoice(
        ev,
        RECLASS_CONTRACT,
        "rc-settle-s1",
        RECLASS_SHIPMENT,
        "2026-04-20",
        61,
        Some(&a),
    ))
    .await?;
    let old = matched(query, &a, RECLASS_SHIPMENT).await?;
    let first = clear(unit, "rc-book-s1", RECLASS_SHIPMENT, &ai, 11, &old);
    let (sf, _) = write(first.clone()).await?;
    let (b, bi) = registered(
        ev,
        write,
        query,
        RECLASS_CONTRACT,
        (RECLASS_ADVANCE_B, "RC-B", "2026-04-21"),
    )
    .await?;
    let backdated = settlement_invoice(
        ev,
        RECLASS_CONTRACT,
        "rc-settle-s0",
        RECLASS_EARLIER,
        "2026-04-19",
        123,
        None,
    );
    let (id, repeat) = write(backdated.clone()).await?;
    assert!(!repeat);
    assert_eq!(write(backdated).await?, (id, true));
    assert_eq!(write(first).await?, (sf.clone(), true));

    let retro = matched(query, &b, RECLASS_SHIPMENT).await?;
    assert_eq!(retro["allocationMode"], "retro_reclass");
    let sales = query("ru.vat.sales_book", json!({"filingUnitId":unit.0})).await?;
    let sale_rows = rows(&sales["rows"])?;
    assert_eq!(
        sale_rows.iter().filter(|r| r["vatInvoiceId"] == sf).count(),
        1
    );
    let original = sale_rows
        .iter()
        .find(|r| r["vatInvoiceId"] == bi && r["correctsRowId"].is_null())
        .ok_or("B sale missing")?;
    let neg = sale_rows
        .iter()
        .find(|r| r["sourceEntryId"] == retro["vatDeductionEntryId"])
        .ok_or("B red sale missing")?;
    assert_eq!(neg["vatInvoiceId"], bi);
    assert_eq!(neg["correctsRowId"], original["id"]);
    assert_eq!(neg["salesGross"], ccy("USD", -61));
    assert_eq!(neg["base22"], ccy("USD", -50));
    assert_eq!(neg["vat22"], ccy("USD", -11));
    assert_eq!(neg["sheetKind"], "main");
    let entry = query("fin.journal_entry", json!({"entryId":neg["sourceEntryId"]})).await?;
    assert_eq!(entry["posting"]["occurredOn"], "2026-04-21");
    assert_eq!(
        entry["identities"][0]["reversal"]["entryId"],
        original["sourceEntryId"]
    );
    let line = &entry["posting"]["entries"][0]["lines"][0]["leg"];
    assert_eq!(line["amount"], ccy("USD", -11));
    assert_eq!(line["baseAmount"], ccy("RUB", -998));
    let book = query("ru.vat.purchase_book", json!({"filingUnitId":unit.0})).await?;
    let purchases = rows(&book["rows"])?;
    let old_buy = purchases
        .iter()
        .find(|r| r["sourceEntryId"] == old["vatDeductionEntryId"])
        .ok_or("A deduction missing")?;
    assert!(
        purchases
            .iter()
            .any(|r| r["correctsRowId"] == old_buy["id"] && r["deductibleVat"] == ccy("RUB", -998))
    );
    assert!(purchases.iter().all(|r| r["vatInvoiceId"] != bi));
    let earlier = matched(query, &a, RECLASS_EARLIER).await?;
    assert!(
        purchases
            .iter()
            .all(|r| r["sourceEntryId"] != earlier["vatDeductionEntryId"])
    );
    write(clear(
        unit,
        "rc-book-s0",
        RECLASS_EARLIER,
        &ai,
        22,
        &earlier,
    ))
    .await?;
    balance(query, &a, 0).await?;
    balance(query, &b, 11).await
}

pub(super) async fn restore(
    ev: &VatEvidence,
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let pos = open_positions(query).await?;
    let b = rows(&pos)?
        .iter()
        .find(|r| r["sourceDocumentId"] == RECLASS_ADVANCE_B)
        .and_then(|r| r["id"].as_str())
        .ok_or("B position missing")?;
    let retro = matched(query, b, RECLASS_SHIPMENT).await?;
    let cmd = Call::new(
        "settlement.batch.unallocate",
        "rc-restore-filed",
        json!({"batchId":retro["id"],"occurredOn":"2026-07-01","reason":"restore the reclassified advance"}),
    );
    let (id, replay) = write(cmd.clone()).await?;
    assert!(!replay);
    assert_eq!(write(cmd).await?, (id, true));
    let list = query("fin.settlement_batches", json!({"openItemId":b})).await?;
    let undo = rows(&list)?
        .iter()
        .find(|r| r["batch"]["reversalOfBatchId"] == retro["id"])
        .ok_or("restoration batch missing")?;
    let book = query(
        "ru.vat.sales_book",
        json!({"filingUnitId":ev.filing_unit_id}),
    )
    .await?;
    let sales = rows(&book["rows"])?;
    let red = sales
        .iter()
        .find(|r| r["sourceEntryId"] == retro["vatDeductionEntryId"])
        .ok_or("negative correction missing")?;
    let plus = sales
        .iter()
        .find(|r| r["sourceEntryId"] == undo["batch"]["vatDeductionEntryId"])
        .ok_or("positive correction missing")?;
    assert_eq!(plus["correctsRowId"], red["id"]);
    assert_eq!(plus["salesGross"], ccy("USD", 61));
    assert_eq!(plus["vat22"], ccy("USD", 11));
    assert_eq!(plus["base22"], ccy("USD", 50));
    assert_eq!(plus["vatPeriod"], "2026-Q2");
    assert_eq!(plus["sheetKind"], "additional_sheet");
    assert_eq!(plus["supplementNo"], 1);
    let gl = query(
        "fin.journal_entry",
        json!({"entryId":plus["sourceEntryId"]}),
    )
    .await?;
    assert_eq!(gl["posting"]["occurredOn"], "2026-07-01");
    assert_eq!(gl["posting"]["vatSheetKind"], "additional_sheet");
    assert_eq!(gl["posting"]["vatPeriod"], "2026-Q2");
    let line = &gl["posting"]["entries"][0]["lines"][0]["leg"];
    assert_eq!(line["amount"], ccy("USD", 11));
    assert_eq!(line["baseAmount"], ccy("RUB", 998));
    balance(query, b, 22).await
}
