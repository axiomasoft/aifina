//! Native register migration, concurrent writers, and lost acknowledgments.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/asset_archive.rs"]
mod archive;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    pii_vault_sqlite::SqlitePiiVaultStore,
    rusqlite::Connection,
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    asset_disposal_scenario::*,
    asset_history_scenario::{Host, Reply, Res, register::*, revise},
    document_scenario::Call,
    lease_history_scenario::register as lease,
};
use flutter_rust_bridge::RustOpaqueNom;
use journal_host::*;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use zeroize::Zeroizing;

const PASSWORD: &str = "StoreTesting#2026!";
type Handle = RustOpaqueNom<AifinaLocalCore>;
struct Native {
    dir: String,
    seal: String,
    org: OrgId,
    dek: Zeroizing<[u8; 32]>,
    core: Option<Handle>,
}

fn catalog(db: &Connection) -> Res<Vec<String>> {
    let tables = "('fa_asset','fa_asset_revision','cip_cost_item_08','fa_depreciation_entry','fa_nu_nonlinear_pool')";
    let query = |sql: &str| -> Res<Vec<String>> {
        Ok(db
            .prepare(sql)?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    };
    let keys = query(&format!(
        "SELECT m.name||':'||group_concat(f.[from],',' ORDER BY seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY seq)
         FROM sqlite_schema m,pragma_foreign_key_list(m.name) f
         WHERE m.name IN {tables} GROUP BY m.name,f.id ORDER BY 1"
    ))?;
    assert_eq!(keys, PARENTS);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    query(&format!(
        "SELECT m.name||'|'||p.name||'|'||p.type||'|'||p.[notnull]||'|'||p.pk
         FROM pragma_table_list m,pragma_table_info(m.name) p
         WHERE m.name IN {tables} AND m.strict ORDER BY 1"
    ))
}

fn organization(db: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
 VALUES(?1,1000,'Test','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str(),tenant.as_str()])?;
    Ok(())
}

fn isolation(db: &Connection, tenant_id: TenantId) -> Res {
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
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
    };
    organization(db, &ctx.org_id, &ctx.tenant_id)?;
    db.execute_batch(&lease::prior(&ctx.org_id))?;
    let read = |id: &str| tax::query(db, &ctx, "assets.card", &json!({"assetId":id}), 2000);
    let send = |call: Call| tax::command(db, &ctx, call.key, &call.body, &call.idempotency, 2000);
    assert_eq!(read(CONTROL)?.data["revisionId"], CONTROL_REV);
    let err = read(ASSET).err().ok_or("foreign read")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    send(control())?;
    assert_eq!(read(CONTROL)?.data["lifeMonths"], 8);
    let err = send(revise("cross", "2026-03-01"))
        .err()
        .ok_or("foreign revision")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    Ok(())
}

impl Native {
    fn path(&self) -> std::path::PathBuf {
        Path::new(&self.dir).join("standalone.aifina")
    }
    fn writer(&self) -> Res<SqliteLifecycleHost> {
        Ok(SqliteLifecycleHost::open(
            self.path(),
            &self.dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?)
    }
    async fn stop(&mut self) -> Res {
        if let Some(core) = self.core.take() {
            shutdown_graceful(&core, 5000)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    async fn prepare(&self, upgrade: bool) -> Res {
        let host = self.writer()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let clean = catalog(db)?;
        if upgrade {
            db.execute_batch(&lease::predecessor(false)?)?;
            db.execute_batch(&predecessor(false)?)?;
        }
        let tenant = TenantId::parse(&format!("{}_{}", TenantId::PREFIX, &self.org.as_str()[4..]))?;
        db.execute_batch(CURRENCY)?;
        organization(db, &self.org, &tenant)?;
        db.execute_batch(&seed(&self.org)?)?;
        tx.commit()?;
        let prior = history_digest(self).await?;
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            assert_eq!(catalog(tx.conn()?)?, clean);
            tx.commit()?;
            assert_eq!(history_digest(self).await?, prior);
        }
        let before = checkpoint(self).await?;
        for (sql, case) in intervals(&self.org) {
            let tx = host.begin_immediate_write().await?;
            let result = tx.conn()?.execute(&sql, []);
            if case == "adjacent" {
                assert_eq!(result?, 1);
            } else {
                let err = result.err().ok_or("overlap accepted")?;
                let code = err.sqlite_error().ok_or("sqlite error")?.extended_code;
                if case == "invalid" {
                    assert_eq!(code, 275);
                } else {
                    assert_eq!(code, 1811);
                    assert_eq!(err.to_string(), "ERR_TEMPORAL_OVERLAP: 23P01");
                }
            }
        }
        let tx = host.begin_immediate_write().await?;
        isolation(tx.conn()?, tenant)?;
        isolation(tx.conn()?, TenantId::generate())?;
        tx.commit()?;
        assert_eq!(checkpoint(self).await?, before);
        Ok(())
    }
    async fn vault(&self, payload: Option<&str>) -> Res {
        let (db, _guard) = open_hardened_connection(
            &self.path(),
            &self.dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        catalog(&db)?;
        let store = SqlitePiiVaultStore::new(db)?;
        match payload {
            None => archive::protect(&store, &self.org).await,
            Some(p) => archive::consume(&store, &self.org, p).await,
        }
    }
}

async fn send(core: &Handle, org: &OrgId, call: Call) -> Reply {
    let request = envelope(org, call).map_err(|detail| (0, "input".into(), detail))?;
    let receipt = dispatch_command(core, request)
        .await
        .map_err(|e| (e.status, e.code, e.detail))?;
    Ok((
        receipt.cmd_receipt_id,
        receipt.idempotency_replayed,
        receipt.aggregate_id,
    ))
}

impl Host for Native {
    fn storage_failure(&self, detail: &str, _: &str) -> bool {
        detail == "Internal server error"
    }
    async fn send(&self, c: Call) -> Reply {
        send(
            self.core
                .as_ref()
                .ok_or_else(|| (0, "closed".into(), String::new()))?,
            &self.org,
            c,
        )
        .await
    }
    async fn get(&self, key: &str, v: Value) -> Res<Value> {
        let core = self.core.as_ref().ok_or("closed")?;
        Ok((callbacks!(query, core))(key, v).await?)
    }
    async fn rows(&self, sql: &str) -> Res<Vec<String>> {
        let (db, _guard) = open_hardened_connection(
            &self.path(),
            &self.dek,
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        let sql = sql.replace("FROM cmd_receipt", "FROM local_cmd_receipt");
        Ok(db
            .prepare(&sql)?
            .query_map([self.org.as_str()], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let handle = self.core.as_ref().ok_or("closed")?;
        let writer = |c| {
            let (gate, core, org) = (start.clone(), handle.clone(), self.org.clone());
            tokio::spawn(async move {
                gate.wait().await;
                send(&core, &org, c).await
            })
        };
        Ok(tokio::try_join!(writer(a), writer(b))?)
    }
    async fn reopen(&mut self, inject: bool) -> Res {
        self.stop().await?;
        let host = self.writer()?;
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch("DROP TRIGGER IF EXISTS disposal_cut")?;
        if inject {
            tx.conn()?.execute_batch("CREATE TRIGGER disposal_cut AFTER INSERT ON sys_outbox WHEN NEW.topic='AssetDisposedEvent' BEGIN SELECT RAISE(ABORT,'asset_cut'); END;")?;
        }
        tx.commit()?;
        drop(host);
        self.core = Some(
            open_local_core(
                self.dir.clone(),
                self.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
                self.seal.clone(),
            )
            .await
            .map_err(|e| e.to_string())?,
        );
        Ok(())
    }
}

#[tokio::test]
async fn disposal_on_encrypted_register() -> Res {
    let mut outcomes = Vec::new();
    for interrupted in [false, true] {
        let (_root, dir, seal, org, init) = initialize().await?;
        let ks = ThreeSlotKeystoreFile::read_from_file(
            &Path::new(&dir).join("standalone.aifina.keystore"),
        )?;
        let dek = ks
            .unlock_with_master_password(PASSWORD.as_bytes())?
            .dek_zeroizing();
        let mut h = Native {
            dir,
            seal,
            org,
            dek,
            core: Some(init.core),
        };
        h.stop().await?;
        h.prepare(interrupted).await?;
        h.vault(None).await?;
        h.reopen(false).await?;
        let bad = send(
            h.core.as_ref().ok_or("closed")?,
            &OrgId::generate(),
            control(),
        )
        .await
        .err()
        .ok_or("organization mismatch")?;
        assert_eq!((bad.0, bad.1.as_str()), (403, "aifina.auth.org_mismatch"));
        let (digest, payload) = Box::pin(exercise(&mut h, interrupted)).await?;
        h.stop().await?;
        h.vault(Some(&payload)).await?;
        outcomes.push(digest);
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
