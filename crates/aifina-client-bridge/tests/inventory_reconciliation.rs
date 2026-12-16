//! Reopen each historical encrypted inventory through the production standalone bus.
#![cfg(test)]
use aifina_client_bridge::api::*;
use aifina_core::*;
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{document_scenario::Call, license};
use serde_json::{Value, json};
use std::path::Path;
#[path = "../../aifina-api/tests/inventory_reconciliation/cases.rs"]
mod cases;
#[path = "../../aifina-api/tests/inventory_reconciliation/fixtures.rs"]
mod fixtures;
use cases::*;
use fixtures::*;
#[macro_use]
#[expect(
    dead_code,
    reason = "bootstrap must leave the predecessor unlicensed until upgrade"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use encrypted_connection::with_encrypted_conn;
const PASSWORD: &str = "StoreTesting#2026!";
fn owner(n: usize) -> Check<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(&id("ten", 1))?,
        org_id: OrgId::parse(&id("org", n))?,
        actor_id: ActorId::parse(&id("usr", n))?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}
fn catalog(db: &Connection) -> Check<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let mut result = Vec::new();
    for name in TABLES {
        let keys=db.prepare("SELECT [table]||':'||group_concat([from]||'='||[to],',' ORDER BY seq) FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1")?.query_map([name],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
        assert!(!keys.is_empty(), "{name}");
        result.extend(keys);
        result.extend(db.prepare("SELECT coalesce(sql,name) FROM sqlite_master WHERE tbl_name=?1 AND type IN ('index','trigger') ORDER BY name")?.query_map([name],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?);
    }
    Ok(result)
}
fn history(db: &Connection) -> Check<String> {
    let rows = db
        .prepare(HISTORY)?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), 4);
    Ok(jcs_sha256_hex(&rows)?)
}
fn entitlement() -> Check<String> {
    let sk = license::test_signing_key();
    let mut grant: Value = serde_json::from_str(&license::signed_license(&sk)?)?;
    let signed = &mut grant["envelope"];
    signed["payload"]["planeCTariffler"]["activeSlots"] =
        json!(["app:accounting", "conf:trade_warehouse"]);
    let key = signed["keyId"].as_str().ok_or("missing key")?;
    let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
    ring.insert(key, sk.verifying_key());
    let result = aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic(
        key,
        &sk,
        &signed["payload"],
        &ring,
    )?;
    signed["signatureEd25519"] = json!(result.envelope.signature_ed25519);
    Ok(canonicalize_jcs_string(&grant)?)
}
async fn scenario(sha: &str) -> Check {
    let c = owner(1)?;
    let org = &c.org_id;
    let root = tempfile::tempdir()?;
    let store = root.path().join("store");
    std::fs::create_dir(&store)?;
    license::write_test_axlic_keys(&store)?;
    let dir = store.to_string_lossy().to_string();
    let seal = root.path().join("seal").to_string_lossy().to_string();
    let init = initialize_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_test".into(),
        PASSWORD.into(),
        seal.clone(),
    )
    .await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    // Retain only the host identity and empty local receipt/number tables. The historical
    // data plane is a separate encrypted file, with no tables copied from the fresh catalog.
    let (fresh, bootstrap) = with_encrypted_conn(&store, |db| {
        let sql=db.query_row("SELECT group_concat(sql,';') FROM sqlite_master WHERE name IN ('_aifina_authority_state','sys_doc_sequence','local_cmd_receipt')",[],|r|r.get::<_,String>(0)).map_err(|e|e.to_string())?;
        let row=db.query_row("SELECT 'INSERT INTO _aifina_authority_state VALUES(1,'||quote(origin_lineage_id)||','||quote(active_lineage_id)||','||writer_epoch||','||effect_seq||','||quote(verifying_key_hex)||');' FROM _aifina_authority_state",[],|r|r.get::<_,String>(0)).map_err(|e|e.to_string())?;
        Ok((
            catalog(db).map_err(|e| e.to_string())?,
            format!("{sql};{row}"),
        ))
    })?;
    let file = store.join("standalone.aifina");
    std::fs::rename(&file, root.path().join("fresh.db"))?;
    let key = ThreeSlotKeystoreFile::read_from_file(&store.join("standalone.aifina.keystore"))?
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let connect =
        |key| SqliteLifecycleHost::open(&file, key, SyncProfile::Normal, DeviceProfile::Desktop, 1);
    let mut source = Connection::open_in_memory()?;
    source.execute_batch("PRAGMA foreign_keys=ON")?;
    let tx = source
        .transaction_with_behavior(aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate)?;
    let db = &*tx;
    db.execute_batch(&bootstrap)?;
    db.execute_batch(&baseline(sha, false)?)?;
    db.execute_batch(&seed(&c, false, sha)?)?;
    db.execute_batch(&seed(&owner(4)?, true, sha)?)?;
    let digest = history(db)?;
    assert!(
        !db.prepare("SELECT name FROM sqlite_master WHERE name='inv_marking_unit'")?
            .exists([])?
    );
    tx.commit()?;
    aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
        &source, &file, &key,
    )?;
    drop(source);
    let host = connect(&key)?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        assert_eq!(history(tx.conn()?)?, digest);
        assert_eq!(catalog(tx.conn()?)?, fresh);
        tx.commit()?;
    }
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(&valuation(&c)?)?;
    tx.conn()?.execute_batch("CREATE TRIGGER reject_atp BEFORE INSERT ON sys_outbox WHEN NEW.topic='StockAtpChangedEvent' BEGIN SELECT RAISE(ABORT,'late stock failure'); END;")?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    let wrong = [8; 32].into();
    assert!(connect(&wrong).is_err());
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    let core = reopen().await?;
    dispatch_command(
        &core,
        journal_host::license_envelope(org, "activate-stock", entitlement()?)?,
    )
    .await?;
    let send = async |cmd: Call| {
        dispatch_command(&core, journal_host::envelope(org, cmd).expect("envelope"))
            .await
            .map(|r| Receipt(r.cmd_receipt_id, r.aggregate_id, r.idempotency_replayed))
            .map_err(|e| {
                eprintln!("{}", e.detail);
                (e.status, e.code)
            })
    };
    denied(send(movement(3)).await, 500, "aifina.tax.storage_error");
    suspend_storage(&core).await?;
    with_encrypted_conn(&store, |db| {
        for (table, n) in [
            ("fin_entry_seal", 4),
            ("inv_stock_movement", 4),
            ("inv_short_position", 0),
            ("local_cmd_receipt", 1),
        ] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .map_err(|e| e.to_string())?,
                n,
                "{table}"
            );
        }
        db.execute_batch("DROP TRIGGER reject_atp")
            .map_err(|e| e.to_string())
    })?;
    resume_storage(&core).await?;
    let reverse = sha == BASES[1];
    let saved = inventory(send, reverse).await;
    suspend_storage(&core).await?;
    let host = connect(&key)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let mut recorder = c.clone();
    recorder.actor_id = ActorId::parse(&id("usr", 2))?;
    let scan = record(&saved.sheet, "recorder");
    let run = |ctx: &TenantCtx, call: Call| {
        tax::command(
            db,
            ctx,
            call.key,
            &call.body,
            &call.idempotency,
            1_800_000_000_000,
        )
    };
    run(&recorder, scan)?;
    let p = run(&recorder, saved.approval()).expect_err("same principal");
    assert_eq!(
        (p.status, p.code.as_str()),
        (403, "aifina.auth.sod_conflict")
    );
    recorder.tenant_id = TenantId::generate();
    let p = run(&recorder, movement(3)).expect_err("foreign tenant");
    assert_eq!(
        (p.status, p.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let payload = db.query_row(
        "SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic='SellerWithdrawalTask'",
        [org.as_str()],
        |r| r.get::<_, String>(0),
    )?;
    let confirm = saved.confirmation(org, &payload)?;
    db.execute_batch("CREATE TRIGGER reject_writeoff BEFORE INSERT ON inv_stock_movement WHEN substr(NEW.basis_id,1,4)='stk_' BEGIN SELECT RAISE(ABORT,'after journal seal'); END;")?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    resume_storage(&core).await?;
    saved.count(send, reverse).await;
    suspend_storage(&core).await?;
    with_encrypted_conn(&store, |db| {
        assert_eq!(
            db.query_row(OPEN_COUNT, [org.as_str()], |r| r.get::<_, i64>(0))
                .map_err(|e| e.to_string())?,
            1
        );
        db.execute_batch("DROP TRIGGER reject_writeoff")
            .map_err(|e| e.to_string())
    })?;
    resume_storage(&core).await?;
    saved.finish(send, reverse, confirm.clone()).await;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    saved
        .replay(
            async |cmd| {
                dispatch_command(&core, journal_host::envelope(org, cmd).expect("envelope"))
                    .await
                    .map(|r| Receipt(r.cmd_receipt_id, r.aggregate_id, r.idempotency_replayed))
                    .map_err(|e| (e.status, e.code))
            },
            confirm,
            "aifina.idempotency.payload_mismatch",
        )
        .await;
    projections(callbacks!(query, core)).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    with_encrypted_conn(Path::new(&dir), |db| {
        assert_eq!(history(db).map_err(|e| e.to_string())?, digest);
        for (sql, n) in checks(org, sha, false) {
            assert_eq!(
                db.query_row(&sql, [], |r| r.get::<_, i64>(0))
                    .map_err(|e| e.to_string())?,
                n,
                "{sql}"
            );
        }
        Ok(())
    })?;
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_reconciliation() -> Check {
    for sha in BASES {
        scenario(sha).await?;
    }
    Ok(())
}
