//! Restore the frozen data-plane catalog under a real encrypted native host identity.
use super::{TestRes, fixtures, with_encrypted_conn};
use aifina_core::{OrgId, TaxId};
use aifina_store_sqlite::rusqlite::{Connection, params_from_iter, types::Value};
use aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile;
use std::path::Path;

fn check_purchase_lookup_plan(db: &Connection) -> aifina_store_sqlite::rusqlite::Result<()> {
    let mut query = db.prepare(&format!(
        "EXPLAIN QUERY PLAN {}",
        fixtures::PURCHASE_LOOKUPS_SQL
    ))?;
    let params = [fixtures::P41_ORG_ID, fixtures::P41_EVENT_ID];
    let lines = query
        .query_map(params, |r| r.get::<_, String>(3))?
        .collect::<Result<Vec<_>, _>>()?;
    for index in fixtures::PURCHASE_LOOKUP_INDEXES {
        assert!(
            lines.iter().any(|line| line.contains(index)),
            "expected {index}: {lines:?}"
        );
    }
    Ok(())
}

/// Only these three tables belong to the native host outside the frozen data-plane archive.
fn copy_native_bootstrap(src: &Connection, dst: &Connection, org: &OrgId) -> Result<(), String> {
    let copy = || -> aifina_store_sqlite::rusqlite::Result<()> {
        check_purchase_lookup_plan(src)?;
        assert!(src.query_row(
            "SELECT instr(sql,'CONSTRAINT vat_170_elected_barrier')>0 FROM sqlite_schema
             WHERE type='table' AND name='tax_vat_170_proportion_snap'",
            [],
            |r| r.get::<_, bool>(0),
        )?);
        let fresh_write = src.unchecked_transaction()?;
        fresh_write
            .execute_batch(&aifina_testkit::vat_scenario::snapshots::fresh_snapshot_sql(org))?;
        fresh_write.rollback()?;
        for name in [
            "_aifina_authority_state",
            "sys_doc_sequence",
            "local_cmd_receipt",
        ] {
            let ddl: String = src.query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
                [name],
                |r| r.get(0),
            )?;
            dst.execute_batch(&ddl)?;
            let mut rows = src.prepare(&format!("SELECT * FROM {name}"))?;
            let n = rows.column_count();
            let placeholders = vec!["?"; n].join(", ");
            let mut insert = dst.prepare(&format!("INSERT INTO {name} VALUES ({placeholders})"))?;
            let mut rows = rows.query([])?;
            while let Some(row) = rows.next()? {
                let values = (0..n)
                    .map(|i| row.get::<_, Value>(i))
                    .collect::<Result<Vec<_>, _>>()?;
                insert.execute(params_from_iter(values))?;
            }
        }
        Ok(())
    };
    copy().map_err(|e| e.to_string())
}

pub(super) async fn reopen_previous_store(
    dir: &Path,
    org: &OrgId,
    reopen_native: impl AsyncFnOnce() -> TestRes,
) -> TestRes {
    use aifina_store_sqlite::adapters::ru_vat;
    use aifina_store_sqlite::rusqlite::TransactionBehavior;
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    use aifina_testkit::tax_history;

    let db_path = dir.join("predecessor.aifina");
    let ks = ThreeSlotKeystoreFile::read_from_file(&dir.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(super::PASSWORD.as_bytes())?
        .dek_zeroizing();
    let open_db = |path: &Path| {
        open_hardened_connection(
            path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let q_ev = |db: &aifina_store_sqlite::rusqlite::Connection, sql: &str| {
        db.prepare(sql)?
            .query_map([], |r| r.get::<_, String>("evidence"))?
            .collect::<Result<Vec<_>, _>>()
    };

    let (mut conn, lock) = open_db(&db_path)?;
    with_encrypted_conn(dir, |src| copy_native_bootstrap(src, &conn, org))?;
    let (base_ddl, guards_ddl) = fixtures::predecessor_p41_schema(false)?;
    conn.execute_batch(&base_ddl)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.execute_batch(&fixtures::seed_p41_tax_event_history_sql(false))?;
    tx.commit()?;
    conn.execute_batch(&guards_ddl)?;
    let (b_gl, b_p41) = (
        q_ev(&conn, tax_history::EVIDENCE)?,
        q_ev(&conn, fixtures::P41_TAX_EVIDENCE)?,
    );
    let previous_snap = q_ev(&conn, fixtures::P41_VAT_SNAPSHOT_EVIDENCE)?;
    let snapshot_objects =
        "SELECT sql AS evidence FROM sqlite_schema WHERE tbl_name='tax_vat_170_proportion_snap'
        AND type IN ('trigger','index') AND sql IS NOT NULL ORDER BY rowid";
    let previous_objects = q_ev(&conn, snapshot_objects)?;
    assert!(
        previous_objects
            .iter()
            .any(|ddl| ddl.contains("tax_vat_170_run_period_uq"))
    );
    assert!(
        previous_objects
            .iter()
            .any(|ddl| ddl.contains("ERR_WORM_IMMUTABLE"))
    );
    assert_eq!((b_gl.len(), b_p41.len(), previous_snap.len()), (2, 1, 1));
    drop((conn, lock));

    // Both files are closed. Native startup must upgrade the actual archive before
    // any VAT command can use it, including the 42,000 ppm quarterly close.
    let installed = dir.join("standalone.aifina");
    std::fs::rename(db_path, &installed)?;
    reopen_native().await?;
    let (mut conn2, _lock) = open_db(&installed)?;
    assert!(conn2.query_row(
        "SELECT instr(sql,'CONSTRAINT vat_170_elected_barrier')>0 FROM sqlite_schema
         WHERE type='table' AND name='tax_vat_170_proportion_snap'",
        [],
        |r| r.get::<_, bool>(0),
    )?);
    let tx = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Simulate an existing P4.2 catalog with the books and without the new lookup indexes.
    for index in fixtures::PURCHASE_LOOKUP_INDEXES {
        tx.execute(&format!("DROP INDEX {index}"), [])?;
    }
    ru_vat::migrate(&tx)?;
    assert!(!tx.query_row("PRAGMA defer_foreign_keys", [], |r| r.get::<_, bool>(0))?);
    tx.commit()?;
    check_purchase_lookup_plan(&conn2)?;
    let installed_objects = q_ev(&conn2, snapshot_objects)?;
    for previous in previous_objects {
        assert!(
            installed_objects.contains(&previous),
            "lost snapshot object {previous}"
        );
    }
    assert_eq!(
        q_ev(&conn2, fixtures::P41_VAT_SNAPSHOT_EVIDENCE)?,
        previous_snap
    );
    assert_eq!(
        (
            q_ev(&conn2, tax_history::EVIDENCE)?,
            q_ev(&conn2, fixtures::P41_TAX_EVIDENCE)?
        ),
        (b_gl, b_p41)
    );
    assert_eq!(
        conn2.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    for tbl in fixtures::RU_VAT_TABLES {
        assert_eq!(
            conn2.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name=?1",
                [tbl],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
    }
    for (tbl, parent, col) in [
        (
            "tax_vat_170_proportion_snap",
            "fin_month_close_run",
            "close_run_id",
        ),
        (
            "tax_vat_170_proportion_snap",
            "fin_journal_entry",
            "posted_entry_id",
        ),
        ("ru_vat_invoice", "tax_event", "tax_event_id"),
        ("ru_vat_purchase_book", "ru_vat_invoice", "vat_invoice_id"),
        ("ru_vat_sales_book", "tax_filing_unit", "filing_unit_id"),
        ("ru_vat_deduction_cap", "ru_vat_invoice", "vat_invoice_id"),
        ("ru_vat_advance_ledger", "ru_vat_invoice", "vat_invoice_id"),
        ("ru_vat_advance_ledger", "fin_open_item", "open_item_id"),
        ("ru_vat_advance_clear", "fin_settlement_leg", "id"),
        (
            "ru_vat_advance_clear",
            "ru_vat_purchase_book",
            "purchase_book_id",
        ),
        (
            "ru_vat_separate_prop",
            "tax_vat_170_proportion_snap",
            "stage_6v_snap_id",
        ),
    ] {
        let q = format!(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('{tbl}') WHERE \"table\"='{parent}' AND ((\"from\"='org_id' AND \"to\"='org_id') OR (\"from\"='{col}' AND \"to\"='id'))"
        );
        assert_eq!(
            conn2.query_row(&q, [], |r| r.get::<_, i64>(0))?,
            2,
            "FK {tbl}.{col}->{parent}"
        );
    }
    let tx = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,counterparty_id,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) VALUES(?1,?2,?3,'ISSUED','SHIPMENT_UPD1','P41-MIG-1','2025-12-20',0,?4,'[]','[]','[]','RUB',1000000,200000,1200000,0,2000)",
        [TaxId::generate().as_str(), fixtures::P41_ORG_ID, fixtures::P41_EVENT_ID, fixtures::P41_PARTY_ID],
    )?;
    tx.commit()?;
    Ok(())
}
