//! A populated, encrypted predecessor, separate from the current host schema.
pub(super) use super::predecessor::reject;
use super::predecessor::{self, count, evidence};
use super::{PASSWORD, TestRes, initialize, shutdown_graceful};
use aifina_core::TaxId;
use aifina_store_sqlite::{
    adapters::tax,
    rusqlite::{Connection, TransactionBehavior, ffi},
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{regcloud::*, vat_scenario::fixtures::P41_ORG_ID as ORG};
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
    predecessor::seed(&host, &path).await?;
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

fn matrix(db: &mut Connection) -> TestRes {
    predecessor::keys(db, &TABLES, &EDGES)?;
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
