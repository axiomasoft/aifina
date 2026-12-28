//! Cross-currency advance clearing using the settlement command bus and its sealed VAT entries.

use serde_json::{Value, json};

use super::fixtures::{
    BUYER_CONTRACT, BUYER_PARTY, DOC_SHP_2026, FX_ADVANCE_A, FX_ADVANCE_B, FX_SHIPMENT,
};
use super::stage_6v::GlBootstrap;
use super::{adv_clear_call, adv_open_call, ccy};
use crate::document_scenario::Call;
use crate::settlement_scenario::checks::accounts_94n;
use crate::settlement_scenario::fx::{fx_pay, fx_policy_call};
use crate::settlement_scenario::fx_helpers::fx_inv;

pub(super) struct Evidence {
    // (VAT invoice, settlement position, expected remaining VAT cents)
    pub(super) positions: Vec<(String, String, i64)>,
    pub(super) dir: String,
    pub(super) art: String,
}

impl Evidence {
    pub(super) fn verify(&self, ledger: &[Value]) -> Result<(), String> {
        for (invoice, item, remaining) in &self.positions {
            let row = ledger
                .iter()
                .find(|r| r["vatInvoiceId"] == invoice.as_str())
                .ok_or("VAT advance missing")?;
            assert_eq!(row["openItemId"], item.as_str());
            assert_eq!(row["openVat"], ccy("USD", *remaining));
        }
        Ok(())
    }
}

pub(super) async fn exercise(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    fu: &str,
    gl: &GlBootstrap,
    unlinked: &str,
) -> Result<Evidence, String> {
    write(Call::new(
        "settlement.accounts.configure",
        "vat-fx-settlement-accounts",
        json!({"effectiveOn":"2026-01-01","accounts":accounts_94n()}),
    ))
    .await?;
    write(fx_policy_call("vat-fx-rule", "OSNO", false)).await?;
    let filter = json!({"bookCode":"RSBU","partyId":BUYER_PARTY,"contractId":BUYER_CONTRACT});
    let mut positions = Vec::new();
    for (doc, suffix) in [(FX_ADVANCE_A, "a"), (FX_ADVANCE_B, "b")] {
        let payment_id = format!("vat-fx-payment-{suffix}");
        let mut pay = fx_pay(
            &payment_id,
            "AR",
            BUYER_PARTY,
            BUYER_CONTRACT,
            &gl.dir,
            &gl.art,
            "2026-04-11",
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
        let items = query("fin.open_items", filter.clone()).await?;
        let position = items
            .as_array()
            .ok_or("missing settlement positions")?
            .iter()
            .find(|r| r["sourceDocumentId"] == doc && r["itemKind"] == "AR_ADVANCE")
            .ok_or("missing FX advance")?;
        let item = position["id"]
            .as_str()
            .ok_or("position id missing")?
            .to_owned();
        let eid = position["vatEntryId"]
            .as_str()
            .ok_or("unsealed settlement VAT")?;
        let mut open = adv_open_call(
            &format!("vat-fx-open-{suffix}"),
            fu,
            doc,
            "ADVANCE_ASCHF",
            &format!("FX-{suffix}"),
            None,
        );
        if let Some((_, other, _)) = positions.first() {
            let mut foreign_pin = open.clone();
            foreign_pin.idempotency = "vat-fx-open-with-other-position".into();
            foreign_pin.body["openItemId"] = json!(other);
            let err = write(foreign_pin)
                .await
                .err()
                .ok_or("VAT advance accepted another source position")?;
            assert!(
                err.contains("aifina.tax.settlement_allocation_mismatch"),
                "{err}"
            );
            open.body["openItemId"] = json!(item);
        }
        let (invoice, _) = write(open).await?;
        let sales = query("ru.vat.sales_book", json!({"filingUnitId":fu})).await?;
        let sales_row = sales["rows"]
            .as_array()
            .ok_or("sales rows missing")?
            .iter()
            .find(|r| r["vatInvoiceId"] == invoice)
            .ok_or("advance sales row missing")?;
        assert_eq!(sales_row["sourceEntryId"], eid);
        let gl_entry = query("fin.journal_entry", json!({"entryId":eid})).await?;
        let debit = &gl_entry["posting"]["entries"][0]["lines"][0]["leg"];
        assert_eq!(debit["amount"], ccy("USD", 22));
        assert_eq!(debit["baseAmount"], ccy("RUB", 1_996));
        positions.push((invoice, item, 22));
    }

    let mut shipment = fx_inv(
        "vat-fx-invoice",
        "AR",
        BUYER_PARTY,
        BUYER_CONTRACT,
        &gl.dir,
        &gl.art,
        "2026-04-20",
        61,
        "USD",
        "MONETARY_SPOT",
    );
    shipment.body["documentId"] = json!(FX_SHIPMENT);
    shipment.body["targetAdvanceId"] = json!(positions[0].1);
    write(shipment).await?;
    let batches = query(
        "fin.settlement_batches",
        json!({"openItemId":positions[0].1}),
    )
    .await?;
    let batch = &batches
        .as_array()
        .ok_or("settlement batches missing")?
        .first()
        .ok_or("batch missing")?["batch"];
    let bid = batch["id"].as_str().ok_or("batch id missing")?;
    let eid = batch["vatDeductionEntryId"]
        .as_str()
        .ok_or("deduction entry missing")?;
    let call = |key, doc, invoice: &str| {
        adv_clear_call(
            key,
            fu,
            doc,
            BUYER_PARTY,
            "УПД-FX",
            json!([{"advanceInvoiceId":invoice,"clearVat":ccy("USD",11),"settlementBatchId":bid}]),
        )
    };
    for (key, doc, invoice) in [
        ("vat-fx-wrong-advance", FX_SHIPMENT, positions[1].0.as_str()),
        ("vat-fx-unlinked", FX_SHIPMENT, unlinked),
        (
            "vat-fx-wrong-shipment",
            DOC_SHP_2026,
            positions[0].0.as_str(),
        ),
    ] {
        let err = write(call(key, doc, invoice))
            .await
            .err()
            .ok_or("VAT cleared an unrelated settlement allocation")?;
        assert!(
            err.contains("aifina.tax.settlement_allocation_mismatch"),
            "{key}: {err}"
        );
    }
    let mut wrong_amount = call("vat-fx-wrong-vat", FX_SHIPMENT, &positions[0].0);
    wrong_amount.body["clearedAdvances"][0]["clearVat"] = ccy("USD", 10);
    let mut missing_batch = call("vat-fx-missing-batch", FX_SHIPMENT, &positions[0].0);
    missing_batch.body["clearedAdvances"][0]
        .as_object_mut()
        .ok_or("invalid clear fixture")?
        .remove("settlementBatchId");
    for (invalid, code) in [
        (wrong_amount, "aifina.tax.settlement_allocation_mismatch"),
        (missing_batch, "aifina.tax.currency_mismatch"),
    ] {
        let err = write(invalid)
            .await
            .err()
            .ok_or("VAT accepted an incomplete settlement allocation")?;
        assert!(err.contains(code), "{err}");
    }
    let evidence = Evidence {
        positions,
        dir: gl.dir.clone(),
        art: gl.art.clone(),
    };
    let balance = query("ru.vat.advance_ledger", json!({"partyId":BUYER_PARTY})).await?;
    evidence.verify(balance["rows"].as_array().ok_or("advance ledger missing")?)?;

    let mut evidence = evidence;
    let invoice = &evidence.positions[0].0;
    let (a, b) = futures_util::future::join(
        write(call("vat-fx-clear-a", FX_SHIPMENT, invoice)),
        write(call("vat-fx-clear-b", FX_SHIPMENT, invoice)),
    )
    .await;
    let (shipment, duplicate) = match (a, b) {
        (Ok((id, _)), Err(duplicate)) | (Err(duplicate), Ok((id, _))) => (id, duplicate),
        results => {
            return Err(format!(
                "one settlement leg must support exactly one deduction: {results:?}"
            ));
        }
    };
    assert!(
        duplicate.contains("aifina.tax.settlement_allocation_mismatch"),
        "{duplicate}"
    );
    evidence.positions[0].2 = 11;
    let balance = query("ru.vat.advance_ledger", json!({"partyId":BUYER_PARTY})).await?;
    evidence.verify(balance["rows"].as_array().ok_or("advance ledger missing")?)?;
    let book = query("ru.vat.purchase_book", json!({"filingUnitId":fu})).await?;
    let row = book["rows"]
        .as_array()
        .ok_or("purchase book missing")?
        .iter()
        .find(|r| r["vatInvoiceId"] == evidence.positions[0].0)
        .ok_or("missing deduction")?;
    assert_eq!(row["sourceEntryId"], eid);
    assert_eq!(row["deductibleVat"], ccy("RUB", 998));
    let entry = query("fin.journal_entry", json!({"entryId":eid})).await?;
    let legs = entry["posting"]["entries"][0]["lines"]
        .as_array()
        .ok_or("settlement GL missing")?;
    assert_eq!(legs.len(), 2);
    for line in legs {
        assert_eq!(line["leg"]["amount"], ccy("USD", 11));
        assert_eq!(line["leg"]["baseAmount"], ccy("RUB", 998));
    }
    let sales = query("ru.vat.sales_book", json!({"filingUnitId":fu})).await?;
    let row = sales["rows"]
        .as_array()
        .ok_or("sales rows missing")?
        .iter()
        .find(|r| r["vatInvoiceId"] == shipment)
        .ok_or("shipment missing")?;
    let entry = query(
        "fin.journal_entry",
        json!({"entryId": row["sourceEntryId"]}),
    )
    .await?;
    let legs = entry["posting"]["entries"][0]["lines"]
        .as_array()
        .ok_or("shipment GL missing")?;
    assert_eq!(
        legs.len(),
        2,
        "shipment must not post the settlement deduction again"
    );
    assert_eq!(legs[0]["leg"]["baseAmount"], ccy("RUB", 990));
    Ok(evidence)
}
