//! Native asset commands across encrypted restarts and an in-place register upgrade.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/asset_archive.rs"]
mod archive;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    pii_vault_sqlite::SqlitePiiVaultStore,
    rusqlite::Connection,
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    asset_history_scenario::{self as scenario, Host, Reply, Res, register::*},
    document_scenario::Call,
    month_close_fixtures::{seed_month_close_tax_pack_sql, seed_weekday_production_calendar_sql},
    tax_bundle::Release,
    vat_scenario::fixtures,
};
use flutter_rust_bridge::RustOpaqueNom;
use journal_host::*;
use serde_json::{Value, json};
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";
type Handle = RustOpaqueNom<AifinaLocalCore>;

struct Native {
    _root: tempfile::TempDir,
    dir: String,
    seal: String,
    org: OrgId,
    core: Option<Handle>,
    dek: zeroize::Zeroizing<[u8; 32]>,
}
fn schema(db: &Connection) -> Res {
    let mut keys = Vec::new();
    for table in [
        "fa_asset",
        "fa_asset_revision",
        "cip_cost_item_08",
        "fa_depreciation_entry",
        "fa_nu_nonlinear_pool",
    ] {
        let mut stmt = db.prepare("SELECT group_concat(\"from\",',' ORDER BY seq)||'>'||\"table\"||':'||group_concat(\"to\",',' ORDER BY seq)
         FROM pragma_foreign_key_list(?1) GROUP BY id")?;
        for key in stmt.query_map([table], |r| r.get::<_, String>(0))? {
            keys.push(format!("{table}:{}", key?));
        }
    }
    keys.sort();
    assert_eq!(keys, PARENTS);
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
    Ok(())
}

// The local UI synthesizes a tenant from the selected organization. Exercise
// an explicitly shared tenant through the same SQL handlers in an immediate tx.
fn sibling_scope(db: &Connection, org: OrgId, tenant_id: aifina_core::TenantId) -> Res {
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
    use aifina_store_sqlite::adapters::tax::{command, query};
    let ctx = TenantCtx {
        org_id: org,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id,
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
    let control = "ast_01J00000000000000000000189";
    db.execute_batch(&history(&ctx.org_id).replace(ASSET, control))?;
    let read = |asset| query(db, &ctx, "assets.card", &json!({"assetId":asset}), 2000);
    assert_eq!(read(control)?.data["revisionId"], FIRST);
    let mut c = scenario::revise("local", "2026-03-01");
    c.body["assetId"] = json!(control);
    command(db, &ctx, c.key, &c.body, &c.idempotency, 2000)?;
    assert_eq!(read(control)?.data["lifeMonths"], 8);
    let err = read(ASSET).err().ok_or("foreign card")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    let c = scenario::revise("cross", "2026-03-01");
    let err = command(db, &ctx, c.key, &c.body, &c.idempotency, 2001)
        .err()
        .ok_or("foreign edit")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    Ok(())
}

impl Native {
    fn lifecycle(&self) -> Res<SqliteLifecycleHost> {
        Ok(SqliteLifecycleHost::open(
            Path::new(&self.dir).join("standalone.aifina"),
            &self.dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?)
    }
    async fn create(rel: &Release, upgrade: bool) -> Res<Self> {
        let (root, dir, seal, org, init) = initialize().await?;
        shutdown_graceful(&init.core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        drop(init);
        let store = Path::new(&dir);
        let ks = ThreeSlotKeystoreFile::read_from_file(&store.join("standalone.aifina.keystore"))?;
        let dek = ks
            .unlock_with_master_password(PASSWORD.as_bytes())?
            .dek_zeroizing();
        let mut h = Self {
            _root: root,
            dir,
            seal,
            org,
            core: None,
            dek,
        };
        let host = h.lifecycle()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        schema(db)?;
        if upgrade {
            db.execute_batch(&predecessor(false)?)?;
        }
        let sibling = OrgId::generate();
        let other = OrgId::generate();
        let local = |org: &OrgId| {
            aifina_core::TenantId::parse(&format!(
                "{}_{}",
                aifina_core::TenantId::PREFIX,
                &org.as_str()[4..]
            ))
        };
        let tenant = local(&h.org)?;
        let outside = local(&other)?;
        for (who, account) in [(&h.org, &tenant), (&sibling, &tenant), (&other, &outside)] {
            db.execute(
                "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,
 functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
 VALUES(?1,1000,'Test','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
                [who.as_str(), account.as_str()],
            )?;
        }
        db.execute_batch(&seed_month_close_tax_pack_sql())?;
        db.execute_batch(&seed_weekday_production_calendar_sql("RU", 2026)?)?;
        db.execute_batch(&vat_seed(&h.org, rel, false)?)?;
        db.execute_batch(&history(&h.org))?;
        db.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
 VALUES(?1,'RSBU','2026-03','OPEN',7,'usr_01J00000000000000000000001',1000)",[h.org.as_str()])?;
        tx.commit()?;
        let prior = h.rows(PRIOR).await?;
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            schema(tx.conn()?)?;
            tx.commit()?;
            assert_eq!(h.rows(PRIOR).await?, prior);
        }
        let before = checkpoint(&h).await?;
        for (sql, case) in intervals(&h.org) {
            let tx = host.begin_immediate_write().await?;
            let result = tx.conn()?.execute(&sql, []);
            if case == "adjacent" {
                assert_eq!(result?, 1);
            } else {
                let err = result.err().ok_or("bad interval")?;
                let code = err.sqlite_error().ok_or("SQLite code")?.extended_code;
                if case == "invalid" {
                    assert_eq!(code, 275);
                } else {
                    assert_eq!(code, 1811);
                    assert_eq!(err.to_string(), "ERR_TEMPORAL_OVERLAP: 23P01");
                }
            }
        }
        let tx = host.begin_immediate_write().await?;
        sibling_scope(tx.conn()?, sibling, tenant)?;
        tx.commit()?;
        drop(host);
        {
            let who = other;
            let core = h.open(&who).await?;
            let sk = aifina_testkit::license::write_test_axlic_keys(Path::new(&h.dir))?;
            dispatch_command(
                &core,
                license_envelope(
                    &who,
                    "activate",
                    aifina_testkit::license::signed_license(&sk)?,
                )?,
            )
            .await
            .map_err(|e| e.to_string())?;
            let list: Value = (callbacks!(query, core))("assets.list", json!({})).await?;
            assert_eq!(list, json!([]));
            let read = query_metadata(
                &core,
                "assets.card".into(),
                canonicalize_jcs_string(&json!({"assetId":ASSET}))?,
            )
            .await
            .err()
            .ok_or("foreign card")?;
            assert_eq!(
                (read.status, read.code.as_str()),
                (404, "aifina.resource.not_found")
            );
            for (org, status, code) in [
                (&who, 404, "aifina.resource.not_found"),
                (&h.org, 403, "aifina.auth.org_mismatch"),
            ] {
                let call = scenario::revise("cross", "2026-03-01");
                let e = dispatch_command(&core, envelope(org, call)?)
                    .await
                    .err()
                    .ok_or("foreign edit")?;
                assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
            }
            shutdown_graceful(&core, 5000)
                .await
                .map_err(|e| e.to_string())?;
        }
        assert_eq!(checkpoint(&h).await?, before);
        h.archive(None).await?;
        h.core = Some(h.open(&h.org).await?);
        Ok(h)
    }
    async fn open(&self, org: &OrgId) -> Res<Handle> {
        Ok(open_local_core(
            self.dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            self.seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())?)
    }
    async fn stop(&mut self) -> Res {
        let core = self.core.take().ok_or("closed")?;
        shutdown_graceful(&core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    async fn archive(&self, event: Option<&str>) -> Res {
        let (db, _guard) = open_hardened_connection(
            &Path::new(&self.dir).join("standalone.aifina"),
            &self.dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        schema(&db)?;
        let vault = SqlitePiiVaultStore::new(db)?;
        match event {
            None => archive::protect(&vault, &self.org).await,
            Some(event) => archive::consume(&vault, &self.org, event).await,
        }
    }
}

async fn dispatch(core: &Handle, org: &OrgId, c: Call) -> Reply {
    let r = dispatch_command(
        core,
        envelope(org, c).map_err(|detail| (0, "test.input".into(), detail))?,
    )
    .await
    .map_err(|e| (e.status, e.code, e.detail))?;
    Ok((r.cmd_receipt_id, r.idempotency_replayed, r.aggregate_id))
}

impl Host for Native {
    fn storage_failure(&self, detail: &str, _: &str) -> bool {
        detail == "Internal server error"
    }
    async fn send(&self, c: Call) -> Reply {
        dispatch(
            self.core
                .as_ref()
                .ok_or_else(|| (0, "test.host".into(), "closed".into()))?,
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
            &Path::new(&self.dir).join("standalone.aifina"),
            &self.dek,
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        let mut stmt = db.prepare(&sql.replace("FROM cmd_receipt", "FROM local_cmd_receipt"))?;
        Ok(stmt
            .query_map([self.org.as_str()], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let handle = self.core.as_ref().ok_or("closed")?;
        let run = |c| {
            let start = barrier.clone();
            let core = handle.clone();
            let org = self.org.clone();
            tokio::spawn(async move {
                start.wait().await;
                dispatch(&core, &org, c).await
            })
        };
        Ok(tokio::try_join!(run(a), run(b))?)
    }
    async fn reopen(&mut self, inject: bool) -> Res {
        self.stop().await?;
        let host = self.lifecycle()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(
            "DROP TRIGGER IF EXISTS charge_cut; DROP TRIGGER IF EXISTS disposal_cut;",
        )?;
        if inject {
            db.execute_batch("CREATE TRIGGER charge_cut AFTER INSERT ON fa_depreciation_entry BEGIN SELECT RAISE(ABORT,'asset_cut'); END;
 CREATE TRIGGER disposal_cut AFTER INSERT ON sys_outbox WHEN NEW.topic='AssetDisposedEvent' BEGIN SELECT RAISE(ABORT,'asset_cut'); END;")?;
        }
        tx.commit()?;
        drop(host);
        self.core = Some(self.open(&self.org).await?);
        Ok(())
    }
}

#[tokio::test]
async fn supersession_close_and_archive_on_encrypted_register() -> Res {
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let mut outcomes = Vec::new();
    for inject in [false, true] {
        let mut host = Native::create(&release, inject).await?;
        let (digest, payload) = Box::pin(scenario::exercise(
            &mut host,
            inject,
            release.request.clone(),
        ))
        .await?;
        host.stop().await?;
        host.archive(Some(&payload)).await?;
        outcomes.push(digest);
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
