use super::*;
#[path = "../../../aifina-testkit/fixtures/payroll/insurance_case.rs"]
mod insurance_case;
#[path = "../../../aifina-testkit/fixtures/payroll/insurance_ledger.rs"]
mod insurance_ledger;
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations, payroll::delivery_claim::LocalClaims,
        ru_tks::SqliteDeliveryStore,
    },
    local_authority_anchor::{LocalAuthorityAnchor, LocalDbAuthorityState},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::payroll_egress::ReceiptJournal;
use insurance_case::*;
use insurance_ledger::*;
use std::sync::RwLock;

fn catalog(db: &Connection) -> Check<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let mut schema = vec![];
    for table in TABLES {
        let keys=db.prepare("SELECT [table]||':'||group_concat([from]||'='||[to],',' ORDER BY seq) FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1")?.query_map([table],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
        if table == "pay_sedo_message_log" {
            assert_eq!(
                keys,
                [
                    "pay_sedo_eln_case:org_id=org_id,case_id=id,employment_id=employment_id,direction_id=direction_id"
                ]
            );
        } else {
            assert_eq!(
                keys,
                [
                    "hr_employment:org_id=org_id,employment_id=id,person_id=person_id",
                    "ref_direction:org_id=org_id,direction_id=id"
                ]
            );
        }
        schema.extend(
            db.prepare(
                "SELECT sql FROM sqlite_master WHERE tbl_name=?1 AND sql IS NOT NULL ORDER BY name",
            )?
            .query_map([table], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?,
        );
    }
    Ok(schema)
}
#[tokio::test]
async fn populated_upgrade() -> Check {
    let dir = tempfile::tempdir()?;
    let ctx = local_ctx_for(&OrgId::generate())?;
    let mut fresh: Option<Vec<String>> = None;
    for old in [false, true] {
        let file = dir.path().join(format!("{old}.db"));
        let connect = |key| {
            SqliteLifecycleHost::open(
                &file,
                &[key; 32].into(),
                SyncProfile::Normal,
                DeviceProfile::Desktop,
                1,
            )
        };
        let mut source = Connection::open_in_memory()?;
        source.execute_batch("PRAGMA foreign_keys=ON")?;
        let db = source.transaction_with_behavior(
            aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate,
        )?;
        if old {
            db.execute_batch(&baseline(dir.path(), false)?)?;
            assert!(
                !db.prepare("SELECT 1 FROM sqlite_master WHERE name='pay_sedo_eln_case'")?
                    .exists([])?
            );
        } else {
            // The live compiler has stricter identifier checks than the static SQL snapshot.
            for spec in aifina_schema_gen::baseline_table_specs() {
                db.execute_batch(
                    &aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?,
                )?;
            }
        }
        db.execute_batch(&lite(&ctx, false)?)?;
        let sql = history(&ctx)?;
        assert_eq!(db.query_row(&sql, [], |r| r.get::<_, i64>(0))?, 12);
        db.commit()?;
        aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
            &source,
            &file,
            &[7; 32].into(),
        )?;
        drop(source);
        let host = connect(7)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for _ in 0..2 {
            apply_data_plane_migrations(db)?;
            let actual = catalog(db)?;
            if let Some(expected) = &fresh {
                assert_eq!(expected.len(), actual.len());
                for (e, a) in expected.iter().zip(&actual) {
                    assert_eq!(e, a);
                }
            } else {
                fresh = Some(actual);
            }
        }
        tx.commit()?;
        host.suspend_or_shutdown(true).await?;
        drop(host);
        assert!(connect(8).is_err());
        let host = connect(7)?;
        assert_eq!(
            host.with_reader(move |db| Ok(db.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap()))
                .await?,
            12
        );
        host.suspend_or_shutdown(true).await?;
    }
    Ok(())
}
fn relay(dir: &str, seal: &str) -> Check<(SqliteLifecycleHost, RwLock<LocalAuthorityAnchor>)> {
    let base = Path::new(dir);
    let key = ThreeSlotKeystoreFile::read_from_file(&base.join("standalone.aifina.keystore"))?
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let (state, vk) = with_encrypted_conn(base, |db| {
        db.query_row(
            "SELECT active_lineage_id,writer_epoch,effect_seq,verifying_key_hex
             FROM _aifina_authority_state WHERE id=1",
            [],
            |r| {
                Ok((
                    LocalDbAuthorityState {
                        lineage_id: r.get(0)?,
                        writer_epoch: r.get::<_, i64>(1)?.try_into().unwrap(),
                        effect_seq: r.get::<_, i64>(2)?.try_into().unwrap(),
                        doc_numbers: Default::default(),
                    },
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(|e| e.to_string())
    })?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(
        &hex::decode(vk)?.try_into().map_err(|_| "key length")?,
    )?;
    let anchor =
        LocalAuthorityAnchor::load_and_verify(Path::new(seal).join("seal.jcs"), base, vk, &state)?;
    Ok((
        SqliteLifecycleHost::open(
            base.join("standalone.aifina"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?,
        RwLock::new(anchor),
    ))
}
fn inspect<T>(dir: &str, f: impl FnOnce(&Connection) -> Check<T>) -> Check<T> {
    Ok(with_encrypted_conn(Path::new(dir), |db| {
        f(db).map_err(|e| e.to_string())
    })?)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_delivery() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let mut ctx = local_ctx_for(&org)?;
    ctx.active_role_id = "standalone_owner".into();
    let operator = ReceiptJournal::default();
    let (host, _) = relay(&dir, &seal)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(&lite(&ctx, false)?)?;
    db.execute_batch(&setup(&ctx, false)?)?;
    db.execute_batch("CREATE TRIGGER reject_charge BEFORE INSERT ON pay_sedo_message_log WHEN NEW.external_message_id='certified' BEGIN SELECT RAISE(ABORT,'rollback charge'); END;")?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    let mut case = None;
    let mut receipt = None;
    for phase in 0..5 {
        let core = open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await?;
        let send = async |c: Call| {
            dispatch_command(&core, envelope(&org, c).unwrap())
                .await
                .map(|r| r.idempotency_replayed)
                .map_err(|e| (e.status, e.code))
        };
        let mut effect = None;
        match phase {
            0 => {
                bootstrap(&send).await;
                open(&ctx, &send).await;
                assert_eq!(
                    inbound(&ctx, certified(), &send).await,
                    Err((500, "aifina.tax.storage_error".into()))
                );
            }
            1 => {
                request(&ctx, &send).await;
                effect = Some(reply(&ctx, case.as_ref().unwrap(), false, &send).await?);
            }
            2 => {
                replay(&ctx, &send, "aifina.idempotency.payload_mismatch").await;
                verdict(&ctx, false, &send).await;
            }
            3 => {
                effect = Some(reply(&ctx, case.as_ref().unwrap(), true, &send).await?);
            }
            _ => {
                verdict(&ctx, true, &send).await;
                Box::pin(close(&send, callbacks!(query, core))).await?;
            }
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        if phase == 0 {
            case = Some(inspect(&dir, |db| {
                assert_eq!(db.query_row("SELECT (SELECT count(*) FROM pay_earnings_posting)+(SELECT count(*) FROM fin_entry_seal)",[],|r|r.get::<_,i64>(0))?,0);
                db.execute_batch("DROP TRIGGER reject_charge")?;
                Ok(PrefixedUlid::parse(&db.query_row(
                    "SELECT id FROM pay_sedo_eln_case WHERE status='Open'",
                    [],
                    |r| r.get::<_, String>(0),
                )?)?)
            })?);
        }
        if matches!(phase, 1 | 2) {
            let id = inspect(&dir, |db| {
                if phase == 2 {
                    assert_eq!(db.query_row(REJECTED, [], |r| r.get::<_, i64>(0))?, 1);
                }
                Ok(db.query_row("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key='metadata-contract-certified'",[org.as_str()],|r|r.get::<_,String>(0))?)
            })?;
            if phase == 1 {
                receipt = Some(id);
            } else {
                assert_eq!(Some(id), receipt);
            }
        }
        if let Some(key) = effect {
            for restart in [false, true] {
                let (host, anchor) = relay(&dir, &seal)?;
                let store = LocalClaims(SqliteDeliveryStore(&host, &anchor), &ctx);
                if restart {
                    reconcile(&store, &ctx, &key, &operator).await?;
                } else {
                    let mut denied = ctx.clone();
                    denied.read_sensitive = false;
                    restricted(
                        &denied,
                        &key,
                        &LocalClaims(SqliteDeliveryStore(&host, &anchor), &denied),
                    )
                    .await?;
                    denied.read_sensitive = true;
                    denied.visible_direction_ids = PrefixedUlid::generate("dir")?.to_string();
                    restricted(
                        &denied,
                        &key,
                        &LocalClaims(SqliteDeliveryStore(&host, &anchor), &denied),
                    )
                    .await?;
                    race(&store, &ctx, &key, &operator).await?;
                }
                host.suspend_or_shutdown(true).await?;
            }
        }
    }
    inspect(&dir, |db| {
        assert_postings(
            db.prepare(POSTINGS)?
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<Vec<_>, _>>()?,
            db.prepare(ENTRIES)?
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?,
        )?;
        for (sql, expected) in checks(&ctx)? {
            assert_eq!(
                db.query_row(&sql, [], |r| r.get::<_, i64>(0))?,
                expected,
                "{sql}"
            );
        }
        Ok(())
    })
}
