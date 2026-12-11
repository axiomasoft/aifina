//! Transactional upgrade of a predecessor containing real header and line rows.
use aifina_store_sqlite::{adapters::metadata::apply_metadata_migration, rusqlite::Connection};
const DOC: &str = "doc_01J00000000000000000000011";
const ORG: &str = "org_01J00000000000000000000011";
fn predecessor(posted_by: Option<&str>) -> Result<Connection, String> {
    let c = Connection::open_in_memory().map_err(|e| e.to_string())?;
    c.execute_batch("PRAGMA foreign_keys=ON;
        CREATE TABLE doc_document(id TEXT,org_id TEXT,created_at INTEGER,doc_type TEXT,doc_number TEXT,doc_date INTEGER,economic_date TEXT,party_id TEXT,contract_id TEXT,direction_id TEXT,status TEXT,currency TEXT,total_minor INTEGER,total_tax_minor INTEGER,tax_calculation_id TEXT,origin TEXT,ext TEXT,posted_at INTEGER,posted_by TEXT, PRIMARY KEY(org_id,id)) STRICT;
        CREATE TABLE doc_line(id TEXT,org_id TEXT,created_at INTEGER,document_id TEXT,line_no INTEGER,product_ref TEXT,qty_scaled11 TEXT,price_minor INTEGER,amount_minor INTEGER,tax_rule_version_id TEXT,tax_amount_minor INTEGER,ext TEXT,PRIMARY KEY(org_id,id),FOREIGN KEY(org_id,document_id) REFERENCES doc_document(org_id,id)) STRICT;").map_err(|e|e.to_string())?;
    c.execute("INSERT INTO doc_document VALUES(?1,?2,1,'INVOICE','INV-2026-000009',1,'2026-01-01',NULL,NULL,NULL,'POSTED','USD',120,0,NULL,'ARCHIVE','{}',10,?3)",aifina_store_sqlite::rusqlite::params![DOC,ORG,posted_by]).map_err(|e|e.to_string())?;
    c.execute("INSERT INTO doc_line VALUES('lin_01J00000000000000000000012',?1,1,?2,1,NULL,'100000',120,120,NULL,0,'{}')",[ORG,DOC]).map_err(|e|e.to_string())?;
    Ok(c)
}
#[test]
fn upgrade_preserves_posting_and_composite_line_reference() -> Result<(), String> {
    let mut c = predecessor(Some("usr_01J00000000000000000000011"))?;
    c.execute_batch(
        "CREATE INDEX line_amount_lookup ON doc_line(amount_minor);
        CREATE TRIGGER line_amount_guard BEFORE UPDATE OF amount_minor ON doc_line
        WHEN NEW.amount_minor < 0 BEGIN SELECT RAISE(ABORT,'negative amount'); END;",
    )
    .map_err(|e| e.to_string())?;
    let tx = c
        .transaction_with_behavior(aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    apply_metadata_migration(&tx).map_err(|e| e.to_string())?;
    apply_metadata_migration(&tx).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    let parent: String = c.query_row("SELECT [table] FROM pragma_foreign_key_list('inv_unbilled_receipt_link') WHERE [from]='invoice_line_id' AND [to]='id'", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    assert_eq!(parent, "doc_line");
    let objects: i64 = c.query_row("SELECT count(*) FROM sqlite_schema WHERE tbl_name='doc_line' AND name IN ('inv_invoice_line_doc_uq','line_amount_lookup','line_amount_guard')", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    assert_eq!(objects, 3);
    let row=c.query_row("SELECT d.doc_number,d.posted_at,d.posted_by,l.document_id FROM doc_document d JOIN doc_line l ON l.org_id=d.org_id AND l.document_id=d.id",[],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).map_err(|e|e.to_string())?;
    assert_eq!(
        row,
        (
            "INV-2026-000009".into(),
            10,
            "usr_01J00000000000000000000011".into(),
            DOC.into()
        )
    );
    assert_eq!(
        c.query_row("SELECT last_number FROM doc_number_sequence", [], |r| r
            .get::<_, i64>(0))
            .map_err(|e| e.to_string())?,
        9
    );
    assert!(
        c.execute(
            "UPDATE doc_line SET document_id='doc_01J00000000000000000000013'",
            []
        )
        .is_err()
    );
    assert!(
        c.execute("UPDATE doc_header SET number='changed'", [])
            .is_err()
    );
    Ok(())
}
#[test]
fn missing_legacy_attribution_identifies_document_and_rolls_back() -> Result<(), String> {
    let mut c = predecessor(None)?;
    {
        let tx = c.transaction().map_err(|e| e.to_string())?;
        let err = apply_metadata_migration(&tx)
            .err()
            .ok_or("upgrade unexpectedly succeeded")?;
        assert!(err.to_string().contains(DOC));
    }
    let count: i64 = c
        .query_row("SELECT count(*) FROM doc_document", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(count, 1);
    Ok(())
}
