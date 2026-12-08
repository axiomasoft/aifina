//! Posted source documents and shared assertions for the simplified-tax transports.
use crate::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
};
use aifina_core::{DocumentId, JournalEntryId, OrgId, PrefixedUlid, TaxId};
use serde_json::{Value, json};
use std::fmt::Write;

/// One document line and its own sealed statutory posting.
pub struct Source {
    doc: DocumentId,
    line: PrefixedUlid,
    entry: JournalEntryId,
}
/// Confirmed income above the exemption plus a half-paid, fully sold lot.
pub fn seed(org: &OrgId) -> Result<(String, Vec<Source>), String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let settings = json!({"taxRegimeCode":"USN","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    write!(
        sql,
        "UPDATE core_organization SET settings='{settings}' WHERE id='{org}';"
    )
    .map_err(|e| e.to_string())?;
    let root = TaxId::generate();
    let item = PrefixedUlid::generate("stk").map_err(|e| e.to_string())?;
    let attrs = json!({"rootCostLotId":root,"itemVariantId":item,"expenseCategory":"GOODS_RESALE"});
    let mut sources = Vec::new();
    for (kind, date, amount, vat) in [
        ("cash_receipt", "2026-01-05", 2_400_000_000, 0),
        ("RECEIPT", "2026-02-02", 10_000_000, 2_200_000),
        ("SUPPLIER_PAY", "2026-02-03", 6_100_000, 0),
        ("CUSTOMER_SALE", "2026-02-04", 10_000_000, 0),
        ("vat_advance_5", "2026-02-05", 10_500, 500),
        ("vat_advance_5", "2026-02-20", 27_300_000_000, 1_300_000_000),
        ("vat_advance_7", "2026-03-02", 10_700, 700),
        ("CUSTOMER_RETURN", "2026-03-03", 10_000_000, 0),
    ] {
        let doc = DocumentId::generate();
        let line = PrefixedUlid::generate("lin").map_err(|e| e.to_string())?;
        let entry = JournalEntryId::generate();
        write!(sql,"INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES ('{doc}','{org}',1000,'{kind}',1000,'{date}','DRAFT','RUB',{amount},{vat},'manual','{{}}',1);
INSERT INTO doc_line(id,org_id,created_at,document_id,line_no,qty_scaled11,product_ref,price_minor,amount_minor,tax_amount_minor,ext) VALUES ('{line}','{org}',1000,'{doc}',1,'100000000000','{item}',{amount},{amount},{vat},'{attrs}');
UPDATE doc_header SET number='{doc}',posted_at=1000,posted_by='operator',status='POSTED' WHERE org_id='{org}' AND id='{doc}';").map_err(|e|e.to_string())?;
        let mut fixture = JournalFixture::new(
            org.as_str(),
            "operator",
            entry.as_str(),
            date,
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        fixture.statutory = true;
        fixture.document = Some(doc.clone());
        fixture.amount = amount;
        sql.push_str(&fixture.sql()?.complete());
        sources.push(Source { doc, line, entry });
    }
    Ok((sql, sources))
}
/// Exercise the existing provisioning/commit commands and the new book command/view.
pub async fn exercise(
    mut write: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    sources: &[Source],
) -> Result<(), String> {
    let provision = |start| json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":start,"end":"2026-03-31"});
    let refused = write(Call::new(
        "tax.provision_filing_unit",
        "under-cap",
        provision("2026-01-01"),
    ))
    .await;
    assert!(
        matches!(refused,Err(ref e) if e.contains("usn_vat_exemption_automatic_below_threshold")),
        "{refused:?}"
    );
    let (unit, _) = write(Call::new(
        "tax.provision_filing_unit",
        "above-cap",
        provision("2026-02-01"),
    ))
    .await?;
    for (i, s) in sources.iter().enumerate().skip(1) {
        let (event, _) = write(Call::new(
            "tax.commit",
            &format!("usn-doc-{i}"),
            json!({"filingUnitId":unit,"sourceDocId":s.doc}),
        ))
        .await?;
        if (4..=6).contains(&i) {
            continue;
        }
        let record = Call::new(
            "tax.usn.record_lot_event",
            &format!("usn-lot-{i}"),
            json!({"filingUnitId":unit,"sourceEntryId":s.entry,"sourceLineId":s.line,"taxEventId":event}),
        );
        let (id, _) = write(record.clone()).await?;
        assert_eq!(write(record).await?, (id, true));
    }
    let rows = query(
        "tax.usn.kudir",
        json!({"filingUnitId":unit,"period":"2026-Q1"}),
    )
    .await?;
    let rows = rows.as_array().ok_or("expected book rows")?;
    assert_eq!(rows.len(), 7);
    for (cat, key, n) in [
        ("GOODS_COST_PP23", "expenseGr5", "5000000"),
        ("INPUT_VAT_PP8", "expenseGr5", "1100000"),
        ("CASH_INCOME", "incomeGr4", "10000"),
    ] {
        let row = rows.iter().find(|r| r["category"] == cat).ok_or(cat)?;
        assert_eq!(row[key], json!({"minor":n,"currency":"RUB"}));
    }
    for (category, amount) in [
        ("GOODS_COST_PP23", "-5000000"),
        ("INPUT_VAT_PP8", "-1100000"),
    ] {
        let storno = rows
            .iter()
            .find(|r| r["operationDate"] == "2026-03-03" && r["category"] == category)
            .ok_or("missing return line")?;
        assert_eq!(
            storno["expenseGr5"],
            json!({"minor":amount,"currency":"RUB"})
        );
    }
    let state = query("tax.evaluate_thresholds", json!({"asOfDate":"2026-02-05"})).await?;
    let threshold = state
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["filingUnitId"] == unit))
        .ok_or("missing cash threshold")?;
    assert_eq!(
        threshold["gross"],
        json!({"minor":"2400010000","currency":"RUB"})
    );
    assert_eq!(threshold["txCount"], 1);
    assert_eq!(threshold["vatMode"], "USN_VAT_5");
    for (date, vat_mode) in [("2026-02-28", "USN_VAT_5"), ("2026-03-01", "USN_VAT_7")] {
        let history = query("tax.evaluate_thresholds", json!({"asOfDate":date})).await?;
        assert_eq!(history[0]["vatMode"], vat_mode);
        assert_eq!(
            history[0]["gross"],
            json!({"minor":"28400010000","currency":"RUB"})
        );
    }
    let march = rows
        .iter()
        .find(|r| r["operationDate"] == "2026-03-02")
        .ok_or("missing March receipt")?;
    assert_eq!(
        march["incomeGr4"],
        json!({"minor":"10000","currency":"RUB"})
    );
    Ok(())
}
