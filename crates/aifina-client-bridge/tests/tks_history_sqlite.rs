//! Encrypted standalone upgrade, single-writer races and native restart.
use aifina_client_bridge::api::*;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::{
    adapters::tax,
    rusqlite::{self, Connection, ffi},
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::tks_history::*;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Barrier, time::timeout};
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(
    unused_macros,
    dead_code,
    reason = "Initialize a fixed organization before swapping the encrypted archive"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/tax_predecessor.rs"]
mod predecessor;
use encrypted_connection::with_encrypted_conn;
use predecessor::{count, reject};
const PASSWORD: &str = "StoreTesting#2026!";
type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn tks_history_encrypted_upgrade_and_concurrent_keys() -> TestRes {
    for legacy in [false, true] {
        Box::pin(run(legacy)).await?;
    }
    Ok(())
}

async fn run(legacy: bool) -> TestRes {
    let (root, dir, seal, org, init) = journal_host::initialize_for(OrgId::parse(ORG)?).await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    let path = root.path().join("store");
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let archive = path.join("filings.aifina");
    let (sync, device) = (SyncProfile::Normal, DeviceProfile::Desktop);
    let host = SqliteLifecycleHost::open(&archive, &key, sync, device, 0)?;
    predecessor::seed(&host, &path).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(&release(false, legacy)?)?;
    for scope in [ORG, SIBLING] {
        write(db, seed(scope))?;
        if legacy {
            write(db, graph(scope, None, true))?;
        }
    }
    tx.commit()?;
    let tx = host.begin_immediate_write().await?;
    history(tx.conn()?, legacy, false)?;
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        tax::migrate(tx.conn()?)?;
        history(tx.conn()?, true, true)?;
        if legacy {
            verify(tx.conn()?, true, false, None)?;
        }
        tx.commit()?;
    }
    let tx = host.begin_immediate_write().await?;
    if !legacy {
        for scope in [ORG, SIBLING] {
            write(tx.conn()?, graph(scope, None, false))?;
        }
    }
    verify(tx.conn()?, legacy, false, None)?;
    tx.commit()?;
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
    let open = || SqliteLifecycleHost::open(&installed, &key, sync, device, 0);
    let host = Arc::new(open()?);
    let tx = host.begin_immediate_write().await?;
    history(tx.conn()?, true, true)?;
    verify(tx.conn()?, legacy, false, None)?;
    tx.commit()?;
    controls(&host).await?;
    let tx = host.begin_immediate_write().await?;
    verify(tx.conn()?, legacy, true, None)?;
    tx.commit()?;
    let winners = race(&host).await?;
    let tx = host.begin_immediate_write().await?;
    write(tx.conn()?, graph(SIBLING, Some(winners), false))?;
    verify(tx.conn()?, legacy, true, Some(winners))?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    for (view, expect) in views(ORG, Some(winners)) {
        let raw = query_metadata(&core, view.into(), "{}".into())
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(raw, canonicalize_jcs_string(&expect)?);
    }
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    history(tx.conn()?, true, true)?;
    verify(tx.conn()?, legacy, true, Some(winners))?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    Ok(())
}

fn write<const N: usize>(db: &Connection, sql: [String; N]) -> TestRes {
    for stmt in sql {
        assert_eq!(db.execute(&stmt, [])?, 1);
    }
    Ok(())
}

fn rows(db: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    db.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
}

fn history(db: &Connection, present: bool, repaired: bool) -> TestRes {
    predecessor::evidence(db, 7)?;
    for table in TABLES {
        assert_eq!(
            count(
                db,
                &format!(
                    "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='{table}'"
                )
            )?,
            i64::from(present)
        );
    }
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM pragma_table_info('ru_tks_demand') WHERE name='fns_authority_code' AND \"notnull\"=0"
        )?,
        i64::from(repaired)
    );
    if present {
        predecessor::keys(db, &TABLES, &EDGES)?;
    }
    for org in [ORG, SIBLING] {
        for (sql, expect) in sentinels(org) {
            assert_eq!(rows(db, &sql)?, [expect]);
        }
        if present && !repaired {
            for (i, table) in TABLES.iter().enumerate() {
                assert_eq!(
                    rows(db, &format!("SELECT id FROM {table} WHERE org_id='{org}'"))?,
                    [primary(org)[i]]
                );
            }
        }
    }
    Ok(())
}

fn context(org: &str) -> TestRes<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(TENANT)?,
        org_id: OrgId::parse(org)?,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn verify(db: &Connection, legacy: bool, advanced: bool, retry: Option<Keys>) -> TestRes {
    for org in [ORG, SIBLING] {
        for (sql, expect) in expected(org, legacy, advanced, retry) {
            assert_eq!(rows(db, &sql)?, expect);
        }
        let mut c = context(org)?;
        if advanced {
            for (key, expect) in views(org, retry) {
                let page = tax::query(db, &c, key, &json!({}), 2000).map_err(|e| e.detail)?;
                assert_eq!(page.data, expect);
            }
        }
        let other = if org == ORG { SIBLING } else { ORG };
        for (i, table) in TABLES.iter().enumerate() {
            let sql = format!(
                "SELECT id FROM {table} WHERE org_id=?1 AND id=?2 AND EXISTS(SELECT 1 FROM core_organization WHERE id=?1 AND tenant_account_id=?3)"
            );
            let visible = |id: &str| db.prepare(&sql)?.exists([org, id, c.tenant_id.as_str()]);
            assert!(visible(primary(org)[i])?);
            assert!(!visible(primary(other)[i])?);
        }
        c.tenant_id = TenantId::generate();
        let err = tax::query(db, &c, "ru.tks.demands", &json!({}), 2000)
            .err()
            .ok_or("forged tenant")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
    }
    Ok(())
}

async fn controls(host: &SqliteLifecycleHost) -> TestRes {
    let owner = context(ORG)?;
    for org in [ORG, SIBLING] {
        let tx = host.begin_immediate_write().await?;
        let result = tax::command(
            tx.conn()?,
            &owner,
            "ru.tks.build_package",
            &package(org),
            "answer",
            2000,
        );
        check_package(result, org == ORG);
        drop(tx);
    }
    let tx = host.begin_immediate_write().await?;
    write(tx.conn()?, [unsolicited()])?;
    drop(tx);
    let tx = host.begin_immediate_write().await?;
    reject(tx.conn()?, &short_authority(), ffi::SQLITE_CONSTRAINT_CHECK)?;
    drop(tx);
    for (bad, good) in probes() {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(tx.conn()?.execute(&good, [])?, 1);
        drop(tx);
        let tx = host.begin_immediate_write().await?;
        reject(tx.conn()?, &bad, ffi::SQLITE_CONSTRAINT_FOREIGNKEY)?;
    }
    for sql in immutable() {
        let tx = host.begin_immediate_write().await?;
        reject(tx.conn()?, &sql, ffi::SQLITE_CONSTRAINT_TRIGGER)?;
    }
    let tx = host.begin_immediate_write().await?;
    for sql in advance(ORG) {
        let foreign = sql.replace(ORG, SIBLING);
        assert_eq!(tx.conn()?.execute(&foreign, [])?, 0);
    }
    for org in [ORG, SIBLING] {
        write(tx.conn()?, advance(org))?;
    }
    tx.commit()?;
    let [out, flow, bad] = interrupted();
    let tx = host.begin_immediate_write().await?;
    write(tx.conn()?, [out, flow])?;
    reject(tx.conn()?, &bad, ffi::SQLITE_CONSTRAINT_FOREIGNKEY)?;
    drop(tx);
    Ok(())
}

async fn race(host: &Arc<SqliteLifecycleHost>) -> TestRes<Keys> {
    let mut winners = CANDIDATES[0];
    for index in 0..4 {
        let barrier = Arc::new(Barrier::new(2));
        let write = |sql: String| {
            let (gate, store) = (Arc::clone(&barrier), Arc::clone(host));
            tokio::spawn(async move {
                gate.wait().await;
                let tx = store.begin_immediate_write().await?;
                match tx.conn()?.execute(&sql, []) {
                    Ok(n) => {
                        assert_eq!(n, 1);
                        tx.commit()?;
                        Ok::<_, SqliteOpenError>(true)
                    }
                    Err(e) => {
                        assert_eq!(
                            e.sqlite_error().map(|e| e.extended_code),
                            Some(ffi::SQLITE_CONSTRAINT_UNIQUE),
                            "{e}"
                        );
                        Ok(false)
                    }
                }
            })
        };
        let [a, b] = contenders(winners, index);
        let (first, second) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(write(a), write(b))
        })
        .await??;
        let (first, second) = (first?, second?);
        assert_ne!(first, second);
        winners[index] = CANDIDATES[usize::from(second)][index];
    }
    Ok(winners)
}
