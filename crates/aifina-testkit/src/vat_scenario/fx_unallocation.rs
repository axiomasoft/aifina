//! Actual settlement unallocation, the sealed VAT storno, and its statutory correction.

use serde_json::{Value, json};

use super::fixtures::{BUYER_CONTRACT, BUYER_PARTY, FX_SHIPMENT, FX_SHIPMENT_B, FX_SHIPMENT_C};
use super::{VatEvidence, adv_clear_call, ccy};
use crate::document_scenario::Call;
use crate::settlement_scenario::fx_helpers::fx_inv;

/// Rate breakdown for replacement deductions and the red/positive sales corrections on a later payment.
pub const REBOOKED_RATES: &str = "SELECT r.currency_code || '/' || CAST(r.base_minor AS TEXT) || '/' || CAST(r.vat_minor AS TEXT) \
    FROM ru_vat_book_line_rate r JOIN ru_vat_purchase_book p ON p.org_id=r.org_id AND p.id=r.purchase_book_id \
    JOIN ru_vat_advance_clear c ON c.org_id=p.org_id AND c.purchase_book_id=p.id \
    JOIN fin_settlement_leg l ON l.org_id=c.org_id AND l.id=c.id JOIN fin_open_item a ON a.org_id=l.org_id AND a.id=l.open_item_id \
    WHERE r.org_id=$1 AND a.contract_id='cnt_01J00000000000000000000431' AND p.corrects_row_id IS NOT NULL \
    UNION ALL SELECT r.currency_code || '/' || CAST(r.base_minor AS TEXT) || '/' || CAST(r.vat_minor AS TEXT) \
    FROM ru_vat_sales_book p JOIN ru_vat_book_line_rate r ON r.org_id=p.org_id AND r.sales_book_id=p.id \
    JOIN ru_vat_invoice i ON i.org_id=p.org_id AND i.id=p.vat_invoice_id \
    WHERE p.org_id=$1 AND i.number='RC-B' AND p.corrects_row_id IS NOT NULL ORDER BY 1";

/// Checks each original FX purchase rate against the immutable inverse rate (once per correction).
pub const INVERSE_RATES: &str = "SELECT c.sheet_kind FROM ru_vat_purchase_book c \
    JOIN ru_vat_advance_clear claim ON claim.org_id=c.org_id AND claim.purchase_book_id=c.corrects_row_id \
    JOIN ru_vat_book_line_rate r ON r.org_id=claim.org_id AND r.purchase_book_id=claim.purchase_book_id \
    JOIN ru_vat_book_line_rate s ON s.org_id=c.org_id AND s.purchase_book_id=c.id AND s.vat_rate_code=r.vat_rate_code \
    WHERE c.org_id=$1 AND r.currency_code='RUB' AND s.currency_code=r.currency_code \
      AND r.base_minor=4492 AND s.base_minor=-r.base_minor AND r.vat_minor=998 AND s.vat_minor=-r.vat_minor \
    ORDER BY c.sheet_kind";

fn unallocate(key: &str, batch: &str, date: &str) -> Call {
    Call::new(
        "settlement.batch.unallocate",
        key,
        json!({"batchId":batch,"occurredOn":date,"reason":"cancel advance settlement"}),
    )
}

async fn active_batch(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    item: &str,
    shipment: &str,
) -> Result<Value, String> {
    let items = query(
        "fin.open_items",
        json!({"bookCode":"RSBU","partyId":BUYER_PARTY,"contractId":BUYER_CONTRACT}),
    )
    .await?;
    let obligation = items
        .as_array()
        .ok_or("missing settlement positions")?
        .iter()
        .find(|row| row["sourceDocumentId"] == shipment && row["itemKind"] == "AR_INVOICE")
        .ok_or("shipment obligation missing")?;
    let batches = query("fin.settlement_batches", json!({"openItemId":item})).await?;
    let mut active = batches
        .as_array()
        .ok_or("settlement list missing")?
        .iter()
        .filter(|b| {
            b["batch"]["batchKind"] == "CLEARING"
                && b["isUnallocated"] == false
                && b["legs"]
                    .as_array()
                    .is_some_and(|legs| legs.iter().any(|l| l["openItemId"] == obligation["id"]))
        });
    let batch = active.next().ok_or("active clearing batch missing")?;
    assert!(
        active.next().is_none(),
        "unexpected additional clearing for the tested advance"
    );
    Ok(batch["batch"].clone())
}

async fn balances(
    ev: &VatEvidence,
    i: usize,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    booked_minor: i64,
    settlement_minor: i64,
) -> Result<(), String> {
    let (invoice, item, _) = &ev.settled_advance.positions[i];
    let ledger = query("ru.vat.advance_ledger", json!({"partyId":BUYER_PARTY})).await?;
    let row = ledger["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["vatInvoiceId"] == *invoice))
        .ok_or("missing statutory advance")?;
    let items = query("fin.open_items", json!({"openItemId":item})).await?;
    assert_eq!(row["openItemId"], item.as_str());
    assert_eq!(row["openVat"], ccy("USD", booked_minor));
    assert_eq!(items[0]["openVat"], ccy("USD", settlement_minor));
    Ok(())
}

async fn assert_correction(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    batch: &Value,
    item: &str,
    unit: &str,
    sheet: &str,
    booked: bool,
    date: &str,
) -> Result<(), String> {
    let batches = query("fin.settlement_batches", json!({"openItemId":item})).await?;
    let reversals: Vec<_> = batches
        .as_array()
        .ok_or("missing settlement batches")?
        .iter()
        .filter(|b| b["batch"]["reversalOfBatchId"] == batch["id"])
        .collect();
    let [reversal] = reversals.as_slice() else {
        return Err("expected exactly one settlement reversal".into());
    };
    let eid = &reversal["batch"]["vatDeductionEntryId"];
    let book = query("ru.vat.purchase_book", json!({"filingUnitId":unit})).await?;
    let rows = book["rows"].as_array().ok_or("purchase book missing")?;
    let originals: Vec<_> = rows
        .iter()
        .filter(|r| r["sourceEntryId"] == batch["vatDeductionEntryId"])
        .collect();
    let corrections: Vec<_> = rows.iter().filter(|r| r["sourceEntryId"] == *eid).collect();
    assert_eq!(
        (originals.len(), corrections.len()),
        (usize::from(booked), usize::from(booked))
    );
    if booked {
        let (original, correction) = (originals[0], corrections[0]);
        assert_eq!(original["deductibleVat"], ccy("RUB", 998));
        assert_eq!(original["sheetKind"], "main");
        assert_eq!(correction["deductibleVat"], ccy("RUB", -998));
        assert_eq!(correction["purchaseGross"], ccy("RUB", -5490));
        assert_eq!(correction["correctsRowId"], original["id"]);
        assert_eq!(correction["vatPeriod"], "2026-Q2");
        assert_eq!(correction["sheetKind"], sheet);
        assert_eq!(
            correction["supplementNo"],
            i64::from(sheet == "additional_sheet")
        );
        assert_eq!(correction["acceptedOnDate"], date);
        let gl = query("fin.journal_entry", json!({"entryId":eid})).await?;
        assert_eq!(gl["posting"]["vatSheetKind"], sheet);
        assert_eq!(gl["posting"]["vatPeriod"], "2026-Q2");
        assert_eq!(
            gl["identities"][0]["reversal"]["entryId"],
            batch["vatDeductionEntryId"]
        );
        let lines = gl["posting"]["entries"][0]["lines"]
            .as_array()
            .ok_or("missing reversal lines")?;
        assert_eq!(lines.len(), 2);
        for line in lines {
            assert_eq!(line["leg"]["amount"], ccy("USD", -11));
            assert_eq!(line["leg"]["baseAmount"], ccy("RUB", -998));
        }
    }
    Ok(())
}

impl VatEvidence {
    /// Exercises a main-sheet unallocation and a live VAT-clear/unallocate race after reopening.
    /// Returns the expected sheets for independently reading the statutory rates on each backend.
    pub async fn unallocate_open_advances(
        &self,
        write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<Vec<String>, String> {
        let (invoice, item, _) = &self.settled_advance.positions[1];
        let mut sheets = vec!["additional_sheet".to_owned(), "main".to_owned()];
        let shipments = [
            (FX_SHIPMENT_B, "open", false),
            (FX_SHIPMENT_C, "race", true),
        ];
        // Both invoices are settled before either is reopened by unallocation.
        for (doc, tag, _) in shipments {
            let mut inv = fx_inv(
                &format!("vat-invoice-{tag}"),
                "AR",
                BUYER_PARTY,
                BUYER_CONTRACT,
                &self.settled_advance.dir,
                &self.settled_advance.art,
                "2026-04-20",
                61,
                "USD",
                "MONETARY_SPOT",
            );
            inv.body["documentId"] = json!(doc);
            inv.body["targetAdvanceId"] = json!(item);
            write(inv).await?;
        }
        for (doc, tag, race) in shipments {
            let batch = active_batch(query, item, doc).await?;
            let bid = batch["id"].as_str().ok_or("batch id missing")?;
            let make_clear = |prefix: &str| {
                adv_clear_call(
                    &format!("{prefix}-{tag}"),
                    &self.filing_unit_id,
                    doc,
                    BUYER_PARTY,
                    &format!("FX-{tag}"),
                    json!([{"advanceInvoiceId":invoice,"clearVat":ccy("USD",11),"settlementBatchId":bid}]),
                )
            };
            let undo = unallocate(&format!("vat-undo-{tag}"), bid, "2026-04-22");
            let booked = if race {
                let (cleared, undone) =
                    futures_util::future::join(write(make_clear("vat-fx-book")), write(undo)).await;
                undone?;
                match cleared {
                    Ok(_) => {
                        sheets.push("main".to_owned());
                        true
                    }
                    Err(e) if e.contains("aifina.tax.settlement_allocation_mismatch") => false,
                    Err(e) => return Err(e),
                }
            } else {
                write(make_clear("vat-fx-book")).await?;
                balances(self, 1, query, 11, 0).await?;
                let (id, replay) = write(undo.clone()).await?;
                assert!(!replay);
                assert_eq!(write(undo).await?, (id, true));
                true
            };
            assert_correction(
                query,
                &batch,
                item,
                &self.filing_unit_id,
                "main",
                booked,
                "2026-04-22",
            )
            .await?;
            balances(self, 1, query, 22, if race { 22 } else { 11 }).await?;
            let rejected = write(make_clear("vat-fx-after-undo"))
                .await
                .err()
                .ok_or("cleared an unallocated leg")?;
            assert!(
                rejected.contains("aifina.tax.settlement_allocation_mismatch"),
                "{rejected}"
            );
        }
        super::fx_rewind::exercise(self, write, query).await?;
        super::fx_reclassification::exercise(self, write, query).await?;
        sheets.push("main".to_owned());
        sheets.push("main".to_owned());
        Ok(sheets)
    }

    /// Verifies the filed quarter on the booked allocation survives a reversal posted the next quarter.
    pub async fn unallocate_filed_advance(
        &self,
        write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let item = &self.settled_advance.positions[0].1;
        let batch = active_batch(query, item, FX_SHIPMENT).await?;
        let bid = batch["id"].as_str().ok_or("missing batch id")?;
        let cmd = unallocate("vat-undo-filed", bid, "2026-07-01");
        let (id, replayed) = write(cmd.clone()).await?;
        assert!(!replayed);
        assert_eq!(write(cmd).await?, (id, true));
        let duplicate = write(unallocate("vat-undo-filed-duplicate", bid, "2026-07-01"))
            .await
            .err()
            .ok_or("repeated reversal was accepted")?;
        assert!(
            duplicate.contains("aifina.ledger.batch_already_unallocated"),
            "{duplicate}"
        );
        assert_correction(
            query,
            &batch,
            item,
            &self.filing_unit_id,
            "additional_sheet",
            true,
            "2026-07-01",
        )
        .await?;
        balances(self, 0, query, 22, 22).await?;
        super::fx_reclassification::restore(self, write, query).await
    }
}
