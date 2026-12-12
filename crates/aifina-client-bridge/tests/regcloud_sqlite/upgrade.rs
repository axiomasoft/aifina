//! A populated, encrypted predecessor, separate from the current host schema.
use super::{PASSWORD, TestRes, initialize, shutdown_graceful, with_encrypted_conn};
use aifina_core::TaxId;
use aifina_store_sqlite::{
    adapters::{ru_vat, tax},
    rusqlite::{self, Connection, TransactionBehavior, ffi},
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    regcloud::*,
    vat_scenario::fixtures::{self, P41_ORG_ID as ORG},
};
#[path = "../support/native_bootstrap.rs"]
mod native_bootstrap;

fn count(db: &Connection, sql: &str) -> rusqlite::Result<i64> {
    db.query_row(sql, [], |r| r.get(0))
}

fn evidence(db: &Connection, expected_tables: i64) -> TestRes {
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

#[tokio::test]
async fn populated_archive_survives_repeated_upgrade() -> TestRes {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    let path = root.path().join("store");
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let archive = path.join("archive.aifina");
    let (sync, device) = (SyncProfile::Normal, DeviceProfile::Desktop);
    let host = SqliteLifecycleHost::open(&archive, &key, sync, device, 0)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    with_encrypted_conn(&path, |src| {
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
    for expected in [0, 7] {
        let tx = host.begin_immediate_write().await?;
        evidence(tx.conn()?, expected)?;
        tax::migrate(tx.conn()?)?;
        evidence(tx.conn()?, 7)?;
        tx.commit()?;
    }
    host.suspend_or_shutdown(true).await?;
    drop(host);
    assert!(matches!(
        open_hardened_connection(
            &archive,
            &zeroize::Zeroizing::new([7; 32]),
            false,
            sync,
            device
        ),
        Err(SqliteOpenError::AuthFailed(_))
    ));
    let installed = path.join("standalone.aifina");
    std::fs::rename(archive, &installed)?;
    let core = super::open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        super::KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let (mut db, _lock) = open_hardened_connection(&installed, &key, false, sync, device)?;
    evidence(&db, 7)?;
    matrix(&mut db)?;
    evidence(&db, 7)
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

fn matrix(db: &mut Connection) -> TestRes {
    for (i, column, parent, _) in EDGES {
        let mut stmt=db.prepare("SELECT id,seq,\"from\",\"to\" FROM pragma_foreign_key_list(?1) WHERE \"table\"=?2 ORDER BY id,seq")?;
        let rows = stmt
            .query_map([TABLES[i], parent], |r| {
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
    let ids = TABLES.map(|_| TaxId::generate());
    let other = TABLES.map(|_| TaxId::generate());
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (i, table) in TABLES.into_iter().enumerate() {
        let previous = i.saturating_sub(1);
        for (org, keys) in [(ORG, &ids), (SIBLING, &other)] {
            let sql = insert(false, i, org, &keys[i], &keys[previous]);
            assert_eq!(tx.execute(&sql, [])?, 1);
            assert_eq!(count(&tx, &selection(table, org, &keys[i]))?, 1);
        }
        assert_eq!(count(&tx, &selection(table, SIBLING, &ids[i]))?, 0);
        if i == 0 {
            assert_eq!(tx.execute(&advance(ORG), [])?, 1);
            assert_eq!(
                count(
                    &tx,
                    &format!(
                        "SELECT count(*) FROM regcloud_source_cursor WHERE org_id='{ORG}' AND cursor_token='advanced'"
                    )
                )?,
                1
            );
            reject(
                &tx,
                &insert(false, 0, ORG, &TaxId::generate(), &ids[0]),
                ffi::SQLITE_CONSTRAINT_UNIQUE,
            )?;
        } else {
            if i < 7 {
                reject(
                    &tx,
                    &insert(false, i, ORG, &TaxId::generate(), &other[previous]),
                    ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
                )?;
            }
            for sql in changes(table, ORG) {
                reject(&tx, &sql, ffi::SQLITE_CONSTRAINT_TRIGGER)?;
            }
        }
    }
    tx.commit()?;
    for (event, lock) in BAD_PROPOSALS {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert_eq!(
            tx.execute(&proposal(ORG, &TaxId::generate(), event, lock), [])?,
            1
        );
        let err = tx.commit().err().ok_or("deferred parent accepted")?;
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
        );
    }
    Ok(())
}
