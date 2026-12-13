//! Native signed publication, expression-index verification and encrypted recovery.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Use typed ports to retain complete receipts and errors"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, metadata::studio_index as jobs},
    rusqlite::{self, Connection},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call,
    license::{signed_license, test_signing_key},
    studio_indexes_scenario::*,
};
use flutter_rust_bridge::RustOpaqueNom;
use serde_json::{Value, json};

fn organization(db: &Connection, c: &TenantCtx) -> Res {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Fleet','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
    Ok(())
}
fn rows(db: &Connection, c: &TenantCtx) -> Res<Vec<String>> {
    Ok(db
        .prepare(SNAPSHOT)?
        .query_map([c.org_id.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
fn catalog(db: &Connection) -> Res<Vec<String>> {
    let keys=db.prepare("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY seq)
        FROM sqlite_schema t,pragma_foreign_key_list(t.name) f WHERE t.name IN ('studio_schema_revision','studio_schema_head','cst_lines')
        GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(keys, PARENTS);
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('studio_schema_head','studio_schema_revision','studio_index_job','cst_lines') AND type='table' ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}
async fn upgrade(c: &TenantCtx, fresh: &[String]) -> Res {
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([47; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            dir.path().join("prior.db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    // The pre-revision family had CST storage but no heads, revisions or index jobs.
    let baseline = include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    for name in ["core_organization", "cst_record"] {
        let table = baseline
            .split(&format!("-- Table: {name}\n"))
            .nth(1)
            .ok_or("table")?
            .split("-- Table:")
            .next()
            .ok_or("ddl")?;
        db.execute_batch(table)?;
    }
    organization(db, c)?;
    db.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,0,'acme.fleet.vehicle','{\"plate_no\":\"CST-17\"}',1,1)",[c.org_id.as_str(),VEHICLE])?;
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        tx.commit()?;
    }
    drop(host);
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, fresh);
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT data_json FROM cst_record WHERE org_id=?1 AND id=?2 AND NOT is_sandbox",
            [c.org_id.as_str(), VEHICLE],
            |r| r.get::<_, String>(0)
        )?,
        r#"{"plate_no":"CST-17"}"#
    );
    tx.commit()?;
    Ok(())
}
async fn reopen(
    core: RustOpaqueNom<AifinaLocalCore>,
    dir: &str,
    seal: &str,
    org: &OrgId,
) -> Res<RustOpaqueNom<AifinaLocalCore>> {
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    Ok(open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}
async fn scoped(core: &AifinaLocalCore, c: &TenantCtx) -> Res {
    let (host, bus, q, _) = core.settlement_ports();
    for tenant in [c.tenant_id.clone(), TenantId::generate()] {
        let mut peer = c.clone();
        peer.org_id = OrgId::generate();
        peer.tenant_id = tenant;
        let tx = host.begin_immediate_write().await?;
        organization(tx.conn()?, &peer)?;
        let before = rows(tx.conn()?, c)?;
        tx.commit()?;
        send(
            bus,
            &peer,
            Call::new(
                "lic.envelope.override",
                &format!("license-{}", peer.org_id),
                serde_json::from_str(&signed_license(&test_signing_key())?)?,
            ),
        )
        .await?;
        send(
            bus,
            &peer,
            Call::new(
                "studio.record.create",
                "control",
                json!({"entityKey":"custom.control","id":ROOT,"data":{"label":"peer"}}),
            ),
        )
        .await?;
        assert_eq!(
            view(&q, &peer, "studio.record", json!({"id":ROOT})).await?,
            json!({"label":"peer"})
        );
        assert_eq!(head(&q, c).await?["revisionId"], FIRST);
        assert!(head(&q, &peer).await?.is_null());
        assert_eq!(
            view(&q, &peer, "studio.record", json!({"id":VEHICLE})).await?,
            Value::Null
        );
        let err = send(bus, &peer, rollback(1, FIRST))
            .await
            .err()
            .ok_or("foreign head")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.studio.head_conflict")
        );
        let tx = host.begin_immediate_write().await?;
        assert_eq!(rows(tx.conn()?, c)?, before);
        assert_eq!(rows(tx.conn()?, &peer)?, ["ledger:0:0"]);
        let e=tx.conn()?.execute("INSERT INTO studio_schema_head(org_id,is_sandbox,module_key,revision_id,generation) VALUES(?1,0,'acme.fleet',?2,1)",
            [peer.org_id.as_str(),FIRST]).err().ok_or("foreign parent")?;
        assert_eq!(
            e.sqlite_error().map(|e| e.extended_code),
            Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
        );
        tx.commit()?;
    }
    let wrong = TenantCtx {
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let err = send(bus, &wrong, publish(1, 0)?)
        .await
        .err()
        .ok_or("cross-tenant replay")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let e = send(
        bus,
        c,
        Call::new(
            "studio.overlay.publish",
            "scope",
            json!({"isSandbox":false}),
        ),
    )
    .await
    .err()
    .ok_or("scope before malformed payload")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "axioma.studio.scope_denied")
    );
    Ok(())
}
fn indexes(db: &Connection, c: &TenantCtx, won: bool, generation: i64) -> Res {
    let org = c.org_id.as_str();
    outcome(&rows(db, c)?, won, generation, "QUEUED_CONCURRENTLY");
    let (name, _) = jobs::statement("acme.fleet.vehicle", "plate_no", false)?;
    db.execute_batch(&format!("CREATE INDEX {name} ON cst_record(id)"))?;
    if won {
        jobs::build(db, org).err().ok_or("sandbox name collision")?;
    }
    let err = jobs::build(db, org).err().ok_or("wrong definition")?;
    assert_eq!(err.code, "aifina.validation.invalid_payload");
    assert_eq!(db.query_row("SELECT build_state FROM studio_index_job WHERE org_id=?1 AND NOT is_sandbox AND field_key='plate_no'",[org],|r|r.get::<_,String>(0))?,"QUEUED_CONCURRENTLY");
    db.execute_batch(&format!("DROP INDEX {name}"))?;
    for _ in 0..4 {
        jobs::build(db, org)?;
    }
    outcome(&rows(db, c)?, won, generation, "ACTIVE_READY");
    assert_eq!(db.query_row("SELECT count(*) FROM main.sqlite_schema WHERE type='index' AND tbl_name='cst_record' AND name GLOB 'cst_expr_*'",[],|r|r.get::<_,i64>(0))?,if won{3}else{2});
    let sql = format!(
        "SELECT id FROM cst_record INDEXED BY {name} WHERE org_id=?1 AND is_sandbox=0 AND entity_key='acme.fleet.vehicle' AND json_extract(data_json,'$.plate_no')='CST-17'"
    );
    assert_eq!(
        db.prepare(&sql)?
            .query_map([org], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?,
        [VEHICLE]
    );
    assert_eq!(db.query_row("SELECT count(*) FROM studio_index_job WHERE org_id=?1 AND is_sandbox AND build_state='ACTIVE_READY'",[org],|r|r.get::<_,i64>(0))?,1);
    Ok(())
}
fn run(serial: Option<bool>) -> Res<(bool, Vec<String>)> {
    // Park the periodic rollup runtime while measuring commands. The worker
    // receives its own immediate transaction only after the replay checks.
    let lifecycle = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let commands = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (_root, dir, seal, org, init) = lifecycle.block_on(journal_host::initialize())?;
    let mut core = init.core;
    commands.block_on(async {
        let (host, bus, q, c) = core.settlement_ports();
        let c = c?;
        let tx = host.begin_immediate_write().await?;
        organization(tx.conn()?, &c)?;
        let fresh = catalog(tx.conn()?)?;
        if serial.is_none() {
            tx.conn()?.execute_batch("CREATE TEMP TRIGGER stop_receipt AFTER INSERT ON local_cmd_receipt WHEN NEW.command_type='studio.schema.publish' BEGIN SELECT RAISE(ABORT,'before_commit'); END;")?;
        }
        tx.commit()?;
        if serial.is_none() {
            upgrade(&c, &fresh).await?;
            let e = send(bus, &c, publish(1, 0)?)
                .await
                .err().ok_or("interrupted")?;
            assert_eq!(
                (e.status, e.code.as_str(), e.detail.as_str()),
                (500, "aifina.infra.sqlite_write_failed", "before_commit")
            );
            assert!(head(&q, &c).await?.is_null());
            let tx = host.begin_immediate_write().await?;
            assert_eq!(rows(tx.conn()?, &c)?, ["ledger:0:0"]);
            tx.commit()?;
        }
        Ok::<_,Box<dyn std::error::Error>>(())
    })?;
    if serial.is_none() {
        core = lifecycle.block_on(reopen(core, &dir, &seal, &org))?;
    }
    let (won, generation, receipt, graph) = commands.block_on(async {
        let (host, bus, q, c) = core.settlement_ports();
        let c = c?;
        let tx = host.begin_immediate_write().await?;
        let version =
            |db: &Connection| db.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0));
        let before = version(tx.conn()?)?;
        tx.commit()?;
        let first = dispatch_command(&core, journal_host::envelope(&org, publish(1, 0)?)?).await?;
        assert!(!first.idempotency_replayed);
        populate(bus, &c).await?;
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&lines(&org))?;
        tx.commit()?;
        reports(bus, &q, &c).await?;
        advance(bus, &q, &c).await?;
        let (won, generation) = if serial.is_none() {
            let barrier = tokio::sync::Barrier::new(3);
            let held = host.begin_immediate_write().await?;
            let (result, ()) = tokio::join!(
                compete(bus, &q, &c, None, async || {
                    barrier.wait().await;
                }),
                async {
                    barrier.wait().await;
                    tokio::task::yield_now().await;
                    drop(held);
                }
            );
            result?
        } else {
            compete(bus, &q, &c, serial, async || {}).await?
        };
        let tx = host.begin_immediate_write().await?;
        let graph = rows(tx.conn()?, &c)?;
        outcome(&graph, won, generation, "QUEUED_CONCURRENTLY");
        tx.commit()?;
        let receipt = if serial.is_none() {
            scoped(&core, &c).await?;
            sandbox(bus, &q, &c, true).await?;
            Some(measure(bus, &c, generation).await?)
        } else {
            None
        };
        let tx = host.begin_immediate_write().await?;
        assert_eq!(version(tx.conn()?)?, before);
        tx.commit()?;
        Ok::<_, Box<dyn std::error::Error>>((won, generation, receipt, graph))
    })?;
    if let Some(receipt) = receipt {
        core = lifecycle.block_on(reopen(core, &dir, &seal, &org))?;
        commands.block_on(async {
            let generation = generation + 200;
            let (host, bus, q, c) = core.settlement_ports();
            let c = c?;
            replay(bus, &q, &c, generation, receipt).await?;
            let tx = host.begin_immediate_write().await?;
            indexes(tx.conn()?, &c, won, generation)?;
            catalog(tx.conn()?)?;
            tx.commit()?;
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
    }
    lifecycle.block_on(shutdown_graceful(&core, 5000))?;
    Ok((won, graph))
}
#[test]
fn native_index_recovery() -> Res {
    if child()? {
        let raced = run(None)?;
        assert_eq!(run(Some(raced.0))?, raced);
        eprintln!("SQLite serial = concurrent {raced:?}");
    }
    Ok(())
}
