//! Encrypted Studio predecessor, immediate writer competition and replay after reopening.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Use native receipt IDs and explicit branch reads"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantId, canonicalize_jcs_string};
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{self, Connection},
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_testkit::{document_scenario::Call, studio_revisions_scenario::*};
use flutter_rust_bridge::RustOpaqueNom;
use journal_host::*;
use serde_json::{Value, json};

type Handle = RustOpaqueNom<AifinaLocalCore>;
struct Native {
    core: Option<Handle>,
    org: OrgId,
    dir: String,
    seal: String,
}
impl Native {
    fn handle(&self) -> Result<&Handle, &'static str> {
        self.core.as_ref().ok_or("closed native host")
    }
    fn host(&self) -> Res<&SqliteLifecycleHost> {
        Ok(self.handle()?.settlement_ports().0)
    }
    async fn batch(&self, sql: &str) -> Res {
        let tx = self.host()?.begin_immediate_write().await?;
        tx.conn()?.execute_batch(sql)?;
        tx.commit()?;
        Ok(())
    }
    async fn close(&mut self) -> Res {
        let handle = self.core.take().ok_or("closed")?;
        shutdown_graceful(&handle, 5000).await?;
        Ok(())
    }
}
fn local(sb: bool, key: &str) -> Result<&str, &'static str> {
    if !sb {
        return Ok(key);
    }
    Ok(match key {
        "studio.schema.publish" => "studio.overlay.publish",
        "studio.schema.rollback" => "studio.overlay.rollback",
        "studio.record.create" => "studio.overlay.record.create",
        "studio.link.create" => "studio.overlay.link.create",
        "studio.schema.active" => "studio.overlay.active",
        "studio.record" => "studio.overlay.record",
        _ => return Err("unsupported overlay key"),
    })
}
impl Host for Native {
    async fn send(&self, sb: bool, mut c: Call) -> Reply {
        let setup = |detail: &str| (0, "fixture".into(), detail.to_owned());
        c.key = local(sb, c.key).map_err(setup)?;
        let cmd = envelope(&self.org, c).map_err(|e| setup(&e))?;
        dispatch_command(self.handle().map_err(setup)?, cmd)
            .await
            .map(|r| (r.cmd_receipt_id, r.idempotency_replayed))
            .map_err(|e| (e.status, e.code, e.detail))
    }
    async fn query(&self, sb: bool, key: &str, v: Value) -> Res<Value> {
        let raw = query_metadata(
            self.handle()?,
            local(sb, key)?.into(),
            canonicalize_jcs_string(&v)?,
        )
        .await?;
        Ok(serde_json::from_str(&raw)?)
    }
    async fn rows(&self, sb: bool, sql: &str) -> Res<Vec<String>> {
        let tx = self.host()?.begin_immediate_write().await?;
        let rows = tx
            .conn()?
            .prepare(sql)?
            .query_map((self.org.as_str(), sb), |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(rows)
    }
    async fn race(&self, sb: bool, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let held = self.host()?.begin_immediate_write().await?;
        let barrier = tokio::sync::Barrier::new(3);
        let run = async |c| {
            barrier.wait().await;
            self.send(sb, c).await
        };
        let (a, b, ()) = tokio::join!(run(a), run(b), async {
            barrier.wait().await;
            tokio::task::yield_now().await;
            drop(held);
        });
        Ok((a, b))
    }
    async fn interrupt(&self, sb: bool, c: Call) -> Res {
        self.batch("CREATE TEMP TRIGGER interrupt_studio AFTER INSERT ON local_cmd_receipt
            WHEN NEW.command_type IN ('studio.schema.publish','studio.overlay.publish')
            AND EXISTS(SELECT 1 FROM studio_schema_head WHERE org_id=NEW.org_id AND generation=2 AND is_sandbox=(NEW.command_type='studio.overlay.publish'))
            BEGIN SELECT RAISE(ABORT,'before_commit'); END;").await?;
        assert_eq!(
            denied(
                self.send(sb, c).await,
                500,
                "aifina.infra.sqlite_write_failed"
            )?,
            "Internal server error"
        );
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
}

fn catalog(db: &Connection) -> Res<Vec<String>> {
    let keys = db.prepare(&format!("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY seq)
        FROM sqlite_schema t,pragma_foreign_key_list(t.name) f WHERE t.name IN {TABLES}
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
    Ok(db.prepare(&format!("SELECT sql FROM sqlite_schema WHERE tbl_name IN {TABLES} AND sql IS NOT NULL ORDER BY name"))?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn organization(db: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Fleet','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),tenant.as_str()))?;
    Ok(())
}

async fn isolation(h: &Native) -> Res {
    let (host, _, reads, ctx) = h.handle()?.settlement_ports();
    let owner = ctx?;
    for tenant in [owner.tenant_id.clone(), TenantId::generate()] {
        let mut peer = owner.clone();
        peer.org_id = OrgId::generate();
        peer.tenant_id = tenant;
        let tx = host.begin_immediate_write().await?;
        organization(tx.conn()?, &peer.org_id, &peer.tenant_id)?;
        tx.commit()?;
        for sb in [false, true] {
            let key = local(sb, "studio.schema.active")?;
            let req = || QueryRequest {
                view_key: key.into(),
                filters: json!({"moduleKey":MODULE}),
                cursor: None,
                limit: 1,
            };
            assert_eq!(reads.execute(&owner, req()).await?.data["generation"], 5);
            assert_eq!(reads.execute(&peer, req()).await?.data, Value::Null);
            let mut input = first(sb)?;
            input.key = local(sb, input.key)?;
            let control =
                dispatch_command(h.handle()?, envelope(&owner.org_id, input.clone())?).await?;
            assert!(control.idempotency_replayed);
            let err = dispatch_command(h.handle()?, envelope(&peer.org_id, input)?)
                .await
                .err()
                .ok_or("foreign write")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (403, "aifina.auth.org_mismatch")
            );
            let tx = host.begin_immediate_write().await?;
            let n: i64 = tx.conn()?.query_row(
                "SELECT count(*) FROM studio_schema_revision WHERE org_id=?1 AND is_sandbox=?2",
                (peer.org_id.as_str(), sb),
                |r| r.get(0),
            )?;
            assert_eq!(n, 0);
            tx.commit()?;
        }
    }
    Ok(())
}

async fn guards(h: &Native) -> Res {
    let tx = h.host()?.begin_immediate_write().await?;
    let db = tx.conn()?;
    for sb in [false, true] {
        let scope = (h.org.as_str(), sb);
        assert_eq!(db.execute("UPDATE studio_schema_head SET generation=generation WHERE org_id=?1 AND is_sandbox=?2",scope)?,1);
        let probes = [
            "INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,parent_revision_id,bundle_ast_sha256,bundle_jcs)
               SELECT org_id,is_sandbox,'wrong.module','cst_00000000000000000000000089',revision_id,bundle_ast_sha256,bundle_jcs FROM studio_schema_revision WHERE org_id=?1 AND is_sandbox=?2",
            "UPDATE studio_schema_head SET revision_id='cst_00000000000000000000000099' WHERE org_id=?1 AND is_sandbox=?2",
        ];
        for sql in probes {
            let bad = db
                .execute(sql, scope)
                .err()
                .ok_or("missing revision accepted")?;
            assert_eq!(
                bad.sqlite_error().map(|e| e.extended_code),
                Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
            );
        }
        let bad = db.execute("UPDATE studio_schema_revision SET bundle_jcs='{}' WHERE org_id=?1 AND is_sandbox=?2",scope).err().ok_or("immutable revision changed")?;
        assert_eq!(bad.to_string(), "ERR_WORM_IMMUTABLE");
        assert_eq!(
            bad.sqlite_error().map(|e| e.extended_code),
            Some(rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER)
        );
    }
    Ok(())
}

#[tokio::test]
async fn encrypted_studio_history() -> Res {
    if !publisher("encrypted_studio_history")? {
        return Ok(());
    }
    let (_clean, _, _, _, fresh) = initialize().await?;
    let tx = fresh
        .core
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    let expected = catalog(tx.conn()?)?;
    tx.commit()?;
    shutdown_graceful(&fresh.core, 5000).await?;
    drop(fresh);

    let (_root, dir, seal, org, init) = initialize().await?;
    let mut h = Native {
        core: Some(init.core),
        org,
        dir,
        seal,
    };
    let tx = h.host()?.begin_immediate_write().await?;
    organization(
        tx.conn()?,
        &h.org,
        &h.handle()?.settlement_ports().3?.tenant_id,
    )?;
    // Reconstruct the revision store before the promotion tables were installed.
    tx.conn()?
        .execute_batch("DROP TABLE studio_promote_run; DROP TABLE ext_physical_name_map;")?;
    tx.commit()?;
    populate(&h).await?;
    for _ in 0..2 {
        let tx = h.host()?.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        tx.commit()?;
    }
    h.reopen().await?;
    let tx = h.host()?.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, expected);
    tx.conn()?.execute(EDGE, [h.org.as_str()])?;
    tx.commit()?;
    h.interrupt(false, rename_target()?).await?;
    h.reopen().await?;
    let tx = h.host()?.begin_immediate_write().await?;
    tx.conn()?.execute(POSTED, [h.org.as_str()])?;
    tx.commit()?;
    guards(&h).await?;
    exercise(&mut h).await?;
    isolation(&h).await?;
    for sb in [false, true] {
        let receipts = h.rows(sb,"SELECT CAST(count(*) AS TEXT) FROM local_cmd_receipt WHERE org_id=$1 AND command_type LIKE 'studio.%' AND (command_type LIKE 'studio.overlay.%')=$2").await?;
        assert_eq!(receipts, ["7"]);
    }
    let (_, replay) = h
        .send(true, additive(true)?)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!replay);
    for sb in [false, true] {
        let view = h
            .query(
                sb,
                "studio.schema.active",
                json!({"moduleKey":"acme.dispatch"}),
            )
            .await?;
        if sb {
            assert_eq!(view["generation"], 1);
        } else {
            assert_eq!(view, Value::Null);
        }
    }
    let tx = h.host()?.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, expected);
    tx.commit()?;
    h.close().await
}
