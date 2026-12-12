//! Native publication through the same encrypted host as legacy imports.
use super::*;
use aifina_core::TaxId;
use aifina_testkit::regcloud::{TABLES, changes, insert};
use aifina_testkit::regcloud_import::{Series, evidence_sql};
use rusqlite::ffi;

pub(super) const FAULT: &str = "CREATE TRIGGER reject_draft BEFORE INSERT ON regcloud_tuf_ceremony BEGIN SELECT RAISE(ABORT,'draft fault'); END;";

#[tokio::test]
async fn signed_publication_and_revocation() -> TestRes {
    Box::pin(import(false, true)).await
}

pub(super) fn check(path: &std::path::Path, org: &OrgId, batch: &Series, n: usize) -> TestRes {
    let rows = with_encrypted_conn(path, |db| {
        let count = |sql: &str| {
            db.query_row(sql, [], |r| r.get::<_, i64>(0))
                .map_err(|e| e.to_string())
        };
        assert_eq!(count("PRAGMA foreign_keys")?, 1);
        assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
        if n == 7 {
            protect(db, org).map_err(|e| e.to_string())?;
        }
        evidence_sql(org, false)
            .iter()
            .map(|sql| {
                db.prepare(sql)?
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())
    })?;
    batch.check(rows, n)
}

fn protect(db: &Connection, org: &OrgId) -> TestRes {
    let other = OrgId::generate();
    db.execute_batch("BEGIN IMMEDIATE")?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[other.as_str()])?;
    for (i, table) in TABLES[1..7].iter().enumerate() {
        let sql = format!(
            "SELECT id FROM {} WHERE org_id=?1 ORDER BY id LIMIT 1",
            TABLES[i]
        );
        let id: String = db.query_row(&sql, [org.as_str()], |r| r.get(0))?;
        let forged = insert(
            false,
            i + 1,
            other.as_str(),
            &TaxId::generate(),
            &TaxId::parse(&id)?,
        );
        upgrade::reject(db, &forged, ffi::SQLITE_CONSTRAINT_FOREIGNKEY)?;
        for sql in changes(table, org.as_str()) {
            upgrade::reject(db, &sql, ffi::SQLITE_CONSTRAINT_TRIGGER)?;
        }
    }
    db.execute_batch("ROLLBACK")?;
    Ok(())
}
