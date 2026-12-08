//! Persist the pre-upgrade purchase valuation and complete its deduction on the restarted host.

use aifina_core::{JournalEntryId, OrgId, TaxId};
use serde_json::{Value, json};

use super::{
    books::claim_ex,
    ccy,
    fixtures::{HISTORIC_PURCHASE, OVERVALUED_PURCHASE, SELLER_PARTY},
    foreign_invoice::assert_sealed,
    stage_6v::GlBootstrap,
};
use crate::document_scenario::Call;
mod reversals;

#[derive(Clone)]
struct Purchase {
    doc: &'static str,
    unit: TaxId,
    event: TaxId,
    entry: JournalEntryId,
    invoice: TaxId,
    row: TaxId,
}

/// Historical first deductions, including an overvaluation and a debit reused by two invoices.
pub struct HistoricDeductions {
    regular: Purchase,
    overvalued: Purchase,
    duplicate: Purchase,
    amendable: Purchase,
}

pub(super) async fn prepare(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    unit: &str,
    gl: &GlBootstrap,
) -> Result<HistoricDeductions, String> {
    let mut make = async |doc: &'static str, first_base: i64| -> Result<Purchase, String> {
        let (event, _) = write(Call::new(
            "tax.commit",
            &format!("historic-tax-{doc}"),
            json!({
                "filingUnitId":unit,"sourceDocId":doc
            }),
        ))
        .await?;
        let mut posting = gl.memo(
            &format!("historic-deduction-{doc}-{first_base}"),
            "2026-04-12",
            ["68.02", "19.03", "M.VAT_REC", "M.VAT_PAY"],
            first_base,
            0,
        )?;
        posting.body["documentId"] = json!(doc);
        posting.body["vatPeriod"] = json!("2026-Q2");
        posting.body["vatSheetKind"] = json!("main");
        for line in posting.body["entries"][0]["lines"]
            .as_array_mut()
            .ok_or("missing statutory legs")?
        {
            line["leg"]["amount"] = ccy("USD", 14);
            line["leg"]["hotSlots"] = json!({});
        }
        let (posted, _) = write(posting).await?;
        let sealed = query("fin.journal_entry", json!({"entryId":posted})).await?;
        let entry = sealed["identities"][0]["id"]
            .as_str()
            .ok_or("missing historical RSBU entry")?;
        Ok(Purchase {
            doc,
            unit: TaxId::parse(unit).map_err(|e| e.to_string())?,
            event: TaxId::parse(&event).map_err(|e| e.to_string())?,
            entry: JournalEntryId::parse(entry).map_err(|e| e.to_string())?,
            invoice: TaxId::generate(),
            row: TaxId::generate(),
        })
    };
    Ok(HistoricDeductions {
        regular: make(HISTORIC_PURCHASE, 1260).await?,
        overvalued: make(OVERVALUED_PURCHASE, 1437).await?,
        duplicate: make(HISTORIC_PURCHASE, 1261).await?,
        amendable: make(HISTORIC_PURCHASE, 1262).await?,
    })
}

impl Purchase {
    fn registry_sql(&self, org: &OrgId) -> String {
        let Self {
            unit,
            event,
            entry,
            invoice,
            row,
            ..
        } = self;
        let cap = TaxId::generate();
        let rate = TaxId::generate();
        format!("INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,counterparty_id,currency_code,net_minor,vat_minor,gross_minor,created_at_ms)
          VALUES('{invoice}','{org}','{event}','RECEIVED','SHIPMENT_UPD1','HIST-{invoice}','2026-04-12','{SELLER_PARTY}','USD',127,28,155,1000);
          INSERT INTO ru_vat_deduction_cap(id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,updated_at_ms)
          VALUES('{cap}','{org}','{invoice}','USD',28,14,'2029-04-12',1000);
          INSERT INTO ru_vat_purchase_book(id,org_id,filing_unit_id,vat_period,kvo_code,vat_invoice_id,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,deductible_vat_minor,source_entry_id,allocation_key,created_at_ms)
          VALUES('{row}','{org}','{unit}','2026-Q2','01','{invoice}','{SELLER_PARTY}','2026-04-12','USD',155,14,'{entry}','{row}',1000);
          INSERT INTO ru_vat_book_line_rate(id,org_id,book_kind,purchase_book_id,vat_rate_code,currency_code,base_minor,vat_minor,created_at_ms)
          VALUES('{rate}','{org}','PURCHASE','{row}','22','USD',127,14,1000);")
    }

    fn claim(&self, quantity: i64) -> Call {
        claim_ex(
            &format!("historic-next-{}-{quantity}", self.invoice),
            self.unit.as_str(),
            self.invoice.as_str(),
            "2026-Q2",
            quantity,
            json!({
            "titleTransferDate":"2026-04-12","physicalReceiptDate":"2026-04-12","claimDate":"2026-05-20","claimVat":ccy("USD",quantity)}),
        )
    }

    async fn assert_row(
        &self,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
        row: &str,
        quantity: i64,
        reporting: i64,
    ) -> Result<(), String> {
        let book = query("ru.vat.purchase_book", json!({"filingUnitId":self.unit})).await?;
        assert_eq!(
            assert_sealed(query, &book, row, self.doc, quantity, reporting).await?,
            self.invoice.as_str()
        );
        Ok(())
    }
}

impl HistoricDeductions {
    /// Restore the predecessor statutory registry records linked to each real, sealed RSBU entry.
    pub fn registry_sql(&self, org: &OrgId) -> String {
        let reused = Purchase {
            invoice: TaxId::generate(),
            row: TaxId::generate(),
            ..self.duplicate.clone()
        };
        [
            &self.regular,
            &self.overvalued,
            &self.duplicate,
            &reused,
            &self.amendable,
        ]
        .into_iter()
        .map(|purchase| purchase.registry_sql(org))
        .collect()
    }

    /// A valid owner invoice for cross-organization command checks after reopening.
    pub fn invoice_id(&self) -> &str {
        self.regular.invoice.as_str()
    }

    pub(super) async fn claim_after_amendment_proposal(
        &self,
        write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    ) -> Result<(), String> {
        write(Call::new(
            "tax.reverse",
            "propose-filed-purchase-correction",
            json!({"eventId": self.amendable.event}),
        ))
        .await?;
        let mut next = self.amendable.claim(14);
        next.body["targetVatPeriod"] = json!("2026-Q3");
        next.body["claimDate"] = json!("2026-07-14");
        write(next).await?;
        Ok(())
    }

    /// Reconcile both old valuations and verify an unsuccessful tranche leaves the cap available.
    pub async fn complete(
        &self,
        write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let normal = &self.regular;
        normal
            .assert_row(query, normal.row.as_str(), 14, 1260)
            .await?;
        let request = normal.claim(14);
        let (second, _) = write(request.clone()).await?;
        assert_eq!(write(request).await?, (second.clone(), true));
        normal.assert_row(query, &second, 14, 1255).await?;
        let high = &self.overvalued;
        high.assert_row(query, high.row.as_str(), 14, 1437).await?;
        for invalid in [high.claim(1), self.duplicate.claim(14)] {
            let result = write(invalid).await;
            assert!(
                matches!(result, Err(ref e) if e.contains("aifina.tax.deduction_valuation_mismatch")),
                "expected a valuation conflict, got {result:?}"
            );
        }
        let mut zero_claim = high.claim(2);
        zero_claim.body["originKind"] = json!("TAX_AGENT76_NA");
        let (zero, _) = write(zero_claim).await?;
        high.assert_row(query, &zero, 2, 0).await?;
        let (last, _) = write(high.claim(12)).await?;
        high.assert_row(query, &last, 12, 1078).await?;
        for invoice in [&normal.invoice, &high.invoice] {
            let cap = query("ru.vat.deduction_cap", json!({"vatInvoiceId":invoice})).await?;
            assert_eq!(cap["rows"][0]["cumDeducted"], ccy("USD", 28));
        }
        let cap = query(
            "ru.vat.deduction_cap",
            json!({"vatInvoiceId":self.duplicate.invoice}),
        )
        .await?;
        assert_eq!(cap["rows"][0]["cumDeducted"], ccy("USD", 14));
        reversals::claims_after_storno(write, query, normal.unit.as_str()).await
    }
}
