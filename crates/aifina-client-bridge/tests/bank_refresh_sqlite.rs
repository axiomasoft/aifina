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

#[path = "support/bank_writer.rs"]
mod bank_writer;
use bank_writer::*;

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
    let job = &native_queue(&dir, &seal, &c, 121001).await?.0;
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
