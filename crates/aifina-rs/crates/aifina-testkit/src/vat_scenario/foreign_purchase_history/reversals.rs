//! Check original-line and tax-event reversals through the same command paths as an accountant.

use aifina_ledger::{
    application::red_storno_service::PartialEmission,
    domain::journal::{
        PostingGroup,
        storno::{StornoMode, reverse_full_entry},
    },
};
use serde_json::{Value, json};

use crate::{
    document_scenario::Call,
    vat_scenario::{
        books::{claim_ex, claim_new},
        ccy,
        fixtures::REVERSAL_PURCHASE,
    },
};

fn half_counter(journal: &Value) -> Result<Value, String> {
    let posting: PostingGroup =
        serde_json::from_value(journal["posting"].clone()).map_err(|e| e.to_string())?;
    let mut parts = Vec::new();
    for book in posting.entries {
        let mut entry =
            reverse_full_entry(&book, StornoMode::CounterEntry).map_err(|e| e.detail)?;
        for line in &mut entry.lines {
            line.leg.amount.minor /= 2;
            line.leg.base_amount.minor /= 2;
        }
        for pair in &mut entry.pairs {
            pair.base_amount.minor /= 2;
        }
        parts.push(PartialEmission {
            entry,
            original_lines: vec![1, 2],
        });
    }
    Ok(json!(parts))
}

pub(super) async fn claims_after_storno(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    unit: &str,
) -> Result<(), String> {
    let dates = json!({"titleTransferDate":"2026-04-12","physicalReceiptDate":"2026-04-12",
        "claimDate":"2026-04-12","targetVatPeriod":"2026-Q2","claimVat":ccy("USD",14)});
    let mut failures = Vec::new();
    let mut reversed_invoice = None;
    for kind in [
        "full-red",
        "partial-counter",
        "reversed-tax",
        "corrected-invoice",
    ] {
        let mut initial = claim_new(
            &format!("first-{kind}"),
            unit,
            REVERSAL_PURCHASE,
            &format!("FX-{kind}"),
            14,
            dates.clone(),
        );
        if kind == "corrected-invoice" {
            initial.body["newInvoice"]["invoiceKind"] = json!("ISF");
            initial.body["newInvoice"]["origVatInvoiceId"] = json!(
                reversed_invoice
                    .as_deref()
                    .ok_or("missing original invoice")?
            );
        }
        let (first, _) = write(initial).await?;
        let scope = json!({"filingUnitId":unit,"vatPeriod":"2026-Q2"});
        let before = query("ru.vat.purchase_book", scope.clone()).await?;
        let row = before["rows"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["id"] == first))
            .ok_or("missing first deduction")?;
        let invoice = row["vatInvoiceId"].as_str().ok_or("missing invoice id")?;
        let entry = &row["sourceEntryId"];
        match kind {
            "reversed-tax" => {
                reversed_invoice = Some(invoice.to_owned());
                let inv = query("ru.vat.invoice", json!({"invoiceId":invoice})).await?;
                write(Call::new(
                    "tax.reverse",
                    "cancel-purchase-event",
                    json!({"eventId":inv["invoices"][0]["taxEventId"]}),
                ))
                .await?;
            }
            "full-red" | "partial-counter" => {
                let mut cmd = json!({"entryId":entry,"occurredOn":"2026-04-13","reason":"correct first purchase deduction"});
                if kind == "partial-counter" {
                    let journal = query("fin.journal_entry", json!({"entryId":entry})).await?;
                    cmd["partial"] = half_counter(&journal)?;
                    cmd["mode"] = json!("counter_entry");
                }
                write(Call::new(
                    "ledger.red_storno",
                    &format!("reverse-{kind}"),
                    cmd,
                ))
                .await?;
            }
            _ => {}
        }
        let result = write(claim_ex(
            &format!("finish-{kind}"),
            unit,
            invoice,
            "2026-Q2",
            14,
            dates.clone(),
        ))
        .await;
        if kind == "corrected-invoice" {
            result?;
        } else {
            let cap = query("ru.vat.deduction_cap", json!({"vatInvoiceId":invoice})).await?;
            let after = query("ru.vat.purchase_book", scope).await?;
            let blocked = matches!(result,Err(ref e) if e.contains("aifina.tax.deduction_valuation_mismatch"));
            if !blocked || cap["rows"][0]["cumDeducted"] != ccy("USD", 14) || after != before {
                failures.push(format!(
                    "{kind}: claim={result:?}, cap={}",
                    cap["rows"][0]["cumDeducted"]
                ));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join(", "))
    }
}
