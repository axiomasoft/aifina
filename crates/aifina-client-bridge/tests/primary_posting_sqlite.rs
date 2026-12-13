//! Encrypted native primary posting, writer interruption and additive upgrade.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{DocumentId, OrgId, TenantId, jcs_sha256_hex};
use aifina_docs::{ports::PrimaryDocumentRepository, transaction::CqrsRepository};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    rusqlite::{self, Connection},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call,
    primary_posting_scenario::{evidence::*, *},
};
use flutter_rust_bridge::RustOpaqueNom;
use journal_host::*;
use serde_json::{Value, json};

type Handle = RustOpaqueNom<AifinaLocalCore>;
struct Native {
    org: OrgId,
    core: Option<Handle>,
    dir: String,
    seal: String,
}
impl Native {
    fn handle(&self) -> &Handle {
        self.core.as_ref().expect("active core")
    }
    async fn batch(&self, sql: &str) -> Res {
        let tx = self
            .handle()
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        tx.conn()?.execute_batch(sql)?;
        tx.commit()?;
        Ok(())
    }
    async fn close(&mut self) -> Res {
        let core = self.core.take().ok_or("already closed")?;
        shutdown_graceful(&core, 5000).await?;
        Ok(())
    }
}

impl Host for Native {
    const MISMATCH: &str = "aifina.idempotency.payload_mismatch";
    const POST_EFFECTS: &str = "SELECT CAST(count(*) AS TEXT) FROM sync_outbox WHERE org_id=$1 AND item_type='docs.post_primary'";
    const RECEIPTS:&str="SELECT cmd_receipt_id||'|'||idempotency_key FROM local_cmd_receipt WHERE org_id=$1 AND command_type LIKE 'docs.%'
        UNION ALL SELECT 'effect|'||id||'|'||idempotency_key||'|'||payload FROM sync_outbox WHERE org_id=$1 AND item_type LIKE 'docs.%' ORDER BY 1";
    async fn send(&self, c: Call) -> Reply {
        dispatch_command(self.handle(), envelope(&self.org, c).expect("fixture JCS"))
            .await
            .map(|r| (r.cmd_receipt_id, r.idempotency_replayed, r.aggregate_id))
            .map_err(|p| (p.status, p.code, p.detail))
    }
    async fn get(&self) -> Res<Value> {
        let (_, commands, queries, ctx) = self.handle().settlement_ports();
        let repo = CqrsRepository {
            commands,
            queries: &queries,
        };
        Ok(serde_json::to_value(
            repo.get(&ctx?, &DocumentId::parse(DOC)?)
                .await?
                .ok_or("missing stock")?,
        )?)
    }
    async fn rows(&self, sql: &str) -> Res<Vec<String>> {
        let tx = self
            .handle()
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        let rows = read(tx.conn()?, sql, &self.org)?;
        tx.commit()?;
        Ok(rows)
    }
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let tx = self
            .handle()
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        let barrier = tokio::sync::Barrier::new(3);
        let run = async |c| {
            barrier.wait().await;
            self.send(c).await
        };
        let (left, right, ()) = tokio::join!(run(a), run(b), async {
            barrier.wait().await;
            tokio::task::yield_now().await;
            drop(tx);
        });
        Ok((left, right))
    }
    async fn interrupt(&self, c: Call) -> Res {
        self.batch("CREATE TEMP TRIGGER stop_receipt AFTER INSERT ON local_cmd_receipt
           WHEN NEW.command_type='docs.post_primary' BEGIN SELECT RAISE(ABORT,'before_commit'); END;").await?;
        let (status, code, detail) = self.send(c).await.expect_err("interrupted");
        assert_eq!(
            (status, code.as_str()),
            (500, "aifina.infra.sqlite_write_failed"),
            "{detail}"
        );
        assert_eq!(detail, "before_commit");
        Ok(())
    }
    async fn reopen(&mut self) -> Res {
        self.close().await?;
        self.core = Some(
            open_local_core(
                self.dir.clone(),
                self.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                self.seal.clone(),
            )
            .await?,
        );
        Ok(())
    }
    async fn install(&self) -> Res {
        self.batch(&hook(&self.org)?).await
    }
}

fn read(db: &Connection, sql: &str, org: &OrgId) -> Res<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([org.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
fn organization(db: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
    VALUES(?1,1,'Company','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str(),tenant.as_str()])?;
    Ok(())
}
fn catalog(db: &Connection) -> Res<Vec<String>> {
    let tables = "('doc_primary_header','doc_primary_line','doc_primary_cash','doc_advance_invoice_link','doc_line_marking_trace')";
    let keys=db.prepare(&format!("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY seq)
        FROM sqlite_schema t,pragma_foreign_key_list(t.name) f WHERE t.name IN {tables}
        GROUP BY t.name,f.id HAVING count(*)>1 ORDER BY 1"))?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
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
    Ok(db.prepare(&format!("SELECT sql FROM sqlite_schema WHERE tbl_name IN {tables} AND sql IS NOT NULL ORDER BY name"))?
       .query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

async fn upgrade(fresh: Vec<String>) -> Res {
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([53; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            dir.path().join("prior.db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let org = OrgId::generate();
    let db = open()?;
    let tx = db.begin_immediate_write().await?;
    let c = tx.conn()?;
    c.execute_batch(&sqlite_predecessor()?)?;
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='doc_primary_cash'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    organization(c, &org, &TenantId::generate())?;
    c.execute_batch(&seed(&org))?;
    c.execute_batch(&history(&org))?;
    let prior = read(c, GRAPH, &org)?;
    assert_eq!(prior, ORIGINAL);
    tx.commit()?;
    for _ in 0..2 {
        let tx = db.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        tx.commit()?;
    }
    drop(db);
    let db = open()?;
    let tx = db.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, fresh);
    // Recreate the populated predecessor with CDC enabled. Dropping the empty
    // cash table also removes its triggers, leaving the other tables protected.
    let c = tx.conn()?;
    c.execute_batch(aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)?;
    let lineage = format!("lin_{org}");
    aifina_store_sqlite::migration_cdc::seed_sqlite_org_authority_and_epoch(
        c,
        org.as_str(),
        1,
        &lineage,
        &lineage,
        1,
        1000,
    )?;
    c.execute(
        "UPDATE sys_org_local_epoch SET cdc_capture_on=1 WHERE org_id=?1",
        [org.as_str()],
    )?;
    let with_cdc = catalog(c)?;
    c.execute_batch("DROP TABLE doc_primary_cash")?;
    tx.commit()?;
    let tx = db.begin_immediate_write().await?;
    apply_data_plane_migrations(tx.conn()?)?;
    tx.commit()?;
    drop(db);
    let db = open()?;
    let tx = db.begin_immediate_write().await?;
    let c = tx.conn()?;
    let upgraded = catalog(c)?;
    for kind in ["cdc", "write_admission"] {
        for op in ["ins", "upd", "del"] {
            let name = format!("trg_doc_primary_cash_{kind}_{op}");
            assert!(upgraded.iter().any(|sql| sql.contains(&name)), "{name}");
        }
    }
    assert_eq!(upgraded, with_cdc);
    assert_eq!(
        jcs_sha256_hex(&read(c, GRAPH, &org)?)?,
        jcs_sha256_hex(&prior)?
    );
    c.execute(
        "INSERT INTO doc_primary_cash(org_id,id,agreement_id)
         SELECT org_id,?2,id FROM cat_contract WHERE org_id=?1 AND contract_number='A'",
        [org.as_str(), DOC],
    )?;
    assert_eq!(
        read(
            c,
            "SELECT json_extract(row_payload_jcs,'$.id') FROM sys_migration_cdc_log
                 WHERE org_id=?1 AND table_name='doc_primary_cash' AND op_kind='I'",
            &org
        )?,
        [DOC]
    );
    tx.commit()?;
    Ok(())
}

async fn run(serial: Option<usize>) -> Res<(usize, String)> {
    let (_root, dir, seal, org, init) = initialize().await?;
    let mut native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let ctx = ctx?;
    let peers = [
        (OrgId::generate(), ctx.tenant_id.clone()),
        (OrgId::generate(), TenantId::generate()),
    ];
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    organization(db, &ctx.org_id, &ctx.tenant_id)?;
    db.execute_batch(&seed(&ctx.org_id))?;
    for (id, tenant) in &peers {
        organization(db, id, tenant)?;
        db.execute_batch(&foreign(id))?;
    }
    let fresh = catalog(db)?;
    tx.commit()?;
    if serial.is_none() {
        upgrade(fresh).await?;
    }
    let observation = exercise(&mut native, serial).await?;
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let ctx = ctx?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    catalog(db)?;
    let before = read(db, GRAPH, &ctx.org_id)?;
    for (org, tenant) in peers {
        let mut peer = ctx.clone();
        peer.org_id = org;
        peer.tenant_id = tenant;
        let control = tax::query(db, &ctx, "docs.primary", &json!({"id":DOC}), 0)?;
        assert_eq!(control.data["header"]["id"], DOC);
        let missing = tax::query(db, &peer, "docs.primary", &json!({"id":DOC}), 0)
            .err()
            .ok_or("foreign read")?;
        assert_eq!(
            (missing.status, missing.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        let err = tax::command(
            db,
            &peer,
            "docs.post_primary",
            &stock()?.body,
            "foreign-post",
            0,
        )
        .expect_err("foreign post");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.ledger.draft_revision_conflict")
        );
        assert!(read(db, GRAPH, &peer.org_id)?.is_empty());
        assert_eq!(read(db, GRAPH, &ctx.org_id)?, before);
    }
    let err=db.execute("INSERT INTO doc_primary_cash(org_id,id,agreement_id) VALUES(?1,?2,'ctr_00000000000000000000000099')",[ctx.org_id.as_str(),DOC]).expect_err("foreign contract");
    assert_eq!(
        err.sqlite_error().map(|e| e.extended_code),
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
    );
    tx.commit()?;
    native.close().await?;
    Ok(observation)
}

#[tokio::test]
async fn encrypted_posting_survives_interrupted_writer_and_reopen() -> Res {
    let raced = run(None).await?;
    let serial = run(Some(raced.0)).await?;
    assert_eq!(serial, raced);
    eprintln!("SQLite serial = concurrent {raced:?}");
    Ok(())
}
