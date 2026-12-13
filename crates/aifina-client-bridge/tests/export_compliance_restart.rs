//! Encrypted upgrade and durable seller compliance decisions on the fenced native writer.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/export_compliance_restart/cases.rs"]
mod cases;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "../../aifina-api/tests/export_compliance_restart/scenario.rs"]
mod scenario;
#[path = "../../aifina-api/tests/export_compliance_restart/signed.rs"]
mod signed;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/native_bootstrap.rs"]
mod native_bootstrap;

use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{self, Connection, params},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::document_scenario::Call;
use cases::*;
use journal_host::*;
use scenario::*;
use serde_json::{Value, json};
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn inspect<T>(dir: &Path, f: impl FnOnce(&Connection) -> Test<T>) -> Test<T> {
    Ok(encrypted_connection::with_encrypted_conn(dir, |db| {
        f(db).map_err(|e| e.to_string())
    })?)
}
fn history_hash(db: &Connection) -> Test<String> {
    let rows = db
        .prepare(HISTORY)?
        .query_map([], |r| {
            Ok([r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?])
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(rows.len(), 6);
    Ok(jcs_sha256_hex(&rows)?)
}
fn schema(db: &Connection) -> Test<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    for (child, key, parent) in EDGES {
        let mut stmt = db.prepare("SELECT id,seq,[from],[to] FROM pragma_foreign_key_list(?1) WHERE [table]=?2 ORDER BY id,seq")?;
        let pairs = stmt
            .query_map([child, parent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(pairs.len(), 2);
        let id = pairs[0].0;
        assert_eq!(
            pairs,
            [
                (id, 0, "org_id".into(), "org_id".into()),
                (id, 1, key.into(), "id".into())
            ]
        );
    }
    let rows = db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name GLOB 'mkt_eaeu_*' AND sql IS NOT NULL ORDER BY name")?
        .query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    check_unique_keys(&rows);
    Ok(rows)
}

async fn upgrade(path: &Path, org: &OrgId, sibling: &OrgId, foreign: &OrgId) -> Test<String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let file = path.join("export.aifina");
    let (sync, device) = (SyncProfile::Normal, DeviceProfile::Desktop);
    let host = SqliteLifecycleHost::open(&file, &key, sync, device, 1)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let fresh = inspect(path, |src| {
        native_bootstrap::copy(src, db)?;
        schema(src)
    })?;
    // A hardened writer forbids dropping ledger guards. On an empty file create
    // each protected trigger in its final predecessor form only.
    let mut ddl = baseline(false)?;
    for trigger in [
        "journal_consume_ceiling",
        "trg_sqlite_worm_fin_fx_revaluation_upd",
        "trg_sqlite_worm_fin_fx_revaluation_del",
    ] {
        let start = ddl
            .find(&format!("CREATE TRIGGER IF NOT EXISTS {trigger} "))
            .ok_or("guard")?;
        let end = ddl[start..].find("END;").ok_or("guard end")?;
        ddl.replace_range(start..start + end + 4, "");
    }
    db.execute_batch(&ddl)
        .map_err(|e| format!("predecessor: {e}"))?;
    let tenant = format!("ten_{}", &org.as_str()[4..]);
    let other = TenantId::generate();
    for (o, t) in [
        (org, tenant.as_str()),
        (sibling, &tenant),
        (foreign, other.as_str()),
    ] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![o.as_str(),t])?;
    }
    db.execute_batch(&history(org)?)?;
    assert!(
        !db.prepare("SELECT 1 FROM sqlite_schema WHERE name GLOB 'mkt_eaeu_*'")?
            .exists([])?
    );
    let digest = history_hash(db)?;
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        assert_eq!(schema(tx.conn()?)?, fresh);
        assert_eq!(history_hash(tx.conn()?)?, digest);
        tx.commit()?;
    }
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let pack = signed::release(Some(signed::schedule()))?;
    db.execute_batch(&catalog(&pack)?)?;
    db.execute(
        INSTALL,
        params![
            tenant,
            org.as_str(),
            pack.digest,
            pack.signature,
            pack.manifest,
            pack.data,
            pack.bytes,
            pack.module
        ],
    )?;
    db.execute_batch("CREATE TRIGGER reject_signal BEFORE INSERT ON sys_outbox WHEN NEW.topic='org.radar.signal.v1' BEGIN SELECT RAISE(ABORT,'radar unavailable'); END;")?;
    tx.commit()?;
    host.with_reader(|db| {
        assert!(db.is_autocommit());
        Ok(())
    })
    .await?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    assert!(matches!(
        SqliteLifecycleHost::open(&file, &zeroize::Zeroizing::new([7; 32]), sync, device, 0),
        Err(SqliteOpenError::AuthFailed(_))
    ));
    std::fs::rename(file, path.join("standalone.aifina"))?;
    Ok(digest)
}

fn audit(db: &Connection, report: &Value, confirmed: bool, receipt: &str, org: &OrgId) -> Test {
    for (key, n) in [
        ("inclusive", 0),
        ("again", 0),
        ("expiry", if confirmed { 4 } else { 5 }),
    ] {
        let (id, raw): (String, String) = db.query_row("SELECT cmd_receipt_id,result_jcs FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
            params![org.as_str(),sweep(key,12).idempotency],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let result: Value = serde_json::from_str(&raw)?;
        assert_eq!(canonicalize_jcs_string(&result)?, raw);
        assert_eq!(result["expiredCount"], n);
        if key == "expiry" {
            assert_eq!(id, receipt);
            check_final(report, &result, confirmed)?;
        }
    }
    let rows = db
        .prepare("SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic=?2")?
        .query_map([org.as_str(), RADAR], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    check_events(report, rows, org)?;
    for table in [Q, S] {
        let e = db
            .execute(&format!("UPDATE {table} SET status='INVALID'"), [])
            .err()
            .ok_or("status")?;
        assert_eq!(e.sqlite_error().map(|e| e.extended_code), Some(275));
    }
    Ok(())
}

async fn submit(
    core: &flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>,
    org: &OrgId,
    call: Call,
) -> Response {
    let cmd = envelope(org, call).map_err(|e| (0u16, e))?;
    dispatch_command(core, cmd)
        .await
        .map(|r| (r.cmd_receipt_id, r.idempotency_replayed))
        .map_err(|e| {
            eprintln!("{e}");
            (e.status, e.code)
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_export_decisions() -> Test {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let path = root.path().join("store");
    let (sibling, foreign) = (OrgId::generate(), OrgId::generate());
    let digest = upgrade(&path, &org, &sibling, &foreign).await?;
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
    let license = canonicalize_jcs_string(&seller_license("acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0")?)?;
    dispatch_command(&core, license_envelope(&org, "archive-license", license)?).await?;
    let wrong = canonicalize_jcs_string(&json!({"cabinetId":OTHER,"externalReportId":"sale"}))?;
    let e = query_metadata(&core, GET.into(), wrong)
        .await
        .err()
        .ok_or("foreign cabinet")?;
    assert_eq!((e.status, e.code.as_str()), (422, INVALID));
    for other in [&sibling, &foreign] {
        let e = dispatch_command(
            &core,
            envelope(other, Call::new(POST, "outside", selection()))?,
        )
        .await
        .err()
        .ok_or("foreign org")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.org_mismatch")
        );
    }
    let read = callbacks!(query, core);
    let before = scenario::before(
        async |c| submit(&core, &org, c).await,
        async |v| Ok(read(GET, v).await?),
        &foreign,
    )
    .await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&path, |db| {
        assert!(
            !db.prepare("SELECT 1 FROM sys_outbox WHERE topic=?1")?
                .exists([RADAR])?
        );
        assert!(
            !db.prepare("SELECT 1 FROM local_cmd_receipt WHERE idempotency_key=?1")?
                .exists([sweep("expiry", 12).idempotency])?
        );
        db.execute_batch("DROP TRIGGER reject_signal")?;
        Ok(())
    })?;
    let core = reopen().await?;
    let read = callbacks!(query, core);
    let reopened: Value = read(GET, selection()).await?;
    assert_eq!(reopened, before);
    let (receipt, confirmed) = decide(async |c| submit(&core, &org, c).await, &reopened).await?;
    let report: Value = read(GET, selection()).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    let replay = dispatch_command(&core, envelope(&org, sweep("expiry", 12))?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, receipt);
    let e = dispatch_command(&core, envelope(&org, sweep("expiry", 13))?)
        .await
        .err()
        .ok_or("conflict")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    let after: Value = callbacks!(query, core)(GET, selection()).await?;
    assert_eq!(report, after);
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&path, |db| {
        schema(db)?;
        assert_eq!(history_hash(db)?, digest);
        audit(db, &after, confirmed, &receipt, &org)
    })
}
