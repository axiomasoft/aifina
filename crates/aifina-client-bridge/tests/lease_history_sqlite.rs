//! Lease servicing on an encrypted local file across upgrades and restarts.
#![forbid(unsafe_code)]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::Connection,
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    asset_history_scenario::{Host, Reply, Res},
    document_scenario::Call,
    lease_history_scenario::{self as scenario, register::*, *},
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
    observer: std::cell::OnceCell<Connection>,
    dek: zeroize::Zeroizing<[u8; 32]>,
}
fn schema(db: &Connection) -> Res {
    let mut keys = Vec::new();
    for table in [
        "fa_asset",
        "fa_lease_contract",
        "fa_lease_schedule",
        "fa_lease_state",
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
    db.execute_batch(&chart(&ctx.org_id)?)?;
    let send = |c: Call| {
        let request = TenantCtx {
            correlation_id: CommandReceiptId::generate(),
            ..ctx.clone()
        };
        command(db, &request, c.key, &c.body, &c.idempotency, 2000)
    };
    let read = |id| query(db, &ctx, "leases.list", &json!({"contractId":id}), 2000);
    send(recognize(CONTROL))?;
    assert_eq!(read(CONTROL)?.data["version"], 1);
    let err = read(LEASE).err().ok_or("foreign read")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    send(accrue(CONTROL, "2026-01-31", 1))?;
    assert_eq!(read(CONTROL)?.data["version"], 2);
    let err = send(accrue(LEASE, "2026-01-31", 1))
        .err()
        .ok_or("foreign edit")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    assert_eq!(
        query(db, &ctx, "leases.list", &json!({}), 2000)?
            .data
            .as_array()
            .ok_or("list")?
            .len(),
        1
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
    async fn create(
        upgrade: bool,
    ) -> Res<(
        Self,
        OrgId,
        OrgId,
        aifina_core::TenantId,
        aifina_core::TenantId,
    )> {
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
            observer: Default::default(),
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
        db.execute_batch(&prior(&h.org))?;
        db.execute_batch(&chart(&h.org)?)?;
        tx.commit()?;
        let original = h.rows(PRIOR).await?;
        assert_eq!(
            original,
            ["ast_01J00000000000000000000190|FIXED|RUB|rev_01J00000000000000000000190|120000|1000"]
        );
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            schema(tx.conn()?)?;
            tx.commit()?;
            assert_eq!(h.rows(PRIOR).await?, original);
        }
        let tx = host.begin_immediate_write().await?;
        let err = tx
            .conn()?
            .execute(&orphan(&h.org), [])
            .err()
            .ok_or("unexpected success for missing revision")?;
        assert_eq!(err.sqlite_error().ok_or("sqlite error")?.extended_code, 787);
        tx.commit()?;
        drop(host);
        h.observer.take();
        h.core = Some(h.open(&h.org).await?);
        Ok((h, sibling, other, tenant, outside))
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
        self.observer.take();
        let core = self.core.take().ok_or("closed")?;
        shutdown_graceful(&core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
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
        if self.observer.get().is_none() {
            let (db, _guard) = open_hardened_connection(
                &Path::new(&self.dir).join("standalone.aifina"),
                &self.dek,
                true,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )?;
            self.observer.set(db).map_err(|_| "duplicate observer")?;
        }
        let db = self.observer.get().ok_or("observer unavailable")?;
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
        db.execute_batch("DROP TRIGGER IF EXISTS schedule_cut; DROP TRIGGER IF EXISTS state_cut; DROP TRIGGER IF EXISTS posting_cut;")?;
        if inject {
            db.execute_batch("CREATE TRIGGER schedule_cut AFTER INSERT ON fa_lease_schedule WHEN NEW.revision_seq=1 BEGIN SELECT RAISE(ABORT,'schedule_cut'); END;
 CREATE TRIGGER state_cut AFTER UPDATE ON fa_lease_state WHEN NEW.version=14 BEGIN SELECT RAISE(ABORT,'state_cut'); END;
 CREATE TRIGGER posting_cut AFTER INSERT ON fin_journal_line BEGIN SELECT RAISE(ABORT,'posting_cut'); END;")?;
        }
        tx.commit()?;
        drop(host);
        self.core = Some(self.open(&self.org).await?);
        Ok(())
    }
}

#[tokio::test]
async fn servicing_and_surrender_survive_local_restart() -> Res {
    let mut outcomes = Vec::new();
    for upgrade in [false, true] {
        let (mut h, sibling, other, tenant, outside) = Native::create(upgrade).await?;
        let digest = Box::pin(scenario::exercise(&mut h, upgrade)).await?;
        eprintln!("encrypted upgraded={upgrade} digest={digest}");
        outcomes.push(digest);
        h.stop().await?;
        let before = checkpoint(&h).await?;
        let host = h.lifecycle()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        sibling_scope(db, sibling, tenant)?;
        sibling_scope(db, other, outside)?;
        schema(db)?;
        tx.commit()?;
        assert_eq!(checkpoint(&h).await?, before);
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
