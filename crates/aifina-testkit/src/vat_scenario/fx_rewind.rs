//! A backdated invoice redistributes a booked advance across two registered positions.

use super::fixtures::{
    BUYER_PARTY, REWIND_ADVANCE_A, REWIND_ADVANCE_B, REWIND_CONTRACT, REWIND_EARLIER,
    REWIND_SHIPMENT,
};
use super::{VatEvidence, adv_clear_call, adv_open_call, ccy};
use crate::document_scenario::Call;
use crate::settlement_scenario::fx::fx_pay;
use crate::settlement_scenario::fx_helpers::fx_inv;
use serde_json::{Value, json};

pub(super) fn clear(
    (fu, contract): (&str, &str),
    key: &str,
    doc: &str,
    invoice: &str,
    vat: i64,
    batch: &Value,
) -> Call {
    let mut call = adv_clear_call(
        key,
        fu,
        doc,
        BUYER_PARTY,
        key,
        json!([{"advanceInvoiceId":invoice,"clearVat":ccy("USD",vat),"settlementBatchId":batch["id"]}]),
    );
    call.body["contractId"] = json!(contract);
    call
}

pub(super) async fn matched(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    item: &str,
    doc: &str,
) -> Result<Value, String> {
    let pos = query("fin.open_items", json!({"partyId":BUYER_PARTY})).await?;
    let obligation = pos
        .as_array()
        .ok_or("semantic view must return rows")?
        .iter()
        .find(|r| r["sourceDocumentId"] == doc && r["itemKind"] == "AR_INVOICE")
        .ok_or("replayed invoice missing")?;
    let batches = query("fin.settlement_batches", json!({"openItemId":item})).await?;
    let row = batches
        .as_array()
        .ok_or("semantic view must return rows")?
        .iter()
        .find(|r| {
            r["batch"]["batchKind"] == "CLEARING"
                && r["isUnallocated"] == false
                && r["batch"]["vatDeductionEntryId"].is_string()
                && r["legs"]
                    .as_array()
                    .is_some_and(|legs| legs.iter().any(|l| l["openItemId"] == obligation["id"]))
        })
        .ok_or("matching active allocation missing")?;
    Ok(row["batch"].clone())
}

pub(super) async fn registered(
    ev: &VatEvidence,
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    contract: &str,
    (doc, key, date): (&str, &str, &str),
) -> Result<(String, String), String> {
    let mut pay = fx_pay(
        &format!("pay-{key}"),
        "AR",
        BUYER_PARTY,
        contract,
        &ev.settled_advance.dir,
        &ev.settled_advance.art,
        date,
        123,
        "USD",
        "ADVANCE_HISTORICAL_LOCKED",
        Some(
            json!({"rate":{"num":22,"den":122},"rounding":"HALF_UP","rateCode":"22/122","taxExempt":false}),
        ),
        false,
    );
    pay.body["documentId"] = json!(doc);
    write(pay).await?;
    let pos = query("fin.open_items", json!({"contractId":contract})).await?;
    let id = pos
        .as_array()
        .ok_or("semantic view must return rows")?
        .iter()
        .find(|r| r["sourceDocumentId"] == doc)
        .and_then(|row| row["id"].as_str())
        .ok_or("advance position missing")?
        .to_owned();
    let mut open = adv_open_call(key, &ev.filing_unit_id, doc, "ADVANCE_ASCHF", key, None);
    open.body["contractId"] = json!(contract);
    let (vat_id, _) = write(open).await?;
    Ok((id, vat_id))
}

pub(super) fn settlement_invoice(
    ev: &VatEvidence,
    contract: &str,
    key: &str,
    doc: &str,
    day: &str,
    amount: i64,
    target: Option<&str>,
) -> Call {
    let mut s = fx_inv(
        key,
        "AR",
        BUYER_PARTY,
        contract,
        &ev.settled_advance.dir,
        &ev.settled_advance.art,
        day,
        amount,
        "USD",
        "MONETARY_SPOT",
    );
    s.body["documentId"] = json!(doc);
    if let Some(t) = target {
        s.body["targetAdvanceId"] = json!(t);
    }
    s
}

pub(super) async fn exercise(
    ev: &VatEvidence,
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let fu = &ev.filing_unit_id;
    let mut advances = Vec::new();
    for (doc, key) in [(REWIND_ADVANCE_A, "RW-A"), (REWIND_ADVANCE_B, "RW-B")] {
        advances
            .push(registered(ev, write, query, REWIND_CONTRACT, (doc, key, "2026-04-11")).await?);
    }
    let shipment = |key, doc: &str, day, amount, target: Option<&str>| {
        settlement_invoice(ev, REWIND_CONTRACT, key, doc, day, amount, target)
    };
    write(shipment(
        "settle-RW-S1",
        REWIND_SHIPMENT,
        "2026-04-20",
        61,
        Some(&advances[0].0),
    ))
    .await?;
    let original = matched(query, &advances[0].0, REWIND_SHIPMENT).await?;
    let first = clear(
        (fu, REWIND_CONTRACT),
        "book-RW-S1",
        REWIND_SHIPMENT,
        &advances[0].1,
        11,
        &original,
    );
    let (sf, _) = write(first.clone()).await?;
    let invoice = shipment("settle-RW-S0", REWIND_EARLIER, "2026-04-19", 103, None);
    let (id, repeat) = write(invoice.clone()).await?;
    assert!(!repeat);
    assert_eq!(write(invoice).await?, (id, true));
    assert_eq!(write(first).await?, (sf.clone(), true));

    let a = matched(query, &advances[0].0, REWIND_SHIPMENT).await?;
    let b = matched(query, &advances[1].0, REWIND_SHIPMENT).await?;
    let book = query("ru.vat.purchase_book", json!({"filingUnitId":fu})).await?;
    let rows = book["rows"]
        .as_array()
        .ok_or("semantic view must return rows")?;
    let old = rows
        .iter()
        .find(|r| r["sourceEntryId"] == original["vatDeductionEntryId"])
        .ok_or("original purchase row missing")?;
    let inverse = rows
        .iter()
        .find(|r| r["correctsRowId"] == old["id"] && r["deductibleVat"] == ccy("RUB", -998))
        .ok_or("original FX VAT was not reversed")?;
    assert_eq!(inverse["sheetKind"], "main");
    for (batch, index, cents, rub, gross) in [(&a, 0, 4, 363, 1800), (&b, 1, 7, 635, 3690)] {
        let row = rows
            .iter()
            .find(|r| r["sourceEntryId"] == batch["vatDeductionEntryId"])
            .ok_or(
                "REWIND_FULL did not rebook the original shipment against the replacement VAT leg",
            )?;
        assert_eq!(row["correctsRowId"], old["id"]);
        assert_eq!(row["vatInvoiceId"], advances[index].1);
        assert_eq!(row["purchaseGross"], ccy("RUB", gross));
        assert_eq!(row["deductibleVat"], ccy("RUB", rub));
        assert_eq!(row["sheetKind"], "main");
        let entry = query("fin.journal_entry", json!({"entryId":row["sourceEntryId"]})).await?;
        let line = &entry["posting"]["entries"][0]["lines"][0]["leg"];
        assert_eq!(line["amount"], ccy("USD", cents));
        assert_eq!(line["baseAmount"], ccy("RUB", rub));
    }
    let earlier = matched(query, &advances[0].0, REWIND_EARLIER).await?;
    assert!(
        rows.iter()
            .all(|r| r["sourceEntryId"] != earlier["vatDeductionEntryId"])
    );
    let sales = query("ru.vat.sales_book", json!({"filingUnitId":fu})).await?;
    assert_eq!(
        sales["rows"]
            .as_array()
            .ok_or("semantic view must return rows")?
            .iter()
            .filter(|r| r["vatInvoiceId"] == sf)
            .count(),
        1
    );
    let c = clear(
        (fu, REWIND_CONTRACT),
        "book-RW-S0",
        REWIND_EARLIER,
        &advances[0].1,
        18,
        &earlier,
    );
    write(c).await?;
    let positions = query("fin.open_items", json!({"contractId":REWIND_CONTRACT})).await?;
    let ledgers = query("ru.vat.advance_ledger", json!({"partyId":BUYER_PARTY})).await?;
    for (index, remaining) in [(0, 0), (1, 15)] {
        let (id, invoice) = &advances[index];
        let l = ledgers["rows"]
            .as_array()
            .ok_or("semantic view must return rows")?
            .iter()
            .find(|r| r["vatInvoiceId"] == *invoice)
            .ok_or("rebooked advance ledger missing")?;
        let p = positions
            .as_array()
            .ok_or("semantic view must return rows")?
            .iter()
            .find(|r| r["id"] == *id)
            .ok_or("rebooked settlement position missing")?;
        assert_eq!(l["openVat"], ccy("USD", remaining));
        assert_eq!(p["openVat"], l["openVat"]);
    }
    Ok(())
}
