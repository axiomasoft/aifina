//! Sealed SQLite refresh schedules, encrypted upgrades and native command replay.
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
#[path = "../../aifina-api/tests/support/refresh_schedule.rs"]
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

const PASSWORD: &str = "StoreTesting#2026!";
fn context() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    }
}

fn writer(path: &Path, dek: &Zeroizing<[u8; 32]>) -> Check<Arc<SqliteLifecycleHost>> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?))
}

// Keep the native fixture's external authority independent from both database copies.
struct Authority<'a> {
    home: &'a Path,
    seal: &'a Path,
    signer: SigningKey,
    dek: Zeroizing<[u8; 32]>,
}
impl<'a> Authority<'a> {
    fn new(home: &'a Path, seal: &'a Path) -> Check<Self> {
        let ks = ThreeSlotKeystoreFile::read_from_file(&home.join("standalone.aifina.keystore"))?;
        let dek = ks
            .unlock_with_master_password(PASSWORD.as_bytes())?
            .dek_zeroizing();
        let raw = Zeroizing::new(std::fs::read_to_string(seal.join("authority.key"))?);
        let mut seed = Zeroizing::new([0; 32]);
        hex::decode_to_slice(raw.trim(), seed.as_mut())?;
        Ok(Self {
            home,
            seal,
            signer: SigningKey::from_bytes(&seed),
            dek,
        })
    }

    fn verify(
        &self,
        db: &aifina_store_sqlite::rusqlite::Connection,
    ) -> Check<(LocalAuthorityAnchor, LocalDbAuthorityState)> {
        let (lineage_id,epoch,seq):(String,i64,i64)=db.query_row(
            "SELECT active_lineage_id,writer_epoch,effect_seq FROM _aifina_authority_state WHERE id=1",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let local = LocalDbAuthorityState {
            lineage_id,
            writer_epoch: epoch.try_into()?,
            effect_seq: seq.try_into()?,
            doc_numbers: Default::default(),
        };
        assert!(!db.prepare("SELECT 1 FROM sys_doc_sequence")?.exists([])?);
        let anchor = LocalAuthorityAnchor::load_and_verify(
            self.seal.join("seal.jcs"),
            self.home,
            self.signer.verifying_key(),
            &local,
        )?;
        Ok((anchor, local))
    }
    async fn open(&self, file: &str) -> Check<Arc<SqliteBankStore>> {
        let host = writer(&self.home.join(file), &self.dek)?;
        let tx = host.begin_immediate_write().await?;
        let (anchor, _) = self.verify(tx.conn()?)?;
        tx.commit()?;
        Ok(Arc::new(SqliteBankStore(
            host,
            Arc::new(RwLock::new(anchor)),
        )))
    }
    async fn promote(&self, old: &SqliteBankStore, epoch: u64) -> Check<SqliteBankStore> {
        let tx = old.0.begin_immediate_write().await?;
        let (mut next, mut state) = self.verify(tx.conn()?)?;
        if epoch == 2 {
            next.fence_after_commit_failure("writer frozen for recovery");
        }
        next.enter_fenced_reconciliation()?;
        let lineage = state.lineage_id.to_owned();
        next.reconcile_doc_sequences_and_promote(
            &mut state,
            lineage,
            &Default::default(),
            &self.signer,
        )?;
        assert_eq!(state.writer_epoch, epoch);
        assert_eq!(
            tx.conn()?.execute(
                "UPDATE _aifina_authority_state SET writer_epoch=?1
          WHERE id=1 AND writer_epoch=1 AND active_lineage_id=?2",
                (i64::try_from(epoch)?, state.lineage_id)
            )?,
            1
        );
        tx.commit()?;
        Ok(SqliteBankStore(old.0.clone(), Arc::new(RwLock::new(next))))
    }
}

async fn state(s: &SqliteBankStore, c: &TenantCtx, job: &str) -> Check<schedule::State> {
    let tx = s.0.begin_immediate_write().await?;
    let result = tx
        .conn()?
        .query_row(schedule::STATE, [c.org_id.as_str(), job], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
    tx.commit()?;
    Ok(result)
}

async fn recovered(store: &SqliteBankStore, c: &TenantCtx, job: &str) -> Check {
    let tx = store.0.begin_immediate_write().await?;
    let n: i64 = tx
        .conn()?
        .query_row(schedule::RECOVERED, [c.org_id.as_str(), job], |r| r.get(0))?;
    assert_eq!(n, 1);
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn sixteen_contenders_ambiguous_exchange_handover_and_encrypted_restore() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let tenant_id = TenantId::parse(&format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]))?;
    let c = TenantCtx {
        org_id: org,
        tenant_id,
        ..context()
    };
    let job = &native_queue(&dir, &seal, &c).await?;
    let home = Path::new(&dir);
    let fixture = Authority::new(home, Path::new(&seal))?;
    let store = fixture.open("standalone.aifina").await?;
    let g = schedule::exercise(store.clone(), &c, job, async || {
        state(&store, &c, job).await
    })
    .await?;
    installation::scope(&store, &c).await?;
    store.0.suspend_or_shutdown(true).await?;
    drop(store);
    // Closed, checkpointed SQLite3MC file. The signed seal and gateway are outside the snapshot.
    let bytes = std::fs::read(home.join("standalone.aifina"))?;
    assert!(!bytes.starts_with(b"SQLite format 3"));
    std::fs::write(home.join("snapshot.db"), bytes)?;
    let old = fixture.open("standalone.aifina").await?;
    assert_eq!(state(&old, &c, job).await?, schedule::pending());
    let w = schedule::restarted(old.as_ref(), &c, &g).await?;
    let next = fixture.promote(&old, 2).await?;
    schedule::fenced(
        old.as_ref(),
        &c,
        &g,
        w,
        (409, "aifina.sys.placement_fenced"),
    )
    .await?;
    schedule::reconcile(&next, &c, &g, false, async || state(&next, &c, job).await).await?;
    recovered(&next, &c, job).await?;
    next.0.suspend_or_shutdown(true).await?;
    drop((next, old));
    let restored = fixture.open("snapshot.db").await?;
    let err = restored
        .apply(&c, Transition::Claim(schedule::KEY.into()), 195000)
        .await
        .err()
        .ok_or("stale snapshot")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (423, "axioma.storage.cloned_instance_read_only")
    );
    let promoted = fixture.promote(&restored, 3).await?;
    schedule::reconcile(&promoted, &c, &g, true, async || {
        state(&promoted, &c, job).await
    })
    .await?;
    recovered(&promoted, &c, job).await?;
    promoted.0.suspend_or_shutdown(true).await?;
    Ok(())
}

async fn native_queue(dir: &str, seal: &str, c: &TenantCtx) -> Check<String> {
    let org = &c.org_id;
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
    installation::inspect(dir, |db| {
        installation::keys(db)?;
        db.execute(catalog::USD, [])?;
        db.execute(catalog::ORGANIZATION, [org.as_str(), c.tenant_id.as_str()])?;
        db.execute_batch(&bank_lease::parents(org.as_str()))?;
        db.execute(
            "UPDATE bnk_connection SET expires_at_ms=121001 WHERE org_id=?1",
            [org.as_str()],
        )?;
        db.execute_batch("CREATE TRIGGER reject_qr BEFORE INSERT ON local_cmd_receipt
          WHEN NEW.command_type='bank.generate_sbp_qr' AND EXISTS (SELECT 1 FROM bnk_sync_job WHERE org_id=NEW.org_id)
          BEGIN SELECT RAISE(ABORT,'precommit'); END;")?;
        Ok(())
    })?;
    let core = reopen().await?;
    let send = || envelope(org, qr("refresh"));
    let e = dispatch_command(&core, send()?)
        .await
        .err()
        .ok_or("trigger")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (500, "aifina.infra.sqlite_write_failed")
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let counts = "SELECT (SELECT count(*) FROM bnk_sync_job WHERE org_id=?1),
      (SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='bank.generate_sbp_qr')";
    installation::inspect(dir, |db| {
        db.execute_batch("DROP TRIGGER reject_qr")?;
        assert_eq!(
            db.query_row(counts, [org.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?,
            (0, 0)
        );
        Ok(())
    })?;
    let core = reopen().await?;
    drop(dispatch_command(&core, send()?).await?);
    let replay = dispatch_command(&core, send()?).await?;
    assert!(replay.idempotency_replayed);
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    let again = dispatch_command(&core, send()?).await?;
    assert!(again.idempotency_replayed);
    assert_eq!(again.cmd_receipt_id, replay.cmd_receipt_id);
    assert_eq!(again.aggregate_id, replay.aggregate_id);
    let read: Result<Value, String> = (callbacks!(query, core))(CONNECTIONS, json!({})).await;
    assert_eq!(read?, json!([{"id":CONN,"provider":"tochka"}]));
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    installation::inspect(dir, |db| {
        assert_eq!(
            db.query_row(counts, [org.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?,
            (1, 1)
        );
        assert_eq!(db.query_row("SELECT id FROM bnk_sync_job WHERE org_id=?1 AND state='QUEUED' AND request_key='metadata-contract-refresh'",
            [org.as_str()], |r| r.get::<_, String>(0))?, again.aggregate_id);
        Ok(())
    })?;
    Ok(again.aggregate_id)
}
