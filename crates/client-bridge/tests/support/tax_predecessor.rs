//! Frozen encrypted predecessor and checks shared by the tax upgrade suites.
use super::{TestRes, with_encrypted_conn};
use aifina_store_sqlite::{
    adapters::ru_vat,
    rusqlite::{self, Connection, ffi},
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_testkit::{
    regcloud::*,
    vat_scenario::fixtures::{self, P41_ORG_ID as ORG},
};
#[path = "native_bootstrap.rs"]
mod native_bootstrap;

pub(super) fn count(db: &Connection, sql: &str) -> rusqlite::Result<i64> {
    db.query_row(sql, [], |r| r.get(0))
}

pub(super) fn evidence(db: &Connection, expected_tables: i64) -> TestRes {
    assert_eq!(count(db, "PRAGMA foreign_keys")?, 1);
    assert_eq!(
        count(db, "SELECT count(*) FROM pragma_foreign_key_check")?,
        0
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'regcloud_*'"
        )?,
        expected_tables
    );
    for (sql, expected) in historical_rows(false) {
        let got = db
            .prepare(sql)?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(got, expected);
    }
    Ok(())
}

pub(super) async fn seed(host: &SqliteLifecycleHost, path: &std::path::Path) -> TestRes {
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    with_encrypted_conn(path, |src| {
        native_bootstrap::copy(src, db).map_err(|e| e.to_string())
    })?;
    let (schema, guards) = fixtures::predecessor_p41_schema(false)?;
    db.execute_batch(&schema)?;
    for org in [ORG, SIBLING] {
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Archive','ZZ','USD','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org,TENANT])?;
    }
    db.execute_batch(&history(false))?;
    tx.commit()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(&guards)?;
    ru_vat::migrate(db)?;
    db.execute_batch(&predecessor(false)?)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn reject(db: &Connection, sql: &str, code: i32) -> TestRes {
    let err = db.execute(sql, []).err().ok_or("forbidden write")?;
    assert_eq!(
        err.sqlite_error().map(|e| e.extended_code),
        Some(code),
        "{err}"
    );
    if code == ffi::SQLITE_CONSTRAINT_TRIGGER {
        assert_eq!(err.to_string(), "ERR_WORM_IMMUTABLE");
    }
    Ok(())
}

pub(super) fn keys(
    db: &Connection,
    tables: &[&str],
    edges: &[(usize, &str, &str, bool)],
) -> TestRes {
    for (i, column, parent, _) in edges.iter().copied() {
        let mut stmt=db.prepare("SELECT id,seq,\"from\",\"to\" FROM pragma_foreign_key_list(?1) WHERE \"table\"=?2 ORDER BY id,seq")?;
        let rows = stmt
            .query_map([tables[i], parent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        let id = rows[0].0;
        assert_eq!(
            rows,
            [
                (id, 0, "org_id".into(), "org_id".into()),
                (id, 1, column.into(), "id".into())
            ]
        );
    }
    Ok(())
}
