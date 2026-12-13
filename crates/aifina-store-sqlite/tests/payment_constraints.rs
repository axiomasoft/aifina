//! SQLite3MC upgrade, re-open and structural payment checks.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Use the shared bank parent seed only")]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "support/payment_shapes.rs"]
mod shapes;
use aifina_store_sqlite::{
    adapters::tax,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use rusqlite::{
    Connection,
    ffi::{SQLITE_CONSTRAINT_CHECK, SQLITE_CONSTRAINT_FOREIGNKEY},
};
use shapes::*;

fn reject(db: &Connection, sql: &str, code: i32) {
    let err = db.execute(sql, []).err();
    assert_eq!(
        err.as_ref()
            .and_then(rusqlite::Error::sqlite_error)
            .map(|e| e.extended_code),
        Some(code),
        "{sql}: {err:?}"
    );
}

#[tokio::test]
async fn payment_checks_after_encrypted_restart() -> Test {
    for old in [true, false] {
        let dir = tempfile::tempdir()?;
        let open = || {
            SqliteLifecycleHost::open(
                dir.path().join("orders.db"),
                &[7; 32].into(),
                SyncProfile::Normal,
                DeviceProfile::Desktop,
                0,
            )
        };
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            if spec.name != "bnk_payment_order_58n" {
                db.execute_batch(
                    &aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?,
                )?;
            }
        }
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[ORG,TENANT])?;
        db.execute_batch(&bank_day::parents(ORG))?;
        if old {
            db.execute_batch(&predecessor(include_bytes!(
                "../sql/finbridge/tests/installed_receipts.zip"
            ))?)?;
        } else {
            tax::migrate(db)?;
        }
        db.execute(INSERT, [])?;
        db.execute_batch("CREATE INDEX payment_number ON bnk_payment_order_58n(org_id,document_number);
            CREATE TRIGGER protect_amount BEFORE UPDATE OF amount_minor ON bnk_payment_order_58n BEGIN SELECT RAISE(ABORT,'immutable amount'); END;
            CREATE TABLE payment_link(org_id TEXT,id TEXT, FOREIGN KEY(org_id,id) REFERENCES bnk_payment_order_58n(org_id,id)) STRICT;
            INSERT INTO payment_link SELECT org_id,id FROM bnk_payment_order_58n;")?;
        if old {
            db.execute(LEGACY_BAD, [])?;
        }
        tx.commit()?;
        if old {
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            let err = tax::migrate(db).expect_err("invalid predecessor");
            assert!(err.to_string().contains("payment_requisites"), "{err}");
            assert_eq!(db.query_row(PRESERVED, [], |r| r.get::<_, i64>(0))?, 1);
            assert_eq!(db.execute(REPAIR, [])?, 1);
            tx.commit()?;
        }
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            tax::migrate(tx.conn()?)?;
            tx.commit()?;
        }
        host.suspend_or_shutdown(true).await?;
        drop(host);
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
        for sql in [
            PRESERVED,
            "PRAGMA foreign_keys",
            "SELECT strict FROM pragma_table_list WHERE name='bnk_payment_order_58n'",
            "SELECT count(*) FROM payment_link JOIN bnk_payment_order_58n USING(org_id,id)",
            "SELECT count(*) FROM pragma_index_list('bnk_payment_order_58n') WHERE name='payment_number'",
            "SELECT count(*) FROM pragma_index_info('payment_number') WHERE name='document_number' AND seqno=1",
            "SELECT count(*) FROM (SELECT id FROM pragma_foreign_key_list('bnk_payment_order_58n') WHERE [table]='bnk_account' GROUP BY id HAVING group_concat([from]||':'||[to],',' ORDER BY seq)='org_id:org_id,account_id:id')",
        ] {
            assert_eq!(count(sql)?, 1, "{sql}");
        }
        assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
        reject(
            db,
            "UPDATE bnk_payment_order_58n SET amount_minor=50",
            rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER,
        );
        reject(db, WRONG_ACCOUNT, SQLITE_CONSTRAINT_FOREIGNKEY);
        for fields in VALID {
            db.execute_batch("SAVEPOINT valid")?;
            assert_eq!(
                db.execute(&format!("UPDATE bnk_payment_order_58n SET {fields}"), [])?,
                1
            );
            db.execute_batch("ROLLBACK TO valid; RELEASE valid")?;
        }
        for fields in INVALID.iter().chain(
            [
                "payee_bic='1234'||char(0)||'5678'",
                "purpose_24='x'||char(0)",
                "kbk_104='12'||char(0)||'34567890123456789'",
            ]
            .iter(),
        ) {
            reject(
                db,
                &format!("UPDATE bnk_payment_order_58n SET {fields}"),
                SQLITE_CONSTRAINT_CHECK,
            );
        }
        tx.commit()?;
    }
    Ok(())
}
