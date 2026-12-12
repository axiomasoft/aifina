//! Native signed import, writer contention, rollback and lost-ack recovery.
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::rusqlite::{self, Connection};
use aifina_testkit::{
    document_scenario::Call,
    regcloud::{fault, filing::*, projections},
    tax_scenario::SEAL,
};
use std::time::Duration;
use tokio::{sync::Barrier, time::timeout};
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "regcloud_sqlite/upgrade.rs"]
mod upgrade;
use encrypted_connection::with_encrypted_conn;
use journal_host::*;
const PASSWORD: &str = "StoreTesting#2026!";
type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn audit(db: &Connection, org: &OrgId) -> Result<Audit, String> {
    let rows = projections(org, false)
        .iter()
        .map(|sql| {
            db.prepare(sql)?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    Audit::from_rows(rows)
}

#[tokio::test]
async fn sealed_output_and_duplicate_imports() -> TestRes {
    Box::pin(import(false)).await
}

#[tokio::test]
async fn signed_credits_and_overlapping_rules() -> TestRes {
    Box::pin(import(true)).await
}

async fn import(credit: bool) -> TestRes {
    let (root, dir, seal, org, init) = initialize().await?;
    let close = async |core| {
        shutdown_graceful(&core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        drop(core);
        Ok::<(), String>(())
    };
    close(init.core).await?;
    let path = root.path().join("store");
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    };
    let s = Scenario::new(jiff::Timestamp::now().as_second(), credit)?;
    let execute = |sql: &str| {
        with_encrypted_conn(&path, |db| db.execute_batch(sql).map_err(|e| e.to_string()))
    };
    execute(&format!(
        "BEGIN IMMEDIATE; INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES ('{org}',1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{{}}') ON CONFLICT(id) DO NOTHING; {} COMMIT;",
        s.catalog(&org)?
    ))?;
    let core = reopen().await?;
    let filed = Box::pin(s.file(callbacks!(dispatch, core, org), callbacks!(query, core))).await?;
    close(core).await?;
    execute(&format!(
        "BEGIN IMMEDIATE; {SEAL} AND org_id='{org}'; {} COMMIT;",
        fault(false)
    ))?;
    let core = reopen().await?;
    s.future(callbacks!(dispatch, core, org)).await?;
    close(core).await?;
    let inspect = || with_encrypted_conn(&path, |db| audit(db, &org));
    let before = inspect()?;
    s.baseline(&filed, &before)?;
    let core = reopen().await?;
    for (who, call, status, code) in [
        (
            &OrgId::generate(),
            s.invalid()?,
            403,
            "aifina.auth.org_mismatch",
        ),
        (&org, s.invalid()?, 422, "aifina.tax.tuf_invalid"),
        (&org, s.apply("retry"), 500, "aifina.tax.storage_error"),
    ] {
        let e = dispatch_command(&core, envelope(who, call)?)
            .await
            .err()
            .ok_or("rejected import")?;
        assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
        if status == 500 {
            assert!(e.detail.contains("draft fault"), "{e:?}");
        }
    }
    close(core).await?;
    assert_eq!(inspect()?, before);
    execute("DROP TRIGGER reject_draft")?;
    let core = reopen().await?;
    let barrier = Barrier::new(2);
    timeout(
        Duration::from_secs(30),
        race(&s, async |call| {
            barrier.wait().await;
            (callbacks!(dispatch, core, org))(call).await
        }),
    )
    .await??;
    let e = dispatch_command(&core, envelope(&org, s.conflict())?)
        .await
        .err()
        .ok_or("changed archive")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.tax.manifest_digest_conflict")
    );
    close(core).await?;
    let saved = inspect()?;
    assert_eq!(saved.archive, before.archive);
    assert_eq!(saved.receipts.len(), if credit { 2 } else { 3 });
    let (key, id, jcs) = saved.winner()?;
    let core = reopen().await?;
    let receipt = dispatch_command(&core, envelope(&org, s.apply(key))?)
        .await
        .map_err(|e| e.to_string())?;
    assert!(receipt.idempotency_replayed);
    assert_eq!(receipt.cmd_receipt_id, id);
    assert_eq!(
        jcs,
        format!(
            r#"{{"aggregateId":"{}","outcome":"Activated"}}"#,
            receipt.aggregate_id
        )
    );
    Box::pin(s.verify(
        &filed,
        &saved,
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    ))
    .await?;
    close(core).await?;
    assert_eq!(inspect()?, saved);
    Ok(())
}
