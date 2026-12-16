//! Seller settlement after populated upgrades on the fenced native writer.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Shared seller entitlement only")]
#[path = "../../aifina-api/tests/export_compliance_restart/cases.rs"]
mod cases;
#[path = "../../aifina-testkit/src/seller_scenario/controls.rs"]
mod controls;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(dead_code, reason = "Types referenced by the shared license module")]
#[path = "../../aifina-api/tests/export_compliance_restart/signed.rs"]
mod signed;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/native_bootstrap.rs"]
mod native_bootstrap;

use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{self, Connection, params},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::seller_scenario::*;
use controls::*;
use journal_host::*;
use serde_json::Value;
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn inspect<T>(dir: &Path, f: impl FnOnce(&Connection) -> Test<T>) -> Test<T> {
    Ok(encrypted_connection::with_encrypted_conn(dir, |db| {
        f(db).map_err(|e| e.to_string())
    })?)
}

fn rows(db: &Connection, sql: &str) -> Test<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
fn schema(db: &Connection) -> Test<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let specs = aifina_schema_gen::seller_report_tables::tables();
    for spec in specs.iter().take(5) {
        let ddl =
            aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(spec)?.replace(' ', "");
        for (child, cols, parent, keys) in edges().filter(|e| e.0 == spec.name) {
            assert!(ddl.contains(&format!("FOREIGNKEY({cols})REFERENCES{parent}({keys})")));
            let sql = format!(
                "SELECT group_concat([from],',' ORDER BY seq)||'='||group_concat([to],',' ORDER BY seq) FROM pragma_foreign_key_list('{child}') WHERE [table]='{parent}' GROUP BY id"
            );
            assert!(
                rows(db, &sql)?.contains(&format!("{cols}={keys}")),
                "{child}"
            );
        }
    }
    // The historical named index is an inline UNIQUE in the fresh compiler.
    let keys = rows(
        db,
        "SELECT group_concat(k.name,',' ORDER BY k.seqno) FROM pragma_index_list('mkt_seller_report_line') i JOIN pragma_index_info(i.name) k WHERE i.[unique] AND NOT i.partial GROUP BY i.name",
    )?;
    assert!(keys.iter().any(|k| k == "org_id,seller_cabinet_id,id"));
    let schema = rows(
        db,
        "SELECT sql FROM sqlite_schema WHERE tbl_name GLOB 'mkt_*' AND name<>'mkt_line_cabinet_uq' AND type IN ('index','trigger') AND sql IS NOT NULL ORDER BY name",
    )?;
    assert!(
        schema.iter().any(|d| d.contains("UNIQUE")
            && d.contains("mkt_reward_period_uq")
            && d.contains(UNIQUE))
    );
    Ok(schema)
}
async fn upgrade(
    path: &Path,
    org: &OrgId,
    sibling: &OrgId,
    foreign: &OrgId,
    usn: bool,
    catalog: &str,
) -> Test<String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let file = path.join("seller.aifina");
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
    let mut ddl = baseline(path, false, usn)?;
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

    db.execute_batch(catalog)?;
    db.execute_batch(&predecessor(org, usn)?)?;
    assert!(
        !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='mkt_reward_netting_period'")?
            .exists([])?
    );
    let history = history(org, usn);
    let old = rows(db, &history)?;
    assert_eq!(old.len(), if usn { 4 } else { 2 });
    let digest = jcs_sha256_hex(&old)?;
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        assert_eq!(schema(db)?, fresh);
        assert_eq!(jcs_sha256_hex(&rows(db, &history)?)?, digest);
        tx.commit()?;
    }
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(&sources(org, usn)?)?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    assert!(matches!(
        SqliteLifecycleHost::open(&file, &zeroize::Zeroizing::new([7; 32]), sync, device, 0),
        Err(SqliteOpenError::AuthFailed(_))
    ));
    std::fs::rename(file, path.join("standalone.aifina"))?;
    Ok(digest)
}

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;
async fn send(core: &Core, org: &OrgId, c: Call) -> Response {
    dispatch_command(core, envelope(org, c).map_err(|e| (0u16, e))?)
        .await
        .map(|r| (r.aggregate_id, r.cmd_receipt_id, r.idempotency_replayed))
        .map_err(|e| {
            eprintln!("{e}");
            (e.status, e.code)
        })
}
async fn stop(core: Core) -> Test {
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

struct Native<'a>(&'a Core);
impl CommandBus for Native<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let call = Call {
                key: "sellers.report.stage",
                idempotency: cmd.idempotency_key,
                body: cmd.payload,
            };
            let (id, ack, replay) = send(self.0, &ctx.org_id, call)
                .await
                .map_err(|(s, c)| ProblemDetails::from_code(&c, "stage").with_status(s))?;
            Ok(CommandReceipt {
                cmd_receipt_id: ack
                    .parse()
                    .map_err(|_| ProblemDetails::from_code(INVALID, "receipt"))?,
                status_code: 200,
                data: serde_json::json!({"aggregateId":id}),
                idempotency_replayed: replay,
            })
        })
    }
}
async fn exercise(usn: bool, fail: bool) -> Test<Vec<String>> {
    let (root, dir, seal, org, init) = initialize().await?;
    stop(init.core).await?;
    let path = root.path().join("store");
    let (sibling, foreign) = (OrgId::generate(), OrgId::generate());
    let rel = release(jiff::Timestamp::now().as_second())?;
    let seed = catalog(&org, &rel, false)?;
    let digest = upgrade(&path, &org, &sibling, &foreign, usn, &seed).await?;
    let open = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    let core = open().await?;
    let license =
        canonicalize_jcs_string(&cases::seller_license("ten_01J9Z8K4M2N6P8Q0R2S4T6V8W0")?)?;
    dispatch_command(&core, license_envelope(&org, "seller-license", license)?).await?;
    let unit = install(async |c| send(&core, &org, c).await, rel.request, usn).await?;
    stop(core).await?;
    inspect(&path, |db| {
        if usn {
            db.execute_batch(&paid_lots(&org, &unit)?)?;
        }
        if fail {
            db.execute_batch("CREATE TRIGGER reject_register BEFORE INSERT ON ru_vat_sales_book BEGIN SELECT RAISE(ABORT,'book unavailable'); END;")?;
        }
        Ok(())
    })?;
    let vault = root.path().join("vault");
    if fail && !usn {
        use aifina_core::*;
        let ctx = TenantCtx {
            org_id: org.clone(),
            tenant_id: format!("ten_{}", &org.as_str()[4..]).parse()?,
            actor_id: ActorId::generate(),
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
        };
        replay(async |i, next| {
            let core = open().await?;
            let writer = Native(&core);
            resume(&writer, &ctx, &vault, &test_signing_key(), i, next).await?;
            let view = if i == 0 {
                Value::Null
            } else {
                callbacks!(query, core)(GET, connector_filter()).await?
            };
            stop(core).await?;
            Ok(view)
        })
        .await?;
    }
    let core = open().await?;
    let scenario = before(&vault, fail, &org, &unit, usn, async |c| {
        send(&core, &org, c).await
    })
    .await?;
    for other in [&sibling, &foreign] {
        denied(
            send(&core, other, scenario.post.clone()).await,
            403,
            "aifina.auth.org_mismatch",
        )?;
    }
    let wrong = canonicalize_jcs_string(
        &serde_json::json!({"cabinetId":OTHER,"externalReportId":"retail"}),
    )?;
    let err = query_metadata(&core, GET.into(), wrong)
        .await
        .err()
        .ok_or("cabinet")?;
    assert_eq!((err.status, err.code.as_str()), (422, INVALID));
    stop(core).await?;
    inspect(&path, |db| {
        assert_eq!(rows(db, &rollback(&org, false))?, ["0"]);
        if fail {
            db.execute_batch("DROP TRIGGER reject_register")?;
        }
        Ok(())
    })?;
    let core = open().await?;
    let read = callbacks!(query, core);
    let bank = scenario
        .retry(
            &org,
            async |c| send(&core, &org, c).await,
            async |v| Ok(read(GET, v).await?),
        )
        .await?;
    stop(core).await?;
    let snapshot = inspect(&path, |db| {
        verify(&rows(db, &evidence(&org))?, usn, false)?;
        let snapshot = rows(db, &snapshot_sql(&org, false))?;
        if fail {
            db.execute_batch(&statement(&org, &bank))?;
        }
        Ok(snapshot)
    })?;
    if !fail {
        return Ok(snapshot);
    }
    let core = open().await?;
    let read = callbacks!(query, core);
    let (close, receipt) = scenario
        .settle(
            async |c| send(&core, &org, c).await,
            async |v| Ok(read(GET, v).await?),
        )
        .await?;
    stop(core).await?;
    let core = open().await?;
    let view: Value = callbacks!(query, core)(GET, select(0)).await?;
    after(
        async |c| send(&core, &org, c).await,
        close,
        &receipt,
        view,
        usn,
        "aifina.idempotency.payload_mismatch",
    )
    .await?;
    stop(core).await?;
    inspect(&path, |db| {
        assert_eq!(jcs_sha256_hex(&rows(db, &history(&org, usn))?)?, digest);
        schema(db)?;
        verify(&rows(db, &evidence(&org))?, usn, true)
    })?;
    Ok(snapshot)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlement_across_encrypted_upgrades() -> Test {
    for usn in [false, true] {
        let retry = Box::pin(exercise(usn, true)).await?;
        assert_eq!(retry, Box::pin(exercise(usn, false)).await?);
        eprintln!("snapshot {usn} {}", jcs_sha256_hex(&retry)?);
    }
    Ok(())
}
