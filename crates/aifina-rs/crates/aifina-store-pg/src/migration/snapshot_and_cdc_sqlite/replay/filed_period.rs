use super::{MIGRATION_TABLE_DAG, replay_transaction, restore_snapshot_rows};
use aifina_schema_gen::{DualDbDdlCompiler, ru_vat_tables};
use aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows;
use aifina_testkit::{tax_history, vat_scenario::fixtures};
use rusqlite::Connection;
use std::collections::BTreeMap;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn vat_snapshot_visits_every_foreign_parent_before_its_children() -> TestResult {
    let db = Connection::open_in_memory()?;
    for spec in ru_vat_tables::new_tables() {
        db.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
        let pos = MIGRATION_TABLE_DAG
            .iter()
            .position(|name| *name == spec.name)
            .ok_or(spec.name)?;
        let mut stmt = db.prepare(
            "SELECT DISTINCT \"table\" FROM pragma_foreign_key_list(?1) WHERE \"table\"<>?1",
        )?;
        for parent in stmt.query_map([spec.name], |r| r.get::<_, String>(0))? {
            let parent = parent?;
            assert!(
                MIGRATION_TABLE_DAG[..pos].contains(&parent.as_str()),
                "{} precedes {parent}",
                spec.name
            );
        }
    }
    Ok(())
}

fn store() -> TestResult<Connection> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")?;
    let (schema, guards) = fixtures::predecessor_p41_schema(false)?;
    db.execute_batch(&schema)?;
    let tx = db.transaction()?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.execute_batch(&fixtures::seed_p41_tax_event_history_sql(false))?;
    tx.commit()?;
    db.execute_batch(&guards)?;
    let tx = db.transaction()?;
    aifina_store_sqlite::apply_ru_vat_migration(&tx)?;
    tx.commit()?;
    db.execute(
        "INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch)
        VALUES(?1,'VAT','2025-Q4','OPEN',1) ON CONFLICT DO NOTHING",
        [fixtures::P41_ORG_ID],
    )?;
    Ok(db)
}

#[test]
fn tax_pack_bytes_survive_snapshot_and_change_capture() -> TestResult {
    use crate::migration::table_io_sqlite::upsert_sqlite_row;
    use aifina_store_sqlite::migration_cdc::{
        enable_sqlite_cdc_capture_drained, seed_sqlite_org_authority_and_epoch,
    };
    use serde_json::{Value, json};

    let mut db = store()?;
    let org = fixtures::P41_ORG_ID;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
    tx.commit()?;
    db.execute_batch(aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)?;
    db.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,
           org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1000,'Historical books','RU','RUB','LEGAL_ENTITY','ten_01J00000000000000000000001',1,'ACTIVE','{}')
         ON CONFLICT(id) DO UPDATE SET placement_epoch=1,write_fence_state='ACTIVE'",
        [org],
    )?;
    seed_sqlite_org_authority_and_epoch(&db, org, 1, "origin", "origin", 1, 1000)?;
    enable_sqlite_cdc_capture_drained(&db, org, 1000)?;
    let table = "tax_pack_install";
    let mut row = read_sqlite_table_canonical_rows(&db, org, table)?.remove(0);
    for (i, module) in [Value::Null, json!(r"\x"), json!(r"\xff80")]
        .into_iter()
        .enumerate()
    {
        let id = aifina_core::TaxId::generate();
        row["id"] = json!(id.as_str());
        row["pack_code"] = json!(format!("test.bytes.{i}"));
        row["pack_bytes"] = json!(r"\x00ff");
        row["module_bytes"] = module;
        upsert_sqlite_row(&db, table, &row)?;
        let captured = db.query_row(
            "SELECT row_payload_jcs FROM sys_migration_cdc_log WHERE table_name=?1 AND org_id=?2
             AND json_extract(pk_tuple_jcs,'$.id')=?3",
            [table, org, id.as_str()],
            |r| r.get::<_, String>(0),
        )?;
        assert_eq!(serde_json::from_str::<Value>(&captured)?, row);
        assert!(read_sqlite_table_canonical_rows(&db, org, table)?.contains(&row));
    }
    row["pack_bytes"] = json!(r"\xzz");
    assert!(upsert_sqlite_row(&db, table, &row).is_err());
    Ok(())
}

#[test]
fn filed_snapshot_restores_main_book_with_its_tax_ledger_before_sealing() -> TestResult {
    let src = store()?;
    let org = fixtures::P41_ORG_ID;
    let party = fixtures::P41_PARTY_ID;
    let unit = "tax_01J00000000000000000000412";
    let invoice = "tax_01J0000000000000000000041V";
    src.execute(
        "INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,
        invoice_date,counterparty_id,net_minor,vat_minor,gross_minor,created_at_ms)
        VALUES(?1,?2,?3,'ISSUED','SHIPMENT_UPD1','UPD-15','2025-12-20',?4,10000,2000,12000,1000)",
        [invoice, org, fixtures::P41_EVENT_ID, party],
    )?;
    let insert_book = "INSERT INTO ru_vat_sales_book(id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,
        kvo_code,vat_invoice_id,buyer_party_id,sales_gross_minor,source_entry_id,created_at_ms)
        VALUES(?1,?2,?3,'2025-Q4','main',0,'01',?4,?5,12000,'jrn_01J00000000000000000000001',1000)";
    src.execute(
        insert_book,
        ["tax_01J0000000000000000000041B", org, unit, invoice, party],
    )?;
    let extra_entry = "INSERT INTO tax_ledger_entry(id,org_id,event_id,filing_unit_id,jurisdiction_id,entry_kind,sign,
        base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,
        gl_account_code,tax_point_date,reporting_period,recorded_at_ms,metadata_json)
        SELECT ?1,org_id,event_id,filing_unit_id,jurisdiction_id,entry_kind,sign,
        base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,
        gl_account_code,tax_point_date,reporting_period,recorded_at_ms,metadata_json FROM tax_ledger_entry WHERE id=?2";
    let historical = "tax_01J0000000000000000000041G";
    src.execute(extra_entry, ["tax_01J0000000000000000000041X", historical])?;
    src.execute_batch(&fixtures::seal_vat_period_lock_sql(org, unit, "2025-Q4"))?;
    let read = |db: &Connection| {
        [
            "tax_period_lock",
            "fin_tax_period_lock",
            "tax_ledger_entry",
            "ru_vat_invoice",
            "ru_vat_sales_book",
        ]
        .into_iter()
        .map(|t| Ok((t.to_owned(), read_sqlite_table_canonical_rows(db, org, t)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()
    };
    let snapshot = read(&src)?;
    assert!(
        snapshot["tax_period_lock"]
            .iter()
            .any(|r| r["lock_status"] == "FILED_LOCKED")
    );
    let mut dst = store()?;
    let initial = read(&dst)?;
    let mut invalid = snapshot.clone();
    invalid
        .get_mut("ru_vat_sales_book")
        .ok_or("missing sales book")?[0]["vat_invoice_id"] =
        serde_json::json!("tax_01J00000000000000000000999");
    assert!(
        replay_transaction(&mut dst, false, |conn| restore_snapshot_rows(
            conn, org, &invalid
        ))
        .is_err()
    );
    assert_eq!(read(&dst)?, initial);
    for _ in 0..2 {
        replay_transaction(&mut dst, false, |conn| {
            restore_snapshot_rows(conn, org, &snapshot)
        })?;
        assert_eq!(read(&dst)?, snapshot);
    }
    let error = dst
        .execute(
            insert_book,
            ["tax_01J0000000000000000000041Z", org, unit, invoice, party],
        )
        .expect_err("filed main book accepted entry");
    assert!(
        error.to_string().contains("ERR_TAX_PERIOD_LOCKED"),
        "{error}"
    );
    let error = dst
        .execute(extra_entry, ["tax_01J0000000000000000000041Z", historical])
        .expect_err("filed tax ledger accepted entry");
    assert!(
        error.to_string().contains("aifina.tax.period_locked"),
        "{error}"
    );
    Ok(())
}
