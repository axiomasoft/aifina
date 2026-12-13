//! Sealed provider deadlines, refresh contention and committed QR replay.
#![cfg(test)]

#[expect(
    dead_code,
    reason = "Only historical inputs are shared with the single-claim tests"
)]
#[path = "../../aifina-api/tests/support/bank_lease.rs"]
mod bank_lease;
#[path = "../../aifina-api/tests/support/refresh_catalog.rs"]
mod catalog;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "../../aifina-api/tests/support/bank_delivery.rs"]
mod schedule;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "bank_refresh_sqlite/installation.rs"]
mod installation;

use aifina_client_bridge::api::*;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile;
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::storage::CONNECTIONS,
    local_authority_anchor::{LocalAuthorityAnchor, LocalDbAuthorityState},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    treasury::SqliteBankStore,
};
use aifina_treasury::sync_worker::*;
use bank_lease::{CONN, Check, qr};
use ed25519_dalek::SigningKey;
use journal_host::*;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, RwLock},
};
use zeroize::Zeroizing;

#[path = "support/bank_writer.rs"]
mod bank_writer;
use bank_writer::*;

#[path = "../../aifina-api/tests/support/refresh_contenders.rs"]
mod contenders;
use aifina_store_sqlite::rusqlite::ffi;
const FILE: &str = "standalone.aifina";

struct Host<'a> {
    home: &'a Path,
    fixture: Authority<'a>,
    store: Arc<SqliteBankStore>,
}
impl Host<'_> {
    async fn restart(&mut self, _: &TenantCtx) -> Check {
        self.store.0.suspend_or_shutdown(true).await?;
        self.store = self.fixture.open(FILE).await?;
        Ok(())
    }
    async fn profile(&self, c: &TenantCtx, provider: &str) -> Check {
        let tx = self.store.0.begin_immediate_write().await?;
        assert_eq!(
            tx.conn()?.execute(
                schedule::PROFILE,
                aifina_store_sqlite::rusqlite::named_params! {"$1":c.org_id.as_str(),"$2":provider}
            )?,
            1
        );
        tx.commit()?;
        Ok(())
    }
    async fn state(&self, c: &TenantCtx) -> Check<schedule::State> {
        let tx = self.store.0.begin_immediate_write().await?;
        let row = tx
            .conn()?
            .query_row(schedule::ROTATION, [c.org_id.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        tx.commit()?;
        Ok(row)
    }
    async fn restore(&mut self, c: &TenantCtx, w: Box<Reservation>, ack: Reply, at: i64) -> Check {
        self.store.0.suspend_or_shutdown(true).await?;
        std::fs::copy(self.home.join(FILE), self.home.join("restore.db"))?;
        self.store = self.fixture.open(FILE).await?;
        assert!(matches!(
            self.store
                .apply(c, Transition::Complete(w, ack), at + 1)
                .await?,
            Progress::Applied
        ));
        let promoted = self.fixture.promote(&self.store, 2).await?;
        let e = self
            .store
            .apply(c, Transition::Claim(schedule::RACE.into()), at + 15000)
            .await
            .err()
            .ok_or("obsolete writer")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (409, "aifina.sys.placement_fenced")
        );
        promoted.0.suspend_or_shutdown(true).await?;
        drop(promoted);
        let copy = self.fixture.open("restore.db").await?;
        let e = copy
            .apply(c, Transition::Claim(schedule::RACE.into()), at + 15000)
            .await
            .err()
            .ok_or("stale snapshot")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (423, "axioma.storage.cloned_instance_read_only")
        );
        self.store = Arc::new(self.fixture.promote(&copy, 3).await?);
        Ok(())
    }
}

fn persisted(dir: &str, org: &str, job: &str, receipt: &str) -> Check {
    installation::inspect(dir, |db| {
        installation::keys(db)?;
        let schema:(i64,String,i64)=db.query_row("SELECT strict,
          (SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list('local_cmd_receipt') l
           JOIN pragma_index_info(l.name) i WHERE l.origin='pk'),
          (SELECT count(*) FROM pragma_foreign_key_list('local_cmd_receipt'))
          FROM pragma_table_list WHERE name='local_cmd_receipt'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        assert_eq!(schema, (1, "org_id,idempotency_key".into(), 0));
        let other:(i64,i64)=db.query_row("SELECT
           (SELECT count(*) FROM local_cmd_receipt WHERE org_id<>?1 AND command_type='bank.generate_sbp_qr'),
           (SELECT next_ms FROM bnk_provider_quota WHERE org_id<>?1 AND provider_code='tochka')",
           [org],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(other, (0, i64::MAX));
        assert_eq!(
            db.query_row(schedule::TICKET, [org, job], |r| Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?
            )))?,
            (1, 1, 1, 2, 1, 1, 4200)
        );
        let mut stmt = db.prepare(
            "SELECT cmd_receipt_id,aggregate_id FROM local_cmd_receipt WHERE org_id=?1
          AND command_type='bank.generate_sbp_qr' AND idempotency_key='metadata-contract-refresh'",
        )?;
        let rows = stmt
            .query_map([org], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows, [(receipt.to_owned(), job.to_owned())]);
        let e = db
            .execute(schedule::DUPLICATE, [org])
            .expect_err("duplicate QR");
        assert_eq!(
            e.sqlite_error().map(|e| e.extended_code),
            Some(ffi::SQLITE_CONSTRAINT_UNIQUE)
        );
        Ok(())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_ticket_restart_and_refresh_matrix() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let c = TenantCtx {
        tenant_id: TenantId::parse(&format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]))?,
        org_id: org,
        ..context()
    };
    let org = &c.org_id;
    let (job, receipt) = native_queue(&dir, &seal, &c, 1120000).await?;
    let home = Path::new(&dir);
    let fixture = Authority::new(home, Path::new(&seal))?;
    let store = fixture.open(FILE).await?;
    let g = schedule::Gateway::new("tochka", &job, true);
    schedule::refused(store.as_ref(), &c, &g).await?;
    installation::scope(&store, &c).await?;
    let tx = store.0.begin_immediate_write().await?;
    let peer: String = tx.conn()?.query_row(
        "SELECT id FROM core_organization WHERE id<>?1 AND tenant_account_id=?2 LIMIT 1",
        [org.as_str(), c.tenant_id.as_str()],
        |r| r.get(0),
    )?;
    tx.conn()?.execute(schedule::FOREIGN_QUOTA, [&peer])?;
    tx.commit()?;
    store.0.suspend_or_shutdown(true).await?;
    drop(store);
    assert!(!std::fs::read(home.join(FILE))?.starts_with(b"SQLite format 3"));
    let store = fixture.open(FILE).await?;
    schedule::deliver(store.as_ref(), &c, &g).await?;
    store.0.suspend_or_shutdown(true).await?;
    drop(store);
    persisted(&dir, org.as_str(), &job, &receipt)?;
    let reopen = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let core = aifina_client_bridge::BANK_CONNECTOR
        .scope(Arc::new(g.proxy()), reopen())
        .await?;
    let read: Result<Value, String> = (callbacks!(query, core))(CONNECTIONS, json!({})).await;
    assert_eq!(read?, json!([{"id":CONN,"provider":"tochka"}]));
    let replay = dispatch_command(&core, envelope(org, qr("refresh"))?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(
        (replay.aggregate_id, replay.cmd_receipt_id),
        (job.to_owned(), receipt.to_owned())
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    g.counts(2, 1);
    persisted(&dir, org.as_str(), &job, &receipt)?;
    let core = reopen().await?;
    let other = dispatch_command(&core, envelope(org, qr("contenders"))?).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let store = fixture.open(FILE).await?;
    let mut h = Host {
        home,
        fixture,
        store,
    };
    schedule::quotas(&h, &c, &other.aggregate_id).await?;
    contenders::matrix(&mut h, &c, &other.aggregate_id).await?;
    h.store.0.suspend_or_shutdown(true).await?;
    Ok(())
}
