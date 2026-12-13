use super::*;
use aifina_store_sqlite::rusqlite::{Connection, Transaction, TransactionBehavior, ffi};

pub(super) fn inspect(dir: &str, f: impl FnOnce(&Connection) -> Check) -> Check {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| {
            let run = || -> Check {
                let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                f(&tx)?;
                tx.commit()?;
                Ok(())
            };
            run().map_err(|e| e.to_string())
        },
    )?)
}

pub(super) fn keys(db: &Connection) -> Check {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    for table in catalog::TABLES {
        assert_eq!(
            db.query_row(
                "SELECT strict FROM pragma_table_list WHERE name=?1",
                [table],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        let list = |sql: &str| {
            db.prepare(sql)?
                .query_map([table], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        };
        assert_eq!(
            list(
                "SELECT [table]||':'||group_concat([from]||'='||[to],',' ORDER BY seq)
           FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1"
            )?,
            catalog::foreign(table),
            "{table}"
        );
        assert_eq!(
            list(
                "SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l
           JOIN pragma_index_info(l.name) i WHERE l.[unique]=1 GROUP BY l.name ORDER BY 1"
            )?,
            catalog::unique(table),
            "{table}"
        );
    }
    Ok(())
}
fn predecessor(db: &Connection, c: &TenantCtx, pending: bool) -> Check {
    let baseline =
        include_str!("../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    let (base, tail) = baseline
        .split_once("-- Table: bnk_connection")
        .ok_or("bank")?;
    let (_, after) = tail
        .split_once("-- Table: bnk_statement_import")
        .ok_or("statement")?;
    db.execute_batch(base)?;
    db.execute_batch(after)?;
    db.execute(catalog::USD, [])?;
    db.execute(
        catalog::ORGANIZATION,
        [c.org_id.as_str(), c.tenant_id.as_str()],
    )?;

    db.execute_batch(&catalog::legacy(false, pending))?;
    assert!(!db.column_exists(None, "bnk_connection", "refresh_job_id")?);
    assert_eq!(db.table_exists(None, "bnk_sync_job")?, pending);
    db.execute_batch(&catalog::rows(c.org_id.as_str(), pending))?;
    Ok(())
}
#[tokio::test]
async fn populated_predecessors_preserve_pending_and_links() -> Check {
    for pending in [false, true] {
        let c = context();
        let root = tempfile::tempdir()?;
        let path = root.path().join("history.db");
        let key = Zeroizing::new([57; 32]);
        {
            let db = Connection::open_in_memory()?;
            predecessor(&db, &c, pending)?;
            aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
                &db, &path, &key,
            )?;
        }
        for pass in 0..3 {
            let host = writer(&path, &key)?;
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            if pass < 2 {
                tax::migrate(db)?;
            }
            keys(db)?;
            let row: (i64, i64, i64, i64) =
                db.query_row(bank_lease::HISTORY, [c.org_id.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            assert_eq!(
                row,
                if pending {
                    (7, 9, 1, 700)
                } else {
                    (7, 9, 0, 0)
                }
            );
            assert_eq!(
                db.query_row(catalog::PRIOR, [c.org_id.as_str()], |r| r.get::<_, i64>(0))?,
                i64::from(pending)
            );
            if pending {
                for sql in [
                    "UPDATE bnk_sync_job SET dispatch_fence=-1",
                    "UPDATE bnk_sync_job SET dispatch_until_ms=-1",
                ] {
                    let err = db.execute(sql, []).err().ok_or("invalid dispatch lease")?;
                    assert_eq!(
                        err.sqlite_error().map(|e| e.extended_code),
                        Some(ffi::SQLITE_CONSTRAINT_CHECK)
                    );
                }
            }
            for sql in bank_lease::BAD_STATE {
                let err = db.execute(sql, []).expect_err("invalid lease");
                assert_eq!(
                    err.sqlite_error().map(|e| e.extended_code),
                    Some(ffi::SQLITE_CONSTRAINT_CHECK)
                );
            }
            tx.commit()?;
            host.suspend_or_shutdown(true).await?;
        }
    }
    Ok(())
}

pub(super) async fn scope(s: &SqliteBankStore, c: &TenantCtx) -> Check {
    let wrong = TenantCtx {
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let claim = || Transition::Claim(schedule::KEY.into());
    let e = s
        .apply(&wrong, claim(), 195000)
        .await
        .err()
        .ok_or("tenant")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    for tenant_id in [c.tenant_id.clone(), TenantId::generate()] {
        let peer = TenantCtx {
            tenant_id,
            ..context()
        };
        let tx = s.0.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            catalog::ORGANIZATION,
            [peer.org_id.as_str(), peer.tenant_id.as_str()],
        )?;
        assert_eq!(
            tax::query(db, &peer, CONNECTIONS, &json!({}), 1)?.data,
            json!([])
        );
        let call = qr("refresh");
        let e = tax::command(db, &peer, call.key, &call.body, &call.idempotency, 1)
            .err()
            .ok_or("account")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.bank.invalid_request")
        );
        for sql in &catalog::INSERTS[1..4] {
            let e = db
                .execute(sql, [peer.org_id.as_str()])
                .expect_err("foreign reference");
            assert_eq!(
                e.sqlite_error().map(|e| e.extended_code),
                Some(ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
                "{e}"
            );
        }
        for (table, sql) in catalog::TABLES.into_iter().zip(catalog::CHECKS) {
            let count = format!("SELECT count(*) FROM {table} WHERE org_id=?1");
            for (org, n) in [(&c.org_id, 1), (&peer.org_id, 0)] {
                assert_eq!(
                    db.query_row(&count, [org.as_str()], |r| r.get::<_, i64>(0))?,
                    n
                );
            }
            let e = db.execute(sql, []).expect_err("check");
            assert_eq!(
                e.sqlite_error().map(|e| e.extended_code),
                Some(ffi::SQLITE_CONSTRAINT_CHECK),
                "{e}"
            );
        }
        tx.commit()?;
        assert!(matches!(
            s.apply(&peer, claim(), 195000).await?,
            Progress::Idle
        ));
    }
    Ok(())
}
