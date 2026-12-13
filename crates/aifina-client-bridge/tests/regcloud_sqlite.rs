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
#[path = "support/tax_predecessor.rs"]
mod predecessor;
#[path = "regcloud_sqlite/regcontent.rs"]
mod regcontent;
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
    Box::pin(import(false, false)).await
}

#[tokio::test]
async fn signed_credits_and_overlapping_rules() -> TestRes {
    Box::pin(import(true, false)).await
}

async fn import(credit: bool, publish: bool) -> TestRes {
    // The shared component pool has two slots. Keep both available to the
    // contenders in one scenario while other independent stores wait.
    static COMPONENTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = COMPONENTS.lock().await;
    let (root, dir, seal, org, init) = if publish {
        initialize_for(OrgId::from_parts(1, 0, 77)).await?
    } else {
        initialize().await?
    };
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
    let series = if publish {
        let cas = aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter::new(
            root.path().join("vault"),
            zeroize::Zeroizing::new([42; 32]),
        )?;
        Some(
            Box::pin(aifina_testkit::regcloud_import::Series::issue(
                &org,
                root.path(),
                &cas,
            ))
            .await?,
        )
    } else {
        None
    };
    let legacy;
    let (s, catalog) = if let Some(batch) = &series {
        (&batch.scenario, batch.catalog.clone())
    } else {
        legacy = Scenario::new(jiff::Timestamp::now().as_second(), credit)?;
        (&legacy, legacy.catalog(&org)?)
    };
    let execute = |sql: &str| {
        with_encrypted_conn(&path, |db| db.execute_batch(sql).map_err(|e| e.to_string()))
    };
    execute(&format!(
        "BEGIN IMMEDIATE; INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES ('{org}',1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{{}}') ON CONFLICT(id) DO NOTHING; {} COMMIT;",
        catalog
    ))?;
    let core = reopen().await?;
    let filed = Box::pin(s.file(callbacks!(dispatch, core, org), callbacks!(query, core))).await?;
    close(core).await?;
    execute(&format!(
        "BEGIN IMMEDIATE; {SEAL} AND org_id='{org}'; {} COMMIT;",
        if publish {
            regcontent::FAULT.into()
        } else {
            fault(false)
        }
    ))?;
    let core = reopen().await?;
    s.future(callbacks!(dispatch, core, org)).await?;
    close(core).await?;
    let inspect = || with_encrypted_conn(&path, |db| audit(db, &org));
    let before = inspect()?;
    s.baseline(&filed, &before)?;
    let core = reopen().await?;
    if let Some(batch) = &series {
        for call in batch.invalid()? {
            let e = dispatch_command(&core, envelope(&org, call)?)
                .await
                .err()
                .ok_or("unsigned evidence")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.tax.tuf_invalid"),
                "{e:?}"
            );
        }
    }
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
    if let Some(batch) = &series {
        regcontent::check(&path, &org, batch, 0)?;
    }
    execute("DROP TRIGGER reject_draft")?;
    let core = reopen().await?;
    let barrier = Barrier::new(2);
    timeout(
        Duration::from_secs(30),
        race(s, async |call| {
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
    if let Some(batch) = &series {
        regcontent::check(&path, &org, batch, 1)?;
    }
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
    if let Some(batch) = &series {
        assert_eq!(saved.counts, "2/2/1/2");
        let replay = batch.correction(&filed, &before, &saved)?;
        let old = dispatch_command(&core, envelope(&org, replay)?)
            .await
            .map_err(|e| e.to_string())?;
        assert!(old.idempotency_replayed);
        let prefix = format!("{}/", old.cmd_receipt_id);
        let archived = saved
            .archive
            .iter()
            .find_map(|r| r.strip_prefix(&prefix))
            .ok_or("March receipt")?;
        let result: serde_json::Value = serde_json::from_str(archived)?;
        assert_eq!(result["aggregateId"], old.aggregate_id);
        assert_eq!(result["outcome"], "ReadyForSign");
        let err = dispatch_command(&core, envelope(&org, batch.short_quorum()?)?)
            .await
            .err()
            .ok_or("short release quorum")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.tax.tuf_invalid")
        );
        for i in 1..6 {
            dispatch_command(&core, envelope(&org, batch.call(i, &format!("feed-{i}")))?)
                .await
                .map_err(|e| e.to_string())?;
        }
        close(core).await?;
        execute(regcontent::FAULT)?;
        let core = reopen().await?;
        let advance = || envelope(&org, batch.call(6, "advance"));
        let err = dispatch_command(&core, advance()?)
            .await
            .err()
            .ok_or("interrupted cursor")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (500, "aifina.tax.storage_error")
        );
        assert!(err.detail.contains("draft fault"));
        close(core).await?;
        regcontent::check(&path, &org, batch, 6)?;
        execute("DROP TRIGGER reject_draft")?;
        let core = reopen().await?;
        dispatch_command(&core, advance()?)
            .await
            .map_err(|e| e.to_string())?;
        let refusal = dispatch_command(&core, envelope(&org, batch.call(7, "refuse"))?)
            .await
            .err()
            .ok_or("golden mismatch")?;
        assert_eq!(
            (refusal.status, refusal.code.as_str()),
            (422, "aifina.tax.atcp_golden_dry_run_failed")
        );
        close(core).await?;
        let core = reopen().await?;
        for call in batch.regressions()? {
            let stale = dispatch_command(&core, envelope(&org, call)?)
                .await
                .err()
                .ok_or("rollback")?;
            assert_eq!(
                (stale.status, stale.code.as_str()),
                (409, "aifina.tax.tuf_rollback_detected")
            );
        }
        close(core).await?;
        let final_state = inspect()?;
        assert_eq!(final_state.counts, "8/8/1/2");
        assert_eq!(final_state.drafts, saved.drafts);
        batch.correction(&filed, &before, &final_state)?;
        let core = reopen().await?;
        Box::pin(s.verify(
            &filed,
            &final_state,
            callbacks!(dispatch, core, org),
            callbacks!(query, core),
        ))
        .await?;
        close(core).await?;
        assert_eq!(inspect()?, final_state);
        return regcontent::check(&path, &org, batch, 7);
    }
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
