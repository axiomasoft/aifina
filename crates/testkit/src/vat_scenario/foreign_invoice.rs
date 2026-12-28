//! Committed FX tax, sealed full-invoice posting and cumulative partial deductions.

use serde_json::{Value, json};

use super::{
    books::{claim_ex, claim_new},
    ccy,
    fixtures::{BUYER_PARTY, FX_PURCHASE, FX_SALE},
};
use crate::document_scenario::Call;

/// Read committed tax legs independently of the quote and book projections after reopening.
pub const EVENT_AMOUNTS: &str = "SELECT l.currency_code || '/' || CAST(l.tax_amount_minor AS TEXT) || '/' || \
    l.reporting_currency || '/' || CAST(l.reporting_tax_minor AS TEXT) \
    FROM tax_event e JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id \
    WHERE e.org_id=$1 AND e.source_doc_id IN ('doc_01J0000000000000000000042B','doc_01J0000000000000000000042C',\
      'doc_01J0000000000000000000042E','doc_01J0000000000000000000042F') \
    ORDER BY e.source_doc_id, l.id";

/// USD 1.23 inclusive at 22/122 and USD 1.27 exclusive at 22/100, both at 90 RUB/USD.
pub const EXPECTED_AMOUNTS: [&str; 4] = [
    "USD/22/RUB/1996",
    "USD/28/RUB/2515",
    "USD/28/RUB/2515",
    "USD/28/RUB/2515",
];

pub(super) async fn exercise(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    fu: &str,
) -> Result<(), String> {
    let (sale, _) = write(Call::new("ru.vat.sales_book.record", "fx-vat-inclusive-sale", json!({
        "filingUnitId":fu, "sourceDocId":FX_SALE, "vatPeriod":"2026-Q2", "sheetKind":"main",
        "issueInvoice":{"invoiceKind":"ADVANCE_ASCHF","number":"FX-123","counterpartyId":BUYER_PARTY},
        "buyerPartyId":BUYER_PARTY, "kvoCode":"02"
    }))).await?;
    let books = query("ru.vat.sales_book", json!({"filingUnitId":fu})).await?;
    assert_sealed(query, &books, &sale, FX_SALE, 22, 1996).await?;

    let dates = |day: &str| {
        json!({"titleTransferDate":"2026-04-12", "physicalReceiptDate":"2026-04-12",
        "claimDate":day, "targetVatPeriod":"2026-Q2", "claimVat":ccy("USD",14)})
    };
    let (first, _) = write(claim_new(
        "fx-purchase-first",
        fu,
        FX_PURCHASE,
        "FX-127",
        14,
        dates("2026-04-12"),
    ))
    .await?;
    let books = query("ru.vat.purchase_book", json!({"filingUnitId":fu})).await?;
    let invoice = assert_sealed(query, &books, &first, FX_PURCHASE, 14, 1258).await?;
    let (second, _) = write(claim_ex(
        "fx-purchase-final",
        fu,
        &invoice,
        "2026-Q2",
        14,
        dates("2026-05-20"),
    ))
    .await?;
    let books = query("ru.vat.purchase_book", json!({"filingUnitId":fu})).await?;
    assert_eq!(
        assert_sealed(query, &books, &second, FX_PURCHASE, 14, 1257).await?,
        invoice
    );
    let cap = query("ru.vat.deduction_cap", json!({"vatInvoiceId":invoice})).await?;
    assert_eq!(cap["rows"][0]["cumDeducted"], ccy("USD", 28));
    assert_eq!(cap["rows"][0]["origVat"], ccy("USD", 28));
    Ok(())
}

pub(super) async fn assert_sealed(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    book: &Value,
    row_id: &str,
    doc: &str,
    foreign: i64,
    reporting: i64,
) -> Result<String, String> {
    let row = book["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == row_id))
        .ok_or("missing foreign invoice book row")?;
    let journal = query("fin.journal_entry", json!({"entryId":row["sourceEntryId"]})).await?;
    let group = &journal["posting"];
    assert_eq!(group["documentId"], doc);
    assert_eq!(group["functionalCurrency"], "RUB");
    assert_eq!(group["entries"][0]["bookCode"], "RSBU");
    let lines = group["entries"][0]["lines"]
        .as_array()
        .ok_or("missing FX GL lines")?;
    assert_eq!(lines.len(), 2);
    for (line, side) in lines.iter().zip(["debit", "credit"]) {
        assert_eq!(line["leg"]["side"], side);
        assert_eq!(line["leg"]["amount"], ccy("USD", foreign));
        assert_eq!(line["leg"]["baseAmount"], ccy("RUB", reporting));
    }
    let mirror = &group["entries"][1];
    assert_eq!(mirror["bookCode"], "MGMT");
    for line in mirror["lines"]
        .as_array()
        .ok_or("missing management mirror")?
    {
        assert_eq!(line["leg"]["baseAmount"], ccy("RUB", reporting));
        if reporting == 0 {
            assert_eq!(line["leg"]["amount"], ccy("USD", foreign));
        }
    }
    row["vatInvoiceId"]
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| "missing FX invoice ID".to_owned())
}
