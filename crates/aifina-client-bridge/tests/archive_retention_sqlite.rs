//! Encrypted archive upgrade, interruption, concurrent custody and vault recovery.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/archive_subject.rs"]
mod archive_subject;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "archive_retention_sqlite/recovery.rs"]
mod recovery;
use aifina_client_bridge::api::*;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    pii_vault_sqlite::SqlitePiiVaultStore,
    rusqlite::{Connection, types::Value as Cell},
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{archive_retention_scenario::*, document_scenario::Call};
use flutter_rust_bridge::RustOpaqueNom;
use journal_host::*;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use zeroize::Zeroizing;
const PASSWORD: &str = "StoreTesting#2026!";
type Handle = RustOpaqueNom<AifinaLocalCore>;
type Key = Zeroizing<[u8; 32]>;
fn host(path: &Path, key: &Key) -> Res<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path,
        key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn schema(db: &Connection) -> Res {
    let strict: bool = db.query_row(
        "SELECT strict FROM pragma_table_list WHERE schema='main' AND name='custody_blob'",
        [],
        |row| row.get(0),
    )?;
    assert!(strict);
    let mut stmt=db.prepare("SELECT m.name||':'||group_concat(f.[from],',' ORDER BY f.seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY f.seq)
 FROM sqlite_schema m,pragma_foreign_key_list(m.name) f WHERE m.type='table' AND m.name GLOB 'doc_archive_*' GROUP BY m.name,f.id ORDER BY 1")?;
    let keys = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    assert_eq!(keys, PARENTS);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    Ok(())
}

fn context(org: OrgId, tenant_id: TenantId) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn snapshot(db: &Connection, org: &OrgId) -> Res<Vec<Vec<Cell>>> {
    let mut rows = Vec::new();
    for (table, filter) in [
        ("fin_journal_entry", "1"),
        ("sys_audit_record", "id='aud_01J00000000000000000000011'"),
        ("doc_archive_manifest", "1"),
        ("doc_archive_artifact", "1"),
        (
            "custody_blob",
            "blob_ref IN (SELECT blob_ref FROM doc_archive_artifact WHERE org_id=?1)",
        ),
    ] {
        let mut stmt = db.prepare(&format!(
            "SELECT * FROM {table} WHERE org_id=?1 AND {filter} ORDER BY 1,2"
        ))?;
        let all = stmt
            .query_map([org.as_str()], |r| {
                (0..r.as_ref().column_count()).map(|i| r.get(i)).collect()
            })?
            .collect::<Result<Vec<Vec<Cell>>, _>>()?;
        assert!(!all.is_empty(), "{table}");
        rows.extend(all);
    }
    Ok(rows)
}

async fn isolation(db: &Connection, owner: &TenantCtx) -> Res {
    let before = snapshot(db, &owner.org_id)?;
    for tenant in [owner.tenant_id.clone(), TenantId::generate()] {
        let c = context(OrgId::generate(), tenant);
        insert_org(db, &c)?;
        db.execute_batch(&seed(&c.org_id, false, str::to_lowercase)?)?;
        let send = |call: Call| {
            let mut writer = c.clone();
            writer.correlation_id = CommandReceiptId::generate();

            tax::command(db, &writer, call.key, &call.body, &call.idempotency, 1000)
        };
        let read = |id: &str| tax::query(db, &c, VIEW, &json!({"id":id}), 1000);
        send(seal(CONTROL, CONTROL))?;
        assert_eq!(read(CONTROL)?.data, manifest(CONTROL));
        let e = read(DOC).err().ok_or("foreign read")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        send(seal(LONG, LONG))?;
        assert_eq!(read(LONG)?.data, manifest(LONG));
        let held:i64=db.query_row("SELECT count(*) FROM custody_blob WHERE org_id=?1 AND retain_until_epoch_secs=4165516799",[c.org_id.as_str()],|r|r.get(0))?;
        assert_eq!(held, 2);
        let e = send(seal(DOC, DOC)).err().ok_or("foreign seal")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        classifications(
            async |call| {
                let r: Value = serde_json::from_str(&send(call)?)?;
                Ok(r["aggregateId"].as_str().ok_or("aggregate")?.into())
            },
            async |id: &str| Ok(read(id)?.data),
        )
        .await?;
        assert_eq!(snapshot(db, &owner.org_id)?, before);
    }
    for sql in [
        "UPDATE doc_archive_manifest SET retain_until='2031-12-31' WHERE org_id=?1 AND id=?2",
        "DELETE FROM doc_archive_artifact WHERE org_id=?1 AND manifest_id=?2",
    ] {
        let e = db
            .execute(sql, [owner.org_id.as_str(), DOC])
            .err()
            .ok_or("WORM")?;
        assert_eq!(e.sqlite_error().ok_or("sqlite")?.extended_code, 1811);
        assert_eq!(e.to_string(), "ERR_WORM_IMMUTABLE");
    }
    assert_eq!(snapshot(db, &owner.org_id)?, before);
    Ok(())
}
fn insert_org(db: &Connection, c: &TenantCtx) -> Res {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
 VALUES(?1,?2,1,'Company','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
    Ok(())
}

async fn run(core: &Handle, org: &OrgId, prior: Option<&str>) -> Res<String> {
    exercise(
        async |c: Call| {
            let r = dispatch_command(core, envelope(org, c)?).await?;
            Ok((r.cmd_receipt_id, r.idempotency_replayed, r.aggregate_id))
        },
        async |doc: &str| Ok((callbacks!(query, core))(VIEW, json!({"id":doc})).await?),
        prior,
    )
    .await
}

async fn race(core: &Handle, org: &OrgId, cas: Arc<LocalVaultCasAdapter>) -> Res {
    let gate = Arc::new(tokio::sync::Barrier::new(4));
    let writer = |doc, tag| -> Res<_> {
        let input = envelope(org, seal(doc, tag))?;
        let core = core.clone();
        let gate = gate.clone();
        Ok(tokio::spawn(async move {
            gate.wait().await;
            dispatch_command(&core, input).await
        }))
    };
    let long = writer(LONG, "max")?;
    let replace = writer(DOC, "replacement")?;
    let deletion = tokio::spawn({
        let org = org.clone();
        let gate = gate.clone();
        async move {
            gate.wait().await;
            cas.delete_blob(&org, &CustodyBlobRef(format!("vault://sha256/{XML}")))
                .await
        }
    });
    gate.wait().await;
    let current: Value = (callbacks!(query, core))(VIEW, json!({"id":DOC})).await?;
    archive_subject::revision(&current)?;
    assert_eq!(long.await??.aggregate_id, LONG);
    let e = replace.await?.err().ok_or("replacement")?;
    assert_eq!((e.status, e.code.as_str()), (423, LOCKED));
    let e = deletion.await?.err().ok_or("delete")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (423, "axioma.archive.legal_hold_locked")
    );
    let after: Value = (callbacks!(query, core))(VIEW, json!({"id":LONG})).await?;
    assert_eq!(after, manifest(LONG));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_retention_and_recovery() -> Res {
    if recovery::configured_child()? {
        return Ok(());
    }
    let (root, dir, anchor, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let base = Path::new(&dir);
    let db_path = base.join("standalone.aifina");
    let ks = base.join("standalone.aifina.keystore");
    let keys = ThreeSlotKeystoreFile::read_from_file(&ks)?
        .unlock_with_master_password(PASSWORD.as_bytes())?;
    let key = keys.dek_zeroizing();
    let cas = Arc::new(LocalVaultCasAdapter::new(
        base.join("cas_vault"),
        keys.dmk_zeroizing(),
    )?);
    let owner = context(
        org.clone(),
        TenantId::parse(&format!("ten_{}", &org.as_str()[4..]))?,
    );
    let open = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            anchor.clone(),
        )
        .await
    };
    let vault = archive_subject::Vault::default();
    let lifecycle = || host(&db_path, &key);
    let connect = || {
        open_hardened_connection(
            &db_path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        schema(db)?;
        db.execute_batch(PREDECESSOR)?;
        db.execute_batch("DROP TABLE custody_blob")?;
        insert_org(db, &owner)?;
        tx.commit()?;
    }
    {
        let (db, _guard) = connect()?;
        vault
            .create(&Arc::new(SqlitePiiVaultStore::new(db)?), cas.clone(), &org)
            .await?;
    }
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch(&seed(&org, true, str::to_lowercase)?)?;
        recovery::demand(tx.conn()?, &org)?;
        tx.commit()?;
        for _ in 0..2 {
            let tx = h.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            schema(tx.conn()?)?;
            tx.commit()?;
        }
        let tx = h.begin_immediate_write().await?;
        tx.conn()?.execute_batch("CREATE TRIGGER cut BEFORE INSERT ON local_cmd_receipt WHEN NEW.command_type='docs.archive.seal' BEGIN SELECT RAISE(ABORT,'cut after seal'); END;")?;
        tx.commit()?;
    }
    let core = open().await?;
    let e = dispatch_command(&core, envelope(&org, seal(DOC, "seal"))?)
        .await
        .err()
        .ok_or("no cut")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (
            500,
            "aifina.infra.sqlite_write_failed",
            "Internal server error"
        )
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        for table in [
            "doc_archive_manifest",
            "doc_archive_artifact",
            "custody_blob",
        ] {
            assert!(
                !db.prepare(&format!("SELECT 1 FROM {table} WHERE org_id=?1"))?
                    .exists([org.as_str()])?
            );
        }
        db.execute_batch("DROP TRIGGER cut")?;
        tx.commit()?;
    }
    let core = open().await?;
    let receipt = run(&core, &org, None).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let backups = recovery::Backups {
        base: root.path(),
        key: &key,
        ks: &ks,
    };
    let before = {
        let (db, _guard) = connect()?;
        backups.save(&db, "before")?;
        snapshot(&db, &org)?
    };
    {
        let h = lifecycle()?;
        for _ in 0..2 {
            let tx = h.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            schema(tx.conn()?)?;
            assert_eq!(snapshot(tx.conn()?, &org)?, before);
            tx.commit()?;
        }
        let tx = h.begin_immediate_write().await?;
        isolation(tx.conn()?, &owner).await?;
    }
    let core = open().await?;
    run(&core, &org, Some(&receipt)).await?;
    open_custody(cas.as_ref(), &org).await?;
    custody(
        cas.as_ref(),
        &org,
        false,
        "axioma.archive.legal_hold_locked",
    )
    .await?;
    race(&core, &org, cas.clone()).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let (history, after) = {
        let (db, _guard) = connect()?;
        let after = snapshot(&db, &org)?;
        let history = vault
            .expire(&Arc::new(SqlitePiiVaultStore::new(db)?), cas.clone(), &org)
            .await?;
        (history, after)
    };
    {
        let (db, _guard) = connect()?;
        assert_eq!(snapshot(&db, &org)?, after);
        backups.save(&db, "after")?;
    }
    custody(cas.as_ref(), &org, true, "axioma.archive.legal_hold_locked").await?;
    let package = recovery::package(&lifecycle()?, &owner).await?;
    backups.recover(&owner, &vault, &history, &package).await
}
