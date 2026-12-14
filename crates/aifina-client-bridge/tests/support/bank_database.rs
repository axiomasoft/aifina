//! Native catalog checks for both bank statement hosts.
use super::*;
pub(super) fn catalog(db: &Connection) -> Check {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    for (name, _) in TABLES {
        assert_eq!(
            db.query_row(
                "SELECT strict FROM pragma_table_list WHERE name=?1",
                [name],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        let mut keys = db.prepare(
            "SELECT \"table\"||':'||group_concat(\"from\"||'='||\"to\",',' ORDER BY seq)
           FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1",
        )?;
        let actual = keys
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut expected = vec!["core_organization:org_id=id"];
        if name != "bnk_cat_rule" {
            expected.push("bnk_account:org_id=org_id,account_id=id");
        }
        if name == "bnk_statement_tx" {
            expected.extend([
                "bnk_statement_import:org_id=org_id,account_id=account_id,import_id=id",
                "fin_journal_entry:org_id=org_id,journal_entry_id=id",
            ]);
        }
        expected.sort();
        assert_eq!(actual, expected, "{name}");
        let mut indices=db.prepare("SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l.\"unique\"=1 GROUP BY l.name ORDER BY 1")?;
        let keys = indices
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let expected = unique_columns(name);
        assert_eq!(keys, expected, "{name}");
    }
    Ok(())
}
pub(super) fn reject_imports(db: &Connection, org: &str) -> Check {
    for (account, end, state) in BAD_IMPORTS {
        let err = db
            .execute(IMPORT_PROBE, [org, account, end])
            .err()
            .ok_or("accepted invalid import")?;
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(expected_code(state)),
            "{err}"
        );
    }
    Ok(())
}
pub(super) fn expected_code(state: &str) -> i32 {
    if state == "23514" {
        ffi::SQLITE_CONSTRAINT_CHECK
    } else {
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY
    }
}

pub(super) fn populated_parent_upgrade() -> Check {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    let root = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([67; 32]);
    let path = root.path().join("books.db");
    let org = OrgId::generate();
    {
        let db = Connection::open_in_memory()?;
        let baseline =
            include_str!("../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        let (before, tail) = baseline
            .split_once("-- Table: bnk_statement_import")
            .ok_or("import marker")?;
        let (_, after) = tail
            .split_once("-- Table: bnk_acquiring_batch")
            .ok_or("acquiring marker")?;
        db.execute_batch(before)?;
        db.execute_batch(after)?;
        db.execute_batch(&history(org.as_str(), TenantId::generate().as_str()))?;
        aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
            &db, &path, &key,
        )?;
    }
    for pass in 0..2 {
        let (mut db, _lock) = open_hardened_connection(
            &path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        for (name, _) in TABLES {
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name=?1",
                    [name],
                    |r| r.get::<_, i64>(0)
                )?,
                pass
            );
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
        tx.commit()?;
        catalog(&db)?;
        reject_imports(&db, org.as_str())?;
        assert_eq!(
            db.query_row(
                "SELECT account_20 FROM bnk_account WHERE id=?1 AND org_id=?2",
                [BANK, org.as_str()],
                |r| r.get::<_, String>(0)
            )?,
            ACCOUNT
        );
    }
    Ok(())
}
