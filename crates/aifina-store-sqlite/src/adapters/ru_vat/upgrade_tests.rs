use super::migration::ADVANCE;
use crate::migration_cdc::{seed_sqlite_org_authority_and_epoch, verify_sqlite_foreign_keys};
use crate::standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection};
use aifina_testkit::{tax_history, vat_scenario::fixtures};
use rusqlite::{Connection, TransactionBehavior, ffi, params, types::Value};
use zeroize::Zeroizing;

use aifina_testkit::vat_advance::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const FRESH: &str =
    include_str!("../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");

fn rows(db: &Connection, sql: &str) -> rusqlite::Result<Vec<Vec<Value>>> {
    let mut statement = db.prepare(sql)?;
    let width = statement.column_count();
    statement
        .query_map([], |r| (0..width).map(|i| r.get(i)).collect())?
        .collect()
}

fn catalog(db: &Connection) -> rusqlite::Result<Vec<Vec<Value>>> {
    rows(
        db,
        "SELECT type,name,sql FROM sqlite_schema WHERE tbl_name IN
        ('ru_vat_advance_ledger','tax_vat_170_proportion_snap') ORDER BY type,name",
    )
}

// Only rebuilt tables acquire the SDK's stronger ULID checks. All other
// table declarations, indexes, CDC and triggers must match frozen 0003 exactly.
fn upgraded_catalog(fresh: &Connection, old_snapshot: bool) -> TestResult<Vec<Vec<Value>>> {
    let mut expected = catalog(fresh)?;
    for (name, count) in [(ADVANCE, 5), ("tax_vat_170_proportion_snap", 4)] {
        if name != ADVANCE && !old_snapshot {
            continue;
        }
        let sql = expected
            .iter_mut()
            .find_map(|row| match row.as_mut_slice() {
                [Value::Text(kind), Value::Text(table), Value::Text(sql)]
                    if kind == "table" && table == name =>
                {
                    Some(sql)
                }
                _ => None,
            })
            .ok_or("missing VAT table in published catalog")?;
        *sql = aifina_schema_gen::release_identifiers::strict(sql, count);
    }
    Ok(expected)
}

fn evidence(db: &Connection) -> TestResult<Vec<Vec<Vec<Value>>>> {
    let mut result = Vec::new();
    for sql in [
        tax_history::EVIDENCE,
        fixtures::P41_TAX_EVIDENCE,
        fixtures::P41_VAT_SNAPSHOT_EVIDENCE,
    ] {
        result.push(rows(db, sql)?);
    }
    assert_eq!(result[0].len(), 2);
    let [Value::Text(tag)] = result[1][0].as_slice() else {
        return Err("missing tax evidence".into());
    };
    assert!(tag.ends_with("/1000000/200000/RU:VAT:S3:L010:TAX"));
    let [Value::Text(snap)] = result[2][0].as_slice() else {
        return Err("missing snapshot".into());
    };
    assert!(snap.ends_with("/2025-Q4/42000/1/10000/0/jrn_01J00000000000000000000001"));
    for table in [
        ADVANCE,
        "ru_vat_invoice",
        "ru_vat_deduction_cap",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "fin_open_item",
        "fin_entry_seal",
        "tax_ledger_entry",
        "tax_entry_tag",
        "tax_vat_170_proportion_snap",
        "sys_migration_cdc_log",
    ] {
        let data = rows(db, &format!("SELECT * FROM {table} ORDER BY 1,2"))?;
        assert!(!data.is_empty(), "{table}");
        result.push(data);
    }
    Ok(result)
}

fn populated(
    baseline: &str,
    old_snapshot: bool,
    install_cdc: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> TestResult<Connection> {
    let mut db = Connection::open_in_memory()?;
    if old_snapshot {
        // A store can need both independent rebuilds during the same startup.
        let (old, _) = fixtures::predecessor_p41_schema(false)?;
        let start = old
            .find("CREATE TABLE IF NOT EXISTS tax_vat_170_proportion_snap (")
            .unwrap();
        let (table, _) = old[start..].split_once(") STRICT;").unwrap();
        db.execute_batch(&format!("{table}) STRICT;"))?;
    }
    // Restore historical sealed rows before installing the posting-time guards.
    let guards_at = baseline
        .find("DROP INDEX IF EXISTS ext_identity_link_uq;")
        .unwrap();
    db.execute_batch(&baseline[..guards_at])?;
    let tx = db.transaction()?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
    tx.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[fixtures::P41_ORG_ID])?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.execute_batch(&fixtures::seed_p41_tax_event_history_sql(false))?;
    tx.execute_batch(HISTORY)?;
    tx.execute_batch(include_str!(
        "../../../sql/universal_journal/queries/backfill_deltas.sql"
    ))?;
    tx.commit()?;
    db.execute_batch(&baseline[guards_at..])?;
    install_cdc(&db)?;
    seed_sqlite_org_authority_and_epoch(&db, fixtures::P41_ORG_ID, 1, "local", "local", 1, 1000)?;
    db.execute("UPDATE sys_org_local_epoch SET cdc_capture_on=1", [])?;
    db.execute(
        "UPDATE ru_vat_advance_ledger SET updated_at_ms=1400 WHERE open_item_id IS NOT NULL",
        [],
    )?;
    db.execute_batch("CREATE INDEX advance_audit_time ON ru_vat_advance_ledger(updated_at_ms);
        CREATE TRIGGER advance_audit_time_guard BEFORE UPDATE ON ru_vat_advance_ledger
        WHEN NEW.updated_at_ms < OLD.updated_at_ms BEGIN SELECT RAISE(ABORT,'time regressed'); END;")?;
    verify_sqlite_foreign_keys(&db)?;
    Ok(db)
}

fn assert_error(result: rusqlite::Result<usize>, code: i32) {
    let error = result.unwrap_err();
    assert_eq!(
        error.sqlite_error().map(|e| e.extended_code),
        Some(code),
        "{error}"
    );
}

fn values(db: &Connection, old: bool) -> TestResult {
    let tx = db.unchecked_transaction()?;
    for (kind, item, original, open) in INVALID {
        assert_error(
            tx.execute(INSERT_LOT, params![kind, item, original, open, "A-3"]),
            ffi::SQLITE_CONSTRAINT_CHECK,
        );
    }
    assert_error(tx.execute(ZERO_CAP, []), ffi::SQLITE_CONSTRAINT_CHECK);
    let zero = tx.execute(INSERT_LOT, params![RECEIVED, ITEM, 0, 0, "A-3"]);
    if old {
        assert_error(zero, ffi::SQLITE_CONSTRAINT_CHECK);
    } else {
        assert_eq!(zero?, 1);
        assert_eq!(rows(&tx,"SELECT l.orig_vat_minor,l.open_vat_minor,i.orig_amount_minor,i.vat_entry_id FROM ru_vat_advance_ledger l
            JOIN fin_open_item i ON (i.org_id,i.id)=(l.org_id,l.open_item_id) WHERE l.orig_vat_minor=0")?,
            [vec![Value::Integer(0),Value::Integer(0),Value::Integer(1),Value::Null]]);
        assert_error(
            tx.execute(INSERT_LOT, params![RECEIVED, ITEM, 1, 1, "A-4"]),
            ffi::SQLITE_CONSTRAINT_UNIQUE,
        );
        assert_error(
            tx.execute(
                INSERT_LOT,
                params![RECEIVED, "itm_01J00000000000000000000999", 0, 0, "A-4"],
            ),
            ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
        );
        assert_error(
            tx.execute(
                "UPDATE ru_vat_advance_ledger SET orig_vat_minor=2 WHERE orig_vat_minor=0",
                [],
            ),
            ffi::SQLITE_CONSTRAINT_TRIGGER,
        );
        assert_eq!(
            rows(
                &tx,
                "SELECT count(*) FROM sys_migration_cdc_log WHERE table_name='ru_vat_advance_ledger' AND op_kind='I'"
            )?,
            [vec![Value::Integer(1)]]
        );
    }
    tx.rollback()?;
    Ok(())
}

#[test]
fn populated_advance_survives_atomic_upgrade_and_encrypted_reopen() -> TestResult {
    let baseline = deployed("sqlite")?;
    let fresh = populated(
        FRESH,
        false,
        crate::adapters::schema_upgrade::install_baseline_cdc,
    )?;
    values(&fresh, false)?;
    for old_snapshot in [false, true] {
        let fresh_catalog = upgraded_catalog(&fresh, old_snapshot)?;
        let deployed = populated(
            &baseline,
            old_snapshot,
            crate::adapters::schema_upgrade::install_predecessor_cdc,
        )?;
        values(&deployed, true)?;
        let original = evidence(&deployed)?;
        let old_catalog = catalog(&deployed)?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("books.db");
        let key = Zeroizing::new([67; 32]);
        crate::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(&deployed, &path, &key)?;
        drop(deployed);
        let open = || {
            open_hardened_connection(
                &path,
                &key,
                false,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )
        };
        let (mut db, lock) = open()?;
        {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch("PRAGMA defer_foreign_keys=ON;
                CREATE TABLE broken(org_id TEXT,id TEXT,FOREIGN KEY(org_id,id) REFERENCES ru_vat_advance_ledger(org_id,id)) STRICT;
                INSERT INTO broken VALUES('missing','missing');")?;
            let err = super::migrate(&tx).unwrap_err();
            assert!(err.to_string().contains("foreign_key_check"), "{err}");
            tx.rollback()?;
        }
        assert_eq!(catalog(&db)?, old_catalog);
        assert_eq!(evidence(&db)?, original);
        drop((db, lock));
        for defer in [false, true] {
            let (mut db, _lock) = open()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.pragma_update(None, "defer_foreign_keys", defer)?;
            crate::adapters::apply_data_plane_migrations(&tx)?;
            assert_eq!(
                tx.query_row("PRAGMA defer_foreign_keys", [], |r| r.get::<_, bool>(0))?,
                defer
            );
            tx.commit()?;
        }
        let (db, _lock) = open()?;
        values(&db, false)?;
        assert_eq!(catalog(&db)?, fresh_catalog);
        assert_eq!(evidence(&db)?, original);
        assert_eq!(
            rows(
                &db,
                "SELECT strict FROM pragma_table_list WHERE name='ru_vat_advance_ledger'"
            )?,
            [vec![Value::Integer(1)]]
        );
        assert_eq!(
            rows(
                &db,
                "SELECT * FROM pragma_foreign_key_list('ru_vat_advance_ledger')"
            )?,
            rows(
                &fresh,
                "SELECT * FROM pragma_foreign_key_list('ru_vat_advance_ledger')"
            )?
        );
        verify_sqlite_foreign_keys(&db)?;
    }
    Ok(())
}
