use aifina_core::DocumentId;
use aifina_store_sqlite::standalone_db_opener::LocalImmediateTx;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn threshold(tx: &LocalImmediateTx) -> Result<(i64, i64)> {
    Ok(tx.conn()?.query_row(
        "SELECT tx_count,gross_amount_minor FROM tax_threshold_state",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

pub(super) fn cash(
    tx: &LocalImmediateTx,
    doc: &DocumentId,
    income: i64,
    before_threshold: (i64, i64),
) -> Result<()> {
    let persisted: (String,i64,i64) = tx.conn()?.query_row(
                "SELECT k.operation_date,k.income_gr4_minor,k.expense_gr5_minor FROM ru_usn_kudir_entry k
                 JOIN fin_open_item i ON i.org_id=k.org_id AND i.source_entry_id=k.source_entry_id
                 JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
                 JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.tax_event_id=k.tax_event_id
                 WHERE i.source_document_id=?1 AND k.currency_code='RUB' AND k.primary_doc_ref_text='FB-1'",
                [doc.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(persisted, ("2026-04-02".into(), income, 0));
    assert_eq!(
        threshold(tx)?,
        (before_threshold.0 + 1, before_threshold.1 + income)
    );
    Ok(())
}

pub(super) fn registers(
    tx: &LocalImmediateTx,
    doc: &DocumentId,
    gross: i64,
    tax: i64,
    groups: i64,
    usn: bool,
) -> Result<()> {
    let db = tx.conn()?;
    let count = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
    };
    assert_eq!(count("finbridge_fact_posting_group")?, groups);
    assert_eq!(
        count("finbridge_posting_provenance")?,
        if tax == 0 { 4 } else { 8 }
    );
    let (g,v,same):(i64,i64,Option<bool>)=db.query_row("SELECT orig_amount_minor,orig_vat_minor,source_entry_id=vat_entry_id FROM fin_open_item WHERE source_document_id=?1",[doc.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(
        (g, v, same),
        (gross, tax, (tax != 0).then_some(groups == 1))
    );
    let book: i64 = db.query_row(
        "SELECT sales_gross_minor FROM ru_vat_sales_book WHERE kvo_code='02'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(book, gross);
    assert_eq!(count("tax_event")?, 1);
    assert_eq!(count("tax_ledger_entry")?, i64::from(tax > 0));
    assert_eq!(count("tax_entry_tag")?, i64::from(tax > 0));
    assert_eq!(count("ru_usn_kudir_entry")?, i64::from(usn));
    if tax == 0 {
        assert_eq!(count("ru_vat_deduction_cap")?, 0);
    }
    let details:(i64,i64,String,String,i64,i64) = db.query_row(
            "SELECT i.vat_rate_num,i.vat_rate_den,i.vat_rounding_mode,r.vat_rate_code,b.base_22_minor,b.vat_22_minor
             FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
             JOIN ru_vat_sales_book b ON b.org_id=i.org_id AND b.vat_invoice_id=a.vat_invoice_id
             JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id
             WHERE i.source_document_id=?1 AND i.open_amount_minor=i.orig_amount_minor AND i.open_vat_minor=i.orig_vat_minor",
             [doc.as_str()], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    assert_eq!(
        details,
        (22, 122, "HALF_UP".into(), "22/122".into(), gross - tax, tax)
    );
    Ok(())
}
